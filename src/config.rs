//! Compile-time configuration — every tunable the firmware exposes, in one
//! place. Wi-Fi credentials live separately in the gitignored `secrets` module.

use std::time::Duration;

/// Producer-loop interval: how often the app sweeps the gauge into the model.
pub const POLL_MS: u32 = 20;
/// Trailing window the refresh-rate meter averages over.
pub const RATE_WINDOW: Duration = Duration::from_secs(60);
/// Power-LED blink half-period.
pub const LED_BLINK_MS: u128 = 250;
/// Back-to-back DU passes per differential update. One pass can't complete a
/// black<->white transition on this panel; two clears ghosting cleanly.
pub const CLEAN_PASSES: u8 = 2;

/// Panel geometry, landscape (as LVGL sees it). The controller RAM is
/// [`PANEL_RAM_HEIGHT`] lines tall, but only [`PANEL_HEIGHT`] are wired to visible
/// pixels — drawing as if the full RAM height were visible pushes rows off-screen.
pub const PANEL_WIDTH: i32 = 250;
pub const PANEL_HEIGHT: i32 = 122;
pub const PANEL_RAM_HEIGHT: i32 = 128;

/// EPD framebuffer geometry in the panel's *native* (portrait) axes — the
/// transpose of the landscape width/height above. `EPD_W` is the short, packed
/// axis (padded to a multiple of 8), `EPD_H` the long axis (number of RAM lines),
/// and `EPD_STRIDE` the bytes per line. The driver is generic over these three.
pub const EPD_W: usize = PANEL_HEIGHT as usize; // 122 (padded to EPD_STRIDE*8 = 128)
pub const EPD_H: usize = PANEL_WIDTH as usize; // 250 lines
pub const EPD_STRIDE: usize = PANEL_RAM_HEIGHT as usize / 8; // 16 bytes/line

/// Panel SPI clock (hardware SPI2 + DMA; well within controller tolerance).
pub const SPI_HZ: u32 = 10_000_000;
/// Minimum panel-off discharge to reliably clear a stuck controller on reset.
pub const DISCHARGE_MS: u128 = 300;
/// How long to wait for the panel's BUSY line before giving up on a refresh.
pub const BUSY_TIMEOUT_MS: u32 = 5000;
