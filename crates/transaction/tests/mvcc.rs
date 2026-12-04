use std::sync::Arc;

use catasql_core::{Env, SqlState, Timestamp};
use catasql_storage::codec::KeyWriter;
use catasql_storage::{FjallEngine, Keyspace, MemoryEngine};
use catasql_transaction::TxnManager;

const ROWS: Keyspace = Keyspace::Rows;

fn key(s: &str) -> Vec<u8> {
    let mut w = KeyWriter::new();
    w.str(s);
    w.finish()
}

fn manager() -> TxnManager<MemoryEngine> {
    let (env, _clock) = Env::sim(7, 1_000_000);
    TxnManager::open(Arc::new(MemoryEngine::new()), env).unwrap()
}

#[test]
fn reads_own_writes_and_commits_become_visible() {
    let mgr = manager();
    let mut t1 = mgr.begin();
    t1.put(ROWS, key("a"), b"1".to_vec());
    assert_eq!(t1.get(ROWS, &key("a")).unwrap(), Some(b"1".to_vec()));

    let other = mgr.begin();
    assert_eq!(
        other.get(ROWS, &key("a")).unwrap(),
        None,
        "uncommitted writes are invisible"
    );

    let ts = t1.commit().unwrap();
    assert_eq!(mgr.visible_ts(), ts);
    assert_eq!(
        mgr.begin().get(ROWS, &key("a")).unwrap(),
        Some(b"1".to_vec())
    );
    assert_eq!(
        other.get(ROWS, &key("a")).unwrap(),
        None,
        "old snapshot is stable"
    );
}

#[test]
fn first_committer_wins() {
    let mgr = manager();
    let mut t1 = mgr.begin();
    let mut t2 = mgr.begin();
    t1.put(ROWS, key("stock"), b"9".to_vec());
    t2.put(ROWS, key("stock"), b"8".to_vec());

    t1.commit().unwrap();
    let err = t2.commit().unwrap_err();
    assert_eq!(err.state, SqlState::SERIALIZATION_FAILURE);
    assert!(err.state.is_retryable());
    assert_eq!(
        mgr.begin().get(ROWS, &key("stock")).unwrap(),
        Some(b"9".to_vec())
    );
}

#[test]
fn disjoint_writes_do_not_conflict() {
    let mgr = manager();
    let mut t1 = mgr.begin();
    let mut t2 = mgr.begin();
    t1.put(ROWS, key("a"), b"1".to_vec());
    t2.put(ROWS, key("b"), b"2".to_vec());
    let ts1 = t1.commit().unwrap();
    let ts2 = t2.commit().unwrap();
    assert!(ts2 > ts1);
}

#[test]
fn delete_writes_a_tombstone_and_history_stays_readable() {
    let mgr = manager();
    let mut t = mgr.begin();
    t.put(ROWS, key("a"), b"1".to_vec());
    t.commit().unwrap();

    let before_delete = mgr.begin();
    let mut t = mgr.begin();
    t.delete(ROWS, key("a"));
    t.commit().unwrap();

    assert_eq!(mgr.begin().get(ROWS, &key("a")).unwrap(), None);
    assert_eq!(
        before_delete.get(ROWS, &key("a")).unwrap(),
        Some(b"1".to_vec())
    );
}

#[test]
fn scan_prefix_merges_snapshot_and_own_writes() {
    let mgr = manager();
    let row = |table: u32, pk: &str| {
        let mut w = KeyWriter::new();
        w.u32(table).str(pk);
        w.finish()
    };
    let mut t = mgr.begin();
    for pk in ["a", "b", "c"] {
        t.put(ROWS, row(1, pk), pk.as_bytes().to_vec());
    }
    t.put(ROWS, row(2, "z"), b"other table".to_vec());
    t.commit().unwrap();

    let mut t = mgr.begin();
    t.put(ROWS, row(1, "b"), b"B".to_vec()); // update
    t.delete(ROWS, row(1, "c")); // delete
    t.put(ROWS, row(1, "d"), b"d".to_vec()); // insert
    let mut prefix = KeyWriter::new();
    prefix.u32(1);
    let values: Vec<Vec<u8>> = t
        .scan_prefix(ROWS, prefix.as_slice())
        .unwrap()
        .into_iter()
        .map(|(_, v)| v)
        .collect();
    assert_eq!(values, vec![b"a".to_vec(), b"B".to_vec(), b"d".to_vec()]);
}

#[test]
fn read_only_commit_returns_read_ts() {
    let mgr = manager();
    let t = mgr.begin();
    assert_eq!(t.commit().unwrap(), Timestamp::ZERO);
}

#[test]
fn concurrent_commits_get_unique_increasing_timestamps() {
    let mgr = Arc::new(manager());
    let handles: Vec<_> = (0..8)
        .map(|thread| {
            let mgr = Arc::clone(&mgr);
            std::thread::spawn(move || {
                (0..50)
                    .map(|i| {
                        let mut t = mgr.begin();
                        t.put(ROWS, key(&format!("{thread}-{i}")), vec![1]);
                        t.commit().unwrap()
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    let mut all: Vec<Timestamp> = handles
        .into_iter()
        .flat_map(|h| h.join().unwrap())
        .collect();
    let n = all.len();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), n, "every commit has a distinct timestamp");
    assert_eq!(mgr.visible_ts(), *all.last().unwrap());
}

#[test]
fn recovery_resumes_timestamps_and_data_on_fjall() {
    let dir = tempfile::tempdir().unwrap();
    let last = {
        let mgr = TxnManager::open(
            Arc::new(FjallEngine::open(dir.path()).unwrap()),
            Env::real(),
        )
        .unwrap();
        let mut t = mgr.begin();
        t.put(ROWS, key("a"), b"durable".to_vec());
        t.commit().unwrap()
    };
    // A clock far in the past must not make timestamps go backwards.
    let (env, _clock) = Env::sim(1, 0);
    let mgr = TxnManager::open(Arc::new(FjallEngine::open(dir.path()).unwrap()), env).unwrap();
    assert_eq!(mgr.visible_ts(), last);
    assert_eq!(
        mgr.begin().get(ROWS, &key("a")).unwrap(),
        Some(b"durable".to_vec())
    );
    let mut t = mgr.begin();
    t.put(ROWS, key("b"), vec![]);
    assert!(t.commit().unwrap() > last);
}

#[test]
fn validated_key_changed_by_another_commit_is_a_conflict() {
    let mgr = manager();
    let meta = Keyspace::Meta;
    let mut setup = mgr.begin();
    setup.put(meta, key("table"), b"v1".to_vec());
    setup.commit().unwrap();

    // A writer depends on the table definition it read…
    let mut dml = mgr.begin();
    dml.validate_key(meta, &key("table"));
    dml.put(ROWS, key("row"), b"r".to_vec());
    // …and an unrelated validated key that nobody touches.
    dml.validate_key(meta, &key("other"));

    let mut ddl = mgr.begin();
    ddl.put(meta, key("table"), b"v2".to_vec());
    ddl.commit().unwrap();

    let err = dml.commit().unwrap_err();
    assert_eq!(err.state, SqlState::SERIALIZATION_FAILURE);
    assert_eq!(mgr.begin().get(ROWS, &key("row")).unwrap(), None);

    // Unchanged since the snapshot: commits.
    let mut dml = mgr.begin();
    dml.validate_key(meta, &key("table"));
    dml.put(ROWS, key("row"), b"r".to_vec());
    dml.commit().unwrap();
}

#[test]
fn validated_prefix_sees_concurrent_commits_under_it() {
    let mgr = manager();
    let prefix = key("t");
    let under = |s: &str| {
        let mut k = prefix.clone();
        k.extend_from_slice(s.as_bytes());
        k
    };
    let mut ddl = mgr.begin();
    ddl.validate_prefix(ROWS, &prefix);
    ddl.put(Keyspace::Meta, key("index"), b"i".to_vec());

    let mut other = mgr.begin();
    other.put(ROWS, key("u-unrelated"), b"x".to_vec()); // outside the prefix
    other.commit().unwrap();
    let mut dml = mgr.begin();
    dml.put(ROWS, under("1"), b"r".to_vec());
    dml.commit().unwrap();

    let err = ddl.commit().unwrap_err();
    assert_eq!(err.state, SqlState::SERIALIZATION_FAILURE);

    let mut ddl = mgr.begin();
    ddl.validate_prefix(ROWS, &prefix);
    ddl.put(Keyspace::Meta, key("index"), b"i".to_vec());
    let mut outside = mgr.begin();
    outside.put(ROWS, key("u-unrelated"), b"y".to_vec());
    outside.commit().unwrap();
    ddl.commit().unwrap();
}
