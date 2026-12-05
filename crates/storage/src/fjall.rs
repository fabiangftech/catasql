//! Persistent backend on fjall 3 (pure-Rust LSM), ADR 0002.
//!
//! - Every [`Keyspace`] is a fjall keyspace (its own LSM tree). All of them
//!   share one journal, so a batch across keyspaces is atomic.
//! - The journal is the WAL in v0.1. [`Durability::Sync`] means `fdatasync`
//!   (`PersistMode::SyncData`) before `write_batch` returns, as PostgreSQL's
//!   default `wal_sync_method` on Linux. fjall creates journal files with
//!   `fsync` of the file and its directory, so their metadata is durable.
//! - fjall batches have no range tombstone. A `DeleteRange` is expanded into
//!   point deletes, read from a snapshot taken before the batch, inside the
//!   same atomic batch. That is correct, but costs O(n). TODO: use a native
//!   range delete or a compaction filter once topic retention lands (v0.2).
//! - fjall poisons the database after a failed fsync. Every later write
//!   fails, and the process must restart and recover (fsyncgate policy).

use std::ops::Bound;
use std::path::Path;
use std::sync::Arc;

use catasql_core::{Error, Result, SqlState};
use fjall::{AbstractTree, Database, KeyspaceCreateOptions, PersistMode};

use crate::engine::{
    Durability, KeyRange, Keyspace, KvEngine, KvIter, KvSnapshot, WriteBatch, WriteOp,
};

fn io_err(e: fjall::Error) -> Error {
    Error::new(SqlState::IO_ERROR, format!("storage: {e}"))
}

/// Tuning for [`FjallEngine::open_with`]. The defaults suit tests and small
/// machines; servers should size the cache to their memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FjallOptions {
    /// Block cache, in bytes (fjall's default is 32 MiB).
    pub cache_bytes: u64,
    /// Flush and compaction threads (fjall's default is min(cores, 4)).
    pub worker_threads: Option<usize>,
    /// Journal size that forces memtable flushes (fjall's default is 512 MiB).
    pub max_journal_bytes: u64,
    /// Memtable size that triggers a flush (fjall's default is 64 MiB).
    /// Fixed when a keyspace is created: it does not change for existing
    /// data directories.
    pub memtable_bytes: u64,
}

impl Default for FjallOptions {
    fn default() -> Self {
        Self {
            cache_bytes: 32 << 20,
            worker_threads: None,
            max_journal_bytes: 512 << 20,
            memtable_bytes: 64 << 20,
        }
    }
}

/// One fjall keyspace per [`Keyspace`], indexed by its position.
type Trees = Arc<[fjall::Keyspace; Keyspace::ALL.len()]>;

/// Persistent [`KvEngine`] backed by fjall.
pub struct FjallEngine {
    db: Database,
    trees: Trees,
}

impl std::fmt::Debug for FjallEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FjallEngine").finish_non_exhaustive()
    }
}

impl FjallEngine {
    /// Opens (or creates) the database at `path` and replays its journal.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with(path, FjallOptions::default())
    }

    /// [`open`](Self::open) with explicit tuning.
    pub fn open_with(path: impl AsRef<Path>, options: FjallOptions) -> Result<Self> {
        let mut builder = Database::builder(path.as_ref())
            // We decide durability per batch; never let fjall fsync behind our back.
            .manual_journal_persist(true)
            .cache_size(options.cache_bytes)
            .max_journaling_size(options.max_journal_bytes);
        if let Some(n) = options.worker_threads {
            builder = builder.worker_threads(n.max(1));
        }
        let db = builder.open().map_err(io_err)?;
        let trees = Keyspace::ALL
            .iter()
            .map(|ks| {
                db.keyspace(ks.name(), || {
                    KeyspaceCreateOptions::default().max_memtable_size(options.memtable_bytes)
                })
                .map_err(io_err)
            })
            .collect::<Result<Vec<_>>>()?;
        let trees: [fjall::Keyspace; Keyspace::ALL.len()] = trees
            .try_into()
            .unwrap_or_else(|_| unreachable!("one tree per keyspace"));
        Ok(Self {
            db,
            trees: Arc::new(trees),
        })
    }

    fn tree(&self, ks: Keyspace) -> &fjall::Keyspace {
        &self.trees[ks.index()]
    }
}

/// A consistent cross-keyspace snapshot.
///
/// It holds one registered fjall snapshot (which keeps its sequence number
/// from being garbage collected) and reads the trees at that sequence number
/// directly: fjall's own `Snapshot::range` would register the snapshot again
/// for every iterator.
pub struct FjallSnapshot {
    snap: fjall::Snapshot,
    trees: Trees,
}

impl FjallSnapshot {
    fn tree(&self, ks: Keyspace) -> &fjall::AnyTree {
        &self.trees[ks.index()].tree
    }
}

impl std::fmt::Debug for FjallSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FjallSnapshot").finish_non_exhaustive()
    }
}

impl KvEngine for FjallEngine {
    type Snapshot = FjallSnapshot;

    fn snapshot(&self) -> FjallSnapshot {
        FjallSnapshot {
            snap: self.db.snapshot(),
            trees: Arc::clone(&self.trees),
        }
    }

    fn write_batch(&self, batch: WriteBatch, durability: Durability) -> Result<()> {
        let mode = match durability {
            Durability::Sync => PersistMode::SyncData,
            Durability::Buffered => PersistMode::Buffer,
        };
        let has_range_delete = batch
            .ops()
            .iter()
            .any(|op| matches!(op, WriteOp::DeleteRange { .. }));
        let snap = has_range_delete.then(|| self.snapshot());

        let mut fb = self.db.batch().durability(Some(mode));
        for op in batch.ops() {
            match op {
                WriteOp::Put { ks, key, value } => {
                    fb.insert(self.tree(*ks), key.as_slice(), value.as_slice())
                }
                WriteOp::Delete { ks, key } => fb.remove(self.tree(*ks), key.as_slice()),
                WriteOp::DeleteRange { ks, start, end } => {
                    let snap = snap.as_ref().expect("snapshot taken for range deletes");
                    for item in snap.scan(*ks, KeyRange::between(start.clone(), end.clone())) {
                        let (key, _) = item?;
                        fb.remove(self.tree(*ks), key);
                    }
                }
            }
        }
        fb.commit().map_err(io_err)
    }

    fn pressure(&self) -> String {
        let mut out = format!(
            "journals {}, write buffer {} MiB, flushes queued {}",
            self.db.journal_count(),
            self.db.write_buffer_size() >> 20,
            self.db.outstanding_flushes(),
        );
        for (ks, tree) in Keyspace::ALL.iter().zip(self.trees.iter()) {
            let (sealed, l0) = (tree.sealed_memtable_count(), tree.tree.l0_run_count());
            if sealed > 0 || l0 > 0 {
                out.push_str(&format!("; {} sealed {sealed} l0 {l0}", ks.name()));
            }
        }
        out
    }
}

fn to_bounds(range: &KeyRange) -> (Bound<&[u8]>, Bound<&[u8]>) {
    fn conv(b: &Bound<Vec<u8>>) -> Bound<&[u8]> {
        match b {
            Bound::Included(v) => Bound::Included(v.as_slice()),
            Bound::Excluded(v) => Bound::Excluded(v.as_slice()),
            Bound::Unbounded => Bound::Unbounded,
        }
    }
    (conv(&range.start), conv(&range.end))
}

fn guard_to_pair(g: impl lsm_tree::Guard) -> Result<(Vec<u8>, Vec<u8>)> {
    let (k, v) = g.into_inner().map_err(|e| io_err(e.into()))?;
    Ok((k.to_vec(), v.to_vec()))
}

impl KvSnapshot for FjallSnapshot {
    fn get(&self, ks: Keyspace, key: &[u8]) -> Result<Option<Vec<u8>>> {
        Ok(self
            .tree(ks)
            .get(key, self.snap.seqno())
            .map_err(|e| io_err(e.into()))?
            .map(|v| v.to_vec()))
    }

    fn scan(&self, ks: Keyspace, range: KeyRange) -> KvIter<'_> {
        Box::new(
            self.tree(ks)
                .range::<&[u8], _>(to_bounds(&range), self.snap.seqno(), None)
                .map(guard_to_pair),
        )
    }

    fn scan_rev(&self, ks: Keyspace, range: KeyRange) -> KvIter<'_> {
        Box::new(
            self.tree(ks)
                .range::<&[u8], _>(to_bounds(&range), self.snap.seqno(), None)
                .rev()
                .map(guard_to_pair),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_batch_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        {
            let engine = FjallEngine::open(dir.path()).unwrap();
            let mut batch = WriteBatch::new();
            batch.put(Keyspace::Rows, b"t1".to_vec(), b"row".to_vec());
            batch.put(Keyspace::Events, b"e1".to_vec(), b"event".to_vec());
            engine.write_batch(batch, Durability::Sync).unwrap();
        }
        let engine = FjallEngine::open(dir.path()).unwrap();
        let snap = engine.snapshot();
        assert_eq!(
            snap.get(Keyspace::Rows, b"t1").unwrap().as_deref(),
            Some(&b"row"[..])
        );
        assert_eq!(
            snap.get(Keyspace::Events, b"e1").unwrap().as_deref(),
            Some(&b"event"[..])
        );
    }

    #[test]
    fn snapshot_isolation_scans_and_range_delete() {
        let dir = tempfile::tempdir().unwrap();
        let engine = FjallEngine::open(dir.path()).unwrap();
        let mut batch = WriteBatch::new();
        for i in 0u8..10 {
            batch.put(Keyspace::Events, vec![b'e', i], vec![i]);
        }
        engine.write_batch(batch, Durability::Buffered).unwrap();
        let before = engine.snapshot();

        let mut retention = WriteBatch::new();
        retention.delete_range(Keyspace::Events, vec![b'e', 0], vec![b'e', 7]);
        engine.write_batch(retention, Durability::Sync).unwrap();

        let keys = |it: KvIter<'_>| it.map(|r| r.unwrap().0).collect::<Vec<_>>();
        assert_eq!(
            keys(before.scan(Keyspace::Events, KeyRange::all())).len(),
            10,
            "old snapshot unchanged"
        );
        assert_eq!(
            keys(engine.snapshot().scan(Keyspace::Events, KeyRange::all())),
            vec![vec![b'e', 7], vec![b'e', 8], vec![b'e', 9]]
        );
        assert_eq!(
            keys(
                engine
                    .snapshot()
                    .scan_rev(Keyspace::Events, KeyRange::prefix(vec![b'e']))
            )[0],
            vec![b'e', 9]
        );
    }
}
