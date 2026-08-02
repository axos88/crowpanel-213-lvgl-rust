//! The application (producer) loop. It owns the gauge value in the [`Model`],
//! sweeping it over time; the render thread reads it (along with the counter and
//! Wi-Fi status their own tasks own) to draw the UI. Runs on the main task and
//! makes no LVGL calls: application logic is fully separated from rendering.
//! (Buttons are handled by the LVGL [`indev`](crate::ui), not here.)

use crate::config::POLL_MS;
use crate::model::Model;
use esp_idf_svc::hal::delay::FreeRtos;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

/// Run the producer loop forever: sweep the gauge value into the [`Model`].
pub fn run(model: Arc<Model>) -> ! {
    let start = Instant::now();
    loop {
        model
            .gauge
            .store(sweep_value(start.elapsed().as_millis()), Ordering::Relaxed);

        FreeRtos::delay_ms(POLL_MS);
    }
}

/// Time-based triangle sweep 0 -> 100 -> 0 over 30 s (frame-independent).
fn sweep_value(elapsed_ms: u128) -> i32 {
    let phase = (elapsed_ms % 30_000) as f64 / 15_000.0; // 0..2
    let tri = if phase <= 1.0 { phase } else { 2.0 - phase };
    (tri * 100.0).round() as i32
}
