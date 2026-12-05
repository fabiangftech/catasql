use std::ops::Bound;

use catasql_core::Result;

/// Physical keyspaces. With fjall each maps to its own LSM tree. All of them
/// share one journal, so a [`WriteBatch`] spanning several is still atomic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Keyspace {
    /// `t` rows and `x` large values.
    Rows,
    /// `i` / `u` secondary and unique indexes.
    Index,
    /// `e` topic events.
    Events,
    /// `o` / `p` consumer offsets and pending deliveries.
    Offsets,
    /// `w` workflow instances.
    Workflows,
    /// `k` timers.
    Timers,
    /// `c` change records (CDC, history, causality).
    Changes,
    /// `a` audit records.
    Audit,
    /// `m` catalog and counters, `d` idempotency keys.
    Meta,
}

impl Keyspace {
    /// Position in [`Keyspace::ALL`].
    pub const fn index(self) -> usize {
        self as usize
    }

    pub const ALL: [Keyspace; 9] = [
        Keyspace::Rows,
        Keyspace::Index,
        Keyspace::Events,
        Keyspace::Offsets,
        Keyspace::Workflows,
        Keyspace::Timers,
        Keyspace::Changes,
        Keyspace::Audit,
        Keyspace::Meta,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Keyspace::Rows => "rows",
            Keyspace::Index => "index",
            Keyspace::Events => "events",
            Keyspace::Offsets => "offsets",
            Keyspace::Workflows => "workflows",
            Keyspace::Timers => "timers",
            Keyspace::Changes => "changes",
            Keyspace::Audit => "audit",
            Keyspace::Meta => "meta",
        }
    }
}

/// Whether a write must be on stable storage before it returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    /// fsync before returning. Required for commits that are acknowledged to clients.
    Sync,
    /// The OS may buffer it (internal bookkeeping, tests).
    Buffered,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOp {
    Put {
        ks: Keyspace,
        key: Vec<u8>,
        value: Vec<u8>,
    },
    Delete {
        ks: Keyspace,
        key: Vec<u8>,
    },
    /// Deletes every key in `[start, end)` that existed **before** this batch.
    /// Do not mix it with puts into the same range in one batch: backends may
    /// apply it against the pre-batch state.
    DeleteRange {
        ks: Keyspace,
        start: Vec<u8>,
        end: Vec<u8>,
    },
}

/// An ordered list of writes applied atomically: all or nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteBatch {
    ops: Vec<WriteOp>,
}

impl WriteBatch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put(&mut self, ks: Keyspace, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) {
        self.ops.push(WriteOp::Put {
            ks,
            key: key.into(),
            value: value.into(),
        });
    }

    pub fn delete(&mut self, ks: Keyspace, key: impl Into<Vec<u8>>) {
        self.ops.push(WriteOp::Delete {
            ks,
            key: key.into(),
        });
    }

    pub fn delete_range(
        &mut self,
        ks: Keyspace,
        start: impl Into<Vec<u8>>,
        end: impl Into<Vec<u8>>,
    ) {
        self.ops.push(WriteOp::DeleteRange {
            ks,
            start: start.into(),
            end: end.into(),
        });
    }

    pub fn ops(&self) -> &[WriteOp] {
        &self.ops
    }

    pub fn len(&self) -> usize {
        self.ops.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }
}

/// A key range for scans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRange {
    pub start: Bound<Vec<u8>>,
    pub end: Bound<Vec<u8>>,
}

impl KeyRange {
    pub fn all() -> Self {
        Self {
            start: Bound::Unbounded,
            end: Bound::Unbounded,
        }
    }

    /// `[start, end)`.
    pub fn between(start: impl Into<Vec<u8>>, end: impl Into<Vec<u8>>) -> Self {
        Self {
            start: Bound::Included(start.into()),
            end: Bound::Excluded(end.into()),
        }
    }

    /// Every key that starts with `prefix`.
    pub fn prefix(prefix: impl Into<Vec<u8>>) -> Self {
        let prefix = prefix.into();
        let end = match prefix_successor(&prefix) {
            Some(succ) => Bound::Excluded(succ),
            None => Bound::Unbounded,
        };
        Self {
            start: Bound::Included(prefix),
            end,
        }
    }

    pub fn contains(&self, key: &[u8]) -> bool {
        let after_start = match &self.start {
            Bound::Included(s) => key >= s.as_slice(),
            Bound::Excluded(s) => key > s.as_slice(),
            Bound::Unbounded => true,
        };
        let before_end = match &self.end {
            Bound::Included(e) => key <= e.as_slice(),
            Bound::Excluded(e) => key < e.as_slice(),
            Bound::Unbounded => true,
        };
        after_start && before_end
    }
}

/// Smallest key greater than every key that starts with `prefix`, or `None`
/// if the prefix is all `0xFF`.
fn prefix_successor(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut succ = prefix.to_vec();
    while let Some(last) = succ.pop() {
        if last < u8::MAX {
            succ.push(last + 1);
            return Some(succ);
        }
    }
    None
}

pub type KvIter<'a> = Box<dyn Iterator<Item = Result<(Vec<u8>, Vec<u8>)>> + 'a>;

/// A consistent, read-only view of the engine at one point in time.
pub trait KvSnapshot: Send + Sync {
    fn get(&self, ks: Keyspace, key: &[u8]) -> Result<Option<Vec<u8>>>;
    /// Ascending key order.
    fn scan(&self, ks: Keyspace, range: KeyRange) -> KvIter<'_>;
    /// Descending key order.
    fn scan_rev(&self, ks: Keyspace, range: KeyRange) -> KvIter<'_>;
}

/// An ordered key-value engine with atomic multi-keyspace batches.
///
/// CataSQL implements MVCC **on top of** this trait (`user_key ‖ ~commit_ts`).
/// Backends only need snapshots and atomic batches (ADR 0002).
pub trait KvEngine: Send + Sync + 'static {
    type Snapshot: KvSnapshot;

    fn snapshot(&self) -> Self::Snapshot;

    /// Applies the whole batch atomically. With [`Durability::Sync`] it is on
    /// stable storage when this returns.
    fn write_batch(&self, batch: WriteBatch, durability: Durability) -> Result<()>;

    /// One line about the engine's write pressure (queued flushes, level-0
    /// runs, journals), for diagnosing slow commits. Empty if not tracked.
    fn pressure(&self) -> String {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_range() {
        let r = KeyRange::prefix(vec![b't', 1]);
        assert!(r.contains(&[b't', 1]));
        assert!(r.contains(&[b't', 1, 0xFF, 0xFF]));
        assert!(!r.contains(&[b't', 2]));
        assert!(!r.contains(&[b't', 0, 0xFF]));
    }

    #[test]
    fn prefix_of_all_ff_is_unbounded() {
        let r = KeyRange::prefix(vec![0xFF, 0xFF]);
        assert_eq!(r.end, Bound::Unbounded);
        assert!(r.contains(&[0xFF, 0xFF, 0x00]));
    }
}
