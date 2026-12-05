//! Binder and planner: AST → [`Plan`], resolved against the catalog.
//!
//! Covers DDL (`CREATE TABLE` with `PRIMARY KEY`/`UNIQUE`/`CHECK`/`DEFAULT`,
//! `CREATE INDEX`, `DROP TABLE`/`INDEX`), `INSERT … VALUES`, `UPDATE`,
//! `DELETE`, `SELECT` and `EXPLAIN`.
//!
//! - Scalar expressions are typed [`Expr`]s.
//! - A table is read by primary key lookup, by index lookup on the leading
//!   index columns fixed by `col = constant`, or by a full scan; the filter
//!   is always re-applied.
//! - `SELECT` becomes a tree of [`Node`]s: scans, hash and nested-loop
//!   joins (inner, left, right, full), aggregation, `DISTINCT`, sorting and
//!   `LIMIT` (see `query.rs`).
//!
//! Anything else returns `0A000`.

mod bind;
mod explain;
mod expr;
mod literal;
mod node;
mod params;
mod query;

use catasql_catalog::{DataType, IndexDef, TableDef, TableSpec, Value};
use catasql_core::Result;
use catasql_parser::ast::Statement;

pub use bind::{ident, key_values, object_name};
pub use explain::explain;
pub use expr::{ArithOp, CmpOp, EvalContext, Expr, NoSession, SessionFn, compare};
pub use node::{AggFunc, Aggregate, JoinKind, Node, SortKey};

/// Read access to the catalog, as seen by the current transaction.
pub trait CatalogReader {
    fn table(&self, name: &str) -> Result<Option<TableDef>>;
    /// Whether a table or index called `name` exists.
    fn relation_exists(&self, name: &str) -> Result<bool>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    CreateTable {
        spec: TableSpec,
        if_not_exists: bool,
    },
    CreateIndex {
        table: String,
        name: String,
        columns: Vec<usize>,
        unique: bool,
        if_not_exists: bool,
    },
    DropTable {
        names: Vec<String>,
        if_exists: bool,
    },
    DropIndex {
        names: Vec<String>,
        if_exists: bool,
    },
    /// One expression per column (in column order), defaults filled in and
    /// already converted to the column types.
    Insert {
        table: TableDef,
        rows: Vec<Vec<Expr>>,
        checks: Vec<BoundCheck>,
    },
    /// `assignments` are evaluated against the old row.
    Update {
        scan: Scan,
        assignments: Vec<(usize, Expr)>,
        checks: Vec<BoundCheck>,
    },
    Delete {
        scan: Scan,
    },
    Select(SelectPlan),
    /// `EXPLAIN [ANALYZE] <statement>`.
    Explain {
        plan: Box<Plan>,
        analyze: bool,
    },
}

/// A `CHECK` constraint bound to its table's columns.
#[derive(Debug, Clone, PartialEq)]
pub struct BoundCheck {
    pub name: String,
    pub expr: Expr,
}

/// Rows of one table that satisfy `filter`.
#[derive(Debug, Clone, PartialEq)]
pub struct Scan {
    pub table: TableDef,
    pub access: Access,
    /// Applied to every fetched row (`None` = all rows).
    pub filter: Option<Expr>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Access {
    /// Point lookup by primary key values, in key order. Each value is an
    /// [`Expr::Const`] or an [`Expr::Param`]; see [`key_values`].
    Get(Vec<Expr>),
    /// Entries of `index` whose leading columns equal `values`.
    Index { index: IndexDef, values: Vec<Expr> },
    /// Full table scan in primary key order.
    Scan,
    /// The predicate can never be true (for example `col = NULL`).
    Empty,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectPlan {
    pub root: Node,
    /// Name and type of each result column.
    pub columns: Vec<(String, DataType)>,
}

/// The single result column of `EXPLAIN`.
pub fn explain_columns() -> Vec<(String, DataType)> {
    vec![("QUERY PLAN".to_owned(), DataType::Text)]
}

/// What Describe reports for a statement.
#[derive(Debug, Clone, PartialEq)]
pub struct Described {
    /// Type of each parameter, `$1` first.
    pub params: Vec<DataType>,
    /// Result columns, or `None` for statements that return no rows.
    pub columns: Option<Vec<(String, DataType)>>,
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

/// Binds a statement into a generic plan for a prepared statement: each `$n`
/// stays an [`Expr::Param`], evaluated with the values of each execution
/// (see [`EvalContext::param`]). `None` if the statement needs parameter
/// values while planning (`LIMIT $1`); plan it with [`plan_with_params`].
///
/// The plan embeds catalog definitions: it is valid only while the catalog
/// it was bound against is unchanged.
pub fn plan_generic(
    stmt: &Statement,
    catalog: &dyn CatalogReader,
    types: &[Option<DataType>],
) -> Result<Option<Plan>> {
    let mut params = params::Params::generic(types);
    let plan = bind::statement(stmt, catalog, &mut params)?;
    Ok((!params.needs_values).then_some(plan))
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
    let columns = match &plan {
        Plan::Select(s) => Some(s.columns.clone()),
        Plan::Explain { .. } => Some(explain_columns()),
        _ => None,
    };
    Ok(Described {
        params: params.finish()?,
        columns,
    })
}
