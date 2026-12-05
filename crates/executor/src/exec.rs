//! Executes plans inside one transaction.
//!
//! A row and its index entries are written in the same write set, so they
//! commit (or vanish) together. Constraints are checked row by row, as
//! PostgreSQL does for non-deferrable constraints: NOT NULL, then CHECK, then
//! the primary key and UNIQUE indexes. Every DML statement calls
//! [`catasql_catalog::depend_on_table`], so it fails with `40001` if a
//! concurrent DDL changes the table before it commits.

use std::sync::{Arc, Mutex};

use catasql_catalog::{DataType, IndexDef, TableDef, Value};
use catasql_core::{Error, Result, SqlState, Timestamp};
use catasql_parser::ast::Statement;
use catasql_planner::{Access, BoundCheck, CatalogReader, EvalContext, Plan, Scan, SelectPlan};
use catasql_security::Principal;
use catasql_storage::{Keyspace, KvEngine};
use catasql_transaction::Transaction;

use crate::Output;

pub(crate) struct TxnCatalog<'a, E: KvEngine>(pub(crate) &'a Transaction<E>);

impl<E: KvEngine> CatalogReader for TxnCatalog<'_, E> {
    fn table(&self, name: &str) -> Result<Option<TableDef>> {
        catasql_catalog::get_table(self.0, name)
    }

    fn relation_exists(&self, name: &str) -> Result<bool> {
        Ok(catasql_catalog::get_table(self.0, name)?.is_some()
            || catasql_catalog::index_owner(self.0, name)?.is_some())
    }
}

/// A prepared statement's generic plan and the catalog version it was
/// bound against (see [`Transaction::catalog_version`]). Like PostgreSQL's
/// plan cache, but invalidated by any catalog change.
#[derive(Debug, Clone, Default)]
pub(crate) struct PlanCache(Arc<Mutex<Option<Cached<Plan>>>>);

/// A value derived from the catalog, with the catalog version it reflects.
type Cached<T> = (Timestamp, Arc<T>);

/// A session's `current_user` privileges, valid while the catalog version
/// and the role name are unchanged.
#[derive(Debug, Default)]
pub(crate) struct PrincipalCache(Mutex<Option<Cached<Principal>>>);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Per-statement inputs from the session.
pub(crate) struct Context<'a> {
    pub(crate) identity: &'a crate::auth::Identity,
    pub(crate) principal: &'a PrincipalCache,
    pub(crate) database: &'a str,
    pub(crate) types: &'a [Option<DataType>],
    pub(crate) params: &'a [Value],
    /// Set for prepared statements: reuse the generic plan.
    pub(crate) plan_cache: Option<&'a PlanCache>,
    /// `READ ONLY` transaction: only queries may run.
    pub(crate) read_only: bool,
}

impl EvalContext for Context<'_> {
    fn user(&self) -> &str {
        &self.identity.current_user
    }
    fn session_user(&self) -> &str {
        &self.identity.session_user
    }
    fn database(&self) -> &str {
        self.database
    }
    fn param(&self, n: usize) -> Option<&Value> {
        self.params.get(n.checked_sub(1)?)
    }
}

/// The plan for `stmt`: a prepared statement reuses its generic plan while
/// the catalog version is unchanged; everything else is bound afresh.
fn plan_for<E: KvEngine>(
    txn: &Transaction<E>,
    stmt: &Statement,
    ctx: &Context<'_>,
) -> Result<Arc<Plan>> {
    let catalog = TxnCatalog(txn);
    // EXPLAIN shows the values, as PostgreSQL's custom plans do.
    let cache = ctx
        .plan_cache
        .filter(|_| !matches!(stmt, Statement::Explain { .. }));
    let Some(cache) = cache else {
        return catasql_planner::plan_with_params(stmt, &catalog, ctx.types, ctx.params)
            .map(Arc::new);
    };
    let version = txn.catalog_version();
    if let (Some(v), Some((cached, plan))) = (version, lock(&cache.0).as_ref())
        && *cached == v
    {
        return Ok(Arc::clone(plan));
    }
    match catasql_planner::plan_generic(stmt, &catalog, ctx.types)? {
        Some(plan) => {
            let plan = Arc::new(plan);
            if let Some(v) = version {
                *lock(&cache.0) = Some((v, Arc::clone(&plan)));
            }
            Ok(plan)
        }
        None => {
            catasql_planner::plan_with_params(stmt, &catalog, ctx.types, ctx.params).map(Arc::new)
        }
    }
}

/// `current_user`'s privileges, from the session cache when still valid.
fn principal_for<E: KvEngine>(txn: &Transaction<E>, ctx: &Context<'_>) -> Result<Arc<Principal>> {
    let version = txn.catalog_version();
    let name = &ctx.identity.current_user;
    if let (Some(v), Some((cached, p))) = (version, lock(&ctx.principal.0).as_ref())
        && *cached == v
        && p.name == *name
    {
        return Ok(Arc::clone(p));
    }
    let p = Arc::new(ctx.identity.principal(txn)?);
    if let Some(v) = version {
        *lock(&ctx.principal.0) = Some((v, Arc::clone(&p)));
    }
    Ok(p)
}

fn count_tag(verb: &str, n: u64) -> Output {
    Output::Command {
        tag: if verb == "INSERT" {
            format!("INSERT 0 {n}")
        } else {
            format!("{verb} {n}")
        },
        rows: n,
    }
}

fn read_only(what: &str) -> Error {
    Error::new(
        SqlState::READ_ONLY_SQL_TRANSACTION,
        format!("cannot execute {what} in a read-only transaction"),
    )
}

pub(crate) fn run<E: KvEngine>(
    txn: &mut Transaction<E>,
    stmt: &Statement,
    ctx: &Context<'_>,
) -> Result<Output> {
    if let Some(tag) = crate::auth::dcl_tag(stmt) {
        if ctx.read_only {
            return Err(read_only(tag));
        }
        return crate::auth::execute(txn, stmt, ctx.identity);
    }
    let plan = plan_for(txn, stmt, ctx)?;
    if ctx.read_only {
        let what = match &*plan {
            Plan::Select(_) | Plan::Explain { .. } => None,
            Plan::CreateTable { .. } => Some("CREATE TABLE"),
            Plan::CreateIndex { .. } => Some("CREATE INDEX"),
            Plan::DropTable { .. } => Some("DROP TABLE"),
            Plan::DropIndex { .. } => Some("DROP INDEX"),
            Plan::Insert { .. } => Some("INSERT"),
            Plan::Update { .. } => Some("UPDATE"),
            Plan::Delete { .. } => Some("DELETE"),
        };
        if let Some(what) = what {
            return Err(read_only(what));
        }
    }
    let principal = principal_for(txn, ctx)?;
    crate::auth::check_plan(txn, &principal, &plan)?;
    match &*plan {
        Plan::CreateTable {
            spec,
            if_not_exists,
        } => {
            if !(*if_not_exists && TxnCatalog(txn).relation_exists(&spec.name)?) {
                catasql_catalog::create_table(txn, spec.clone(), &principal.name)?;
            }
            Ok(Output::command("CREATE TABLE"))
        }
        Plan::CreateIndex {
            table,
            name,
            columns,
            unique,
            if_not_exists,
        } => {
            if !(*if_not_exists && TxnCatalog(txn).relation_exists(name)?) {
                create_index(txn, table, name, columns.clone(), *unique)?;
            }
            Ok(Output::command("CREATE INDEX"))
        }
        Plan::DropTable { names, if_exists } => {
            for name in names {
                drop_table(txn, name, *if_exists)?;
            }
            Ok(Output::command("DROP TABLE"))
        }
        Plan::DropIndex { names, if_exists } => {
            for name in names {
                drop_index(txn, name, *if_exists)?;
            }
            Ok(Output::command("DROP INDEX"))
        }
        Plan::Insert {
            table,
            rows,
            checks,
        } => {
            catasql_catalog::depend_on_table(txn, &table.name);
            let count = rows.len() as u64;
            for exprs in rows {
                let row = exprs
                    .iter()
                    .map(|e| e.eval(&[], ctx))
                    .collect::<Result<Vec<_>>>()?;
                validate(table, &row, checks, ctx)?;
                insert_row(txn, table, &row)?;
            }
            Ok(count_tag("INSERT", count))
        }
        Plan::Update {
            scan,
            assignments,
            checks,
        } => {
            catasql_catalog::depend_on_table(txn, &scan.table.name);
            // Collect first: rows written by this statement are not revisited.
            let matched = fetch(txn, scan, ctx)?;
            let count = matched.len() as u64;
            let table = &scan.table;
            for (key, old) in matched {
                let mut new = old.clone();
                for (pos, e) in assignments {
                    new[*pos] = e.eval(&old, ctx)?;
                }
                validate(table, &new, checks, ctx)?;
                update_row(txn, table, &key, &old, &new)?;
            }
            Ok(count_tag("UPDATE", count))
        }
        Plan::Delete { scan } => {
            catasql_catalog::depend_on_table(txn, &scan.table.name);
            let matched = fetch(txn, scan, ctx)?;
            let count = matched.len() as u64;
            for (key, row) in matched {
                delete_row(txn, &scan.table, &key, &row)?;
            }
            Ok(count_tag("DELETE", count))
        }
        Plan::Select(plan) => select(txn, plan, ctx),
        Plan::Explain { plan, analyze } => {
            let counts = match (&**plan, *analyze) {
                (Plan::Select(s), true) => {
                    let mut runner = crate::query::Runner {
                        txn,
                        ctx,
                        counts: Some(Vec::new()),
                    };
                    runner.rows(&s.root)?;
                    runner.counts
                }
                _ => None,
            };
            let rows = catasql_planner::explain(plan, counts.as_deref())
                .into_iter()
                .map(|line| vec![Value::Text(line)])
                .collect();
            Ok(Output::Rows {
                columns: catasql_planner::explain_columns(),
                rows,
            })
        }
    }
}

// ---------------------------------------------------------------- reads

/// Rows of `scan`, with their keys, that satisfy its filter.
pub(crate) fn fetch<E: KvEngine>(
    txn: &Transaction<E>,
    scan: &Scan,
    ctx: &dyn EvalContext,
) -> Result<Vec<(Vec<u8>, Vec<Value>)>> {
    let table = &scan.table;
    let candidates: Vec<(Vec<u8>, Vec<u8>)> = match &scan.access {
        Access::Empty => Vec::new(),
        Access::Get(pk) => match catasql_planner::key_values(pk, ctx)? {
            None => Vec::new(),
            Some(pk) => {
                let key = table.row_key(&pk)?;
                txn.get(Keyspace::Rows, &key)?
                    .map(|raw| (key, raw))
                    .into_iter()
                    .collect()
            }
        },
        Access::Index { index, values } => {
            let Some(values) = catasql_planner::key_values(values, ctx)? else {
                return Ok(Vec::new());
            };
            let entries = txn.scan_prefix(Keyspace::Index, &index.lookup_prefix(&values)?)?;
            let mut rows = Vec::with_capacity(entries.len());
            for (_, row_key) in entries {
                let raw = txn.get(Keyspace::Rows, &row_key)?.ok_or_else(|| {
                    Error::corrupted(format!("index {} points to a missing row", index.name))
                })?;
                rows.push((row_key, raw));
            }
            rows
        }
        Access::Scan => txn.scan_prefix(Keyspace::Rows, &table.row_prefix())?,
    };
    let mut out = Vec::with_capacity(candidates.len());
    for (key, raw) in candidates {
        let row = table.decode_row(&raw)?;
        let keep = match &scan.filter {
            None => true,
            Some(f) => f.holds(&row, ctx)?,
        };
        if keep {
            out.push((key, row));
        }
    }
    Ok(out)
}

fn select<E: KvEngine>(
    txn: &Transaction<E>,
    plan: &SelectPlan,
    ctx: &dyn EvalContext,
) -> Result<Output> {
    let rows = crate::query::Runner {
        txn,
        ctx,
        counts: None,
    }
    .rows(&plan.root)?;
    Ok(Output::Rows {
        columns: plan.columns.clone(),
        rows,
    })
}

// ---------------------------------------------------------------- writes

fn validate(
    table: &TableDef,
    row: &[Value],
    checks: &[BoundCheck],
    ctx: &dyn EvalContext,
) -> Result<()> {
    for (col, value) in table.columns.iter().zip(row) {
        if value.is_null() && !col.nullable {
            return Err(Error::new(
                SqlState::NOT_NULL_VIOLATION,
                format!(
                    "null value in column \"{}\" of relation \"{}\" violates not-null constraint",
                    col.name, table.name
                ),
            ));
        }
    }
    for check in checks {
        if check.expr.eval(row, ctx)? == Value::Bool(false) {
            return Err(Error::new(
                SqlState::CHECK_VIOLATION,
                format!(
                    "new row for relation \"{}\" violates check constraint \"{}\"",
                    table.name, check.name
                ),
            ));
        }
    }
    Ok(())
}

fn duplicate(constraint: &str) -> Error {
    Error::new(
        SqlState::UNIQUE_VIOLATION,
        format!("duplicate key value violates unique constraint \"{constraint}\""),
    )
}

fn add_index_entry<E: KvEngine>(
    txn: &mut Transaction<E>,
    index: &IndexDef,
    row: &[Value],
    row_key: &[u8],
) -> Result<()> {
    let (entry, enforced) = index.entry(row, row_key)?;
    if enforced && txn.get(Keyspace::Index, &entry)?.is_some() {
        return Err(duplicate(&index.name));
    }
    txn.put(Keyspace::Index, entry, row_key.to_vec());
    Ok(())
}

fn insert_row<E: KvEngine>(
    txn: &mut Transaction<E>,
    table: &TableDef,
    row: &[Value],
) -> Result<()> {
    let key = table.row_key_of(row)?;
    if txn.get(Keyspace::Rows, &key)?.is_some() {
        return Err(duplicate(&table.pk_constraint()));
    }
    txn.put(Keyspace::Rows, key.clone(), TableDef::encode_row(row)?);
    for index in &table.indexes {
        add_index_entry(txn, index, row, &key)?;
    }
    Ok(())
}

fn update_row<E: KvEngine>(
    txn: &mut Transaction<E>,
    table: &TableDef,
    old_key: &[u8],
    old: &[Value],
    new: &[Value],
) -> Result<()> {
    let new_key = table.row_key_of(new)?;
    if new_key != old_key {
        txn.delete(Keyspace::Rows, old_key.to_vec());
        if txn.get(Keyspace::Rows, &new_key)?.is_some() {
            return Err(duplicate(&table.pk_constraint()));
        }
    }
    // Always write a new version, even if nothing changed: a concurrent
    // update of the same row must conflict (first committer wins).
    txn.put(Keyspace::Rows, new_key.clone(), TableDef::encode_row(new)?);
    for index in &table.indexes {
        let (old_entry, _) = index.entry(old, old_key)?;
        let (new_entry, _) = index.entry(new, &new_key)?;
        if old_entry == new_entry && old_key == new_key {
            continue;
        }
        txn.delete(Keyspace::Index, old_entry);
        add_index_entry(txn, index, new, &new_key)?;
    }
    Ok(())
}

fn delete_row<E: KvEngine>(
    txn: &mut Transaction<E>,
    table: &TableDef,
    key: &[u8],
    row: &[Value],
) -> Result<()> {
    txn.delete(Keyspace::Rows, key.to_vec());
    for index in &table.indexes {
        let (entry, _) = index.entry(row, key)?;
        txn.delete(Keyspace::Index, entry);
    }
    Ok(())
}

// ---------------------------------------------------------------- DDL

fn create_index<E: KvEngine>(
    txn: &mut Transaction<E>,
    table: &str,
    name: &str,
    columns: Vec<usize>,
    unique: bool,
) -> Result<()> {
    let (def, index) = catasql_catalog::create_index(txn, table, name, columns, unique)?;
    // The backfill reads this snapshot: a row committed concurrently would
    // be missed, so such a commit makes this one fail instead.
    txn.validate_prefix(Keyspace::Rows, &def.row_prefix());
    for (row_key, raw) in txn.scan_prefix(Keyspace::Rows, &def.row_prefix())? {
        let row = def.decode_row(&raw)?;
        add_index_entry(txn, &index, &row, &row_key).map_err(|e| {
            if e.state == SqlState::UNIQUE_VIOLATION {
                Error::new(
                    SqlState::UNIQUE_VIOLATION,
                    format!("could not create unique index \"{name}\""),
                )
            } else {
                e
            }
        })?;
    }
    Ok(())
}

fn delete_prefix<E: KvEngine>(txn: &mut Transaction<E>, ks: Keyspace, prefix: &[u8]) -> Result<()> {
    txn.validate_prefix(ks, prefix);
    for (key, _) in txn.scan_prefix(ks, prefix)? {
        txn.delete(ks, key);
    }
    Ok(())
}

fn wrong_object(name: &str, kind: &str) -> Error {
    Error::new(SqlState::new(b"42809"), format!("\"{name}\" is not {kind}"))
}

fn drop_table<E: KvEngine>(txn: &mut Transaction<E>, name: &str, if_exists: bool) -> Result<()> {
    match catasql_catalog::drop_table(txn, name)? {
        Some(def) => {
            delete_prefix(txn, Keyspace::Rows, &def.row_prefix())?;
            for index in &def.indexes {
                delete_prefix(txn, Keyspace::Index, &index.prefix())?;
            }
            Ok(())
        }
        None if catasql_catalog::index_owner(txn, name)?.is_some() => {
            Err(wrong_object(name, "a table"))
        }
        None if if_exists => Ok(()),
        None => Err(Error::new(
            SqlState::UNDEFINED_TABLE,
            format!("table \"{name}\" does not exist"),
        )),
    }
}

fn drop_index<E: KvEngine>(txn: &mut Transaction<E>, name: &str, if_exists: bool) -> Result<()> {
    match catasql_catalog::drop_index(txn, name)? {
        Some((_, index)) => delete_prefix(txn, Keyspace::Index, &index.prefix()),
        None if catasql_catalog::get_table(txn, name)?.is_some() => {
            Err(wrong_object(name, "an index"))
        }
        None if if_exists => Ok(()),
        None => Err(Error::new(
            SqlState::UNDEFINED_OBJECT,
            format!("index \"{name}\" does not exist"),
        )),
    }
}
