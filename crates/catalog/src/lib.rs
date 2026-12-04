//! Transactional metadata: tables, their columns, constraints and indexes.
//!
//! The catalog is stored as ordinary MVCC rows in the `meta` keyspace, so DDL
//! is transactional: a `CREATE TABLE` inside `BEGIN … ROLLBACK` leaves nothing
//! behind, and every transaction sees the schema of its own snapshot.
//!
//! Keys (tag `m`):
//! - `m ‖ "table" ‖ name` → postcard-encoded [`TableDef`] (with its indexes)
//! - `m ‖ "index" ‖ name` → name of the table that owns the index
//! - `m ‖ "next_table_id"` → `u32`, big-endian: the next table or index id
//! - `m ‖ "schema" ‖ name` → postcard-encoded [`SchemaDef`] (only `public`
//!   exists; the row is written the first time its privileges change)
//!
//! Tables and indexes share one namespace, as relations do in PostgreSQL.
//! Two concurrent DDL statements both update `next_table_id`, so the second
//! one to commit fails with `40001` and can be retried.
//!
//! **DDL vs. DML.** Statements that read a table definition call
//! [`depend_on_table`], so they fail with `40001` if a concurrent DDL
//! changes it before they commit. DDL that copies data (`CREATE INDEX`
//! backfill) validates the table's whole row range the same way.

pub mod acl;
mod table;
mod types;

use catasql_core::{Error, Result, SqlState};
use catasql_storage::codec::{KeyWriter, tag};
use catasql_storage::{Keyspace, KvEngine};
use catasql_transaction::Transaction;

pub use acl::{AclItem, Privileges};
use serde::{Deserialize, Serialize};
pub use table::{CheckConstraint, Column, IndexDef, TableDef};
pub use types::{DataType, Value};

/// First id handed out to a user table. Lower ids are reserved for system tables.
pub const FIRST_TABLE_ID: u32 = 1000;

fn table_key(name: &str) -> Vec<u8> {
    let mut w = KeyWriter::with_tag(tag::META);
    w.str("table").str(name);
    w.finish()
}

fn index_key(name: &str) -> Vec<u8> {
    let mut w = KeyWriter::with_tag(tag::META);
    w.str("index").str(name);
    w.finish()
}

fn table_prefix() -> Vec<u8> {
    let mut w = KeyWriter::with_tag(tag::META);
    w.str("table");
    w.finish()
}

fn schema_key(name: &str) -> Vec<u8> {
    let mut w = KeyWriter::with_tag(tag::META);
    w.str("schema").str(name);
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
        .map(|raw| decode_table(&raw))
        .transpose()
}

fn decode_table(raw: &[u8]) -> Result<TableDef> {
    postcard::from_bytes(raw).map_err(|e| Error::corrupted(format!("catalog table entry: {e}")))
}

/// Every table, in name order.
pub fn list_tables<E: KvEngine>(txn: &Transaction<E>) -> Result<Vec<TableDef>> {
    txn.scan_prefix(Keyspace::Meta, &table_prefix())?
        .into_iter()
        .map(|(_, raw)| decode_table(&raw))
        .collect()
}

/// Writes back a changed definition (owner or privileges).
pub fn update_table<E: KvEngine>(txn: &mut Transaction<E>, def: &TableDef) -> Result<()> {
    store_table(txn, def)
}

/// A schema: only `public` exists in v0.1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaDef {
    pub name: String,
    /// Empty: owned by the database owner, so only superusers manage it
    /// (PostgreSQL's `pg_database_owner`).
    pub owner: String,
    pub acl: Vec<AclItem>,
}

/// The only schema there is.
pub const PUBLIC_SCHEMA: &str = "public";

/// The `public` schema. Until its privileges change it has PostgreSQL 15+
/// defaults: `USAGE` for `PUBLIC`, and `CREATE` only for superusers.
pub fn get_schema<E: KvEngine>(txn: &Transaction<E>) -> Result<SchemaDef> {
    match txn.get(Keyspace::Meta, &schema_key(PUBLIC_SCHEMA))? {
        Some(raw) => postcard::from_bytes(&raw)
            .map_err(|e| Error::corrupted(format!("catalog schema entry: {e}"))),
        None => Ok(SchemaDef {
            name: PUBLIC_SCHEMA.to_owned(),
            owner: String::new(),
            acl: vec![AclItem {
                grantee: acl::PUBLIC.to_owned(),
                privileges: acl::USAGE,
            }],
        }),
    }
}

pub fn update_schema<E: KvEngine>(txn: &mut Transaction<E>, def: &SchemaDef) -> Result<()> {
    let encoded = postcard::to_stdvec(def).map_err(|e| Error::internal(e.to_string()))?;
    txn.put(Keyspace::Meta, schema_key(&def.name), encoded);
    Ok(())
}

/// What `CREATE TABLE` asks for. Constraint names are already resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct TableSpec {
    pub name: String,
    pub columns: Vec<Column>,
    /// Column positions, in key order.
    pub primary_key: Vec<usize>,
    /// `UNIQUE` constraints: name and column positions.
    pub uniques: Vec<(String, Vec<usize>)>,
    pub checks: Vec<CheckConstraint>,
}

/// Makes the commit of `txn` fail with `40001` if a concurrent transaction
/// changes (or drops) the definition of `table` before it commits.
pub fn depend_on_table<E: KvEngine>(txn: &mut Transaction<E>, table: &str) {
    txn.validate_key(Keyspace::Meta, &table_key(table));
}

/// Name of the table that owns index `name`.
pub fn index_owner<E: KvEngine>(txn: &Transaction<E>, name: &str) -> Result<Option<String>> {
    txn.get(Keyspace::Meta, &index_key(name))?
        .map(|raw| String::from_utf8(raw).map_err(|_| Error::corrupted("index owner is not UTF-8")))
        .transpose()
}

fn relation_exists<E: KvEngine>(txn: &Transaction<E>, name: &str) -> Result<bool> {
    Ok(get_table(txn, name)?.is_some() || index_owner(txn, name)?.is_some())
}

fn already_exists(name: &str) -> Error {
    Error::new(
        SqlState::DUPLICATE_TABLE,
        format!("relation \"{name}\" already exists"),
    )
}

fn allocate_id<E: KvEngine>(txn: &mut Transaction<E>) -> Result<u32> {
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
    txn.put(
        Keyspace::Meta,
        next_table_id_key(),
        next.to_be_bytes().to_vec(),
    );
    Ok(id)
}

fn store_table<E: KvEngine>(txn: &mut Transaction<E>, def: &TableDef) -> Result<()> {
    let encoded = postcard::to_stdvec(def).map_err(|e| Error::internal(e.to_string()))?;
    txn.put(Keyspace::Meta, table_key(&def.name), encoded);
    Ok(())
}

/// Creates a table, owned by `owner`, with its `UNIQUE` indexes. The new
/// table is empty, so no backfill is needed.
pub fn create_table<E: KvEngine>(
    txn: &mut Transaction<E>,
    spec: TableSpec,
    owner: &str,
) -> Result<TableDef> {
    if relation_exists(txn, &spec.name)? {
        return Err(already_exists(&spec.name));
    }
    let id = allocate_id(txn)?;
    let mut def = TableDef::new(id, spec.name, spec.columns, spec.primary_key)?;
    def.checks = spec.checks;
    def.owner = owner.to_owned();
    for (name, columns) in spec.uniques {
        if relation_exists(txn, &name)? || def.index(&name).is_some() || name == def.name {
            return Err(already_exists(&name));
        }
        def.check_indexable(&columns)?;
        let index = IndexDef {
            id: allocate_id(txn)?,
            name,
            columns,
            unique: true,
            constraint: true,
        };
        txn.put(
            Keyspace::Meta,
            index_key(&index.name),
            def.name.as_bytes().to_vec(),
        );
        def.indexes.push(index);
    }
    store_table(txn, &def)?;
    Ok(def)
}

/// Adds an index definition to `table`. The caller backfills the entries
/// and must validate the table's row range (see the module docs).
pub fn create_index<E: KvEngine>(
    txn: &mut Transaction<E>,
    table: &str,
    name: &str,
    columns: Vec<usize>,
    unique: bool,
) -> Result<(TableDef, IndexDef)> {
    if relation_exists(txn, name)? {
        return Err(already_exists(name));
    }
    let mut def = get_table(txn, table)?.ok_or_else(|| undefined_table(table))?;
    def.check_indexable(&columns)?;
    let index = IndexDef {
        id: allocate_id(txn)?,
        name: name.to_owned(),
        columns,
        unique,
        constraint: false,
    };
    def.indexes.push(index.clone());
    txn.put(Keyspace::Meta, index_key(name), table.as_bytes().to_vec());
    store_table(txn, &def)?;
    Ok((def, index))
}

/// Removes index `name` from its table's definition and returns both. The
/// caller deletes the entries.
pub fn drop_index<E: KvEngine>(
    txn: &mut Transaction<E>,
    name: &str,
) -> Result<Option<(TableDef, IndexDef)>> {
    let Some(table) = index_owner(txn, name)? else {
        return Ok(None);
    };
    let mut def = get_table(txn, &table)?
        .ok_or_else(|| Error::corrupted(format!("index {name} has no table")))?;
    let pos = def
        .indexes
        .iter()
        .position(|i| i.name == name)
        .ok_or_else(|| Error::corrupted(format!("index {name} missing from {table}")))?;
    if def.indexes[pos].constraint {
        return Err(Error::new(
            SqlState::new(b"2BP01"),
            format!(
                "cannot drop index {name} because constraint {name} on table {table} requires it"
            ),
        ));
    }
    let index = def.indexes.remove(pos);
    txn.delete(Keyspace::Meta, index_key(name));
    store_table(txn, &def)?;
    Ok(Some((def, index)))
}

/// Removes `table` and its indexes from the catalog and returns the old
/// definition. The caller deletes the rows and index entries.
pub fn drop_table<E: KvEngine>(txn: &mut Transaction<E>, table: &str) -> Result<Option<TableDef>> {
    let Some(def) = get_table(txn, table)? else {
        return Ok(None);
    };
    for index in &def.indexes {
        txn.delete(Keyspace::Meta, index_key(&index.name));
    }
    txn.delete(Keyspace::Meta, table_key(table));
    Ok(Some(def))
}

fn undefined_table(name: &str) -> Error {
    Error::new(
        SqlState::UNDEFINED_TABLE,
        format!("relation \"{name}\" does not exist"),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use catasql_core::Env;
    use catasql_storage::MemoryEngine;
    use catasql_transaction::TxnManager;

    use super::*;

    fn spec(name: &str) -> TableSpec {
        TableSpec {
            name: name.into(),
            columns: cols(),
            primary_key: vec![0],
            uniques: Vec::new(),
            checks: Vec::new(),
        }
    }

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
        create_table(&mut t, spec("items"), "owner").unwrap();
        assert!(
            get_table(&t, "items").unwrap().is_some(),
            "visible to itself"
        );
        drop(t); // rollback
        assert!(get_table(&mgr.begin(), "items").unwrap().is_none());

        let mut t = mgr.begin();
        let a = create_table(&mut t, spec("a"), "owner").unwrap();
        let b = create_table(&mut t, spec("b"), "owner").unwrap();
        t.commit().unwrap();
        assert_eq!((a.id, b.id), (FIRST_TABLE_ID, FIRST_TABLE_ID + 1));
        assert_eq!(get_table(&mgr.begin(), "b").unwrap(), Some(b));

        let mut t = mgr.begin();
        let err = create_table(&mut t, spec("a"), "owner").unwrap_err();
        assert_eq!(err.state, SqlState::DUPLICATE_TABLE);
    }

    #[test]
    fn indexes_share_the_relation_namespace() {
        let (env, _) = Env::sim(1, 0);
        let mgr = TxnManager::open(Arc::new(MemoryEngine::new()), env).unwrap();
        let mut t = mgr.begin();
        let mut s = spec("items");
        s.uniques.push(("items_name_key".into(), vec![1]));
        let def = create_table(&mut t, s, "owner").unwrap();
        assert_eq!(def.indexes[0].id, def.id + 1);
        assert_eq!(
            index_owner(&t, "items_name_key").unwrap().as_deref(),
            Some("items")
        );

        let (_, idx) = create_index(&mut t, "items", "by_name", vec![1], false).unwrap();
        assert!(!idx.unique);
        let err = create_index(&mut t, "items", "items", vec![1], false).unwrap_err();
        assert_eq!(err.state, SqlState::DUPLICATE_TABLE);
        let err = create_table(&mut t, spec("by_name"), "owner").unwrap_err();
        assert_eq!(err.state, SqlState::DUPLICATE_TABLE);

        // A constraint's index goes only with its table.
        assert_eq!(
            drop_index(&mut t, "items_name_key")
                .unwrap_err()
                .state
                .as_str(),
            "2BP01"
        );
        let (def, _) = drop_index(&mut t, "by_name").unwrap().unwrap();
        assert_eq!(def.indexes.len(), 1);
        assert!(drop_index(&mut t, "by_name").unwrap().is_none());

        let dropped = drop_table(&mut t, "items").unwrap().unwrap();
        assert_eq!(dropped.indexes.len(), 1);
        assert!(get_table(&t, "items").unwrap().is_none());
        assert!(index_owner(&t, "items_name_key").unwrap().is_none());
    }
}
