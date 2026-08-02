//! The render (consumer) loop: it draws the shared [`Model`] into the widgets and
//! refreshes the panel as fast as it can go. Runs on the UI thread that
//! [`super::init`] spawns; the LVGL↔panel bridge itself lives in
//! [`display`](super::display), which this module only pumps.

use super::View;
use super::display;
use super::rate_meter::RateMeter;
use crate::config::{POLL_MS, RATE_WINDOW};
use crate::model::Model;
use esp_idf_svc::hal::delay::FreeRtos;
use esp_idf_svc::sys::lvgl::{lv_tick_inc, lv_timer_handler};
use std::sync::Arc;
use std::time::Instant;

/// The UI loop: draw the latest [`Model`] into the widgets and refresh the panel.
/// When something changed, `lv_timer_handler` runs the flush, which blocks on the
/// panel refresh (hundreds of ms) — that paces the loop. When nothing changed there
/// is no flush, so we idle briefly instead of busy-spinning. The producer tasks
/// stay responsive on their own threads.
pub fn ui_loop(view: View, model: Arc<Model>) -> ! {
    let mut rate = RateMeter::new(RATE_WINDOW);

    // First frame is a full GC clean that seeds the differential baseline. It
    // draws the widgets' default content (overwritten within a frame), so there's
    // no Model to sync yet. Every frame after uses the fast DU waveform.
    display::set_fast(false);
    unsafe { lv_timer_handler() };
    display::set_fast(true);
    display::take_refreshes(); // discard the baseline's tally; count DU frames only

    let mut last = Instant::now();
    loop {
        let now = Instant::now();
        let elapsed = now.duration_since(last).as_millis() as u32;
        last = now;

        view.update(&model, rate.per_minute(now));
        // Advance LVGL by the actual elapsed, then run its handler (the flush
        // refreshes the panel and blocks until it finishes, if there's anything new).
        unsafe {
            lv_tick_inc(elapsed);
            lv_timer_handler();
        }
        // Count each panel refresh that happened this iteration; when nothing was
        // drawn, idle instead of spinning (which would also over-count).
        let refreshes = display::take_refreshes();
        if refreshes == 0 {
            FreeRtos::delay_ms(POLL_MS);
        } else {
            let t = Instant::now();
            for _ in 0..refreshes {
                rate.record(t);
            }
        }
    }
}
