//! LVGL 9 glue for the JD79661 e-paper panel, using a native
//! `LV_COLOR_FORMAT_I1` (true 1-bpp) display.
//!
//! LVGL renders directly into a packed 1-bpp buffer (MSB = leftmost pixel).
//! The flush copies those bits into the panel framebuffer and pushes the whole
//! frame to the [`Epd`]. Because the render format matches the panel's RAM
//! layout, there is no grayscale threshold step — LVGL's I1 renderer already
//! produced monochrome.
//!
//! Landscape 250 x 128. The panel maps LVGL's x axis flipped relative to its
//! RAM lines, so the flush transposes LVGL (x,y) as: `xpoint = 127 - y`,
//! `ypoint = 249 - x` (horizontal flip), `byte = xpoint/8 + ypoint*16`,
//! `mask = 0x80 >> (xpoint%8)`. BLACK sets the bit, WHITE clears it (vendor
//! polarity); the GC/init path in `epd.rs` inverts its data to match DU.
//!
//! Note on I1 buffers: LVGL prepends an 8-byte, 2-entry palette to the render
//! buffer; the packed pixels start at `px_map + 8`. LVGL's I1 palette is
//! index0=black / index1=white, so a set bit = white; the panel wants the
//! opposite, so `set_pixel` inverts. Flip `INVERT` if it comes out reversed.

use crate::epd::{Epd, FRAME_BYTES};
use crate::logo;
use core::ffi::c_void;
use core::ptr;
use esp_idf_svc::sys::lvgl::{
    LV_SYMBOL_OK, lv_align_t_LV_ALIGN_BOTTOM_RIGHT, lv_align_t_LV_ALIGN_CENTER,
    lv_align_t_LV_ALIGN_TOP_LEFT,
    lv_arc_create, lv_arc_set_bg_angles, lv_arc_set_range, lv_arc_set_value, lv_area_t,
    lv_bar_create, lv_bar_set_range, lv_bar_set_value, lv_checkbox_create, lv_checkbox_set_text,
    lv_color_black, lv_color_format_t_LV_COLOR_FORMAT_I1, lv_color_white, lv_display_create,
    lv_display_flush_is_last, lv_display_flush_ready,
    lv_display_render_mode_t_LV_DISPLAY_RENDER_MODE_PARTIAL, lv_display_set_buffers,
    lv_display_set_color_format, lv_display_set_flush_cb, lv_display_t, lv_draw_buf_width_to_stride,
    lv_font_montserrat_14, lv_font_montserrat_28, lv_label_create, lv_label_set_text,
    lv_obj_set_style_bg_image_src,
    lv_obj_add_state, lv_obj_align, lv_obj_remove_state, lv_obj_set_height, lv_obj_set_size,
    lv_obj_set_style_arc_color,
    lv_obj_set_style_arc_width, lv_obj_set_style_bg_color, lv_obj_set_style_bg_opa,
    lv_obj_set_style_border_color, lv_obj_set_style_border_width, lv_obj_set_style_height,
    lv_obj_set_style_pad_bottom, lv_obj_set_style_pad_column, lv_obj_set_style_pad_left,
    lv_obj_set_style_pad_right, lv_obj_set_style_pad_top, lv_obj_set_style_outline_width,
    lv_obj_set_style_radius, lv_obj_set_style_text_font,
    lv_obj_set_style_width, lv_obj_t, lv_part_t_LV_PART_INDICATOR, lv_part_t_LV_PART_MAIN,
    lv_screen_active, lv_state_t_LV_STATE_CHECKED, lv_tick_inc, lv_theme_mono_init,
    lv_display_set_theme, lv_timer_handler,
};

/// Short labels for the six on-board inputs, in the same order as `main`'s
/// button array (MENU, EXIT, dial UP/DOWN/OK, BOOT).
pub const BTN_LABELS: [&str; 6] = ["MENU", "EXIT", "UP", "DOWN", "OK", "BOOT"];

/// Top-left position of the logo overlay (LVGL coords), in the corner.
const LOGO_X: i32 = 4;
const LOGO_Y: i32 = 0;

/// Panel width (landscape, long axis), pixels.
pub const W: i32 = 250;
/// Visible panel height (landscape, short axis), pixels. The controller RAM is
/// [`RAM_H`] (128) tall but only 122 lines are wired to visible pixels; drawing
/// as if it were 128 pushed the top 6 rows into the off-screen band.
pub const H: i32 = 122;
/// RAM height per line for packing/addressing (128 bits = 16 bytes/line),
/// independent of the 122 visible lines.
const RAM_H: i32 = 128;

/// Set true if black/white come out reversed on the panel.
const INVERT: bool = true;

/// Debug: render LVGL-white pixels as an 8px checkerboard so it's obvious if
/// the arc/DU update erroneously draws white where it shouldn't.
const CHECKER: bool = false;

/// Number of DU refresh passes per clean update — more passes = cleaner (less
/// ghosting) but slower. Flash-free regardless. Tune to taste.
const CLEAN_PASSES: u32 = 2;

/// LVGL render buffer: full-screen packed I1 (ceil(250/8)=32 B/row * 128) +
/// 8 B palette + slack, so LVGL renders the whole screen in a single flush.
const LV_BUF_SIZE: usize = ((W as usize + 7) / 8) * (H as usize) + 8 + 256;

/// Packed 1-bpp panel framebuffer, pushed on the final flush of a frame.
/// 0x00 = all white (vendor polarity: cleared bit = white).
static mut FB: [u8; FRAME_BYTES] = [0x00; FRAME_BYTES];
static mut LV_BUF: [u8; LV_BUF_SIZE] = [0; LV_BUF_SIZE];

/// Live pointer to the Epd (lifetime-erased). Set once in `setup`; the Epd
/// lives for the whole program, so dereferencing it from the C callback is ok.
static mut EPD_PTR: *mut c_void = ptr::null_mut();
/// Whether the next panel push uses the fast (DU) waveform.
static mut USE_FAST: bool = false;

/// Set one pixel in FB from LVGL (x,y). `lvgl_white` is true for LVGL's white
/// (I1 bit 1). Transposes to panel RAM (non-mirror landscape, vendor
/// `USE_HORIZONTIAL=0`) and applies vendor polarity (black = set bit).
#[inline]
fn set_pixel(x: i32, y: i32, lvgl_white: bool) {
    if x < 0 || x >= W || y < 0 || y >= H {
        return;
    }
    let xpoint = (H - 1 - y) as usize; // 121 - y, into the visible 0..121 band
    let ypoint = (W - 1 - x) as usize; // 249 - x (line index; horizontal flip)
    let byte = (xpoint >> 3) + ypoint * (RAM_H as usize / 8); // 16 bytes/line
    let mask = 0x80u8 >> (xpoint & 7);
    // Apply the debug checkerboard to the true background (LVGL white) BEFORE
    // the INVERT flag, so it checkers the background, not the black content.
    let mut lw = lvgl_white;
    if CHECKER && lw {
        lw = (((x >> 3) + (y >> 3)) & 1) == 0;
    }
    let white = lw ^ INVERT;
    unsafe {
        if white {
            FB[byte] &= !mask; // white clears the bit
        } else {
            FB[byte] |= mask; // black sets the bit
        }
    }
}

/// LVGL I1 flush: unpack the rendered area's bits into FB, and on the last
/// flush of the frame push the whole FB to the panel.
unsafe extern "C" fn flush_cb(disp: *mut lv_display_t, area: *const lv_area_t, px_map: *mut u8) {
    let a = &*area;
    let aw = (a.x2 - a.x1 + 1) as usize;
    // I1: skip the 8-byte palette; rows are packed MSB-first. Use LVGL's own
    // stride (LV_DRAW_BUF_STRIDE_ALIGN=1, so it's ceil(w/8) with no extra
    // padding) — a wrong stride shifts each row and leaves diagonal artifacts.
    let src_stride =
        lv_draw_buf_width_to_stride(aw as u32, lv_color_format_t_LV_COLOR_FORMAT_I1) as usize;
    let data = px_map.add(8);
    for row in 0..=(a.y2 - a.y1) as usize {
        let rowp = data.add(row * src_stride);
        for col in 0..aw {
            let x = a.x1 + col as i32;
            let y = a.y1 + row as i32;
            // LVGL packs I1 MSB-first (bit 7 = leftmost pixel).
            let mut white = (*rowp.add(col >> 3) >> (7 - (col & 7))) & 1 != 0;
            // Composite the static logo overlay on top of the LVGL content.
            if x >= LOGO_X && x < LOGO_X + logo::LOGO_W && y >= LOGO_Y && y < LOGO_Y + logo::LOGO_H
            {
                let lx = (x - LOGO_X) as usize;
                let ly = (y - LOGO_Y) as usize;
                let stride = (logo::LOGO_W as usize) / 8;
                let fg = (logo::LOGO[ly * stride + (lx >> 3)] >> (7 - (lx & 7))) & 1 != 0;
                white = !fg; // logo foreground -> black
            }
            set_pixel(x, y, white);
        }
    }

    if lv_display_flush_is_last(disp) && !EPD_PTR.is_null() {
        let epd = EPD_PTR as *mut Epd<'static>;
        let fb = core::slice::from_raw_parts(ptr::addr_of!(FB) as *const u8, FRAME_BYTES);
        if USE_FAST {
            // Slow, clean, flash-free multi-pass differential.
            (*epd).display_clean(fb, CLEAN_PASSES);
        } else {
            (*epd).display_full(fb); // full GC clean (one-time base; flashes)
        }
    }
    lv_display_flush_ready(disp);
}

/// Handles to the widgets whose values change over time.
pub struct Ui {
    stats: *mut lv_obj_t,       // Cnt / FPM, under the logo
    ip: *mut lv_obj_t,          // IP address, bottom-right
    checks: [*mut lv_obj_t; 6], // one checkbox per button
    arc: *mut lv_obj_t,
    val: *mut lv_obj_t, // gauge value in the arc's center
    bar: *mut lv_obj_t, // progress bar, full width along the bottom
}

unsafe fn set_label(obj: *mut lv_obj_t, s: &str) {
    if let Ok(c) = std::ffi::CString::new(s) {
        lv_label_set_text(obj, c.as_ptr()); // copies the string internally
    }
}

impl Ui {
    /// Web counter + refresh rate (per minute), stacked under the logo.
    pub fn set_stats(&self, counter: u32, fpm: usize) {
        unsafe { set_label(self.stats, &format!("Cnt: {counter}\nFPM: {fpm}")) }
    }
    /// IP address text (bottom-right).
    pub fn set_ip(&self, ip: &str) {
        unsafe { set_label(self.ip, ip) }
    }
    /// Check/uncheck the checkbox for button `idx` (0..6).
    pub fn set_button(&self, idx: usize, pressed: bool) {
        if idx >= self.checks.len() {
            return;
        }
        unsafe {
            if pressed {
                lv_obj_add_state(self.checks[idx], lv_state_t_LV_STATE_CHECKED);
            } else {
                lv_obj_remove_state(self.checks[idx], lv_state_t_LV_STATE_CHECKED);
            }
        }
    }
    /// Gauge value, 0..100 — updates the arc and the number in its center.
    pub fn set_gauge(&self, v: i32) {
        unsafe {
            lv_arc_set_value(self.arc, v);
            set_label(self.val, &format!("{v}"));
        }
    }
    /// Progress-bar value, 0..100.
    pub fn set_bar(&self, v: i32) {
        unsafe { lv_bar_set_value(self.bar, v, false) }
    }
}

/// Choose the waveform for subsequent panel pushes: fast DU vs. full GC.
pub fn set_fast(fast: bool) {
    unsafe { USE_FAST = fast }
}

/// Advance LVGL's tick and run its handler (may trigger a flush/refresh).
pub fn tick_and_handle(elapsed_ms: u32) {
    unsafe {
        lv_tick_inc(elapsed_ms);
        lv_timer_handler();
    }
}

/// Register the I1 monochrome display (and store the Epd pointer for the flush
/// callback). Split from [`build`] so the panel's `finish_init()` can run on
/// another core while [`build`] constructs the widgets. `epd` must outlive all
/// LVGL calls (it lives in `main` for the program's lifetime).
///
/// # Safety
/// Call exactly once, after `lv_init()`, before [`build`].
pub unsafe fn register(epd: *mut Epd) {
    EPD_PTR = epd as *mut c_void;

    let disp = lv_display_create(W, H);
    lv_display_set_color_format(disp, lv_color_format_t_LV_COLOR_FORMAT_I1);
    lv_display_set_flush_cb(disp, Some(flush_cb));
    lv_display_set_buffers(
        disp,
        ptr::addr_of_mut!(LV_BUF).cast::<c_void>(),
        ptr::null_mut(),
        LV_BUF_SIZE as u32,
        lv_display_render_mode_t_LV_DISPLAY_RENDER_MODE_PARTIAL,
    );

    // Monochrome theme: styles every widget in plain black/white with no state
    // transitions — correct for a 1-bit panel (the default color theme's fades
    // and thresholded colors render poorly here). dark_bg=false => light
    // background, dark content.
    let theme = lv_theme_mono_init(disp, false, ptr::addr_of!(lv_font_montserrat_14));
    lv_display_set_theme(disp, theme);
}

/// Build the widgets. Call once after [`register`]. Touches only LVGL (no panel
/// I/O), so it can run concurrently with the panel's `finish_init()`.
///
/// # Safety
/// Call exactly once, after [`register`], on the thread that runs the LVGL loop.
pub unsafe fn build() -> Ui {

    build_ui()
}

unsafe fn build_ui() -> Ui {
    // Landscape 250 x 128, split vertically: the bottom is the progress bar, the
    // top is the "main view". The main view is split into three columns:
    //   - left sidebar : LVGL logo (composited) + Cnt + FPM, stacked
    //   - middle       : one checkbox per on-board button (checked while held)
    //   - right        : the value gauge
    // The IP address sits centered between the main view and the progress bar.
    let scr = lv_screen_active();
    let bar_h = 10;
    let bar_y = H - bar_h - 2; // 116: progress bar along the very bottom
    let mid_x = LOGO_X + logo::LOGO_W + 8; // 76: middle column (checkboxes)

    // --- Gauge (arc), right column ---
    let gauge = 88; // +6px now that the top margin is gone (122px visible)
    let gauge_x = W - gauge - 2;
    let gauge_y = 2;
    let arc = lv_arc_create(scr);
    lv_obj_set_size(arc, gauge, gauge);
    // Strip the mono theme's box border/background/focus outline from the arc
    // widget so only the arc ring itself shows (no rectangle around it).
    lv_obj_set_style_border_width(arc, 0, lv_part_t_LV_PART_MAIN);
    lv_obj_set_style_bg_opa(arc, 0, lv_part_t_LV_PART_MAIN);
    lv_obj_set_style_outline_width(arc, 0, lv_part_t_LV_PART_MAIN);
    // Inactive track (MAIN, clockwise from the indicator) half the width of the
    // active indicator (counter-clockwise to the value).
    lv_obj_set_style_arc_width(arc, 4, lv_part_t_LV_PART_MAIN);
    lv_obj_set_style_arc_width(arc, 8, lv_part_t_LV_PART_INDICATOR);
    lv_obj_set_style_arc_color(arc, lv_color_black(), lv_part_t_LV_PART_INDICATOR);
    lv_arc_set_range(arc, 0, 100);
    lv_arc_set_bg_angles(arc, 135, 45);
    lv_arc_set_value(arc, 0);
    lv_obj_align(arc, lv_align_t_LV_ALIGN_TOP_LEFT, gauge_x, gauge_y);

    // Value number in the center of the arc.
    let val = lv_label_create(arc);
    lv_obj_set_style_text_font(val, ptr::addr_of!(lv_font_montserrat_28), 0);
    lv_label_set_text(val, b"0\0".as_ptr() as *const core::ffi::c_char);
    lv_obj_align(val, lv_align_t_LV_ALIGN_CENTER, 0, 0);

    // --- Sidebar: Cnt / FPM, under the logo ---
    let stats = lv_label_create(scr);
    lv_obj_set_style_text_font(stats, ptr::addr_of!(lv_font_montserrat_14), 0);
    lv_label_set_text(stats, b"Cnt: 0\nFPM: 0\0".as_ptr() as *const core::ffi::c_char);
    lv_obj_align(stats, lv_align_t_LV_ALIGN_TOP_LEFT, LOGO_X, LOGO_Y + logo::LOGO_H + 2);

    // --- Middle column: compact button checkboxes ---
    // Six rows: 12px font, zero vertical padding, tight box-to-text gap, no
    // widget border/outline (only the indicator box shows), 15px pitch (> the
    // row height so they don't overlap) from a 2px top margin. Checked state
    // shows a checkmark glyph (the mono theme only inverts the fill otherwise).
    let ind_checked = lv_part_t_LV_PART_INDICATOR | lv_state_t_LV_STATE_CHECKED;
    let mut checks = [core::ptr::null_mut(); 6];
    for (i, label) in BTN_LABELS.iter().enumerate() {
        let cb = lv_checkbox_create(scr);
        lv_obj_set_style_text_font(cb, ptr::addr_of!(lv_font_montserrat_14), 0);
        lv_obj_set_style_pad_top(cb, 0, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_pad_bottom(cb, 0, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_pad_column(cb, 3, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_border_width(cb, 0, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_outline_width(cb, 0, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_bg_opa(cb, 0, lv_part_t_LV_PART_MAIN);
        // Shrink the indicator: the mono theme's `card` adds 4px pad all round
        // (making the natural row ~23px and the box non-square); zero all four
        // and set an explicit 11x11 box.
        lv_obj_set_style_pad_top(cb, 0, lv_part_t_LV_PART_INDICATOR);
        lv_obj_set_style_pad_bottom(cb, 0, lv_part_t_LV_PART_INDICATOR);
        lv_obj_set_style_pad_left(cb, 0, lv_part_t_LV_PART_INDICATOR);
        lv_obj_set_style_pad_right(cb, 0, lv_part_t_LV_PART_INDICATOR);
        lv_obj_set_style_width(cb, 13, lv_part_t_LV_PART_INDICATOR);
        lv_obj_set_style_height(cb, 13, lv_part_t_LV_PART_INDICATOR);
        // Checkmark glyph on the checked (inverted/black) indicator.
        lv_obj_set_style_bg_image_src(cb, LV_SYMBOL_OK.as_ptr() as *const c_void, ind_checked);
        if let Ok(c) = std::ffi::CString::new(*label) {
            lv_checkbox_set_text(cb, c.as_ptr());
        }
        // Force a compact fixed height so 6 rows fit; pitch must exceed it.
        lv_obj_set_height(cb, 17);
        lv_obj_align(cb, lv_align_t_LV_ALIGN_TOP_LEFT, mid_x, (i as i32) * 18);
        checks[i] = cb;
    }

    // --- IP address, under the gauge (right column), above the progress bar ---
    // Auto-sized label so it hugs the text; aligned to the gauge's right edge.
    let ip = lv_label_create(scr);
    lv_obj_set_style_text_font(ip, ptr::addr_of!(lv_font_montserrat_14), 0);
    lv_label_set_text(ip, b"connecting...\0".as_ptr() as *const core::ffi::c_char);
    lv_obj_align(ip, lv_align_t_LV_ALIGN_BOTTOM_RIGHT, -2, -(bar_h + 4));

    // --- Progress bar, full width along the bottom ---
    // Explicit black-on-white styling: default theme colors thresholded to the
    // same mono value on I1, so the fill was invisible. White track + black
    // border, solid black indicator makes the fill level clearly visible.
    let bar = lv_bar_create(scr);
    lv_obj_set_size(bar, W - 8, bar_h);
    lv_obj_set_style_bg_color(bar, lv_color_white(), lv_part_t_LV_PART_MAIN);
    lv_obj_set_style_bg_opa(bar, 255, lv_part_t_LV_PART_MAIN);
    lv_obj_set_style_border_color(bar, lv_color_black(), lv_part_t_LV_PART_MAIN);
    lv_obj_set_style_border_width(bar, 1, lv_part_t_LV_PART_MAIN);
    lv_obj_set_style_radius(bar, 2, lv_part_t_LV_PART_MAIN);
    lv_obj_set_style_bg_color(bar, lv_color_black(), lv_part_t_LV_PART_INDICATOR);
    lv_obj_set_style_bg_opa(bar, 255, lv_part_t_LV_PART_INDICATOR);
    lv_obj_set_style_radius(bar, 2, lv_part_t_LV_PART_INDICATOR);
    lv_bar_set_range(bar, 0, 100);
    lv_bar_set_value(bar, 0, false);
    lv_obj_align(bar, lv_align_t_LV_ALIGN_TOP_LEFT, 4, bar_y);

    Ui {
        stats,
        ip,
        checks,
        arc,
        val,
        bar,
    }
}
