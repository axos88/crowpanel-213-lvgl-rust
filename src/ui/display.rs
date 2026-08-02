//! The bridge between LVGL and the panel: a native `LV_COLOR_FORMAT_I1` display
//! whose flush packs the rendered bits into the panel framebuffer and pushes the
//! frame to the [`Epd`](crate::epd::Epd).
//!
//! [`init`] registers the display, its full-screen buffer, the flush callback, and
//! the button indev (the theme is applied by the caller). [`flush_cb`] unpacks
//! each rendered area
//! into [`FB`] (LVGL packs I1 MSB-first, after an 8-byte palette) and, on the
//! frame's last flush, pushes `FB` to the panel — a fast DU differential or a full
//! GC clean per [`set_fast`]. `set_pixel` maps LVGL `(x, y)` straight to panel-RAM
//! `[line][bit]` with no axis flips (framebuffer polarity is bit 1 = white, which
//! the LUTs are tuned to match).

use super::Panel;
use super::indev;
use crate::config::{CLEAN_PASSES, EPD_H, EPD_STRIDE, PANEL_HEIGHT as H, PANEL_WIDTH as W};
use core::ffi::c_void;
use core::ptr;
use esp_idf_svc::sys::lvgl::{
    lv_area_t, lv_color_format_t_LV_COLOR_FORMAT_I1, lv_display_create, lv_display_flush_is_last,
    lv_display_flush_ready, lv_display_get_user_data,
    lv_display_render_mode_t_LV_DISPLAY_RENDER_MODE_PARTIAL, lv_display_set_buffers,
    lv_display_set_color_format, lv_display_set_flush_cb, lv_display_set_user_data, lv_display_t,
    lv_draw_buf_width_to_stride,
};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// LVGL render buffer: full-screen packed I1 + 8-byte palette + slack, so LVGL
/// renders the whole screen in a single flush.
const LV_BUF_SIZE: usize = (W as usize).div_ceil(8) * (H as usize) + 8 + 256;

/// 4-byte-aligned byte buffer. LVGL requires its draw buffer aligned to
/// `LV_DRAW_BUF_ALIGN` (4); a plain `[u8; N]` (align 1) can land on an unaligned
/// address depending on static layout, and LVGL then *asserts and spins forever*
/// in `lv_display_set_buffers`. This wrapper forces the alignment.
#[repr(align(4))]
struct Aligned<const N: usize>([u8; N]);

/// Packed 1-bpp panel framebuffer, in native panel-RAM order (`[line][byte]`),
/// pushed on the final flush of a frame (0x00 = all white; cleared bit = white
/// per the panel polarity). Flattens directly to the DMA byte order.
static mut FB: [[u8; EPD_STRIDE]; EPD_H] = [[0x00; EPD_STRIDE]; EPD_H];
static mut LV_BUF: Aligned<LV_BUF_SIZE> = Aligned([0; LV_BUF_SIZE]);

/// Whether the next panel push uses the fast (DU) waveform vs. a full GC clean.
/// Set by [`set_fast`] (render thread), read by [`flush_cb`].
static USE_FAST: AtomicBool = AtomicBool::new(false);

/// Panel pushes since the render loop last drained it: incremented by [`flush_cb`],
/// drained by [`take_refreshes`]. A count (not a flag) so two frames pushed before
/// the loop looks are both tallied, not collapsed into one.
static REFRESHES: AtomicU8 = AtomicU8::new(0);

/// Choose the waveform for subsequent panel pushes: fast DU vs. full GC.
pub fn set_fast(fast: bool) {
    USE_FAST.store(fast, Ordering::Relaxed);
}

/// Number of panel refreshes since the last call (resets the counter).
pub fn take_refreshes() -> u8 {
    REFRESHES.swap(0, Ordering::Relaxed)
}

/// Register the I1 monochrome display, wire the flush callback, and create the
/// button indev. Returns the display handle so the caller can apply the theme.
/// Stashes `epd` in the display's user data for the flush; it must outlive all LVGL
/// calls.
///
/// # Safety
/// Call exactly once, after `lv_init()`, before building the widgets.
pub unsafe fn init(epd: *mut Panel) -> *mut lv_display_t {
    unsafe {
        let disp = lv_display_create(W, H);
        lv_display_set_user_data(disp, epd as *mut c_void);
        lv_display_set_color_format(disp, lv_color_format_t_LV_COLOR_FORMAT_I1);
        lv_display_set_flush_cb(disp, Some(flush_cb));
        lv_display_set_buffers(
            disp,
            ptr::addr_of_mut!(LV_BUF).cast::<c_void>(),
            ptr::null_mut(),
            LV_BUF_SIZE as u32,
            lv_display_render_mode_t_LV_DISPLAY_RENDER_MODE_PARTIAL,
        );

        // Button indev for the on-board buttons (drives the checkboxes via clicks).
        indev::create(disp);
        disp
    }
}

/// Set one packed pixel in FB from an LVGL `(x, y)`, transposing to panel RAM:
/// LVGL x selects the panel line, LVGL y the byte/bit within it (no axis flips).
/// Framebuffer polarity is bit 1 = white (LUTs tuned to match).
#[inline]
fn set_pixel(x: i32, y: i32, lvgl_white: bool) {
    if !(0..W).contains(&x) || !(0..H).contains(&y) {
        return;
    }
    let line = x as usize; // panel RAM line
    let bit = y as usize; // bit within the line
    let mask = 0x80u8 >> (bit & 7);
    unsafe {
        if lvgl_white {
            FB[line][bit >> 3] |= mask;
        } else {
            FB[line][bit >> 3] &= !mask;
        }
    }
}

/// LVGL I1 flush: unpack the rendered area into FB, and on the last flush of the
/// frame push the whole FB to the panel.
unsafe extern "C" fn flush_cb(disp: *mut lv_display_t, area: *const lv_area_t, px_map: *mut u8) {
    unsafe {
        let a = &*area;
        let aw = (a.x2 - a.x1 + 1) as usize;
        // I1: skip the 8-byte palette; LVGL packs rows MSB-first. Use LVGL's own
        // stride (a wrong stride shifts each row and leaves diagonal artifacts).
        let src_stride =
            lv_draw_buf_width_to_stride(aw as u32, lv_color_format_t_LV_COLOR_FORMAT_I1) as usize;
        let data = px_map.add(8);
        for row in 0..=(a.y2 - a.y1) as usize {
            let rowp = data.add(row * src_stride);
            for col in 0..aw {
                let x = a.x1 + col as i32;
                let y = a.y1 + row as i32;
                let white = (*rowp.add(col >> 3) >> (7 - (col & 7))) & 1 != 0;
                set_pixel(x, y, white);
            }
        }

        if lv_display_flush_is_last(disp) {
            let epd = lv_display_get_user_data(disp) as *mut Panel;
            let fb = &*ptr::addr_of!(FB); // &[[u8; EPD_STRIDE]; EPD_H]
            if USE_FAST.load(Ordering::Relaxed) {
                (*epd).display_clean(fb, CLEAN_PASSES); // flash-free differential (2 passes)
            } else {
                (*epd).display_full(fb); // full GC clean (one-time baseline; flashes)
            }
            REFRESHES.fetch_add(1, Ordering::Relaxed); // tally the refresh
        }
        lv_display_flush_ready(disp);
    }
}
