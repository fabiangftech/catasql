use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc;

use catasql_core::{Error, Result, SqlState, Timestamp};
use catasql_storage::{KeyRange, Keyspace, KvEngine, KvSnapshot};

use crate::mvcc;
use crate::sequencer::{CommitRequest, Shared};

/// Buffered write: `Some(value)` = put, `None` = delete.
pub(crate) type WriteSet = BTreeMap<(Keyspace, Vec<u8>), Option<Vec<u8>>>;

/// A read the commit depends on: if another transaction committed a write
/// there after this transaction's snapshot, the commit fails with `40001`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReadCheck {
    Key(Keyspace, Vec<u8>),
    Prefix(Keyspace, Vec<u8>),
}

/// A snapshot-isolated transaction. Dropping it without calling
/// [`commit`](Self::commit) rolls it back (nothing was written).
pub struct Transaction<E: KvEngine> {
    shared: Arc<Shared<E>>,
    snap: E::Snapshot,
    read_ts: Timestamp,
    writes: WriteSet,
    reads: Vec<ReadCheck>,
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
        let snap = shared.engine.snapshot();
        Self {
            shared,
            snap,
            read_ts,
            writes: WriteSet::new(),
            reads: Vec::new(),
        }
    }

    pub fn read_ts(&self) -> Timestamp {
        self.read_ts
    }

    /// Current value of `key`: own writes first, then the snapshot at `read_ts`.
    pub fn get(&self, ks: Keyspace, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if let Some(buffered) = self.writes.get(&(ks, key.to_vec())) {
            return Ok(buffered.clone());
        }
        Ok(mvcc::read_version(&self.snap, ks, key, self.read_ts)?.and_then(|(_, v)| v))
    }

    /// Every live `(key, value)` whose logical key starts with `prefix`,
    /// ascending, including this transaction's own writes.
    pub fn scan_prefix(&self, ks: Keyspace, prefix: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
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
        let check = ReadCheck::Key(ks, key.to_vec());
        if !self.reads.contains(&check) {
            self.reads.push(check);
        }
    }

    /// Like [`Transaction::validate_key`] for every key under `prefix`.
    /// The check scans the prefix at commit time, so it is meant for DDL
    /// (an index backfill must not miss rows committed concurrently).
    pub fn validate_prefix(&mut self, ks: Keyspace, prefix: &[u8]) {
        let check = ReadCheck::Prefix(ks, prefix.to_vec());
        if !self.reads.contains(&check) {
            self.reads.push(check);
        }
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
    /// Errors: `40001` on a write-write conflict (retry the whole transaction),
    /// `58030` if storage failed (the process should restart and recover).
    pub fn commit(self) -> Result<Timestamp> {
        if self.writes.is_empty() {
            return Ok(self.read_ts);
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let request = CommitRequest {
            read_ts: self.read_ts,
            writes: self.writes,
            reads: self.reads,
            reply: reply_tx,
        };
        self.shared.submit(request)?;
        reply_rx.recv().map_err(|_| {
            Error::new(
                SqlState::IO_ERROR,
                "commit sequencer stopped before replying",
            )
        })?
    }
}
