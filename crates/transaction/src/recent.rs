//! In-memory index of recent commits, owned by the sequencer thread.
//!
//! Conflict checks ask "did anyone commit under this key (or prefix) after
//! `read_ts`?". Answering from storage means a seek per key and a full scan
//! per prefix, inside the single commit thread. This index keeps the newest
//! `commit_ts` of every key written after [`horizon`](RecentWrites::horizon),
//! so most checks are a map lookup or a short range walk.
//!
//! It is bounded: past `capacity` keys, the oldest commits are dropped and
//! the horizon moves forward. A transaction whose `read_ts` is below the
//! horizon is checked against storage instead (still correct, just slower).

use std::collections::{BTreeMap, VecDeque};

use catasql_core::Timestamp;
use catasql_storage::Keyspace;

type Key = (Keyspace, Vec<u8>);

#[derive(Debug)]
pub(crate) struct RecentWrites {
    /// Newest commit timestamp of every key written after `horizon`.
    latest: BTreeMap<Key, Timestamp>,
    /// Commits in timestamp order, to evict the oldest first.
    log: VecDeque<(Timestamp, Vec<Key>)>,
    /// Every commit with `ts > horizon` is in `latest`.
    horizon: Timestamp,
    capacity: usize,
    keys_in_log: usize,
}

impl RecentWrites {
    /// `horizon` is the last commit before this index started recording.
    pub(crate) fn new(horizon: Timestamp, capacity: usize) -> Self {
        Self {
            latest: BTreeMap::new(),
            log: VecDeque::new(),
            horizon,
            capacity: capacity.max(1),
            keys_in_log: 0,
        }
    }

    /// Whether checks for a snapshot at `read_ts` can be answered here alone.
    pub(crate) fn covers(&self, read_ts: Timestamp) -> bool {
        read_ts >= self.horizon
    }

    pub(crate) fn record(&mut self, ts: Timestamp, keys: Vec<Key>) {
        for key in &keys {
            self.latest.insert(key.clone(), ts);
        }
        self.keys_in_log += keys.len();
        self.log.push_back((ts, keys));
        while self.keys_in_log > self.capacity && self.log.len() > 1 {
            let (old_ts, old_keys) = self.log.pop_front().expect("log is not empty");
            self.keys_in_log -= old_keys.len();
            for key in old_keys {
                // A newer commit of the same key keeps its entry.
                if self.latest.get(&key) == Some(&old_ts) {
                    self.latest.remove(&key);
                }
            }
            self.horizon = old_ts;
        }
    }

    /// `true` if `key` was committed after `ts` (and after the horizon).
    pub(crate) fn key_changed(&self, ks: Keyspace, key: &[u8], ts: Timestamp) -> bool {
        self.latest
            .get(&(ks, key.to_vec()))
            .is_some_and(|&last| last > ts)
    }

    /// `true` if any key under `prefix` was committed after `ts`.
    pub(crate) fn prefix_changed(&self, ks: Keyspace, prefix: &[u8], ts: Timestamp) -> bool {
        self.latest
            .range((ks, prefix.to_vec())..)
            .take_while(|((k, key), _)| *k == ks && key.starts_with(prefix))
            .any(|(_, &last)| last > ts)
    }

    #[cfg(test)]
    pub(crate) fn horizon(&self) -> Timestamp {
        self.horizon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(n: u64) -> Timestamp {
        Timestamp::from_raw(n)
    }

    #[test]
    fn answers_key_and_prefix_checks() {
        let mut r = RecentWrites::new(ts(10), 100);
        r.record(ts(11), vec![(Keyspace::Rows, b"a1".to_vec())]);
        r.record(ts(12), vec![(Keyspace::Rows, b"b1".to_vec())]);
        assert!(r.key_changed(Keyspace::Rows, b"a1", ts(10)));
        assert!(!r.key_changed(Keyspace::Rows, b"a1", ts(11)));
        assert!(!r.key_changed(Keyspace::Index, b"a1", ts(10)));
        assert!(r.prefix_changed(Keyspace::Rows, b"a", ts(10)));
        assert!(!r.prefix_changed(Keyspace::Rows, b"a", ts(11)));
        assert!(r.prefix_changed(Keyspace::Rows, b"", ts(11)));
        assert!(!r.prefix_changed(Keyspace::Rows, b"c", ts(0)));
    }

    #[test]
    fn eviction_moves_the_horizon() {
        let mut r = RecentWrites::new(ts(0), 2);
        r.record(ts(1), vec![(Keyspace::Rows, b"a".to_vec())]);
        r.record(ts(2), vec![(Keyspace::Rows, b"b".to_vec())]);
        assert!(r.covers(ts(0)));
        r.record(ts(3), vec![(Keyspace::Rows, b"a".to_vec())]);
        assert_eq!(r.horizon(), ts(1));
        assert!(!r.covers(ts(0)));
        // "a" was rewritten at 3, so evicting commit 1 keeps it.
        assert!(r.key_changed(Keyspace::Rows, b"a", ts(2)));
        r.record(ts(4), vec![(Keyspace::Rows, b"c".to_vec())]);
        assert_eq!(r.horizon(), ts(2));
        assert!(!r.key_changed(Keyspace::Rows, b"b", ts(1)));
    }
}
