use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use catasql_core::{Result, Timestamp};
use catasql_storage::{KeyRange, Keyspace, KvEngine, KvSnapshot};

use crate::mvcc;
use crate::sequencer::{CommitRequest, Shared};
use crate::ticket::CommitTicket;

/// Buffered write: `Some(value)` = put, `None` = delete.
pub(crate) type WriteSet = BTreeMap<(Keyspace, Vec<u8>), Option<Vec<u8>>>;

/// A read the commit depends on: if another transaction committed a write
/// there after this transaction's snapshot, the commit fails with `40001`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ReadCheck {
    Key(Keyspace, Vec<u8>),
    Prefix(Keyspace, Vec<u8>),
}

/// How much a transaction checks at commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Isolation {
    /// Snapshot isolation: written keys must not have been committed by
    /// someone else since `read_ts` (first committer wins). Serves READ
    /// COMMITTED and REPEATABLE READ.
    #[default]
    Snapshot,
    /// Snapshot isolation plus read validation: every key and prefix the
    /// transaction read must also be unchanged since `read_ts`.
    ///
    /// A committed serializable writer behaves as if it ran entirely at its
    /// `commit_ts`, so writers are serial in `commit_ts` order. A read-only
    /// transaction's snapshot is then a prefix of that order, so read-only
    /// transactions are never validated and never fail.
    Serializable,
}

/// A transaction. Dropping it without calling [`commit`](Self::commit) rolls
/// it back (nothing was written).
pub struct Transaction<E: KvEngine> {
    shared: Arc<Shared<E>>,
    snap: E::Snapshot,
    read_ts: Timestamp,
    /// The catalog version seen by this snapshot (see [`Self::catalog_version`]).
    catalog_ts: Timestamp,
    writes: WriteSet,
    isolation: Isolation,
    /// Declared reads, plus every read when serializable. A mutex because
    /// reads take `&self`.
    reads: Mutex<BTreeSet<ReadCheck>>,
}

impl<E: KvEngine> std::fmt::Debug for Transaction<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transaction")
            .field("read_ts", &self.read_ts)
            .field("writes", &self.writes.len())
            .finish_non_exhaustive()
    }
}

impl<E: KvEngine> Transaction<E> {
    pub(crate) fn begin(shared: Arc<Shared<E>>) -> Self {
        // Read the watermark *before* taking the engine snapshot: everything
        // committed at or below `read_ts` is then guaranteed to be in `snap`.
        let read_ts = shared.visible_ts();
        let catalog_ts = shared.catalog_ts();
        let snap = shared.engine.snapshot();
        Self {
            shared,
            snap,
            read_ts,
            catalog_ts,
            writes: WriteSet::new(),
            isolation: Isolation::Snapshot,
            reads: Mutex::new(BTreeSet::new()),
        }
    }

    pub fn isolation(&self) -> Isolation {
        self.isolation
    }

    /// Changes what [`commit`](Self::commit) validates. Reads made before the
    /// change are not tracked, so set it before the first read.
    pub fn set_isolation(&mut self, isolation: Isolation) {
        self.isolation = isolation;
    }

    fn reads(&self) -> MutexGuard<'_, BTreeSet<ReadCheck>> {
        self.reads.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn track(&self, check: ReadCheck) {
        if self.isolation == Isolation::Serializable {
            self.reads().insert(check);
        }
    }

    pub fn read_ts(&self) -> Timestamp {
        self.read_ts
    }

    /// The version of the catalog this transaction sees: the commit
    /// timestamp of the last transaction that wrote the `Meta` keyspace.
    /// Anything derived from catalog rows (bound plans, table definitions,
    /// privileges) can be cached under it.
    ///
    /// `None` when caches must not be used: this transaction wrote `Meta`
    /// itself, or the catalog changed after its snapshot (an older snapshot
    /// must see the older catalog).
    pub fn catalog_version(&self) -> Option<Timestamp> {
        // `Meta` sorts last, so a write there is the write set's last key.
        let dirty = self
            .writes
            .keys()
            .next_back()
            .is_some_and(|(ks, _)| *ks == Keyspace::Meta);
        (!dirty && self.catalog_ts <= self.read_ts).then_some(self.catalog_ts)
    }

    /// Current value of `key`: own writes first, then the snapshot at `read_ts`.
    pub fn get(&self, ks: Keyspace, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if !self.writes.is_empty()
            && let Some(buffered) = self.writes.get(&(ks, key.to_vec()))
        {
            return Ok(buffered.clone());
        }
        self.track(ReadCheck::Key(ks, key.to_vec()));
        Ok(mvcc::read_version(&self.snap, ks, key, self.read_ts)?.and_then(|(_, v)| v))
    }

    /// Every live `(key, value)` whose logical key starts with `prefix`,
    /// ascending, including this transaction's own writes.
    pub fn scan_prefix(&self, ks: Keyspace, prefix: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        // Tracking the whole prefix also catches keys inserted later
        // (phantoms), not only changes to the keys returned.
        self.track(ReadCheck::Prefix(ks, prefix.to_vec()));
        let mut merged: BTreeMap<Vec<u8>, Option<Vec<u8>>> = BTreeMap::new();
        let mut current: Option<Vec<u8>> = None; // logical key already resolved
        for item in self.snap.scan(ks, KeyRange::prefix(prefix.to_vec())) {
            let (vkey, raw) = item?;
            let (key, ts) = mvcc::split_version_key(&vkey)?;
            if current.as_deref() == Some(key) || ts > self.read_ts {
                continue; // older version of a resolved key, or too new for us
            }
            current = Some(key.to_vec());
            merged.insert(key.to_vec(), mvcc::decode_value(&raw)?);
        }
        for ((wks, key), value) in self.writes.range((ks, prefix.to_vec())..) {
            if *wks != ks || !key.starts_with(prefix) {
                break;
            }
            merged.insert(key.clone(), value.clone());
        }
        Ok(merged
            .into_iter()
            .filter_map(|(k, v)| v.map(|v| (k, v)))
            .collect())
    }

    /// Makes the commit fail with `40001` if another transaction commits a
    /// write to `key` after this transaction's snapshot. Used for catalog
    /// entries: DML that read a table definition must not commit after a
    /// concurrent DDL changed it.
    pub fn validate_key(&mut self, ks: Keyspace, key: &[u8]) {
        self.reads().insert(ReadCheck::Key(ks, key.to_vec()));
    }

    /// Like [`Transaction::validate_key`] for every key under `prefix`.
    /// The check scans the prefix at commit time, so it is meant for DDL
    /// (an index backfill must not miss rows committed concurrently).
    pub fn validate_prefix(&mut self, ks: Keyspace, prefix: &[u8]) {
        self.reads().insert(ReadCheck::Prefix(ks, prefix.to_vec()));
    }

    pub fn put(&mut self, ks: Keyspace, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) {
        self.writes.insert((ks, key.into()), Some(value.into()));
    }

    pub fn delete(&mut self, ks: Keyspace, key: impl Into<Vec<u8>>) {
        self.writes.insert((ks, key.into()), None);
    }

    /// Validates and durably commits. Returns the commit timestamp, or
    /// `read_ts` for a read-only transaction.
    ///
    /// Errors: `40001` on a conflict (retry the whole transaction), `58030` if
    /// storage failed (the process should restart and recover).
    pub fn commit(self) -> Result<Timestamp> {
        self.commit_ticket().wait()
    }

    /// Hands the transaction to the sequencer and returns at once. The
    /// [`CommitTicket`] resolves like [`commit`](Self::commit) once the
    /// group is durable: async servers await it instead of parking a thread
    /// during the fsync.
    pub fn commit_ticket(self) -> CommitTicket {
        if self.writes.is_empty() {
            // Nothing to order: the snapshot was consistent (see [`Isolation`]).
            return CommitTicket::ready(Ok(self.read_ts));
        }
        let reads = self
            .reads
            .into_inner()
            .unwrap_or_else(|e| e.into_inner())
            .into_iter()
            .collect();
        let (reply, ticket) = CommitTicket::channel();
        let request = CommitRequest {
            read_ts: self.read_ts,
            writes: self.writes,
            reads,
            reply,
        };
        match self.shared.submit(request) {
            Ok(()) => ticket,
            Err(e) => CommitTicket::ready(Err(e)),
        }
    }
}
