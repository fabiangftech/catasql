//! Binder and planner: AST → [`Plan`], resolved against the catalog.
//!
//! v0.1 step 3 covers `CREATE TABLE`, `INSERT … VALUES` and single-table
//! `SELECT` with `col = literal` predicates joined by `AND`. When those
//! predicates fix every primary key column, the plan is a point lookup;
//! otherwise it is a full scan plus filter. Anything else returns `0A000`.
//! Expressions, joins, ordering and aggregates arrive in step 7.

mod bind;
mod literal;

use catasql_catalog::{Column, DataType, TableDef, Value};
use catasql_core::Result;
use catasql_parser::ast::Statement;

/// Read access to the catalog, as seen by the current transaction.
pub trait CatalogReader {
    fn table(&self, name: &str) -> Result<Option<TableDef>>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    CreateTable {
        name: String,
        columns: Vec<Column>,
        primary_key: Vec<usize>,
        if_not_exists: bool,
    },
    /// Rows are complete (column order), coerced and NOT NULL-checked.
    Insert {
        table: TableDef,
        rows: Vec<Vec<Value>>,
    },
    Select(SelectPlan),
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectPlan {
    pub table: TableDef,
    pub output: Vec<OutputColumn>,
    pub access: Access,
    /// Conjunction of `column == value`, applied to every fetched row.
    pub filter: Vec<(usize, Value)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutputColumn {
    pub name: String,
    pub index: usize,
    pub data_type: DataType,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Access {
    /// Point lookup by primary key values, in key order.
    Get(Vec<Value>),
    /// Full table scan in primary key order.
    Scan,
    /// The predicate can never be true (for example `col = NULL`).
    Empty,
}

/// Binds one statement. Transaction control (`BEGIN`, `COMMIT`, `ROLLBACK`)
/// is handled by the session and never reaches the planner.
pub fn plan(stmt: &Statement, catalog: &dyn CatalogReader) -> Result<Plan> {
    bind::statement(stmt, catalog)
}
