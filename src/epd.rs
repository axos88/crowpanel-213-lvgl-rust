//! **JD79661** e-paper driver for the CrowPanel 2.13", over hardware SPI2 + DMA.
//!
//! CS is driven manually so it stays low across a command+data group (matching
//! the vendor framing). This panel is a JD79661 (UC8xxx/PSR command set), NOT an
//! SSD1680: BUSY is **active-low** (low = busy), RAM write is 0x13 (new) / 0x10
//! (old), refresh is 0x17=0xA5 with an external waveform LUT (see [`waveform`]),
//! and reset is a plain low pulse (no software reset).
//!
//! Pins: SCK=IO12 MOSI=IO11 CS=IO14 DC=IO13 RES=IO10 BUSY=IO9  power=IO7.

pub mod waveform;

use crate::config::{BUSY_TIMEOUT_MS, DISCHARGE_MS, SPI_HZ};
use crate::task_handle::AtomicTaskHandle;
use anyhow::Result;
use core::ffi::c_void;
use core::num::NonZeroU32;
use esp_idf_svc::hal::delay::{Ets, NON_BLOCK, TickType};
use esp_idf_svc::hal::gpio::{AnyInputPin, AnyOutputPin, Input, Output, PinDriver};
use esp_idf_svc::hal::peripheral::Peripheral;
use esp_idf_svc::hal::spi::config::{Config as SpiConfig, DriverConfig};
use esp_idf_svc::hal::spi::{Dma, SpiAnyPins, SpiDeviceDriver, SpiDriver};
use esp_idf_svc::hal::task;
use esp_idf_svc::hal::units::Hertz;
use esp_idf_svc::sys::{
    ESP_ERR_INVALID_STATE, esp, gpio_install_isr_service, gpio_int_type_t_GPIO_INTR_POSEDGE,
    gpio_intr_enable, gpio_isr_handler_add, gpio_num_t, gpio_set_intr_type,
};
use log::warn;
use std::time::{Duration, Instant};

const REFRESH: (u8, u8) = (0x17, 0xA5); // DISPLAY REFRESH command + argument

/// The task currently blocked in [`Epd::refresh_once`], for [`busy_isr`] to wake.
/// Set on each refresh (so the ISR follows whichever thread drives the panel), and
/// taken back when the ISR wakes it — so a single refresh wakes exactly one task
/// once, and stray edges afterwards are ignored.
static REFRESH_WAITER: AtomicTaskHandle = AtomicTaskHandle::none();

/// BUSY rising-edge ISR: the panel just went idle (finished a refresh). Wake the
/// task blocked in [`Epd::refresh_once`] (see [`REFRESH_WAITER`]).
///
/// # Safety
/// Registered by `Epd::new`; runs in ISR context.
unsafe extern "C" fn busy_isr(_arg: *mut c_void) {
    unsafe {
        if let Some(task) = REFRESH_WAITER.take() {
            task::notify_and_yield(task, NonZeroU32::MIN);
        }
    }
}

/// The driver's lifecycle state. The `prev` framebuffer lives in [`Epd`] itself
/// (not here) so it isn't constructed on the small parallel-init thread's stack.
enum State {
    /// Constructed, but the panel hasn't been reset yet.
    Uninitialized,
    /// `begin_reset` has pulled the lines low; the `Instant` records when, so
    /// `finish_init` can top the discharge up to the minimum.
    ResetStarted(Instant),
    /// Powered up, init sequence run, ready for refreshes.
    Initialized {
        /// Waveform LUT currently loaded in the panel, to skip redundant rewrites.
        waveform: waveform::Set,
    },
}

/// JD79661 driver parameterized by the panel's native geometry: `W` = the short,
/// packed axis (pixels along one RAM line, padded to `STRIDE*8`), `H` = the long
/// axis (number of RAM lines), and `STRIDE` = bytes per line. The framebuffer is a
/// 2D `[[u8; STRIDE]; H]`, so `set_pixel` indexes `[line][byte]` directly and the
/// display methods take an exact `&[[u8; STRIDE]; H]`. `STRIDE` is checked against
/// `ceil(W/8)` at compile time, and `W`/`H` drive the resolution register.
pub struct Epd<'d, const W: usize, const H: usize, const STRIDE: usize> {
    pwr: PinDriver<'d, AnyOutputPin, Output>,
    res: PinDriver<'d, AnyOutputPin, Output>,
    dc: PinDriver<'d, AnyOutputPin, Output>,
    cs: PinDriver<'d, AnyOutputPin, Output>,
    busy: PinDriver<'d, AnyInputPin, Input>,
    spi: SpiDeviceDriver<'d, SpiDriver<'d>>,
    state: State,
    /// Last frame pushed, used as the OLD image (0x10) for differential updates.
    /// A persistent field (not inside `State`) so it's built once here, on the
    /// main stack, and can be DMA'd straight to the panel.
    prev: [[u8; STRIDE]; H],
}

impl<'d, const W: usize, const H: usize, const STRIDE: usize> Epd<'d, W, H, STRIDE> {
    /// Compile-time check that the stride matches the packed width (`ceil(W/8)`).
    const STRIDE_MATCHES_W: () = assert!(STRIDE == W.div_ceil(8), "STRIDE must equal ceil(W / 8)");

    /// JD79661 power-on init sequence: (register, data). The 0x61 resolution
    /// register is computed from the geometry: gates = the padded packed width
    /// (`STRIDE * 8`), sources = the line count `H` (e.g. 128 gates x 250 sources,
    /// the 122 visible rows padded up to 128).
    const INIT_SEQUENCE: [(u8, &'static [u8]); 12] = [
        (0x00, &[0xF7, 0x8A]),
        (0x01, &[0x03, 0x00, 0x3F, 0x3F, 0x03]),
        (0x03, &[0x00]),
        (0x06, &[0x27, 0x27, 0x2F]),
        (0x30, &[0x0D]),
        (0x60, &[0x22]),
        (0x82, &[0x07]),
        (0xE3, &[0x88]),
        (0x41, &[0x00]),
        (
            0x61,
            &[(STRIDE * 8) as u8, (H >> 8) as u8, (H & 0xFF) as u8],
        ),
        (0x65, &[0x00, 0x00, 0x00]),
        (0x50, &[0xB7]),
    ];

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        spi: impl Peripheral<P = impl SpiAnyPins> + 'd,
        sck: AnyOutputPin,
        mosi: AnyOutputPin,
        pwr: AnyOutputPin,
        res: AnyOutputPin,
        dc: AnyOutputPin,
        cs: AnyOutputPin,
        busy: AnyInputPin,
    ) -> Result<Self> {
        // Force the compile-time stride check.
        let () = Self::STRIDE_MATCHES_W;
        // No hardware CS (spics=-1): we drive CS by hand so it stays asserted
        // across a command byte and its data, like the vendor.
        let driver = SpiDriver::new(
            spi,
            sck,
            mosi,
            Option::<AnyInputPin>::None, // no MISO
            &DriverConfig::new().dma(Dma::Auto(4096)),
        )?;
        let spi = SpiDeviceDriver::new(
            driver,
            Option::<AnyOutputPin>::None, // CS driven manually
            &SpiConfig::new().baudrate(Hertz(SPI_HZ)),
        )?;
        // BUSY rising-edge interrupt so refreshes can block (yield the CPU)
        // instead of busy-polling. Install the shared GPIO ISR service (the
        // buttons re-install it later and ignore INVALID_STATE, as we do here);
        // the ISR notifies *this* task, which is the one that runs refreshes.
        let busy = PinDriver::input(busy)?;
        match unsafe { gpio_install_isr_service(0) } {
            0 => {}
            e if e == ESP_ERR_INVALID_STATE => {}
            e => esp!(e)?,
        }
        let num = busy.pin() as gpio_num_t;
        // Enable the rising-edge interrupt now. The ISR only wakes a task while
        // one is mid-refresh (REFRESH_WAITER is set); any edge outside a refresh
        // (e.g. during power-up) finds an empty waiter and is a harmless no-op.
        // SAFETY: raw one-time interrupt setup; `busy_isr` only touches an atomic.
        unsafe {
            esp!(gpio_set_intr_type(num, gpio_int_type_t_GPIO_INTR_POSEDGE))?;
            esp!(gpio_isr_handler_add(
                num,
                Some(busy_isr),
                core::ptr::null_mut()
            ))?;
            esp!(gpio_intr_enable(num))?;
        }

        Ok(Self {
            pwr: PinDriver::output(pwr)?,
            res: PinDriver::output(res)?,
            dc: PinDriver::output(dc)?,
            cs: PinDriver::output(cs)?,
            busy,
            spi,
            state: State::Uninitialized,
            prev: [[0x00; STRIDE]; H],
        })
    }

    // --- Low-level SPI framing ---------------------------------------------

    /// Command byte (DC low) then its data bytes (DC high), CS held low for the
    /// whole group.
    fn cmd(&mut self, reg: u8, data: &[u8]) {
        let _ = self.cs.set_low();
        let _ = self.dc.set_low();
        let _ = self.spi.write(&[reg]);
        let _ = self.dc.set_high();
        if !data.is_empty() {
            let _ = self.spi.write(data);
        }
        let _ = self.cs.set_high();
    }

    /// Write every LUT of a waveform set into the panel's registers.
    /// Unconditional — see [`load_waveform`] for the skip-if-unchanged wrapper.
    fn write_waveform(&mut self, set: waveform::Set) {
        for lut in waveform::Lut::ALL {
            self.cmd(lut.reg(), &waveform::bytes(set, lut));
        }
    }

    /// Load a waveform, skipping the write if that set is already loaded (the
    /// panel retains its LUTs between refreshes). No-op (with a warning) if the
    /// panel isn't initialized — its LUT registers aren't ready to be written.
    fn load_waveform(&mut self, set: waveform::Set) {
        match &mut self.state {
            State::Initialized { waveform, .. } if *waveform == set => {} // already loaded
            State::Initialized { waveform, .. } => {
                *waveform = set;
                self.write_waveform(set);
            }
            _ => warn!("load_waveform before init; ignoring"),
        }
    }

    // --- Power-up / reset ---------------------------------------------------

    /// Begin the power-cycle: pull every driven line low so the panel discharges
    /// in hardware while the caller does other (CPU) boot work. Pair with
    /// [`finish_init`], overlapping the ~300ms discharge with software setup.
    ///
    /// Pulling RES/DC/CS low (not just IO7) matters: IO7 only switches LCD_GND;
    /// VCI/logic stays powered and current leaks in through actively-driven pins,
    /// so the controller never fully resets. Holding the reset button works
    /// because it tri-states everything — this replicates that.
    pub fn begin_reset(&mut self) {
        let _ = self.res.set_low();
        let _ = self.dc.set_low();
        let _ = self.cs.set_low();
        let _ = self.pwr.set_low();
        self.state = State::ResetStarted(Instant::now());
    }

    /// Finish the power-cycle started by [`begin_reset`]: top the discharge up to
    /// `DISCHARGE_MS`, power on, pulse RES, and run the init sequence. Returns
    /// true if the panel is idle (ready).
    pub fn finish_init(&mut self) -> bool {
        let elapsed = match &self.state {
            State::ResetStarted(t) => t.elapsed().as_millis(),
            _ => 0,
        };
        if elapsed < DISCHARGE_MS {
            Ets::delay_ms((DISCHARGE_MS - elapsed) as u32);
        }
        let _ = self.pwr.set_high(); // IO7: LCD_GND switch -> panel powered
        Ets::delay_ms(50);
        let _ = self.cs.set_high();
        let _ = self.dc.set_high();

        // HW reset: a short low pulse is enough for the UC8xxx (the vendor's
        // 100/100 ms was conservative). No software reset, no busy wait.
        let _ = self.res.set_high();
        Ets::delay_ms(5);
        let _ = self.res.set_low();
        Ets::delay_ms(20);
        let _ = self.res.set_high();
        Ets::delay_ms(20);

        for (reg, data) in Self::INIT_SEQUENCE {
            self.cmd(reg, data);
        }
        if !self.busy.is_high() {
            return false; // panel didn't come up; stay in ResetStarted
        }
        // The reset cleared the panel's LUTs; load the GC set now so the state's
        // `waveform` reflects the panel and the first full refresh needn't rewrite it.
        self.write_waveform(waveform::Set::Gc);
        self.state = State::Initialized {
            waveform: waveform::Set::Gc,
        };
        true
    }

    // --- Refresh ------------------------------------------------------------

    /// Full GC refresh: drives every pixel to its target (clean, no ghosting,
    /// but flashes and is slow). Seeds the OLD-image baseline for later
    /// differential updates. Sent as-is (bit 1 = white).
    pub fn display_full(&mut self, fb: &[[u8; STRIDE]; H]) -> bool {
        self.cmd(0x50, &[0xD7]);
        self.write_ram(0x13, fb.as_flattened());
        self.load_waveform(waveform::Set::Gc);
        let ok = self.refresh_once();
        self.prev = *fb;
        ok
    }

    /// Flash-free differential update: only pixels that differ from the last
    /// frame are driven, using the DU waveform's short per-pass drive. A single
    /// DU pass can't complete a black<->white transition on this panel, so the
    /// frame is refreshed `passes` times back-to-back (2 clears ghosting cleanly;
    /// spreading the passes across separate frames doesn't work — the half-driven
    /// pixel drifts in the gap). OLD (0x10) = last frame, NEW (0x13) = current.
    pub fn display_clean(&mut self, fb: &[[u8; STRIDE]; H], passes: u8) -> bool {
        if !matches!(self.state, State::Initialized { .. }) {
            return false;
        }
        self.cmd(0x50, &[0xD7]);
        self.write_old(); // OLD image (0x10) from the previous frame
        self.write_ram(0x13, fb.as_flattened()); // NEW image (0x13)
        self.load_waveform(waveform::Set::Du);
        let mut ok = true;
        for _ in 0..passes.max(1) {
            ok = self.refresh_once();
        }
        self.prev = *fb;
        ok
    }

    /// Write the OLD image (register 0x10) straight from `prev`. Inlined rather
    /// than routed through [`write_ram`] so the shared borrow of `prev` coexists
    /// with the mutable borrows of the SPI/CS/DC fields — the framebuffer is
    /// DMA'd directly (flattened), no scratch copy needed.
    fn write_old(&mut self) {
        let _ = self.cs.set_low();
        let _ = self.dc.set_low();
        let _ = self.spi.write(&[0x10]);
        let _ = self.dc.set_high();
        let _ = self.spi.write(self.prev.as_flattened());
        let _ = self.cs.set_high();
    }

    /// Write a RAM buffer: RAM-write command (DC low) then the buffer over DMA
    /// (DC high), CS held low across the whole transfer.
    fn write_ram(&mut self, reg: u8, buf: &[u8]) {
        let _ = self.cs.set_low();
        let _ = self.dc.set_low();
        let _ = self.spi.write(&[reg]);
        let _ = self.dc.set_high();
        let _ = self.spi.write(buf);
        let _ = self.cs.set_high();
    }

    /// Trigger one panel refresh (re-applies the loaded waveform) and block until
    /// it completes. Instead of busy-polling BUSY, we drain any stale idle-edge
    /// notification, trigger the refresh, then sleep until BUSY's rising-edge ISR
    /// ([`busy_isr`]) wakes us — yielding the CPU for the whole refresh. Returns
    /// false on timeout (panel stuck). This is armed before the refresh drives
    /// BUSY low, so the only edge we can observe is this refresh finishing.
    fn refresh_once(&mut self) -> bool {
        // Point the ISR at whoever is refreshing now (may not be the builder task).
        REFRESH_WAITER.store(task::current().expect("refresh runs on a task"));
        let _ = task::wait_notification(NON_BLOCK); // drop any stale notification
        self.cmd(REFRESH.0, &[REFRESH.1]);
        let timeout = TickType::from(Duration::from_millis(BUSY_TIMEOUT_MS as u64)).0;
        task::wait_notification(timeout).is_some()
    }
}
