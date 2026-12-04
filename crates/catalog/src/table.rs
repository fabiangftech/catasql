use catasql_core::{Error, Result, SqlState};
use catasql_storage::codec::{self, KeyWriter, tag};
use serde::{Deserialize, Serialize};

use crate::types::{DataType, Value};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Column {
    pub name: String,
    pub data_type: DataType,
    pub nullable: bool,
}

impl Column {
    pub fn new(name: impl Into<String>, data_type: DataType, nullable: bool) -> Self {
        Self {
            name: name.into(),
            data_type,
            nullable,
        }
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
        })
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
