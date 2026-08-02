//! Power-LED heartbeat, run on a dedicated thread so the UI loop's blocking
//! panel refreshes can't stretch its period.

use crate::config::LED_BLINK_MS;
use esp_idf_svc::hal::delay::FreeRtos;
use esp_idf_svc::hal::gpio::{AnyIOPin, Output, PinDriver};

/// Toggle `led` forever at [`LED_BLINK_MS`]. Intended as a thread body.
pub fn run(mut led: PinDriver<'static, AnyIOPin, Output>) -> ! {
    loop {
        let _ = led.toggle();
        FreeRtos::delay_ms(LED_BLINK_MS as u32);
    }
}
