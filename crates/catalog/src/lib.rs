//! Transactional metadata: tables and their columns (v0.1 step 3).
//!
//! The catalog is stored as ordinary MVCC rows in the `meta` keyspace, so DDL
//! is transactional: a `CREATE TABLE` inside `BEGIN … ROLLBACK` leaves nothing
//! behind, and every transaction sees the schema of its own snapshot.
//!
//! Keys (tag `m`):
//! - `m ‖ "table" ‖ name` → postcard-encoded [`TableDef`]
//! - `m ‖ "next_table_id"` → `u32`, big-endian
//!
//! Two concurrent `CREATE TABLE` both update `next_table_id`, so the second
//! one to commit fails with `40001` and can be retried.

mod table;
mod types;

use catasql_core::{Error, Result, SqlState};
use catasql_storage::codec::{KeyWriter, tag};
use catasql_storage::{Keyspace, KvEngine};
use catasql_transaction::Transaction;

pub use table::{Column, TableDef};
pub use types::{DataType, Value};

/// First id handed out to a user table. Lower ids are reserved for system tables.
pub const FIRST_TABLE_ID: u32 = 1000;

fn table_key(name: &str) -> Vec<u8> {
    let mut w = KeyWriter::with_tag(tag::META);
    w.str("table").str(name);
    w.finish()
}

fn next_table_id_key() -> Vec<u8> {
    let mut w = KeyWriter::with_tag(tag::META);
    w.str("next_table_id");
    w.finish()
}

/// Looks up a table by its (already case-folded) name.
pub fn get_table<E: KvEngine>(txn: &Transaction<E>, name: &str) -> Result<Option<TableDef>> {
    txn.get(Keyspace::Meta, &table_key(name))?
        .map(|raw| {
            postcard::from_bytes(&raw)
                .map_err(|e| Error::corrupted(format!("catalog entry for {name:?}: {e}")))
        })
        .transpose()
}

/// Creates a table. `primary_key` holds column positions, in key order.
pub fn create_table<E: KvEngine>(
    txn: &mut Transaction<E>,
    name: &str,
    columns: Vec<Column>,
    primary_key: Vec<usize>,
) -> Result<TableDef> {
    if get_table(txn, name)?.is_some() {
        return Err(Error::new(
            SqlState::DUPLICATE_TABLE,
            format!("relation \"{name}\" already exists"),
        ));
    }
    let id = match txn.get(Keyspace::Meta, &next_table_id_key())? {
        Some(raw) => u32::from_be_bytes(
            raw.as_slice()
                .try_into()
                .map_err(|_| Error::corrupted("invalid next_table_id"))?,
        ),
        None => FIRST_TABLE_ID,
    };
    let next = id
        .checked_add(1)
        .ok_or_else(|| Error::internal("table ids exhausted"))?;
    let def = TableDef::new(id, name.to_owned(), columns, primary_key)?;
    let encoded = postcard::to_stdvec(&def).map_err(|e| Error::internal(e.to_string()))?;
    txn.put(
        Keyspace::Meta,
        next_table_id_key(),
        next.to_be_bytes().to_vec(),
    );
    txn.put(Keyspace::Meta, table_key(name), encoded);
    Ok(def)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use catasql_core::Env;
    use catasql_storage::MemoryEngine;
    use catasql_transaction::TxnManager;

    use super::*;

    fn cols() -> Vec<Column> {
        vec![
            Column::new("id", DataType::Int8, false),
            Column::new("name", DataType::Text, true),
        ]
    }

    #[test]
    fn ddl_is_transactional() {
        let (env, _) = Env::sim(1, 0);
        let mgr = TxnManager::open(Arc::new(MemoryEngine::new()), env).unwrap();

        let mut t = mgr.begin();
        create_table(&mut t, "items", cols(), vec![0]).unwrap();
        assert!(
            get_table(&t, "items").unwrap().is_some(),
            "visible to itself"
        );
        drop(t); // rollback
        assert!(get_table(&mgr.begin(), "items").unwrap().is_none());

        let mut t = mgr.begin();
        let a = create_table(&mut t, "a", cols(), vec![0]).unwrap();
        let b = create_table(&mut t, "b", cols(), vec![0]).unwrap();
        t.commit().unwrap();
        assert_eq!((a.id, b.id), (FIRST_TABLE_ID, FIRST_TABLE_ID + 1));
        assert_eq!(get_table(&mgr.begin(), "b").unwrap(), Some(b));

        let mut t = mgr.begin();
        let err = create_table(&mut t, "a", cols(), vec![0]).unwrap_err();
        assert_eq!(err.state, SqlState::DUPLICATE_TABLE);
    }
}
