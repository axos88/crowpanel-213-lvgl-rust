//! An atomically-stored FreeRTOS task handle — the "who to wake" cell the BUSY
//! interrupt reads. A `TaskHandle_t` is just a pointer, kept in an `AtomicUsize`
//! (0 == none) so the ISR can read and clear it lock-free.

use core::sync::atomic::{AtomicUsize, Ordering};
use esp_idf_svc::sys::TaskHandle_t;

/// An atomic `TaskHandle_t` cell; empty (`None`) is a null handle.
pub struct AtomicTaskHandle(AtomicUsize);

impl AtomicTaskHandle {
    /// An empty cell (no task).
    pub const fn none() -> Self {
        Self(AtomicUsize::new(0))
    }

    /// Publish `task` as the stored handle.
    pub fn store(&self, task: TaskHandle_t) {
        self.0.store(task as usize, Ordering::Relaxed);
    }

    /// Atomically take the stored handle, leaving the cell empty. `None` if unset.
    pub fn take(&self) -> Option<TaskHandle_t> {
        match self.0.swap(0, Ordering::Relaxed) {
            0 => None,
            handle => Some(handle as TaskHandle_t),
        }
    }
}
