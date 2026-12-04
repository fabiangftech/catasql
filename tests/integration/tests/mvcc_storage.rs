//! A snapshot read at `read_ts` sees the newest version with `commit_ts <= read_ts`.
//! This is the core MVCC read rule, checked end to end on the storage
//! layer before the transaction crate exists.

use catasql_core::{HlcClock, Timestamp};
use catasql_storage::codec::{KeyWriter, row_key, row_prefix};
use catasql_storage::{
    Durability, KeyRange, Keyspace, KvEngine, KvSnapshot, MemoryEngine, WriteBatch,
};
use catasql_tests::sim_env;

fn pk(sku: &str) -> Vec<u8> {
    let mut w = KeyWriter::new();
    w.str(sku);
    w.finish()
}

/// Value of the newest version of `(table, pk)` visible at `read_ts`.
fn read_at(snap: &impl KvSnapshot, table: u32, pk: &[u8], read_ts: Timestamp) -> Option<Vec<u8>> {
    // Keys sort newest first, so the first key at or after `~read_ts` inside
    // the row's prefix is the visible version.
    let start = row_key(table, pk, read_ts);
    let prefix = KeyRange::prefix(row_prefix(table, pk));
    let range = KeyRange {
        start: std::ops::Bound::Included(start),
        end: prefix.end,
    };
    snap.scan(Keyspace::Rows, range)
        .next()
        .map(|r| r.unwrap().1)
}

#[test]
fn snapshot_reads_see_the_right_version() {
    let env = sim_env(1);
    let mut hlc = HlcClock::new();
    let engine = MemoryEngine::new();
    let sku = pk("SKU-100");

    let mut commits = Vec::new();
    for price in ["499990", "459990", "429990"] {
        let ts = hlc.next(env.clock.now_millis());
        let mut batch = WriteBatch::new();
        batch.put(
            Keyspace::Rows,
            row_key(12, &sku, ts),
            price.as_bytes().to_vec(),
        );
        engine.write_batch(batch, Durability::Sync).unwrap();
        commits.push(ts);
    }

    let snap = engine.snapshot();
    assert_eq!(
        read_at(&snap, 12, &sku, Timestamp::ZERO),
        None,
        "nothing before the first commit"
    );
    assert_eq!(
        read_at(&snap, 12, &sku, commits[0]).as_deref(),
        Some(&b"499990"[..])
    );
    assert_eq!(
        read_at(&snap, 12, &sku, commits[1]).as_deref(),
        Some(&b"459990"[..])
    );
    assert_eq!(
        read_at(&snap, 12, &sku, Timestamp::MAX).as_deref(),
        Some(&b"429990"[..])
    );
    // Another row in the same table is not visible through this prefix.
    assert_eq!(read_at(&snap, 12, &pk("SKU-101"), Timestamp::MAX), None);
}
