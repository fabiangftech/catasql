//! Executor and embedded API: a [`Database`] hands out [`Session`]s, and a
//! session runs SQL text.
//!
//! - Outside `BEGIN … COMMIT`, every statement runs in its own transaction
//!   (autocommit).
//! - Inside an explicit transaction, the first error moves the session to the
//!   *failed* state. Every later statement fails with `25P02` until
//!   `ROLLBACK` (or `COMMIT`, which then rolls back), as in PostgreSQL.
//!
//! The pgwire server (step 4) drives the same [`Session`].

mod exec;

use std::sync::Arc;

use catasql_catalog::{DataType, Value};
use catasql_core::{Env, Error, Result, SqlState};
use catasql_parser::ast::Statement;
use catasql_storage::KvEngine;
use catasql_transaction::{Transaction, TxnManager};

pub use catasql_catalog;

/// One open database. Share it with `Arc` and open a session per client.
pub struct Database<E: KvEngine> {
    txns: TxnManager<E>,
}

impl<E: KvEngine> std::fmt::Debug for Database<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database")
            .field("txns", &self.txns)
            .finish()
    }
}

impl<E: KvEngine> Database<E> {
    pub fn open(engine: Arc<E>, env: Env) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            txns: TxnManager::open(engine, env)?,
        }))
    }

    /// A raw transaction, for components that manage their own catalog rows
    /// (for example roles in `catasql-security`).
    pub fn begin(&self) -> Transaction<E> {
        self.txns.begin()
    }

    pub fn session(self: &Arc<Self>) -> Session<E> {
        Session {
            db: Arc::clone(self),
            state: TxnState::Idle,
        }
    }
}

/// Result of one statement.
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    Rows {
        columns: Vec<(String, DataType)>,
        rows: Vec<Vec<Value>>,
    },
    /// `tag` is the PostgreSQL command tag, e.g. `INSERT 0 3`.
    Command { tag: String, rows: u64 },
}

impl Output {
    fn command(tag: &str) -> Self {
        Output::Command {
            tag: tag.to_owned(),
            rows: 0,
        }
    }

    /// PostgreSQL command tag (`SELECT 2`, `INSERT 0 1`, `BEGIN`, …).
    pub fn tag(&self) -> String {
        match self {
            Output::Rows { rows, .. } => format!("SELECT {}", rows.len()),
            Output::Command { tag, .. } => tag.clone(),
        }
    }
}

/// Transaction state of a session, as reported in PostgreSQL's
/// `ReadyForQuery` (`I`, `T`, `E`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxnStatus {
    Idle,
    InTransaction,
    Failed,
}

enum TxnState<E: KvEngine> {
    Idle,
    Active(Transaction<E>),
    Failed,
}

/// A client session. Not thread-safe by design: one session per connection.
pub struct Session<E: KvEngine> {
    db: Arc<Database<E>>,
    state: TxnState<E>,
}

impl<E: KvEngine> std::fmt::Debug for Session<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = match self.state {
            TxnState::Idle => "idle",
            TxnState::Active(_) => "in transaction",
            TxnState::Failed => "in failed transaction",
        };
        f.debug_struct("Session").field("state", &state).finish()
    }
}

fn failed_txn_error() -> Error {
    Error::new(
        SqlState::IN_FAILED_SQL_TRANSACTION,
        "current transaction is aborted, commands ignored until end of transaction block",
    )
}

impl<E: KvEngine> Session<E> {
    pub fn status(&self) -> TxnStatus {
        match self.state {
            TxnState::Idle => TxnStatus::Idle,
            TxnState::Active(_) => TxnStatus::InTransaction,
            TxnState::Failed => TxnStatus::Failed,
        }
    }

    /// Runs `;`-separated statements and returns one [`Output`] per statement.
    /// Stops at the first error.
    pub fn execute(&mut self, sql: &str) -> Result<Vec<Output>> {
        match self.execute_partial(sql) {
            (outputs, None) => Ok(outputs),
            (_, Some(e)) => Err(e),
        }
    }

    /// Like [`execute`](Self::execute), but also returns the outputs of the
    /// statements that ran before the error. The wire protocol needs them:
    /// PostgreSQL reports each completed statement, then the error.
    pub fn execute_partial(&mut self, sql: &str) -> (Vec<Output>, Option<Error>) {
        let statements = match catasql_parser::parse(sql) {
            Ok(s) => s,
            Err(e) => {
                self.fail();
                return (Vec::new(), Some(e));
            }
        };
        let mut outputs = Vec::with_capacity(statements.len());
        for stmt in &statements {
            match self.execute_statement(stmt) {
                Ok(o) => outputs.push(o),
                Err(e) => return (outputs, Some(e)),
            }
        }
        (outputs, None)
    }

    /// An error inside an explicit transaction aborts it.
    fn fail(&mut self) {
        if let TxnState::Active(_) = self.state {
            self.state = TxnState::Failed; // drops the transaction: rollback
        }
    }

    fn execute_statement(&mut self, stmt: &Statement) -> Result<Output> {
        match stmt {
            Statement::StartTransaction { .. } => {
                if let TxnState::Idle = self.state {
                    self.state = TxnState::Active(self.db.txns.begin());
                }
                // PostgreSQL only warns about a nested BEGIN.
                Ok(Output::command("BEGIN"))
            }
            Statement::Commit { .. } => match std::mem::replace(&mut self.state, TxnState::Idle) {
                TxnState::Active(txn) => txn.commit().map(|_| Output::command("COMMIT")),
                TxnState::Failed => Ok(Output::command("ROLLBACK")),
                TxnState::Idle => Ok(Output::command("COMMIT")),
            },
            Statement::Rollback { savepoint, .. } => {
                if savepoint.is_some() {
                    self.fail();
                    return Err(Error::new(
                        SqlState::FEATURE_NOT_SUPPORTED,
                        "savepoints are not supported yet",
                    ));
                }
                self.state = TxnState::Idle;
                Ok(Output::command("ROLLBACK"))
            }
            _ => match &mut self.state {
                TxnState::Failed => Err(failed_txn_error()),
                TxnState::Active(txn) => {
                    let result = exec::run(txn, stmt);
                    if result.is_err() {
                        self.fail();
                    }
                    result
                }
                TxnState::Idle => {
                    let mut txn = self.db.txns.begin();
                    let output = exec::run(&mut txn, stmt)?;
                    txn.commit()?;
                    Ok(output)
                }
            },
        }
    }
}
