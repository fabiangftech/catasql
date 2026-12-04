use catasql_catalog::{DataType, TableDef, Value};
use catasql_core::{Error, Result, SqlState};
use catasql_parser::ast::Statement;
use catasql_planner::{Access, CatalogReader, Plan, Scalar, SelectPlan};
use catasql_storage::{Keyspace, KvEngine};
use catasql_transaction::Transaction;

use crate::Output;

pub(crate) struct TxnCatalog<'a, E: KvEngine>(pub(crate) &'a Transaction<E>);

/// Per-statement inputs from the session.
pub(crate) struct Context<'a> {
    pub(crate) user: &'a str,
    pub(crate) database: &'a str,
    pub(crate) types: &'a [Option<DataType>],
    pub(crate) params: &'a [Value],
}

impl<E: KvEngine> CatalogReader for TxnCatalog<'_, E> {
    fn table(&self, name: &str) -> Result<Option<TableDef>> {
        catasql_catalog::get_table(self.0, name)
    }
}

pub(crate) fn run<E: KvEngine>(
    txn: &mut Transaction<E>,
    stmt: &Statement,
    ctx: &Context<'_>,
) -> Result<Output> {
    let plan = catasql_planner::plan_with_params(stmt, &TxnCatalog(txn), ctx.types, ctx.params)?;
    match plan {
        Plan::CreateTable {
            name,
            columns,
            primary_key,
            if_not_exists,
        } => {
            if !(if_not_exists && catasql_catalog::get_table(txn, &name)?.is_some()) {
                catasql_catalog::create_table(txn, &name, columns, primary_key)?;
            }
            Ok(Output::command("CREATE TABLE"))
        }
        Plan::Insert { table, rows } => {
            let count = rows.len() as u64;
            for row in rows {
                let key = table.row_key_of(&row)?;
                if txn.get(Keyspace::Rows, &key)?.is_some() {
                    return Err(Error::new(
                        SqlState::UNIQUE_VIOLATION,
                        format!(
                            "duplicate key value violates unique constraint \"{}\"",
                            table.pk_constraint()
                        ),
                    ));
                }
                txn.put(Keyspace::Rows, key, TableDef::encode_row(&row)?);
            }
            Ok(Output::Command {
                tag: format!("INSERT 0 {count}"),
                rows: count,
            })
        }
        Plan::Select(plan) => select(txn, &plan),
        Plan::Values { columns, row } => Ok(Output::Rows {
            columns,
            rows: vec![
                row.into_iter()
                    .map(|s| match s {
                        Scalar::Const(v) => v,
                        Scalar::Version => Value::Text(format!(
                            "PostgreSQL {} on CataSQL",
                            crate::settings::server_version()
                        )),
                        Scalar::CurrentDatabase => Value::Text(ctx.database.to_owned()),
                        Scalar::CurrentSchema => Value::Text("public".to_owned()),
                        Scalar::CurrentUser => Value::Text(ctx.user.to_owned()),
                    })
                    .collect(),
            ],
        }),
    }
}

fn select<E: KvEngine>(txn: &Transaction<E>, plan: &SelectPlan) -> Result<Output> {
    let table = &plan.table;
    let fetched: Vec<Vec<Value>> = match &plan.access {
        Access::Empty => Vec::new(),
        Access::Get(pk) => match txn.get(Keyspace::Rows, &table.row_key(pk)?)? {
            Some(raw) => vec![table.decode_row(&raw)?],
            None => Vec::new(),
        },
        Access::Scan => txn
            .scan_prefix(Keyspace::Rows, &table.row_prefix())?
            .into_iter()
            .map(|(_, raw)| table.decode_row(&raw))
            .collect::<Result<_>>()?,
    };
    let rows = fetched
        .into_iter()
        .filter(|row| plan.filter.iter().all(|(i, v)| &row[*i] == v))
        .map(|row| plan.output.iter().map(|c| row[c.index].clone()).collect())
        .collect();
    Ok(Output::Rows {
        columns: plan
            .output
            .iter()
            .map(|c| (c.name.clone(), c.data_type))
            .collect(),
        rows,
    })
}
