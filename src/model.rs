//! The application's shared data model — the single piece of state the tasks
//! communicate through. Each producer owns one field (the HTTP task the counter,
//! the Wi-Fi supervisor the status, the app loop the gauge); the view reads them
//! to draw the UI, converting each to its on-screen form.

use crate::wifi::status::Status;
use std::sync::atomic::{AtomicI32, AtomicU32};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct Model {
    /// Incremented on every `GET /counter` hit (owned by the HTTP task).
    pub counter: AtomicU32,
    /// Current Wi-Fi status: written by the Wi-Fi supervisor, visualized by the
    /// view (which turns it into the IP/status line).
    pub wifi: Arc<Mutex<Status>>,
    /// Gauge/bar value (0..100): swept by the app loop, drawn by the render thread.
    pub gauge: AtomicI32,
}
