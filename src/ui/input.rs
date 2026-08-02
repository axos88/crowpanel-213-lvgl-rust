//! Interrupt-driven on-board buttons (active-low, pulled up: pressed = low).
//!
//! Each button is set up on its own via [`button`], which pairs a GPIO with a
//! [`ButtonId`] — the enum *is* the identity used everywhere (the pressed flag, the
//! indev's points, the checkbox mapping), so there is no positional ordering for
//! modules to agree on. On a press edge the button's ISR sets its "pressed since
//! last read" flag; the LVGL indev consumes it with [`next_press`].
//!
//! Reading a latched flag (rather than the live level) means a quick press isn't
//! lost between the indev's frame-rate polls.
//!
//! This uses the raw esp-idf GPIO ISR rather than esp-idf-hal's `subscribe`,
//! because `subscribe` auto-disables the interrupt after each event (to avoid
//! watchdog storms), which would force a re-read from a task.

use anyhow::Result;
use core::ffi::c_void;
use esp_idf_svc::hal::gpio::{AnyIOPin, IOPin, Input, PinDriver, Pull};
use esp_idf_svc::sys::{
    ESP_ERR_INVALID_STATE, esp, gpio_get_level, gpio_install_isr_service,
    gpio_int_type_t_GPIO_INTR_ANYEDGE, gpio_intr_enable, gpio_isr_handler_add, gpio_num_t,
    gpio_set_intr_type,
};
use std::sync::atomic::{AtomicBool, Ordering};

/// The on-board buttons. This enum is the sole identity for a button — used as the
/// ISR event, the indev's `btn_id`, and the key for its checkbox point — so nothing
/// relies on a shared index order.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ButtonId {
    Menu,
    Exit,
    Up,
    Down,
    Ok,
    Boot,
}

impl ButtonId {
    /// Number of buttons (also the size of the indev's point table).
    pub const COUNT: usize = 6;

    fn from_u8(v: u8) -> Self {
        match v {
            0 => ButtonId::Menu,
            1 => ButtonId::Exit,
            2 => ButtonId::Up,
            3 => ButtonId::Down,
            4 => ButtonId::Ok,
            _ => ButtonId::Boot,
        }
    }
}

/// One "pressed since last read" flag per button, keyed by `ButtonId`. Set by the
/// button's ISR, cleared when the indev reads it. Repeated presses between reads
/// collapse to one — that's all a click-to-toggle needs.
static PRESSED: [AtomicBool; ButtonId::COUNT] = [const { AtomicBool::new(false) }; ButtonId::COUNT];

/// Flag a press (ISR side).
fn mark_pressed(id: ButtonId) {
    PRESSED[id as usize].store(true, Ordering::Release);
}

/// Take one pending press, clearing its flag; `None` if none pending. Called by the
/// indev read callback, one button per read.
pub(super) fn next_press() -> Option<ButtonId> {
    (0..ButtonId::COUNT)
        .find(|&i| PRESSED[i].swap(false, Ordering::AcqRel))
        .map(|i| ButtonId::from_u8(i as u8))
}

/// A configured button: its pin (held so the interrupt stays live) plus what the
/// ISR needs. `Box::leak`ed to `'static` so the ISR's pointer to it stays valid.
struct Button {
    _pin: PinDriver<'static, AnyIOPin, Input>,
    num: gpio_num_t,
    id: ButtonId,
}

/// Configure one on-board button: pull-up + any-edge interrupt whose ISR flags a
/// press tagged with `id`. Order-free — each call names its own button, so there's
/// no array position to keep in sync with the indev or the widgets.
pub fn button(id: ButtonId, pin: impl IOPin) -> Result<()> {
    // Install the shared GPIO ISR service once (ignore if already installed).
    match unsafe { gpio_install_isr_service(0) } {
        0 => {}
        e if e == ESP_ERR_INVALID_STATE => {}
        e => esp!(e)?,
    }

    let mut pin = PinDriver::input(pin.downgrade())?;
    pin.set_pull(Pull::Up)?;
    let num = pin.pin() as gpio_num_t;
    let ctx: &'static Button = Box::leak(Box::new(Button { _pin: pin, num, id }));

    // Raw interrupt setup — don't mix esp-idf-hal's interrupt methods with our own
    // ISR handler (that returns INVALID_STATE).
    // SAFETY: `isr` only reads `ctx` (immutable, `'static`) and a GPIO level, and
    // sets an atomic flag.
    unsafe {
        esp!(gpio_set_intr_type(num, gpio_int_type_t_GPIO_INTR_ANYEDGE))?;
        esp!(gpio_isr_handler_add(
            num,
            Some(isr),
            ctx as *const Button as *mut c_void,
        ))?;
        esp!(gpio_intr_enable(num))?;
    }
    Ok(())
}

/// GPIO ISR: on a press (active-low), flag this button.
unsafe extern "C" fn isr(arg: *mut c_void) {
    unsafe {
        let btn = &*(arg as *const Button);
        if gpio_get_level(btn.num) == 0 {
            mark_pressed(btn.id);
        }
    }
}
