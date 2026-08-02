//! The [`View`]: handles to the live widgets and the [`update`](View::update) that
//! visualizes the app [`Model`] into them. [`build`](super::build) constructs it;
//! the render thread calls `update` each frame.

use crate::model::Model;
use esp_idf_svc::sys::lvgl::{
    lv_arc_set_value, lv_bar_set_value, lv_image_dsc_t, lv_label_set_text, lv_obj_t,
};
use std::sync::atomic::Ordering;

/// Handles to the widgets. The per-button checkboxes are toggled by the
/// [`indev`](super::indev) (LVGL clicks them), but kept here so their coordinates
/// can drive its points. Fields are `pub(super)` so [`build`](super::build) can
/// assemble them.
pub struct View {
    pub(super) _logo_img: *mut lv_obj_t, // LVGL-logo image, top-left (held handle)
    pub(super) stats_lbl: *mut lv_obj_t, // Cnt / FPM, under the logo
    pub(super) ip_lbl: *mut lv_obj_t,    // IP address, under the gauge
    // One checkbox per on-board button.
    pub(super) menu_btn: *mut lv_obj_t,
    pub(super) exit_btn: *mut lv_obj_t,
    pub(super) up_btn: *mut lv_obj_t,
    pub(super) down_btn: *mut lv_obj_t,
    pub(super) ok_btn: *mut lv_obj_t,
    pub(super) boot_btn: *mut lv_obj_t,
    pub(super) gauge_arc: *mut lv_obj_t,    // gauge ring
    pub(super) gauge_lbl: *mut lv_obj_t,    // gauge value, centered in the arc
    pub(super) progress_bar: *mut lv_obj_t, // progress bar along the bottom
    // The logo's image descriptor: LVGL keeps a pointer to it, so we own it here
    // (stable heap address) to keep it alive and free it when the `View` drops.
    pub(super) _logo_dsc: Box<lv_image_dsc_t>,
}

// Note: `View` is `!Send` (raw LVGL pointers) and deliberately never crosses a
// thread — it's both built and used on the render thread (see `render`).

impl View {
    /// Visualize the app [`Model`] into the widgets: gauge + bar from `gauge`, the
    /// status line from `wifi` (IP when connected, else a short message), and the
    /// counter + refresh rate under the logo. `fpm` is the measured refresh rate,
    /// which is a render-thread figure and so isn't part of the model.
    pub fn update(&self, model: &Model, fpm: usize) {
        let gauge = model.gauge.load(Ordering::Relaxed);
        let counter = model.counter.load(Ordering::SeqCst);
        let wifi = *model.wifi.lock().unwrap();
        unsafe {
            lv_arc_set_value(self.gauge_arc, gauge);
            set_label(self.gauge_lbl, &format!("{gauge}"));
            lv_bar_set_value(self.progress_bar, gauge, false);
            set_label(self.ip_lbl, &wifi.to_string());
            set_label(self.stats_lbl, &format!("Cnt: {counter}\nFPM: {fpm}"));
        }
    }
}

/// Replace a label's text (LVGL copies the string internally).
unsafe fn set_label(obj: *mut lv_obj_t, s: &str) {
    unsafe {
        if let Ok(c) = std::ffi::CString::new(s) {
            lv_label_set_text(obj, c.as_ptr());
        }
    }
}
