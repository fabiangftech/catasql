use std::fmt::Debug;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use catasql_core::{Error, SqlState};
use catasql_executor::catasql_catalog::{DataType, Value};
use catasql_executor::{Database, Output, Pending, Prepared, Session, TxnStatus};
use catasql_storage::KvEngine;
use futures::{Sink, stream};
use pgwire::api::auth::StartupHandler;
use pgwire::api::portal::{Format, Portal};
use pgwire::api::query::{
    ExtendedQueryHandler, SimpleQueryHandler, send_execution_response, send_query_response,
};
use pgwire::api::results::{
    DescribePortalResponse, DescribeStatementResponse, FieldInfo, QueryResponse, Response, Tag,
};
use pgwire::api::stmt::{QueryParser, StoredStatement};
use pgwire::api::store::PortalStore;
use pgwire::api::{
    ClientInfo, ClientPortalStore, METADATA_DATABASE, METADATA_USER, PgWireServerHandlers, Type,
};
use pgwire::error::{ErrorInfo, PgWireError, PgWireResult};
use pgwire::messages::PgWireBackendMessage;
use pgwire::messages::response::TransactionStatus;

use crate::ServerConfig;
use crate::auth::Startup;
use crate::encode;

/// All pgwire handlers for one database. Shared by every connection.
pub struct Handlers<E: KvEngine> {
    pub(crate) startup: Arc<Startup>,
    pub(crate) query: Arc<QueryHandler<E>>,
}

impl<E: KvEngine> Debug for Handlers<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handlers").finish_non_exhaustive()
    }
}

impl<E: KvEngine> Handlers<E> {
    pub fn new(db: Arc<Database<E>>, config: ServerConfig) -> Self {
        Self {
            startup: Arc::new(Startup::new(Arc::clone(&db), &config)),
            query: Arc::new(QueryHandler {
                parser: Arc::new(Parser {
                    db: Arc::clone(&db),
                }),
                db,
            }),
        }
    }
}

impl<E: KvEngine> PgWireServerHandlers for Handlers<E> {
    fn simple_query_handler(&self) -> Arc<impl SimpleQueryHandler> {
        Arc::clone(&self.query)
    }

    fn extended_query_handler(&self) -> Arc<impl ExtendedQueryHandler> {
        Arc::clone(&self.query)
    }

    fn startup_handler(&self) -> Arc<impl StartupHandler> {
        Arc::clone(&self.startup)
    }
}

/// The executor session of one connection, kept in pgwire's per-connection
/// extension store and dropped (rolling back any open transaction) with it.
struct SessionSlot<E: KvEngine>(Mutex<Session<E>>);

fn session<E: KvEngine, C: ClientInfo + ?Sized>(
    client: &C,
    db: &Arc<Database<E>>,
) -> Arc<SessionSlot<E>> {
    let metadata = client.metadata();
    let user = metadata.get(METADATA_USER).cloned().unwrap_or_default();
    let database = metadata
        .get(METADATA_DATABASE)
        .cloned()
        .unwrap_or_else(|| user.clone());
    let db = Arc::clone(db);
    client
        .session_extensions()
        .get_or_insert_with(move || SessionSlot(Mutex::new(db.session_as(&user, &database))))
}

fn user_error(e: &Error) -> PgWireError {
    PgWireError::UserError(Box::new(ErrorInfo::new(
        "ERROR".to_owned(),
        e.state.as_str().to_owned(),
        e.message.clone(),
    )))
}

fn wire_status(status: TxnStatus) -> TransactionStatus {
    match status {
        TxnStatus::Idle => TransactionStatus::Idle,
        TxnStatus::InTransaction => TransactionStatus::Transaction,
        TxnStatus::Failed => TransactionStatus::Error,
    }
}

fn to_response(output: Output, format: &Format) -> PgWireResult<Response> {
    Ok(match output {
        Output::Rows { columns, rows } => {
            let schema = encode::schema(&columns, format);
            let types: Vec<_> = columns.iter().map(|(_, t)| *t).collect();
            let data = encode::rows(&schema, &types, rows)?;
            Response::Query(QueryResponse::new(schema, stream::iter(data)))
        }
        Output::Command { tag, rows } => match tag.as_str() {
            "BEGIN" => Response::TransactionStart(Tag::new("BEGIN")),
            "COMMIT" | "ROLLBACK" => Response::TransactionEnd(Tag::new(&tag)),
            "EMPTY" => Response::EmptyQuery,
            t if t.starts_with("INSERT") => {
                Response::Execution(Tag::new("INSERT").with_oid(0).with_rows(rows as usize))
            }
            t if t.starts_with("UPDATE ") || t.starts_with("DELETE ") => {
                Response::Execution(Tag::new(&t[..6]).with_rows(rows as usize))
            }
            t => Response::Execution(Tag::new(t)),
        },
    })
}

// ------------------------------------------------------------ extended query

/// A parsed statement with its parameter types as seen on the wire.
#[derive(Debug, Clone)]
pub struct Statement {
    prepared: Arc<Prepared>,
    /// Client-declared type where given, else the inferred one.
    wire_params: Vec<Type>,
}

/// Client-declared wire type → CataSQL type, for inference. `None` lets the
/// server infer from context.
fn declared_type(t: &Type) -> Option<DataType> {
    match *t {
        Type::BOOL => Some(DataType::Bool),
        Type::INT2 => Some(DataType::Int2),
        Type::INT4 => Some(DataType::Int4),
        Type::INT8 => Some(DataType::Int8),
        Type::FLOAT4 | Type::FLOAT8 => Some(DataType::Float8),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => Some(DataType::Text),
        _ => None,
    }
}

pub(crate) struct Parser<E: KvEngine> {
    db: Arc<Database<E>>,
}

#[async_trait]
impl<E: KvEngine> QueryParser for Parser<E> {
    type Statement = Statement;

    async fn parse_sql<C>(
        &self,
        client: &C,
        sql: &str,
        types: &[Option<Type>],
    ) -> PgWireResult<Option<Statement>>
    where
        C: ClientInfo + Unpin + Send + Sync,
    {
        let declared: Vec<Option<DataType>> = types
            .iter()
            .map(|t| t.as_ref().and_then(declared_type))
            .collect();
        let slot = session(client, &self.db);
        // Describe only reads the catalog; it never waits for fsync.
        let prepared = slot
            .0
            .lock()
            .expect("session lock poisoned")
            .prepare(sql, &declared)
            .map_err(|e| user_error(&e))?;
        let wire_params = prepared
            .description
            .params
            .iter()
            .enumerate()
            .map(|(i, dt)| match types.get(i).cloned().flatten() {
                Some(t) if t != Type::UNKNOWN => t,
                _ => encode::pg_type(*dt),
            })
            .collect();
        Ok(Some(Statement {
            prepared: Arc::new(prepared),
            wire_params,
        }))
    }

    fn get_parameter_types(&self, stmt: &Statement) -> PgWireResult<Vec<Type>> {
        Ok(stmt.wire_params.clone())
    }

    fn get_result_schema(
        &self,
        stmt: &Statement,
        format: Option<&Format>,
    ) -> PgWireResult<Vec<FieldInfo>> {
        Ok(match &stmt.prepared.description.columns {
            Some(columns) => {
                encode::schema(columns, format.unwrap_or(&Format::UnifiedText)).to_vec()
            }
            None => Vec::new(),
        })
    }
}

fn decode_param(portal: &Portal<Statement>, i: usize, ty: &Type) -> PgWireResult<Value> {
    let bad = |e: PgWireError| {
        user_error(&Error::new(
            SqlState::INVALID_TEXT_REPRESENTATION,
            format!("invalid value for parameter ${}: {e}", i + 1),
        ))
    };
    let v = match *ty {
        Type::BOOL => portal
            .parameter::<bool>(i, ty)
            .map_err(bad)?
            .map(Value::Bool),
        Type::INT2 => portal
            .parameter::<i16>(i, ty)
            .map_err(bad)?
            .map(|v| Value::Int(v.into())),
        Type::INT4 => portal
            .parameter::<i32>(i, ty)
            .map_err(bad)?
            .map(|v| Value::Int(v.into())),
        Type::INT8 => portal.parameter::<i64>(i, ty).map_err(bad)?.map(Value::Int),
        Type::FLOAT4 => portal
            .parameter::<f32>(i, ty)
            .map_err(bad)?
            .map(|v| Value::Float(v.into())),
        Type::FLOAT8 => portal
            .parameter::<f64>(i, ty)
            .map_err(bad)?
            .map(Value::Float),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN => portal
            .parameter::<String>(i, ty)
            .map_err(bad)?
            .map(Value::Text),
        ref other => {
            return Err(user_error(&Error::new(
                SqlState::FEATURE_NOT_SUPPORTED,
                format!(
                    "parameter ${} has type {other}, which is not supported yet",
                    i + 1
                ),
            )));
        }
    };
    Ok(v.unwrap_or(Value::Null))
}

pub(crate) struct QueryHandler<E: KvEngine> {
    db: Arc<Database<E>>,
    parser: Arc<Parser<E>>,
}

impl<E: KvEngine> QueryHandler<E> {
    /// Runs `f` on the connection's session, on this task: statements read
    /// from memory-resident storage and never block on I/O. A commit is only
    /// handed to the sequencer; the task then awaits its fsync without the
    /// session lock and without parking a thread. Returns the outcome with
    /// the session status (final once `f` returns, even if the commit fails).
    async fn run<C, F>(&self, client: &C, f: F) -> (Result<Output, Error>, TxnStatus)
    where
        C: ClientInfo + ?Sized,
        F: FnOnce(&mut Session<E>) -> Result<Pending, Error>,
    {
        let slot = session(client, &self.db);
        let (pending, status) = {
            let mut s = slot.0.lock().expect("session lock poisoned");
            let pending = f(&mut s);
            (pending, s.status())
        };
        let outcome = match pending {
            Ok(p) => p.await,
            Err(e) => Err(e),
        };
        (outcome, status)
    }

    /// The simple query protocol: each statement runs and commits before
    /// the next, which must see its effects. Returns the outputs of the
    /// statements that completed, and the error that stopped the script.
    async fn run_script<C>(&self, client: &C, sql: &str) -> (Vec<Output>, Option<Error>, TxnStatus)
    where
        C: ClientInfo + ?Sized,
    {
        let slot = session(client, &self.db);
        let parsed = {
            let mut s = slot.0.lock().expect("session lock poisoned");
            s.parse_script(sql).map_err(|e| (e, s.status()))
        };
        let statements = match parsed {
            Ok(statements) => statements,
            Err((e, status)) => return (Vec::new(), Some(e), status),
        };
        let mut outputs = Vec::with_capacity(statements.len());
        let mut status = slot.0.lock().expect("session lock poisoned").status();
        for stmt in &statements {
            let (outcome, now) = self.run(client, |s| s.start(stmt)).await;
            status = now;
            match outcome {
                Ok(o) => outputs.push(o),
                Err(e) => return (outputs, Some(e), status),
            }
        }
        (outputs, None, status)
    }
}

#[async_trait]
impl<E: KvEngine> SimpleQueryHandler for QueryHandler<E> {
    async fn do_query<C>(&self, client: &mut C, query: &str) -> PgWireResult<Vec<Response>>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::PortalStore: PortalStore,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        let (outputs, error, status) = self.run_script(client, query).await;
        let responses = outputs
            .into_iter()
            .map(|o| to_response(o, &Format::UnifiedText))
            .collect::<PgWireResult<Vec<_>>>()?;
        let Some(error) = error else {
            return Ok(responses);
        };
        // Report the statements that completed, then the error, with the
        // session's real transaction state (pgwire would otherwise guess it
        // from the responses, which is wrong after a failed COMMIT).
        for response in responses {
            match response {
                Response::Query(q) => send_query_response(client, q, true).await?,
                Response::Execution(tag)
                | Response::TransactionStart(tag)
                | Response::TransactionEnd(tag) => {
                    send_execution_response(client, tag).await?;
                }
                _ => {}
            }
        }
        client.set_transaction_status(wire_status(status));
        Err(user_error(&error))
    }
}

#[async_trait]
impl<E: KvEngine> ExtendedQueryHandler for QueryHandler<E> {
    type Statement = Statement;
    type QueryParser = Parser<E>;

    fn query_parser(&self) -> Arc<Self::QueryParser> {
        Arc::clone(&self.parser)
    }

    async fn do_describe_statement<C>(
        &self,
        _client: &mut C,
        target: &StoredStatement<Statement>,
    ) -> PgWireResult<DescribeStatementResponse>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::PortalStore: PortalStore<Statement = Self::Statement>,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        let stmt = &target.statement;
        Ok(DescribeStatementResponse::new(
            stmt.wire_params.clone(),
            self.parser.get_result_schema(stmt, None)?,
        ))
    }

    async fn do_describe_portal<C>(
        &self,
        _client: &mut C,
        target: &Portal<Statement>,
    ) -> PgWireResult<DescribePortalResponse>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::PortalStore: PortalStore<Statement = Self::Statement>,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        Ok(DescribePortalResponse::new(self.parser.get_result_schema(
            &target.statement.statement,
            Some(&target.result_column_format),
        )?))
    }

    async fn do_query<C>(
        &self,
        client: &mut C,
        portal: &Portal<Statement>,
        _max_rows: usize,
    ) -> PgWireResult<Response>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::PortalStore: PortalStore<Statement = Self::Statement>,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        let stmt = &portal.statement.statement;
        if stmt.prepared.statement.is_none() {
            return Ok(Response::EmptyQuery);
        }
        let params = stmt
            .wire_params
            .iter()
            .enumerate()
            .map(|(i, ty)| decode_param(portal, i, ty))
            .collect::<PgWireResult<Vec<_>>>()?;
        // max_rows (portal suspension) is not supported yet: all rows are sent.
        let (result, status) = self
            .run(client, |s| s.start_prepared(&stmt.prepared, &params))
            .await;
        match result {
            Ok(output) => to_response(output, &portal.result_column_format),
            Err(e) => {
                client.set_transaction_status(wire_status(status));
                Err(user_error(&e))
            }
        }
    }
}
