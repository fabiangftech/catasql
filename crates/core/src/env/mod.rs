//! The injectable environment.
//!
//! Every source of non-determinism is reached through [`Env`]:
//!
//! - **Wall-clock time**, via [`Clock`]. Direct calls to `Instant::now`,
//!   `SystemTime::now` and `thread::sleep` are denied by `clippy.toml`
//!   outside [`real`].
//! - **Randomness**, via [`SeededRng`].
//!
//! Disk and network abstractions join `Env` when the storage backend (v0.1
//! step 2) and the wire protocol (step 4) land.

mod real;
mod sim;

use std::fmt;
use std::sync::{Arc, Mutex};

pub use real::SystemClock;
pub use sim::SimClock;

/// Source of wall-clock time, in microseconds since the Unix epoch.
pub trait Clock: Send + Sync + fmt::Debug {
    fn now_micros(&self) -> u64;

    fn now_millis(&self) -> u64 {
        self.now_micros() / 1_000
    }
}

/// Small, fast, deterministic PRNG (SplitMix64).
///
/// **Not** cryptographically secure. Secrets (SCRAM salts, nonces, keys) must
/// come from a CSPRNG in `catasql-security`, never from here.
#[derive(Debug, Clone)]
pub struct SeededRng {
    state: u64,
}

impl SeededRng {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform value in `0..bound`. `bound` must be non-zero.
    pub fn below(&mut self, bound: u64) -> u64 {
        assert!(bound > 0, "bound must be non-zero");
        // Lemire's multiply-shift reduction; the bias is negligible for tests.
        ((u128::from(self.next_u64()) * u128::from(bound)) >> 64) as u64
    }
}

/// The environment handed to every component.
#[derive(Debug, Clone)]
pub struct Env {
    pub clock: Arc<dyn Clock>,
    rng: Arc<Mutex<SeededRng>>,
    seed: u64,
}

impl Env {
    /// Production environment: system clock, RNG seeded from the clock.
    pub fn real() -> Self {
        let clock = Arc::new(SystemClock);
        let seed = clock.now_micros();
        Self::with_parts(clock, seed)
    }

    /// Simulation environment: manual clock starting at `start_micros`, fixed seed.
    pub fn sim(seed: u64, start_micros: u64) -> (Self, Arc<SimClock>) {
        let clock = Arc::new(SimClock::new(start_micros));
        (Self::with_parts(clock.clone(), seed), clock)
    }

    fn with_parts(clock: Arc<dyn Clock>, seed: u64) -> Self {
        Self {
            clock,
            rng: Arc::new(Mutex::new(SeededRng::new(seed))),
            seed,
        }
    }

    /// The seed this environment was created with (print it on test failure).
    pub fn seed(&self) -> u64 {
        self.seed
    }

    pub fn random_u64(&self) -> u64 {
        self.rng.lock().expect("rng mutex poisoned").next_u64()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_sequence() {
        let (a, _) = Env::sim(42, 0);
        let (b, _) = Env::sim(42, 0);
        let xs: Vec<u64> = (0..8).map(|_| a.random_u64()).collect();
        let ys: Vec<u64> = (0..8).map(|_| b.random_u64()).collect();
        assert_eq!(xs, ys);
    }

    #[test]
    fn below_stays_in_range() {
        let mut rng = SeededRng::new(7);
        assert!((0..10_000).all(|_| rng.below(10) < 10));
    }
}
