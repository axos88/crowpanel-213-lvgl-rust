//! The render (consumer) loop: it draws the shared [`Model`] into the widgets and
//! refreshes the panel as fast as it can go. Runs on the UI thread that
//! [`super::init`] spawns; the LVGL↔panel bridge itself lives in
//! [`display`](super::display), which this module only pumps.

use super::display;
use super::rate_meter::RateMeter;
use super::View;
use crate::config::RATE_WINDOW;
use crate::model::Model;
use esp_idf_svc::sys::lvgl::{lv_tick_inc, lv_timer_handler};
use std::sync::Arc;
use std::time::Instant;

/// The UI loop: draw the latest [`Model`] into the widgets and refresh the panel
/// as fast as it can go. There's no frame cap — `lv_timer_handler` runs the flush,
/// which blocks on the panel refresh (hundreds of ms), and that's the sole pace of
/// the loop; the producer tasks stay responsive on their own threads.
pub fn ui_loop(view: View, model: Arc<Model>) -> ! {
    let mut rate = RateMeter::new(RATE_WINDOW);

    // First frame is a full GC clean that seeds the differential baseline. It
    // draws the widgets' default content (overwritten within a frame), so there's
    // no Model to sync yet. Every frame after uses the fast DU waveform.
    display::set_fast(false);
    unsafe { lv_timer_handler() };
    display::set_fast(true);

    let mut last = Instant::now();
    loop {
        let now = Instant::now();
        let elapsed = now.duration_since(last).as_millis() as u32;
        last = now;

        view.update(&model, rate.per_minute(now));
        // Advance LVGL by the actual elapsed, then run its handler (the flush
        // refreshes the panel and blocks until it finishes).
        unsafe {
            lv_tick_inc(elapsed);
            lv_timer_handler();
        }
        rate.record(Instant::now());
    }
}
