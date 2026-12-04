//! Binder and planner: AST → [`Plan`], resolved against the catalog.
//!
//! v0.1 step 3 covers `CREATE TABLE`, `INSERT … VALUES` and single-table
//! `SELECT` with `col = literal` predicates joined by `AND`. When those
//! predicates fix every primary key column, the plan is a point lookup;
//! otherwise it is a full scan plus filter. Anything else returns `0A000`.
//! Expressions, joins, ordering and aggregates arrive in step 7.

mod bind;
mod literal;
mod params;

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
    /// `SELECT …` without FROM: one row.
    Values {
        columns: Vec<(String, DataType)>,
        row: Vec<Scalar>,
    },
}

/// A value computed at execution time.
#[derive(Debug, Clone, PartialEq)]
pub enum Scalar {
    Const(Value),
    Version,
    CurrentDatabase,
    CurrentSchema,
    CurrentUser,
}

/// What Describe reports for a statement.
#[derive(Debug, Clone, PartialEq)]
pub struct Described {
    /// Type of each parameter, `$1` first.
    pub params: Vec<DataType>,
    /// Result columns, or `None` for statements that return no rows.
    pub columns: Option<Vec<(String, DataType)>>,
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

/// Binds one statement without parameters. Transaction control and
/// `SET`/`SHOW` are handled by the session and never reach the planner.
pub fn plan(stmt: &Statement, catalog: &dyn CatalogReader) -> Result<Plan> {
    plan_with_params(stmt, catalog, &[], &[])
}

/// Binds one statement with parameter values. `types` are the parameter
/// types reported by [`describe`] (or declared by the client).
pub fn plan_with_params(
    stmt: &Statement,
    catalog: &dyn CatalogReader,
    types: &[Option<DataType>],
    values: &[Value],
) -> Result<Plan> {
    bind::statement(stmt, catalog, &mut params::Params::bind(types, values))
}

/// Infers parameter types and result columns (Parse/Describe). `declared`
/// holds the types the client fixed; the rest come from context.
pub fn describe(
    stmt: &Statement,
    catalog: &dyn CatalogReader,
    declared: &[Option<DataType>],
) -> Result<Described> {
    let mut params = params::Params::infer(declared);
    let plan = bind::statement(stmt, catalog, &mut params)?;
    let columns = match plan {
        Plan::Select(s) => Some(
            s.output
                .iter()
                .map(|c| (c.name.clone(), c.data_type))
                .collect(),
        ),
        Plan::Values { columns, .. } => Some(columns),
        Plan::CreateTable { .. } | Plan::Insert { .. } => None,
    };
    Ok(Described {
        params: params.finish()?,
        columns,
    })
}
