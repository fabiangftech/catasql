//! Prepared statements reuse a generic plan while the catalog is unchanged.
//! These tests change the catalog between executions and check that the
//! next execution sees the change.

use std::sync::Arc;

use catasql_catalog::{DataType, Value};
use catasql_core::{Env, SqlState};
use catasql_executor::{Database, Output, Prepared, Session};
use catasql_storage::MemoryEngine;

fn db() -> Arc<Database<MemoryEngine>> {
    let (env, _clock) = Env::sim(7, 1_000_000);
    Database::open(Arc::new(MemoryEngine::new()), env).unwrap()
}

fn run(s: &mut Session<MemoryEngine>, sql: &str) {
    s.execute(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn rows(out: Output) -> Vec<Vec<Value>> {
    match out {
        Output::Rows { rows, .. } => rows,
        other => panic!("expected rows, got {other:?}"),
    }
}

fn query(s: &mut Session<MemoryEngine>, p: &Prepared, params: &[Value]) -> Vec<Vec<Value>> {
    rows(s.execute_prepared(p, params).unwrap())
}

fn explain(s: &mut Session<MemoryEngine>, sql: &str) -> String {
    rows(s.execute(sql).unwrap().remove(0))
        .into_iter()
        .map(|r| r[0].to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn parameters_are_bound_per_execution() {
    let db = db();
    let mut s = db.session();
    run(
        &mut s,
        "CREATE TABLE t (id int PRIMARY KEY, name varchar(3)); \
         INSERT INTO t VALUES (1, 'a'), (2, 'b')",
    );
    let get = s.prepare("SELECT name FROM t WHERE id = $1", &[]).unwrap();
    for (id, name) in [(1, "a"), (2, "b"), (1, "a")] {
        assert_eq!(
            query(&mut s, &get, &[Value::Int(id)]),
            vec![vec![Value::Text(name.into())]]
        );
    }
    assert!(query(&mut s, &get, &[Value::Int(3)]).is_empty());
    assert!(query(&mut s, &get, &[Value::Null]).is_empty(), "id = NULL");

    // Parameters needed while planning (LIMIT) still work, without caching.
    let limited = s
        .prepare("SELECT id FROM t ORDER BY id LIMIT $1", &[])
        .unwrap();
    assert_eq!(query(&mut s, &limited, &[Value::Int(1)]).len(), 1);
    assert_eq!(query(&mut s, &limited, &[Value::Int(5)]).len(), 2);

    let insert = s.prepare("INSERT INTO t VALUES ($1, $2)", &[]).unwrap();
    s.execute_prepared(&insert, &[Value::Int(3), Value::Text("c".into())])
        .unwrap();
    let err = s
        .execute_prepared(&insert, &[Value::Int(4), Value::Text("long".into())])
        .unwrap_err();
    assert_eq!(err.state, SqlState::new(b"22001"), "{err}");
    let err = s
        .execute_prepared(&insert, &[Value::Int(4), Value::Null])
        .map(|_| ());
    assert!(err.is_ok(), "name is nullable");
    let err = s
        .execute_prepared(&insert, &[Value::Null, Value::Text("x".into())])
        .unwrap_err();
    assert_eq!(err.state, SqlState::new(b"23502"), "{err}");
}

#[test]
fn catalog_changes_invalidate_the_plan() {
    let db = db();
    let mut s = db.session();
    let mut other = db.session();
    run(
        &mut s,
        "CREATE TABLE t (id int PRIMARY KEY, k int); INSERT INTO t VALUES (1, 10), (2, 20)",
    );
    let by_k = s.prepare("SELECT id FROM t WHERE k = $1", &[]).unwrap();
    assert_eq!(
        query(&mut s, &by_k, &[Value::Int(20)]),
        vec![vec![Value::Int(2)]]
    );
    assert!(explain(&mut s, "EXPLAIN SELECT id FROM t WHERE k = 20").contains("Seq Scan"));

    // An index created by another session is used by the next execution.
    run(&mut other, "CREATE INDEX t_k ON t (k)");
    assert_eq!(
        query(&mut s, &by_k, &[Value::Int(20)]),
        vec![vec![Value::Int(2)]]
    );
    assert!(explain(&mut s, "EXPLAIN SELECT id FROM t WHERE k = 20").contains("t_k"));

    // Dropped inside a transaction: the plan cannot be reused; after a
    // rollback the table is back.
    run(&mut s, "BEGIN; DROP TABLE t");
    let err = s.execute_prepared(&by_k, &[Value::Int(20)]).unwrap_err();
    assert_eq!(err.state, SqlState::new(b"42P01"), "{err}");
    run(&mut s, "ROLLBACK");
    assert_eq!(
        query(&mut s, &by_k, &[Value::Int(10)]),
        vec![vec![Value::Int(1)]]
    );

    // Recreated by another session with other rows.
    run(
        &mut other,
        "DROP TABLE t; CREATE TABLE t (id int PRIMARY KEY, k int); INSERT INTO t VALUES (9, 20)",
    );
    assert_eq!(
        query(&mut s, &by_k, &[Value::Int(20)]),
        vec![vec![Value::Int(9)]]
    );
}

#[test]
fn privileges_are_checked_on_every_execution() {
    let db = db();
    let mut admin = db.session();
    run(
        &mut admin,
        "CREATE TABLE t (id int PRIMARY KEY); INSERT INTO t VALUES (1); \
         CREATE ROLE alice LOGIN; GRANT SELECT ON t TO alice",
    );
    let mut alice = db.session_as("alice", "catasql");
    let get = alice
        .prepare("SELECT id FROM t WHERE id = $1", &[])
        .unwrap();
    assert_eq!(query(&mut alice, &get, &[Value::Int(1)]).len(), 1);

    run(&mut admin, "REVOKE SELECT ON t FROM alice");
    let err = alice.execute_prepared(&get, &[Value::Int(1)]).unwrap_err();
    assert_eq!(err.state, SqlState::new(b"42501"), "{err}");

    run(&mut admin, "GRANT SELECT ON t TO alice");
    assert_eq!(query(&mut alice, &get, &[Value::Int(1)]).len(), 1);

    // Switching roles changes whose privileges apply.
    run(&mut admin, "CREATE ROLE bob");
    let mut sup = db.session();
    let get_sup = sup.prepare("SELECT id FROM t WHERE id = $1", &[]).unwrap();
    assert_eq!(query(&mut sup, &get_sup, &[Value::Int(1)]).len(), 1);
    run(&mut sup, "SET ROLE bob");
    let err = sup
        .execute_prepared(&get_sup, &[Value::Int(1)])
        .unwrap_err();
    assert_eq!(err.state, SqlState::new(b"42501"), "{err}");
    run(&mut sup, "RESET ROLE");
    assert_eq!(query(&mut sup, &get_sup, &[Value::Int(1)]).len(), 1);
}

#[test]
fn declared_parameter_types_still_apply() {
    let db = db();
    let mut s = db.session();
    run(
        &mut s,
        "CREATE TABLE t (id bigint PRIMARY KEY); INSERT INTO t VALUES (5)",
    );
    // An int4 parameter compared with an int8 key.
    let get = s
        .prepare("SELECT id FROM t WHERE id = $1", &[Some(DataType::Int4)])
        .unwrap();
    assert_eq!(query(&mut s, &get, &[Value::Int(5)]).len(), 1);
    assert!(query(&mut s, &get, &[Value::Int(6)]).is_empty());
}
