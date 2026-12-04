//! HLC-shaped timestamps.
//!
//! A [`Timestamp`] is `physical_ms << 16 | logical`. On a single node it is
//! issued by the commit sequencer. The same layout becomes a real hybrid
//! logical clock once the cluster arrives (ADR 0010), so the on-disk key
//! encoding never changes.

use std::fmt;

const LOGICAL_BITS: u32 = 16;
const LOGICAL_MASK: u64 = (1 << LOGICAL_BITS) - 1;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Timestamp(u64);

impl Timestamp {
    pub const ZERO: Timestamp = Timestamp(0);
    pub const MAX: Timestamp = Timestamp(u64::MAX);

    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn new(physical_ms: u64, logical: u16) -> Self {
        Self((physical_ms << LOGICAL_BITS) | logical as u64)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }

    pub const fn physical_ms(self) -> u64 {
        self.0 >> LOGICAL_BITS
    }

    pub const fn logical(self) -> u16 {
        (self.0 & LOGICAL_MASK) as u16
    }
}

impl fmt::Debug for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ts({}.{})", self.physical_ms(), self.logical())
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// Issues strictly increasing timestamps, even if the wall clock stalls or
/// goes backwards.
#[derive(Debug, Default)]
pub struct HlcClock {
    last: Timestamp,
}

impl HlcClock {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resume after recovery: every future timestamp is `> last`.
    pub fn resume_after(last: Timestamp) -> Self {
        Self { last }
    }

    pub fn last(&self) -> Timestamp {
        self.last
    }

    /// Next timestamp for wall time `now_ms`.
    pub fn next(&mut self, now_ms: u64) -> Timestamp {
        let next = if now_ms > self.last.physical_ms() {
            Timestamp::new(now_ms, 0)
        } else if self.last.logical() < u16::MAX {
            Timestamp::from_raw(self.last.raw() + 1)
        } else {
            // Logical counter exhausted: borrow the next millisecond.
            Timestamp::new(self.last.physical_ms() + 1, 0)
        };
        self.last = next;
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn layout_roundtrip() {
        let ts = Timestamp::new(1_733_300_000_000, 7);
        assert_eq!(ts.physical_ms(), 1_733_300_000_000);
        assert_eq!(ts.logical(), 7);
    }

    #[test]
    fn logical_overflow_borrows_next_ms() {
        let mut hlc = HlcClock::resume_after(Timestamp::new(10, u16::MAX));
        assert_eq!(hlc.next(10), Timestamp::new(11, 0));
    }

    proptest! {
        /// Whatever the wall clock does (stall, jump, go backwards),
        /// issued timestamps are strictly increasing.
        #[test]
        fn strictly_monotonic(walls in proptest::collection::vec(0u64..1_000, 1..500)) {
            let mut hlc = HlcClock::new();
            let mut prev = Timestamp::ZERO;
            for w in walls {
                let ts = hlc.next(w);
                prop_assert!(ts > prev);
                prev = ts;
            }
        }
    }
}
