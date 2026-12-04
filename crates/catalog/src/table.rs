use catasql_core::{Error, Result, SqlState};
use catasql_storage::codec::{self, KeyWriter, tag};
use serde::{Deserialize, Serialize};

use crate::acl::AclItem;
use crate::types::{DataType, Value};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Column {
    pub name: String,
    pub data_type: DataType,
    pub nullable: bool,
    /// `DEFAULT` expression as SQL text; the planner binds it when needed.
    pub default: Option<String>,
}

impl Column {
    pub fn new(name: impl Into<String>, data_type: DataType, nullable: bool) -> Self {
        Self {
            name: name.into(),
            data_type,
            nullable,
            default: None,
        }
    }
}

/// A `CHECK` constraint. The expression is stored as SQL text and bound by
/// the planner against the table; a row violates it only when it evaluates
/// to `false` (`NULL` passes, as in PostgreSQL).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckConstraint {
    pub name: String,
    pub expr: String,
}

/// A secondary B-tree index (an ordered range of keys in the `index`
/// keyspace). Every entry's value is the row key it points to.
///
/// - unique, no NULL in the indexed values: `u ‖ id ‖ values`
/// - unique with a NULL (never conflicts): `u ‖ id ‖ values ‖ row key`
/// - non-unique: `i ‖ id ‖ values ‖ row key`
///
/// Each value is a marker byte (`0x01` value, `0x02` NULL, so NULLs sort
/// last as in PostgreSQL) followed by its memcomparable encoding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexDef {
    pub id: u32,
    pub name: String,
    /// Column positions, in key order.
    pub columns: Vec<usize>,
    pub unique: bool,
    /// Created by a `UNIQUE` constraint (dropped only with its table).
    pub constraint: bool,
}

const VALUE_MARKER: u8 = 0x01;
const NULL_MARKER: u8 = 0x02;

fn write_key_value(w: &mut KeyWriter, v: &Value) -> Result<()> {
    match v {
        Value::Null => {
            w.tag(NULL_MARKER);
        }
        Value::Int(i) => {
            w.tag(VALUE_MARKER).i64(*i);
        }
        Value::Text(s) => {
            w.tag(VALUE_MARKER).str(s);
        }
        Value::Bool(b) => {
            w.tag(VALUE_MARKER).tag(u8::from(*b));
        }
        Value::Float(_) => return Err(Error::internal("float in index key")),
    }
    Ok(())
}

impl IndexDef {
    fn tag(&self) -> u8 {
        if self.unique { tag::UNIQUE } else { tag::INDEX }
    }

    /// Every entry of this index starts with this prefix.
    pub fn prefix(&self) -> Vec<u8> {
        let mut w = KeyWriter::with_tag(self.tag());
        w.u32(self.id);
        w.finish()
    }

    /// Prefix of the entries whose leading columns equal `values` (non-NULL,
    /// already converted to the column types).
    pub fn lookup_prefix(&self, values: &[Value]) -> Result<Vec<u8>> {
        let mut w = KeyWriter::with_tag(self.tag());
        w.u32(self.id);
        for v in values {
            write_key_value(&mut w, v)?;
        }
        Ok(w.finish())
    }

    /// The entry for `row` (stored at `row_key`). Returns the key and whether
    /// it takes part in uniqueness (unique index, no NULL values).
    pub fn entry(&self, row: &[Value], row_key: &[u8]) -> Result<(Vec<u8>, bool)> {
        let mut w = KeyWriter::with_tag(self.tag());
        w.u32(self.id);
        let mut has_null = false;
        for &c in &self.columns {
            has_null |= row[c].is_null();
            write_key_value(&mut w, &row[c])?;
        }
        let enforced = self.unique && !has_null;
        if !enforced {
            w.bytes(row_key);
        }
        Ok((w.finish(), enforced))
    }

    /// The indexed values of `row`, in key order.
    pub fn values_of<'r>(&self, row: &'r [Value]) -> Vec<&'r Value> {
        self.columns.iter().map(|&c| &row[c]).collect()
    }
}

/// A table definition. Rows live at `t ‖ id ‖ pk` in the `rows` keyspace
/// (the MVCC layer appends `~commit_ts`) and are postcard-encoded
/// `Vec<Value>` in column order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableDef {
    pub id: u32,
    pub name: String,
    pub columns: Vec<Column>,
    /// Column positions, in key order.
    pub primary_key: Vec<usize>,
    pub checks: Vec<CheckConstraint>,
    pub indexes: Vec<IndexDef>,
    /// Role that owns the table: it holds every privilege on it, and only
    /// it (or a superuser) can alter, drop or grant on it.
    pub owner: String,
    /// Privileges granted to other roles.
    pub acl: Vec<AclItem>,
}

impl TableDef {
    /// Validates and builds a definition. Primary key columns become NOT NULL.
    pub fn new(
        id: u32,
        name: String,
        mut columns: Vec<Column>,
        primary_key: Vec<usize>,
    ) -> Result<Self> {
        for (i, c) in columns.iter().enumerate() {
            if columns[..i].iter().any(|o| o.name == c.name) {
                return Err(Error::new(
                    SqlState::DUPLICATE_COLUMN,
                    format!("column \"{}\" specified more than once", c.name),
                ));
            }
        }
        if primary_key.is_empty() {
            return Err(Error::new(
                SqlState::FEATURE_NOT_SUPPORTED,
                format!("table \"{name}\" needs a PRIMARY KEY (tables without one arrive later)"),
            ));
        }
        for &i in &primary_key {
            let col = columns
                .get_mut(i)
                .ok_or_else(|| Error::internal("primary key column out of range"))?;
            if !col.data_type.is_keyable() {
                return Err(Error::new(
                    SqlState::FEATURE_NOT_SUPPORTED,
                    format!("type {} cannot be part of a primary key yet", col.data_type),
                ));
            }
            col.nullable = false;
        }
        Ok(Self {
            id,
            name,
            columns,
            primary_key,
            checks: Vec::new(),
            indexes: Vec::new(),
            owner: String::new(),
            acl: Vec::new(),
        })
    }

    /// Checks that `columns` can be indexed.
    pub fn check_indexable(&self, columns: &[usize]) -> Result<()> {
        for &c in columns {
            let col = self
                .columns
                .get(c)
                .ok_or_else(|| Error::internal("index column out of range"))?;
            if !col.data_type.is_keyable() {
                return Err(Error::new(
                    SqlState::FEATURE_NOT_SUPPORTED,
                    format!("type {} cannot be indexed yet", col.data_type),
                ));
            }
        }
        Ok(())
    }

    pub fn index(&self, name: &str) -> Option<&IndexDef> {
        self.indexes.iter().find(|i| i.name == name)
    }

    pub fn column_index(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c.name == name)
    }

    /// Name of the implicit primary key constraint, as PostgreSQL names it.
    pub fn pk_constraint(&self) -> String {
        format!("{}_pkey", self.name)
    }

    /// Prefix shared by every row of the table: `t ‖ id`.
    pub fn row_prefix(&self) -> Vec<u8> {
        let mut w = KeyWriter::with_tag(tag::ROW);
        w.u32(self.id);
        w.finish()
    }

    /// Logical row key from primary key values (in key order).
    pub fn row_key(&self, pk: &[Value]) -> Result<Vec<u8>> {
        let mut w = KeyWriter::new();
        for v in pk {
            match v {
                Value::Int(i) => w.i64(*i),
                Value::Text(s) => w.str(s),
                Value::Bool(b) => w.tag(u8::from(*b)),
                Value::Null => return Err(Error::internal("NULL in primary key")),
                Value::Float(_) => return Err(Error::internal("float in primary key")),
            };
        }
        Ok(codec::row_prefix(self.id, &w.finish()))
    }

    /// Logical row key of a full row.
    pub fn row_key_of(&self, row: &[Value]) -> Result<Vec<u8>> {
        let pk: Vec<Value> = self.primary_key.iter().map(|&i| row[i].clone()).collect();
        self.row_key(&pk)
    }

    pub fn encode_row(row: &[Value]) -> Result<Vec<u8>> {
        postcard::to_stdvec(row).map_err(|e| Error::internal(format!("encode row: {e}")))
    }

    pub fn decode_row(&self, raw: &[u8]) -> Result<Vec<Value>> {
        let row: Vec<Value> = postcard::from_bytes(raw)
            .map_err(|e| Error::corrupted(format!("row of {}: {e}", self.name)))?;
        if row.len() != self.columns.len() {
            return Err(Error::corrupted(format!(
                "row of {} has {} values, expected {}",
                self.name,
                row.len(),
                self.columns.len()
            )));
        }
        Ok(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(unique: bool) -> IndexDef {
        IndexDef {
            id: 7,
            name: "idx".into(),
            columns: vec![1],
            unique,
            constraint: false,
        }
    }

    #[test]
    fn index_entries_order_and_uniqueness() {
        let idx = index(true);
        let entry = |v: Value| idx.entry(&[Value::Int(1), v], b"rowkey").unwrap();
        let (a, a_enforced) = entry(Value::Text("a".into()));
        let (ab, _) = entry(Value::Text("ab".into()));
        let (null, null_enforced) = entry(Value::Null);
        assert!(a_enforced && !null_enforced, "NULLs never conflict");
        assert!(a < ab && ab < null, "values sort before NULL");
        // A lookup for "a" matches only "a", not "ab".
        let prefix = idx.lookup_prefix(&[Value::Text("a".into())]).unwrap();
        assert_eq!(prefix, a);
        assert!(!ab.starts_with(&prefix));

        let plain = index(false);
        let (k1, enforced) = plain.entry(&[Value::Int(1), Value::Int(5)], b"r1").unwrap();
        let (k2, _) = plain.entry(&[Value::Int(1), Value::Int(5)], b"r2").unwrap();
        assert!(
            !enforced && k1 != k2,
            "non-unique entries carry the row key"
        );
        assert!(k1.starts_with(&plain.lookup_prefix(&[Value::Int(5)]).unwrap()));
        assert!(plain.prefix() != idx.prefix());
    }
}
