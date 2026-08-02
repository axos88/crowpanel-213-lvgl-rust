//! Self-contained LVGL 9 UI for the JD79661 e-paper panel:
//!   - [`display`] — the panel <-> LVGL bridge (registration, I1 flush),
//!   - [`render`] — the render (consumer) thread that pumps LVGL,
//!   - [`view`] — the [`View`] handles and value setters,
//!   - [`build`] — builds the widget tree, returning the [`View`],
//!   - [`input`] — interrupt-driven buttons ([`button`], [`ButtonId`]).
//!
//! `main` wires up hardware, then spawns the render (consumer) thread via
//! [`spawn_render`] (which brings the panel up on that thread) and runs the
//! producer loop itself.

mod build;
mod display;
mod indev;
mod input;
mod rate_meter;
mod render;
mod view;

use crate::config::{EPD_H, EPD_STRIDE, EPD_W};
use crate::epd::Epd;
use crate::model::Model;
use core::ptr;
use esp_idf_svc::sys::lvgl::{lv_display_set_theme, lv_font_montserrat_14, lv_init, lv_theme_mono_init};
use log::{info, warn};
use std::sync::Arc;

/// The `Epd` instantiated for this panel's native geometry. Owned by the UI thread
/// ([`init`]) and dereferenced by the flush in [`display`].
pub(crate) type Panel = Epd<'static, EPD_W, EPD_H, EPD_STRIDE>;

pub use input::{button, ButtonId};
pub use view::View;

/// Top-left position of the composited logo overlay. Shared by the flush (which
/// draws it) and the view (which lays widgets out around it), so they agree.
pub(crate) const LOGO_X: i32 = 4;
pub(crate) const LOGO_Y: i32 = 0;

/// Start the UI: take ownership of the panel, kick its discharge, and spawn the UI
/// (consumer) thread. That thread brings the whole display stack up *on itself* —
/// LVGL init, display registration, theme, panel power-on, widget build — so every
/// LVGL call and the [`View`] stay on one thread, then draws the shared [`Model`]
/// forever via [`render::ui_loop`]. The caller runs the producer loop.
///
/// The panel is `Box::leak`ed to `'static`: the UI thread and the flush hold it for
/// the whole program, and leaking makes that lifetime real (a genuine `'static`
/// borrow moved into the thread) rather than a promise about a stack frame.
///
/// The stack bring-up is sequential rather than overlapping `finish_init` with
/// `build::build` on a scoped thread: that parallelism tripped an intermittent
/// fault in esp-idf `std`'s scoped-thread join, and bought little — the ~300 ms
/// discharge already overlaps the earlier boot setup via the `begin_reset` timer.
pub fn init(panel: Panel, model: Arc<Model>) {
    let panel: &'static mut Panel = Box::leak(Box::new(panel));
    // Kick the ~300 ms discharge now; `finish_init` on the UI thread tops it up, so
    // it overlaps the rest of boot.
    panel.begin_reset();
    std::thread::Builder::new()
        .stack_size(16 * 1024) // deep LVGL render/flush path
        .spawn(move || run(panel, model))
        .expect("spawn UI thread");
}

/// The UI thread body: bring the display stack up on this thread — LVGL init,
/// display registration, theme, panel power-on, widget build — then hand off to the
/// render loop. Returns early (leaving the thread to exit) if the panel is dead.
fn run(panel: &'static mut Panel, model: Arc<Model>) {
    // SAFETY: this thread makes every LVGL call, once, in order — starting with
    // `lv_init`, before any flush.
    unsafe { lv_init() };
    let disp = unsafe { display::init(panel as *mut Panel) };

    // Mono theme: plain black/white, no state transitions — correct for a 1-bit
    // panel (the default color theme's fades/thresholds render poorly).
    unsafe {
        let theme = lv_theme_mono_init(disp, false, ptr::addr_of!(lv_font_montserrat_14));
        lv_display_set_theme(disp, theme);
    }

    if !panel.finish_init() {
        warn!("E-paper: no response (BUSY stuck high) — display disabled");
        return;
    }
    info!("E-paper: panel responded — driving it");

    let view = unsafe { build::build() };
    render::ui_loop(view, model); // never returns
}
