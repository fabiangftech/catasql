//! In-memory backend for tests and deterministic simulation.
//!
//! Snapshots are copy-on-write `Arc`s of an ordered map: O(1) to take, and a
//! write clones the map only while a snapshot still holds it. Good enough for
//! tests; not meant for production volumes.

use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::{Arc, RwLock};

use catasql_core::Result;

use crate::engine::{
    Durability, KeyRange, Keyspace, KvEngine, KvIter, KvSnapshot, WriteBatch, WriteOp,
};

type Tree = BTreeMap<Vec<u8>, Vec<u8>>;
type Trees = BTreeMap<Keyspace, Tree>;

#[derive(Debug, Default)]
pub struct MemoryEngine {
    state: RwLock<Arc<Trees>>,
}

impl MemoryEngine {
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Debug, Clone)]
pub struct MemorySnapshot {
    trees: Arc<Trees>,
}

impl KvEngine for MemoryEngine {
    type Snapshot = MemorySnapshot;

    fn snapshot(&self) -> MemorySnapshot {
        MemorySnapshot {
            trees: self
                .state
                .read()
                .expect("memory engine lock poisoned")
                .clone(),
        }
    }

    fn write_batch(&self, batch: WriteBatch, _durability: Durability) -> Result<()> {
        let mut guard = self.state.write().expect("memory engine lock poisoned");
        // Build the new version aside and swap it in, so readers never see a
        // half-applied batch.
        let before = guard.clone();
        let mut next: Trees = (**guard).clone();
        for op in batch.ops() {
            match op {
                WriteOp::Put { ks, key, value } => {
                    next.entry(*ks)
                        .or_default()
                        .insert(key.clone(), value.clone());
                }
                WriteOp::Delete { ks, key } => {
                    if let Some(tree) = next.get_mut(ks) {
                        tree.remove(key);
                    }
                }
                WriteOp::DeleteRange { ks, start, end } => {
                    if let (Some(old), Some(tree)) = (before.get(ks), next.get_mut(ks)) {
                        let doomed: Vec<Vec<u8>> = old
                            .range::<[u8], _>((
                                Bound::Included(start.as_slice()),
                                Bound::Excluded(end.as_slice()),
                            ))
                            .map(|(k, _)| k.clone())
                            .collect();
                        for k in doomed {
                            tree.remove(&k);
                        }
                    }
                }
            }
        }
        *guard = Arc::new(next);
        Ok(())
    }
}

fn as_slice_bounds(range: &KeyRange) -> (Bound<&[u8]>, Bound<&[u8]>) {
    fn conv(b: &Bound<Vec<u8>>) -> Bound<&[u8]> {
        match b {
            Bound::Included(v) => Bound::Included(v.as_slice()),
            Bound::Excluded(v) => Bound::Excluded(v.as_slice()),
            Bound::Unbounded => Bound::Unbounded,
        }
    }
    (conv(&range.start), conv(&range.end))
}

impl KvSnapshot for MemorySnapshot {
    fn get(&self, ks: Keyspace, key: &[u8]) -> Result<Option<Vec<u8>>> {
        Ok(self.trees.get(&ks).and_then(|t| t.get(key)).cloned())
    }

    fn scan(&self, ks: Keyspace, range: KeyRange) -> KvIter<'_> {
        match self.trees.get(&ks) {
            Some(tree) => {
                let items: Vec<_> = tree
                    .range::<[u8], _>(as_slice_bounds(&range))
                    .map(|(k, v)| Ok((k.clone(), v.clone())))
                    .collect();
                Box::new(items.into_iter())
            }
            None => Box::new(std::iter::empty()),
        }
    }

    fn scan_rev(&self, ks: Keyspace, range: KeyRange) -> KvIter<'_> {
        match self.trees.get(&ks) {
            Some(tree) => {
                let items: Vec<_> = tree
                    .range::<[u8], _>(as_slice_bounds(&range))
                    .rev()
                    .map(|(k, v)| Ok((k.clone(), v.clone())))
                    .collect();
                Box::new(items.into_iter())
            }
            None => Box::new(std::iter::empty()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(it: KvIter<'_>) -> Vec<Vec<u8>> {
        it.map(|r| r.unwrap().0).collect()
    }

    #[test]
    fn batch_is_atomic_across_keyspaces_and_snapshots_are_stable() {
        let engine = MemoryEngine::new();
        let before = engine.snapshot();

        let mut batch = WriteBatch::new();
        batch.put(Keyspace::Rows, b"t1".to_vec(), b"row".to_vec());
        batch.put(Keyspace::Events, b"e1".to_vec(), b"event".to_vec());
        batch.put(Keyspace::Meta, b"m-next-offset".to_vec(), b"1".to_vec());
        engine.write_batch(batch, Durability::Sync).unwrap();

        let after = engine.snapshot();
        assert_eq!(
            after.get(Keyspace::Rows, b"t1").unwrap().as_deref(),
            Some(&b"row"[..])
        );
        assert_eq!(
            after.get(Keyspace::Events, b"e1").unwrap().as_deref(),
            Some(&b"event"[..])
        );
        // The old snapshot sees none of it.
        assert_eq!(before.get(Keyspace::Rows, b"t1").unwrap(), None);
        assert_eq!(before.get(Keyspace::Events, b"e1").unwrap(), None);
    }

    #[test]
    fn scans_and_range_delete() {
        let engine = MemoryEngine::new();
        let mut batch = WriteBatch::new();
        for i in 0u8..10 {
            batch.put(Keyspace::Events, vec![b'e', i], vec![i]);
        }
        engine.write_batch(batch, Durability::Buffered).unwrap();

        let snap = engine.snapshot();
        assert_eq!(
            keys(snap.scan(
                Keyspace::Events,
                KeyRange::between(vec![b'e', 2], vec![b'e', 5])
            ))
            .len(),
            3
        );
        assert_eq!(
            keys(snap.scan_rev(Keyspace::Events, KeyRange::prefix(vec![b'e'])))[0],
            vec![b'e', 9]
        );

        let mut retention = WriteBatch::new();
        retention.delete_range(Keyspace::Events, vec![b'e', 0], vec![b'e', 7]);
        engine.write_batch(retention, Durability::Sync).unwrap();
        assert_eq!(
            keys(engine.snapshot().scan(Keyspace::Events, KeyRange::all())),
            vec![vec![b'e', 7], vec![b'e', 8], vec![b'e', 9]]
        );
    }
}
