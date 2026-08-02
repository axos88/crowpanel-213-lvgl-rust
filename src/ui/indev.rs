//! LVGL button input device for the on-board buttons.
//!
//! A `LV_INDEV_TYPE_BUTTON` indev maps each [`ButtonId`] to the screen point of its
//! checkbox; the read callback takes a pending press ([`input::next_press`]) and
//! reports it as a press+release at that point, which LVGL turns into a *click* —
//! toggling the checkbox. So the buttons drive the UI through LVGL's input
//! pipeline, with the checkboxes' built-in click-to-toggle doing the work (no
//! custom event glue).
//!
//! The button's `ButtonId` is used directly as LVGL's `btn_id`, and its point lives
//! at `POINTS[id]` — so the identity is carried end to end, with no shared ordering.
//! `continue_reading` emits the press and release in one poll so the click lands
//! immediately. One button per poll.

use super::input::{self, ButtonId};
use core::ptr;
use core::sync::atomic::{AtomicU32, Ordering};
use esp_idf_svc::sys::lvgl::{
    lv_display_t, lv_indev_create, lv_indev_data_t, lv_indev_set_button_points,
    lv_indev_set_display, lv_indev_set_read_cb, lv_indev_set_type,
    lv_indev_state_t_LV_INDEV_STATE_PRESSED, lv_indev_state_t_LV_INDEV_STATE_RELEASED, lv_indev_t,
    lv_indev_type_t_LV_INDEV_TYPE_BUTTON, lv_point_t,
};

/// The button indev, kept so [`set_point`]/[`commit`] can attach the points once
/// the widgets exist.
static mut INDEV: *mut lv_indev_t = ptr::null_mut();
/// Screen point per button, indexed by `ButtonId as usize`. LVGL keeps the pointer,
/// so this must outlive the indev — hence a static.
static mut POINTS: [lv_point_t; ButtonId::COUNT] = [lv_point_t { x: 0, y: 0 }; ButtonId::COUNT];

/// Create the button indev on `disp` and wire its read callback.
///
/// # Safety
/// Call once, on the LVGL thread, after the display is registered.
pub unsafe fn create(disp: *mut lv_display_t) {
    unsafe {
        let indev = lv_indev_create();
        lv_indev_set_type(indev, lv_indev_type_t_LV_INDEV_TYPE_BUTTON);
        lv_indev_set_read_cb(indev, Some(read_cb));
        lv_indev_set_display(indev, disp);
        INDEV = indev;
    }
}

/// Record where `id`'s button clicks (the center of its checkbox). Call once per
/// button, then [`commit`].
///
/// # Safety
/// Call on the LVGL thread, after [`create`], before [`commit`].
pub unsafe fn set_point(id: ButtonId, point: lv_point_t) {
    unsafe {
        POINTS[id as usize] = point;
    }
}

/// Attach the recorded points to the indev, so a press clicks its button's point.
///
/// # Safety
/// Call once, on the LVGL thread, after all [`set_point`]s.
pub unsafe fn commit() {
    unsafe {
        lv_indev_set_button_points(INDEV, ptr::addr_of!(POINTS).cast());
    }
}

/// Read callback: turn one queued press into a press then release (a click) at that
/// button's point. The press sets `continue_reading` so LVGL immediately reads
/// again and gets the release, completing the click within one poll.
unsafe extern "C" fn read_cb(_indev: *mut lv_indev_t, data: *mut lv_indev_data_t) {
    unsafe {
        /// Button whose release is still owed from the press reported last read
        /// (`u32::MAX` = none).
        static RELEASING: AtomicU32 = AtomicU32::new(u32::MAX);
        let data = &mut *data;
        let owed = RELEASING.swap(u32::MAX, Ordering::Relaxed);
        if owed != u32::MAX {
            data.btn_id = owed;
            data.state = lv_indev_state_t_LV_INDEV_STATE_RELEASED;
        } else if let Some(id) = input::next_press() {
            data.btn_id = id as u32;
            data.state = lv_indev_state_t_LV_INDEV_STATE_PRESSED;
            RELEASING.store(id as u32, Ordering::Relaxed);
            data.continue_reading = true; // read again now for the release
        } else {
            data.state = lv_indev_state_t_LV_INDEV_STATE_RELEASED;
        }
    }
}
