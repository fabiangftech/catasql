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

mod auth;
mod exec;
mod query;
mod settings;

use std::sync::Arc;

use catasql_catalog::{DataType, Value};
use catasql_core::{Env, Error, Result, SqlState};
use catasql_parser::ast::Statement;
use catasql_planner::Described;
use catasql_storage::KvEngine;
use catasql_transaction::{CommitTicket, Transaction, TxnManager};

pub use catasql_catalog;
pub use catasql_planner::Described as Description;
pub use settings::server_version;

/// A statement prepared by [`Session::prepare`] (extended query protocol).
#[derive(Debug, Clone)]
pub struct Prepared {
    /// `None` for an empty query string.
    pub statement: Option<Statement>,
    /// Parameter types and result columns.
    pub description: Described,
    /// The generic plan of the last execution (shared by clones).
    plan: exec::PlanCache,
}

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

    /// An embedded session. It runs as `catasql`, a built-in superuser with
    /// no role row (like PostgreSQL's single-user mode), and can switch
    /// identity with `SET SESSION AUTHORIZATION`.
    pub fn session(self: &Arc<Self>) -> Session<E> {
        self.new_session(auth::Identity::new("catasql".to_owned(), true), "catasql")
    }

    /// A session for a role that has already authenticated (the wire
    /// protocol). Its privileges come from the catalog.
    pub fn session_as(self: &Arc<Self>, user: &str, database: &str) -> Session<E> {
        self.new_session(auth::Identity::new(user.to_owned(), false), database)
    }

    fn new_session(self: &Arc<Self>, identity: auth::Identity, database: &str) -> Session<E> {
        Session {
            db: Arc::clone(self),
            state: TxnState::Idle,
            settings: settings::Settings::default(),
            identity,
            principal: exec::PrincipalCache::default(),
            database: database.to_owned(),
        }
    }

    /// Why `user` may not open a session, if it may not: it does not exist
    /// or lacks `LOGIN` (SQLSTATE `28000`). Password checks are separate.
    pub fn check_login(&self, user: &str) -> Result<()> {
        let fail = |msg: String| {
            Err(Error::new(
                SqlState::INVALID_AUTHORIZATION_SPECIFICATION,
                msg,
            ))
        };
        match catasql_security::get_role(&self.txns.begin(), user)? {
            None => fail(format!("role \"{user}\" does not exist")),
            Some(r) if !r.can_login => fail(format!("role \"{user}\" is not permitted to log in")),
            Some(_) => Ok(()),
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

/// A statement that has run but may still be committing: autocommit
/// statements and `COMMIT` hand their transaction to the sequencer and
/// return at once. The statement is only done, and its effects visible,
/// once the commit is durable: [`wait`](Self::wait) for it, or `.await` the
/// pending value (async servers, which then hold no thread during the fsync).
#[must_use = "the statement is done only once its commit resolves"]
#[derive(Debug)]
pub struct Pending {
    output: Output,
    commit: Option<CommitTicket>,
}

impl Pending {
    fn done(output: Output) -> Self {
        Self {
            output,
            commit: None,
        }
    }

    fn commit(output: Output, ticket: CommitTicket) -> Self {
        Self {
            output,
            commit: Some(ticket),
        }
    }

    /// Blocks until the commit (if any) is durable.
    pub fn wait(self) -> Result<Output> {
        if let Some(ticket) = self.commit {
            ticket.wait()?;
        }
        Ok(self.output)
    }
}

impl std::future::IntoFuture for Pending {
    type Output = Result<Output>;
    type IntoFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Output>> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            if let Some(ticket) = self.commit {
                ticket.await?;
            }
            Ok(self.output)
        })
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
    Active(Box<Active<E>>),
    Failed,
}

/// An open transaction block.
struct Active<E: KvEngine> {
    txn: Transaction<E>,
    modes: settings::ActiveModes,
}

/// A client session. Not thread-safe by design: one session per connection.
pub struct Session<E: KvEngine> {
    db: Arc<Database<E>>,
    state: TxnState<E>,
    settings: settings::Settings,
    identity: auth::Identity,
    /// `current_user`'s privileges, cached per catalog version.
    principal: exec::PrincipalCache,
    database: String,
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
            match self.start(stmt).and_then(Pending::wait) {
                Ok(o) => outputs.push(o),
                Err(e) => return (outputs, Some(e)),
            }
        }
        (outputs, None)
    }

    /// Parses `;`-separated statements, to run one by one with
    /// [`start`](Self::start). A syntax error aborts an open transaction.
    pub fn parse_script(&mut self, sql: &str) -> Result<Vec<Statement>> {
        let result = catasql_parser::parse(sql);
        if result.is_err() {
            self.fail();
        }
        result
    }

    /// Runs one statement of a script (simple query protocol). Wait for the
    /// returned [`Pending`] before the next statement: its commit must be
    /// visible to it.
    pub fn start(&mut self, stmt: &Statement) -> Result<Pending> {
        self.execute_statement(stmt, &[], &[], None)
    }

    /// An error inside an explicit transaction aborts it.
    fn fail(&mut self) {
        if let TxnState::Active(_) = self.state {
            self.state = TxnState::Failed; // drops the transaction: rollback
        }
    }

    /// Parses one statement and reports its parameter types and result
    /// columns (extended protocol Parse/Describe). `declared` holds the
    /// parameter types the client fixed.
    pub fn prepare(&mut self, sql: &str, declared: &[Option<DataType>]) -> Result<Prepared> {
        let result = self.prepare_inner(sql, declared);
        if result.is_err() {
            self.fail();
        }
        result
    }

    fn prepare_inner(&mut self, sql: &str, declared: &[Option<DataType>]) -> Result<Prepared> {
        let mut statements = catasql_parser::parse(sql)?;
        if statements.len() > 1 {
            return Err(Error::new(
                SqlState::SYNTAX_ERROR,
                "cannot insert multiple commands into a prepared statement",
            ));
        }
        let Some(statement) = statements.pop() else {
            return Ok(Prepared {
                statement: None,
                description: Described {
                    params: Vec::new(),
                    columns: None,
                },
                plan: exec::PlanCache::default(),
            });
        };
        let no_params = |columns| Described {
            params: Vec::new(),
            columns,
        };
        let description = match &statement {
            Statement::StartTransaction { .. }
            | Statement::Commit { .. }
            | Statement::Rollback { .. } => no_params(None),
            s if auth::dcl_tag(s).is_some() => no_params(None),
            s => match settings::Settings::describe(s) {
                Some(columns) => no_params(columns),
                None => match &self.state {
                    TxnState::Failed => return Err(failed_txn_error()),
                    TxnState::Active(a) => {
                        catasql_planner::describe(s, &exec::TxnCatalog(&a.txn), declared)?
                    }
                    TxnState::Idle => {
                        let txn = self.db.txns.begin();
                        catasql_planner::describe(s, &exec::TxnCatalog(&txn), declared)?
                    }
                },
            },
        };
        Ok(Prepared {
            statement: Some(statement),
            description,
            plan: exec::PlanCache::default(),
        })
    }

    /// Executes a prepared statement with bound parameter values (already
    /// decoded; [`Prepared::description`] gives their types).
    pub fn execute_prepared(&mut self, prepared: &Prepared, params: &[Value]) -> Result<Output> {
        self.start_prepared(prepared, params)?.wait()
    }

    /// [`execute_prepared`](Self::execute_prepared) without waiting for the
    /// commit: see [`Pending`].
    pub fn start_prepared(&mut self, prepared: &Prepared, params: &[Value]) -> Result<Pending> {
        let Some(stmt) = &prepared.statement else {
            return Ok(Pending::done(Output::command("EMPTY")));
        };
        let types: Vec<Option<DataType>> = prepared
            .description
            .params
            .iter()
            .copied()
            .map(Some)
            .collect();
        self.execute_statement(stmt, &types, params, Some(&prepared.plan))
    }

    fn change_identity(&mut self, change: auth::IdentityStatement) -> Result<Output> {
        match &self.state {
            TxnState::Active(a) => auth::change_identity(&a.txn, &mut self.identity, change),
            _ => {
                let txn = self.db.txns.begin();
                auth::change_identity(&txn, &mut self.identity, change)
            }
        }
    }

    fn begin(&self, modes: settings::TxnModes) -> Transaction<E> {
        let mut txn = self.db.txns.begin();
        txn.set_isolation(modes.level.isolation());
        txn
    }

    fn execute_statement(
        &mut self,
        stmt: &Statement,
        types: &[Option<DataType>],
        params: &[Value],
        plan_cache: Option<&exec::PlanCache>,
    ) -> Result<Pending> {
        match stmt {
            Statement::StartTransaction { modes, .. } => {
                // PostgreSQL only warns about a nested BEGIN; its modes are ignored.
                if let TxnState::Idle = self.state {
                    let modes = settings::apply_modes(self.settings.default_modes(), modes)?;
                    self.state = TxnState::Active(Box::new(Active {
                        txn: self.begin(modes),
                        modes: settings::ActiveModes {
                            modes,
                            queried: false,
                        },
                    }));
                }
                Ok(Pending::done(Output::command("BEGIN")))
            }
            // The session is idle again right away, whatever the commit's
            // outcome: a failed COMMIT ends the transaction too.
            Statement::Commit { .. } => match std::mem::replace(&mut self.state, TxnState::Idle) {
                TxnState::Active(a) => Ok(Pending::commit(
                    Output::command("COMMIT"),
                    a.txn.commit_ticket(),
                )),
                TxnState::Failed => Ok(Pending::done(Output::command("ROLLBACK"))),
                TxnState::Idle => Ok(Pending::done(Output::command("COMMIT"))),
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
                Ok(Pending::done(Output::command("ROLLBACK")))
            }
            _ => {
                if let TxnState::Failed = self.state {
                    return Err(failed_txn_error());
                }
                if let Some(change) = auth::identity_statement(stmt) {
                    let result = change.and_then(|c| self.change_identity(c));
                    if result.is_err() {
                        self.fail();
                    }
                    return result.map(Pending::done);
                }
                if let Statement::Discard { .. } = stmt {
                    // DISCARD ALL includes SET SESSION AUTHORIZATION DEFAULT.
                    let a = self.identity.authenticated.clone();
                    self.identity.session_user = a.clone();
                    self.identity.current_user = a;
                }
                let active = match &mut self.state {
                    TxnState::Active(a) => Some(&mut a.modes),
                    _ => None,
                };
                if let Some(result) = self.settings.execute(stmt, active) {
                    if result.is_err() {
                        self.fail();
                    }
                    return result.map(Pending::done);
                }
                let mut ctx = exec::Context {
                    identity: &self.identity,
                    principal: &self.principal,
                    database: &self.database,
                    types,
                    params,
                    plan_cache,
                    read_only: false,
                };
                match &mut self.state {
                    TxnState::Failed => Err(failed_txn_error()),
                    TxnState::Active(a) => {
                        if !a.modes.queried {
                            // The level is final from the first query on.
                            a.modes.queried = true;
                            a.txn.set_isolation(a.modes.modes.level.isolation());
                        }
                        ctx.read_only = a.modes.modes.read_only;
                        let result = exec::run(&mut a.txn, stmt, &ctx);
                        if result.is_err() {
                            self.fail();
                        }
                        result.map(Pending::done)
                    }
                    TxnState::Idle => {
                        let modes = self.settings.default_modes();
                        ctx.read_only = modes.read_only;
                        let mut txn = self.begin(modes);
                        let output = exec::run(&mut txn, stmt, &ctx)?;
                        Ok(Pending::commit(output, txn.commit_ticket()))
                    }
                }
            }
        }
    }
}
