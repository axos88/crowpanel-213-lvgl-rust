//! Builds the LVGL widget tree and returns the [`View`] handles for the values that
//! change at runtime.
//!
//! Layout (landscape, split vertically): the bottom is a progress bar; the top
//! "main view" has three columns — a left sidebar (logo + Cnt/FPM), a middle
//! column of one checkbox per on-board button, and a value gauge on the right.
//! The IP address sits under the gauge, above the bar.

use super::input::ButtonId;
use super::view::View;
use super::{LOGO_X, LOGO_Y};
use crate::config::{PANEL_HEIGHT as H, PANEL_WIDTH as W};
use crate::logo;
use core::ffi::c_void;
use core::ptr;
use esp_idf_svc::sys::lvgl::{
    LV_IMAGE_HEADER_MAGIC, LV_SYMBOL_OK, lv_align_t_LV_ALIGN_BOTTOM_RIGHT,
    lv_align_t_LV_ALIGN_CENTER, lv_align_t_LV_ALIGN_TOP_LEFT, lv_arc_create, lv_arc_set_bg_angles,
    lv_arc_set_range, lv_arc_set_value, lv_area_t, lv_bar_create, lv_bar_set_range,
    lv_bar_set_value, lv_checkbox_create, lv_checkbox_set_text, lv_color_black,
    lv_color_format_t_LV_COLOR_FORMAT_A1, lv_color_white, lv_font_montserrat_14,
    lv_font_montserrat_28, lv_image_create, lv_image_dsc_t, lv_image_header_t, lv_image_set_src,
    lv_label_create, lv_label_set_text, lv_obj_align, lv_obj_get_coords, lv_obj_set_height,
    lv_obj_set_size, lv_obj_set_style_arc_color, lv_obj_set_style_arc_width,
    lv_obj_set_style_bg_color, lv_obj_set_style_bg_image_src, lv_obj_set_style_bg_opa,
    lv_obj_set_style_border_color, lv_obj_set_style_border_width, lv_obj_set_style_height,
    lv_obj_set_style_image_recolor, lv_obj_set_style_image_recolor_opa,
    lv_obj_set_style_outline_width, lv_obj_set_style_pad_bottom, lv_obj_set_style_pad_column,
    lv_obj_set_style_pad_left, lv_obj_set_style_pad_right, lv_obj_set_style_pad_top,
    lv_obj_set_style_radius, lv_obj_set_style_text_font, lv_obj_set_style_width, lv_obj_t,
    lv_obj_update_layout, lv_part_t_LV_PART_INDICATOR, lv_part_t_LV_PART_MAIN, lv_point_t,
    lv_screen_active, lv_state_t_LV_STATE_CHECKED,
};

/// Set a C-string literal (must be NUL-terminated) as an object's text.
unsafe fn set_text_lit(obj: *mut lv_obj_t, lit: &[u8]) {
    unsafe {
        lv_label_set_text(obj, lit.as_ptr() as *const core::ffi::c_char);
    }
}

/// Build the widget tree. Touches only LVGL (no panel I/O), so it can run
/// concurrently with the panel's `finish_init()`.
///
/// # Safety
/// Call exactly once, after [`display::init`](super::display::init), on the LVGL
/// thread.
pub unsafe fn build() -> View {
    unsafe {
        let scr = lv_screen_active();
        let bar_h = 10;
        let bar_y = H - bar_h - 2;
        let mid_x = LOGO_X + logo::LOGO_W + 8; // middle column (checkboxes)

        let (logo_img, logo_dsc) = build_logo(scr);
        let gauge_arc = build_gauge(scr);
        let gauge_lbl = build_gauge_value(gauge_arc);
        let stats_lbl = build_stats(scr);
        // One checkbox per button, in button-scan order (the row = the button id).
        let menu_btn = build_checkbox(scr, mid_x, 0, "MENU");
        let exit_btn = build_checkbox(scr, mid_x, 1, "EXIT");
        let up_btn = build_checkbox(scr, mid_x, 2, "UP");
        let down_btn = build_checkbox(scr, mid_x, 3, "DOWN");
        let ok_btn = build_checkbox(scr, mid_x, 4, "OK");
        let boot_btn = build_checkbox(scr, mid_x, 5, "BOOT");
        let ip_lbl = build_ip(scr, bar_h);
        let progress_bar = build_bar(scr, bar_h, bar_y);

        let view = View {
            _logo_img: logo_img,
            stats_lbl,
            ip_lbl,
            menu_btn,
            exit_btn,
            up_btn,
            down_btn,
            ok_btn,
            boot_btn,
            gauge_arc,
            gauge_lbl,
            progress_bar,
            _logo_dsc: logo_dsc,
        };
        // Finalize layout so the coordinates are real, then point each button's indev
        // at the center of its checkbox — paired explicitly by `ButtonId`, so nothing
        // depends on a shared order.
        lv_obj_update_layout(scr);
        super::indev::set_point(ButtonId::Menu, center_of(view.menu_btn));
        super::indev::set_point(ButtonId::Exit, center_of(view.exit_btn));
        super::indev::set_point(ButtonId::Up, center_of(view.up_btn));
        super::indev::set_point(ButtonId::Down, center_of(view.down_btn));
        super::indev::set_point(ButtonId::Ok, center_of(view.ok_btn));
        super::indev::set_point(ButtonId::Boot, center_of(view.boot_btn));
        super::indev::commit();
        view
    }
}

/// The center point of a widget, in screen coordinates (valid after layout).
unsafe fn center_of(obj: *mut lv_obj_t) -> lv_point_t {
    unsafe {
        let mut area = lv_area_t {
            x1: 0,
            y1: 0,
            x2: 0,
            y2: 0,
        };
        lv_obj_get_coords(obj, &mut area);
        lv_point_t {
            x: (area.x1 + area.x2) / 2,
            y: (area.y1 + area.y2) / 2,
        }
    }
}

/// LVGL-logo image in the top-left sidebar. The 1-bpp bitmap is wrapped as an
/// `A1` (alpha-mask) image recolored black, so LVGL draws it as a normal widget.
/// Returns the image widget and its descriptor: LVGL stores the descriptor
/// pointer (it doesn't copy), so it must outlive the image. The `Box` has a stable
/// heap address, so moving it into [`View`] keeps the pointer valid, and both are
/// freed when the `View` is dropped.
unsafe fn build_logo(scr: *mut lv_obj_t) -> (*mut lv_obj_t, Box<lv_image_dsc_t>) {
    unsafe {
        let mut header: lv_image_header_t = core::mem::zeroed();
        header.set_magic(LV_IMAGE_HEADER_MAGIC);
        header.set_cf(lv_color_format_t_LV_COLOR_FORMAT_A1);
        header.set_w(logo::LOGO_W as u32);
        header.set_h(logo::LOGO_H as u32);
        header.set_stride(logo::LOGO_W as u32 / 8);
        let dsc = Box::new(lv_image_dsc_t {
            header,
            data_size: logo::LOGO.len() as u32,
            data: logo::LOGO.as_ptr(),
            reserved: ptr::null(),
            reserved_2: ptr::null(),
        });

        let img = lv_image_create(scr);
        lv_image_set_src(img, (&*dsc as *const lv_image_dsc_t).cast());
        lv_obj_set_style_image_recolor(img, lv_color_black(), 0);
        lv_obj_set_style_image_recolor_opa(img, 255, 0);
        lv_obj_align(img, lv_align_t_LV_ALIGN_TOP_LEFT, LOGO_X, LOGO_Y);
        (img, dsc)
    }
}

/// Right-column arc gauge. The inactive track (MAIN) is half the width of the
/// active indicator, and the mono theme's box border/background is stripped so
/// only the ring shows.
unsafe fn build_gauge(scr: *mut lv_obj_t) -> *mut lv_obj_t {
    unsafe {
        let size = 88;
        let arc = lv_arc_create(scr);
        lv_obj_set_size(arc, size, size);
        lv_obj_set_style_border_width(arc, 0, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_bg_opa(arc, 0, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_outline_width(arc, 0, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_arc_width(arc, 4, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_arc_width(arc, 8, lv_part_t_LV_PART_INDICATOR);
        lv_obj_set_style_arc_color(arc, lv_color_black(), lv_part_t_LV_PART_INDICATOR);
        lv_arc_set_range(arc, 0, 100);
        lv_arc_set_bg_angles(arc, 135, 45);
        lv_arc_set_value(arc, 0);
        lv_obj_align(arc, lv_align_t_LV_ALIGN_TOP_LEFT, W - size - 2, 2);
        arc
    }
}

/// Big value number centered inside the arc.
unsafe fn build_gauge_value(arc: *mut lv_obj_t) -> *mut lv_obj_t {
    unsafe {
        let val = lv_label_create(arc);
        lv_obj_set_style_text_font(val, ptr::addr_of!(lv_font_montserrat_28), 0);
        set_text_lit(val, b"0\0");
        lv_obj_align(val, lv_align_t_LV_ALIGN_CENTER, 0, 0);
        val
    }
}

/// Cnt / FPM lines, in the sidebar under the logo.
unsafe fn build_stats(scr: *mut lv_obj_t) -> *mut lv_obj_t {
    unsafe {
        let stats = lv_label_create(scr);
        lv_obj_set_style_text_font(stats, ptr::addr_of!(lv_font_montserrat_14), 0);
        set_text_lit(stats, b"Cnt: 0\nFPM: 0\0");
        lv_obj_align(
            stats,
            lv_align_t_LV_ALIGN_TOP_LEFT,
            LOGO_X,
            LOGO_Y + logo::LOGO_H + 2,
        );
        stats
    }
}

/// One compact checkbox in the middle column, `label` shown to its right, at
/// `row` (0-based, 18px pitch). The mono theme's `card` padding is zeroed to get a
/// square 13px box; a fixed 17px height keeps the six rows from overlapping.
/// Checked shows a checkmark glyph (the theme otherwise only inverts the fill).
unsafe fn build_checkbox(scr: *mut lv_obj_t, mid_x: i32, row: i32, label: &str) -> *mut lv_obj_t {
    unsafe {
        let ind_checked = lv_part_t_LV_PART_INDICATOR | lv_state_t_LV_STATE_CHECKED;
        let cb = lv_checkbox_create(scr);
        lv_obj_set_style_text_font(cb, ptr::addr_of!(lv_font_montserrat_14), 0);
        lv_obj_set_style_pad_top(cb, 0, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_pad_bottom(cb, 0, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_pad_column(cb, 3, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_border_width(cb, 0, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_outline_width(cb, 0, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_bg_opa(cb, 0, lv_part_t_LV_PART_MAIN);
        lv_obj_set_style_pad_top(cb, 0, lv_part_t_LV_PART_INDICATOR);
        lv_obj_set_style_pad_bottom(cb, 0, lv_part_t_LV_PART_INDICATOR);
        lv_obj_set_style_pad_left(cb, 0, lv_part_t_LV_PART_INDICATOR);
        lv_obj_set_style_pad_right(cb, 0, lv_part_t_LV_PART_INDICATOR);
        lv_obj_set_style_width(cb, 13, lv_part_t_LV_PART_INDICATOR);
        lv_obj_set_style_height(cb, 13, lv_part_t_LV_PART_INDICATOR);
        lv_obj_set_style_bg_image_src(cb, LV_SYMBOL_OK.as_ptr() as *const c_void, ind_checked);
        if let Ok(c) = std::ffi::CString::new(label) {
            lv_checkbox_set_text(cb, c.as_ptr());
        }
        lv_obj_set_height(cb, 17);
        lv_obj_align(cb, lv_align_t_LV_ALIGN_TOP_LEFT, mid_x, row * 18);
        cb
    }
}

/// IP address, auto-sized, under the gauge and above the bar (bottom-right).
unsafe fn build_ip(scr: *mut lv_obj_t, bar_h: i32) -> *mut lv_obj_t {
    unsafe {
        let ip = lv_label_create(scr);
        lv_obj_set_style_text_font(ip, ptr::addr_of!(lv_font_montserrat_14), 0);
        set_text_lit(ip, b"connecting...\0");
        lv_obj_align(ip, lv_align_t_LV_ALIGN_BOTTOM_RIGHT, -2, -(bar_h + 4));
        ip
    }
}

/// Full-width progress bar. Explicit white track + black border + black
/// indicator so the fill is visible on I1 (the theme colors thresholded flat).
unsafe fn build_bar(scr: *mut lv_obj_t, bar_h: i32, bar_y: i32) -> *mut lv_obj_t {
    unsafe {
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
        bar
    }
}
