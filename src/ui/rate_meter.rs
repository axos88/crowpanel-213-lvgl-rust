//! A trailing-window event-rate meter.
//!
//! Records event timestamps and reports the rate over a trailing `window`,
//! expressed per minute. Computed as a rate over the elapsed span (not a raw
//! count over the window) so it reads correctly from the second sample instead
//! of ramping up over the first window.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub struct RateMeter {
    /// Trailing window the rate is measured over.
    window: Duration,
    times: VecDeque<Instant>,
}

impl RateMeter {
    /// A meter that averages the event rate over the trailing `window`.
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            times: VecDeque::new(),
        }
    }

    /// Record one event at `now`.
    pub fn record(&mut self, now: Instant) {
        self.times.push_back(now);
    }

    /// Events per minute over the trailing `window`, as of `now`.
    pub fn per_minute(&mut self, now: Instant) -> usize {
        while self
            .times
            .front()
            .is_some_and(|t| now.duration_since(*t) >= self.window)
        {
            self.times.pop_front();
        }
        match self.times.front() {
            Some(&first) if self.times.len() >= 2 => {
                let span = now.duration_since(first).as_secs_f64();
                if span > 0.0 {
                    (((self.times.len() - 1) as f64 / span) * 60.0).round() as usize
                } else {
                    0
                }
            }
            _ => 0,
        }
    }
}
