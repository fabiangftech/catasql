use catasql_catalog::{TableDef, Value};
use catasql_core::{Error, Result, SqlState};
use catasql_parser::ast::Statement;
use catasql_planner::{Access, CatalogReader, Plan, SelectPlan};
use catasql_storage::{Keyspace, KvEngine};
use catasql_transaction::Transaction;

use crate::Output;

struct TxnCatalog<'a, E: KvEngine>(&'a Transaction<E>);

impl<E: KvEngine> CatalogReader for TxnCatalog<'_, E> {
    fn table(&self, name: &str) -> Result<Option<TableDef>> {
        catasql_catalog::get_table(self.0, name)
    }
}

pub(crate) fn run<E: KvEngine>(txn: &mut Transaction<E>, stmt: &Statement) -> Result<Output> {
    let plan = catasql_planner::plan(stmt, &TxnCatalog(txn))?;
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
