//! **JD79661** e-paper driver for the CrowPanel 2.13", ported from Elecrow's
//! working 2.1.3 firmware (`vendor-firmware/2.1.3_source/`). Uses the **SPI2
//! hardware peripheral with DMA** for the pixel transfer (CS is driven manually
//! so it stays low across a command+data group, matching the vendor framing).
//!
//! IMPORTANT: this panel is a JD79661 (UC8xxx/PSR command set), NOT an SSD1680.
//! Key differences from SSD1680: BUSY is **active-low** (low = busy, high =
//! idle); RAM write is 0x13 (new data); refresh needs the external GC LUT
//! (`lut_gc`) then command 0x17=0xA5. Reset is a plain low pulse, no SW-reset.
//!
//! Pins: SCK=IO12 MOSI=IO11 CS=IO14 DC=IO13 RST=IO10 BUSY=IO9  power=IO7.

use anyhow::Result;
use esp_idf_svc::hal::delay::Ets;
use esp_idf_svc::hal::gpio::{AnyInputPin, AnyOutputPin, Input, Output, PinDriver};
use esp_idf_svc::hal::peripheral::Peripheral;
use esp_idf_svc::hal::spi::config::{Config as SpiConfig, DriverConfig};
use esp_idf_svc::hal::spi::{Dma, SpiAnyPins, SpiDeviceDriver, SpiDriver};
use esp_idf_svc::hal::units::Hertz;
use log::info;
use std::time::Instant;

/// SPI clock for the panel. Hardware SPI + DMA; 10 MHz is well within the
/// controller's tolerance and makes a 4000-byte frame transfer ~3 ms.
const SPI_HZ: u32 = 10_000_000;

/// 250 x 128, 1bpp -> 4000 bytes (EPD_W*EPD_H/8 in the vendor code).
pub const FRAME_BYTES: usize = 250 * 128 / 8;

// DMA source scratch buffers (internal RAM, DMA-capable). Used to assemble the
// OLD/NEW frames for a transfer. Kept static (not on the stack) so the deep
// LVGL flush call path can't overflow the task stack. Single-threaded use only.
static mut DMA_OLD: [u8; FRAME_BYTES] = [0; FRAME_BYTES];
static mut DMA_NEW: [u8; FRAME_BYTES] = [0; FRAME_BYTES];

// GC (full-refresh) waveform LUTs, 56 bytes each, from the vendor firmware.
const LUT_R20_GC: [u8; 56] = [
    0x01, 0x00, 0x14, 0x14, 0x01, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const LUT_R21_GC: [u8; 56] = [
    0x01, 0x60, 0x14, 0x14, 0x01, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const LUT_R22_GC: [u8; 56] = [
    0x01, 0x20, 0x14, 0x14, 0x01, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const LUT_R23_GC: [u8; 56] = [
    0x01, 0x10, 0x14, 0x14, 0x01, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const LUT_R24_GC: [u8; 56] = [
    0x01, 0x90, 0x14, 0x14, 0x01, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

// DU (differential) waveform LUTs, 56 bytes each. Single-phase drive on the
// *changing* transitions R22 (B->W)/R23 (W->B) + VCOM R20; ZERO drive on the
// *unchanged* R21 (W->W)/R24 (K->K) (byte1=0x00) so untouched pixels never move
// — that (with the OLD/NEW differential) is what makes display_clean flash-free.
// A single pass ghosts on this panel regardless of drive strength (even full GC
// drive per pass ghosted at 1 pass and was 3x slower), so we run 2 passes. The
// drive phase (byte2) is the tuning knob: shortened to 4 frames (vs the vendor's
// 0x14=20) so two passes stay fast (~127 FPM) while still fully driving pixels.
// Below ~4 frames/pass it ghosts (3 frames = slight, 2 frames = broken — the
// per-pass drive has a hard floor that more passes can't compensate for).
const LUT_R20_DU: [u8; 56] = [
    0x01, 0x00, 0x04, 0x01, 0x01, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const LUT_R21_DU: [u8; 56] = [
    0x01, 0x00, 0x04, 0x01, 0x01, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const LUT_R22_DU: [u8; 56] = [
    0x01, 0x80, 0x04, 0x01, 0x01, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const LUT_R23_DU: [u8; 56] = [
    0x01, 0x40, 0x04, 0x01, 0x01, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const LUT_R24_DU: [u8; 56] = [
    0x01, 0x00, 0x04, 0x01, 0x01, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

pub struct Epd<'d> {
    pwr: PinDriver<'d, AnyOutputPin, Output>,
    res: PinDriver<'d, AnyOutputPin, Output>,
    dc: PinDriver<'d, AnyOutputPin, Output>,
    cs: PinDriver<'d, AnyOutputPin, Output>,
    busy: PinDriver<'d, AnyInputPin, Input>,
    spi: SpiDeviceDriver<'d, SpiDriver<'d>>,
    /// When `begin_reset()` started the discharge, so `finish_init()` can top it
    /// up to the minimum after the caller's overlapped work.
    reset_start: Option<Instant>,
    /// Last frame pushed to the panel, used as the OLD image (0x10) for
    /// differential DU updates so only changed pixels transition.
    prev: [u8; FRAME_BYTES],
}

impl<'d> Epd<'d> {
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
        // Hardware SPI2 + DMA. No hardware CS (spics=-1): we drive CS by hand so
        // it stays asserted across a command byte and its data, like the vendor.
        let driver = SpiDriver::new(
            spi,
            sck,
            mosi,
            Option::<AnyInputPin>::None, // no MISO
            &DriverConfig::new().dma(Dma::Auto(4096)),
        )?;
        let spi = SpiDeviceDriver::new(
            driver,
            Option::<AnyOutputPin>::None, // CS driven manually below
            &SpiConfig::new().baudrate(Hertz(SPI_HZ)),
        )?;
        Ok(Self {
            pwr: PinDriver::output(pwr)?,
            res: PinDriver::output(res)?,
            dc: PinDriver::output(dc)?,
            cs: PinDriver::output(cs)?,
            busy: PinDriver::input(busy)?,
            spi,
            reset_start: None,
            prev: [0x00; FRAME_BYTES],
        })
    }

    /// Send a command byte (DC low) followed by its data bytes (DC high), with
    /// CS held low for the whole group.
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

    /// Send a RAM-write command (DC low) then a large data buffer over DMA (DC
    /// high), CS held low across the whole transfer.
    fn write_ram(&mut self, reg: u8, buf: &[u8]) {
        let _ = self.cs.set_low();
        let _ = self.dc.set_low();
        let _ = self.spi.write(&[reg]);
        let _ = self.dc.set_high();
        let _ = self.spi.write(buf);
        let _ = self.cs.set_high();
    }

    /// Wait while BUSY is LOW (active-low = busy). Returns true if it went idle
    /// (high), false on timeout.
    fn readbusy(&mut self, timeout_ms: u32) -> bool {
        for _ in 0..timeout_ms {
            if self.busy.is_high() {
                return true;
            }
            Ets::delay_ms(1);
        }
        false
    }

    /// Wait for a refresh to complete after the 0x17 command. Hardware SPI is
    /// fast enough that we can check BUSY *before* the panel pulls it low to
    /// start refreshing, so we first wait for the falling edge (refresh
    /// started), then for the rising edge (refresh done). Without the
    /// wait-for-low, `readbusy` sees the still-idle (high) line and returns
    /// instantly, so the refresh never actually runs and the panel looks frozen.
    fn wait_refresh(&mut self, timeout_ms: u32) -> bool {
        Ets::delay_ms(1);
        let mut went_low = false;
        for _ in 0..100 {
            if self.busy.is_low() {
                went_low = true;
                break; // panel asserted BUSY -> refresh is running
            }
            Ets::delay_ms(1);
        }
        if !went_low {
            info!("EPD: BUSY never went low after refresh cmd (panel not refreshing?)");
        }
        self.readbusy(timeout_ms)
    }

    /// Minimum panel-off discharge (ms) to reliably clear a stuck controller.
    const DISCHARGE_MS: u128 = 300;

    /// Begin the power-cycle: pull every driven line low so the panel discharges
    /// in hardware while the caller does other (CPU) boot work — LVGL init,
    /// building the UI, etc. Pair with [`finish_init`]. This overlaps the ~300ms
    /// discharge with software setup instead of blocking on it.
    ///
    /// Why pull RES/DC/CS low too (not just IO7): IO7 only switches LCD_GND;
    /// VCI/logic stays powered, and current leaks in through actively-driven
    /// pins, so the controller never fully resets. Holding the reset button
    /// works because it tri-states everything — this replicates that.
    pub fn begin_reset(&mut self) {
        let _ = self.res.set_low();
        let _ = self.dc.set_low();
        let _ = self.cs.set_low();
        let _ = self.pwr.set_low();
        self.reset_start = Some(Instant::now());
    }

    /// Finish the power-cycle started by [`begin_reset`]: top the discharge up to
    /// `DISCHARGE_MS` (accounting for time already spent in the caller's work),
    /// power on, pulse RES, and run the JD79661 init sequence. Returns true if
    /// the panel is idle (ready).
    pub fn finish_init(&mut self) -> bool {
        // Ensure the panel was off for at least DISCHARGE_MS total; whatever the
        // caller did after begin_reset() counts toward it (overlapped for free).
        let elapsed = self.reset_start.map(|t| t.elapsed().as_millis()).unwrap_or(0);
        if elapsed < Self::DISCHARGE_MS {
            Ets::delay_ms((Self::DISCHARGE_MS - elapsed) as u32);
        }
        let _ = self.pwr.set_high(); // IO7: LCD_GND switch -> panel powered
        Ets::delay_ms(50);
        // Restore CS/DC to their idle-high state before talking to the panel.
        let _ = self.cs.set_high();
        let _ = self.dc.set_high();

        // HW reset: high, low(20ms), high(20ms). The UC8xxx reset needs only a
        // short pulse; the vendor's 100/100 ms was conservative. Trimmed to save
        // ~165 ms of boot time. No SW-reset, no busy wait.
        let _ = self.res.set_high();
        Ets::delay_ms(5);
        let _ = self.res.set_low();
        Ets::delay_ms(20);
        let _ = self.res.set_high();
        Ets::delay_ms(20);

        self.cmd(0x00, &[0xF7, 0x8A]);
        self.cmd(0x01, &[0x03, 0x00, 0x3F, 0x3F, 0x03]);
        self.cmd(0x03, &[0x00]);
        self.cmd(0x06, &[0x27, 0x27, 0x2F]);
        self.cmd(0x30, &[0x0D]);
        self.cmd(0x60, &[0x22]);
        self.cmd(0x82, &[0x07]);
        self.cmd(0xE3, &[0x88]);
        self.cmd(0x41, &[0x00]);
        self.cmd(0x61, &[0x80, 0x00, 0xFA]); // resolution 128 x 250
        self.cmd(0x65, &[0x00, 0x00, 0x00]);
        self.cmd(0x50, &[0xB7]);

        let idle = self.busy.is_high();
        info!("EPD(JD79661): init done, BUSY idle(high)={idle}");
        idle
    }

    /// Write the GC waveform LUTs (registers 0x20-0x24).
    fn lut_gc(&mut self) {
        self.cmd(0x20, &LUT_R20_GC);
        self.cmd(0x21, &LUT_R21_GC);
        self.cmd(0x24, &LUT_R24_GC);
        self.cmd(0x22, &LUT_R22_GC);
        self.cmd(0x23, &LUT_R23_GC);
    }

    /// Write the DU (fast) waveform LUTs. We do NOT alternate 0x22/0x23 each
    /// call (the vendor does, but that swaps the black/white transition
    /// waveforms every frame, which made the arc occasionally draw the wrong
    /// direction) — a fixed mapping renders consistently.
    fn lut_du(&mut self) {
        self.cmd(0x20, &LUT_R20_DU);
        self.cmd(0x21, &LUT_R21_DU);
        self.cmd(0x24, &LUT_R24_DU);
        self.cmd(0x22, &LUT_R22_DU);
        self.cmd(0x23, &LUT_R23_DU);
    }

    /// Push a full frame (0xFF = white, 0x00 = black) and do a global refresh.
    #[allow(dead_code)]
    pub fn display(&mut self, byte_at: impl Fn(usize) -> u8) -> bool {
        unsafe {
            let new = &mut *core::ptr::addr_of_mut!(DMA_NEW);
            for (i, b) in new.iter_mut().enumerate() {
                *b = byte_at(i);
            }
        }
        self.cmd(0x50, &[0xD7]);
        unsafe { self.write_ram(0x13, &*core::ptr::addr_of!(DMA_NEW)) };
        self.lut_gc();
        self.cmd(0x17, &[0xA5]); // DISPLAY REFRESH
        self.wait_refresh(5000)
    }

    /// Full GC refresh: drives every pixel to its target (clean, no ghosting,
    /// but flashes black/white and is slow, ~840 ms). Seeds the OLD-image
    /// baseline for subsequent differential updates.
    ///
    /// Polarity: with `ui::INVERT=true`, `set_pixel` maps LVGL-white to bit 1
    /// and the GC waveform renders bit 1 as white, so the frame is sent as-is.
    pub fn display_full(&mut self, fb: &[u8]) -> bool {
        self.cmd(0x50, &[0xD7]);
        self.write_ram(0x13, &fb[..FRAME_BYTES]);
        self.lut_gc();
        self.cmd(0x17, &[0xA5]); // DISPLAY REFRESH
        let ok = self.wait_refresh(5000);
        self.prev[..FRAME_BYTES].copy_from_slice(&fb[..FRAME_BYTES]);
        ok
    }

    /// Clean, flash-free differential update. Writes OLD RAM (0x10) = previous
    /// frame and NEW RAM (0x13) = current frame, so only changed pixels
    /// transition (no full black/white flash). The DU waveform is weak in a
    /// single pass (ghosting), so we run the refresh `passes` times to fully
    /// saturate the pixels — clean, but ~`passes`x slower.
    ///
    /// Polarity: DU renders bit 1 as black (opposite of GC), so with
    /// `ui::INVERT=true` (LVGL-white -> bit 1) we send the bitwise-inverted
    /// frames here to keep the result black-on-white.
    pub fn display_clean(&mut self, fb: &[u8], passes: u32) -> bool {
        unsafe {
            let old = &mut *core::ptr::addr_of_mut!(DMA_OLD);
            let new = &mut *core::ptr::addr_of_mut!(DMA_NEW);
            for i in 0..FRAME_BYTES {
                old[i] = !self.prev[i];
                new[i] = !fb.get(i).copied().unwrap_or(0x00);
            }
        }
        self.cmd(0x50, &[0xD7]);
        unsafe {
            self.write_ram(0x10, &*core::ptr::addr_of!(DMA_OLD)); // OLD (inverted)
            self.write_ram(0x13, &*core::ptr::addr_of!(DMA_NEW)); // NEW (inverted)
        }
        self.lut_du();
        let mut ok = true;
        for _ in 0..passes.max(1) {
            self.cmd(0x17, &[0xA5]); // DISPLAY REFRESH (re-applies the waveform)
            ok = self.wait_refresh(5000);
        }
        self.prev[..FRAME_BYTES].copy_from_slice(&fb[..FRAME_BYTES]);
        ok
    }

    /// Deep sleep.
    #[allow(dead_code)]
    pub fn sleep(&mut self) {
        self.cmd(0x07, &[0xA5]);
        Ets::delay_ms(20);
    }

    /// Draw a fill/pattern and refresh. `pattern`: 0=black, 1=white, else bands.
    #[allow(dead_code)]
    pub fn show_pattern(&mut self, pattern: u8, name: &str) {
        info!("EPD: drawing {name} ...");
        let ok = self.display(|i| match pattern {
            0 => 0x00,
            1 => 0xFF,
            // vertical bands (column = i/16, ~24-column bands)
            _ => {
                if ((i / 16 / 24) & 1) != 0 {
                    0x00
                } else {
                    0xFF
                }
            }
        });
        info!("EPD: {name} refresh -> {}", if ok { "done" } else { "TIMEOUT" });
    }
}
