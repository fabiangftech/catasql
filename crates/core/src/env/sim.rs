//! Simulation adapters: time only moves when the test says so.

use std::sync::atomic::{AtomicU64, Ordering};

use super::Clock;

#[derive(Debug)]
pub struct SimClock {
    micros: AtomicU64,
}

impl SimClock {
    pub fn new(start_micros: u64) -> Self {
        Self {
            micros: AtomicU64::new(start_micros),
        }
    }

    pub fn advance_micros(&self, delta: u64) {
        self.micros.fetch_add(delta, Ordering::SeqCst);
    }

    /// Moves time to an arbitrary value, including backwards (clock skew tests).
    pub fn set_micros(&self, value: u64) {
        self.micros.store(value, Ordering::SeqCst);
    }
}

impl Clock for SimClock {
    fn now_micros(&self) -> u64 {
        self.micros.load(Ordering::SeqCst)
    }
}
