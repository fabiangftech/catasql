use std::fmt::Debug;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use catasql_core::Error;
use catasql_executor::{Database, Output, Session, TxnStatus};
use catasql_storage::KvEngine;
use futures::{Sink, stream};
use pgwire::api::auth::StartupHandler;
use pgwire::api::query::{SimpleQueryHandler, send_execution_response, send_query_response};
use pgwire::api::results::{FieldFormat, QueryResponse, Response, Tag};
use pgwire::api::store::PortalStore;
use pgwire::api::{ClientInfo, ClientPortalStore, PgWireServerHandlers};
use pgwire::error::{ErrorInfo, PgWireError, PgWireResult};
use pgwire::messages::PgWireBackendMessage;
use pgwire::messages::response::TransactionStatus;

use crate::ServerConfig;
use crate::auth::Startup;
use crate::encode;

/// All pgwire handlers for one database. Shared by every connection.
pub struct Handlers<E: KvEngine> {
    startup: Arc<Startup>,
    query: Arc<QueryHandler<E>>,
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
            query: Arc::new(QueryHandler { db }),
        }
    }
}

impl<E: KvEngine> PgWireServerHandlers for Handlers<E> {
    fn simple_query_handler(&self) -> Arc<impl SimpleQueryHandler> {
        Arc::clone(&self.query)
    }

    fn startup_handler(&self) -> Arc<impl StartupHandler> {
        Arc::clone(&self.startup)
    }
}

pub(crate) struct QueryHandler<E: KvEngine> {
    db: Arc<Database<E>>,
}

/// The executor session of one connection, kept in pgwire's per-connection
/// extension store and dropped (rolling back any open transaction) with it.
struct SessionSlot<E: KvEngine>(Mutex<Session<E>>);

fn error_info(e: &Error) -> ErrorInfo {
    ErrorInfo::new(
        "ERROR".to_owned(),
        e.state.as_str().to_owned(),
        e.message.clone(),
    )
}

fn to_response(output: Output) -> PgWireResult<Response> {
    Ok(match output {
        Output::Rows { columns, rows } => {
            let schema = encode::schema(&columns, FieldFormat::Text);
            let types: Vec<_> = columns.iter().map(|(_, t)| *t).collect();
            let data = encode::rows(&schema, &types, rows)?;
            Response::Query(QueryResponse::new(schema, stream::iter(data)))
        }
        Output::Command { tag, rows } => match tag.as_str() {
            "BEGIN" => Response::TransactionStart(Tag::new("BEGIN")),
            "COMMIT" | "ROLLBACK" => Response::TransactionEnd(Tag::new(&tag)),
            t if t.starts_with("INSERT") => {
                Response::Execution(Tag::new("INSERT").with_oid(0).with_rows(rows as usize))
            }
            t => Response::Execution(Tag::new(t)),
        },
    })
}

fn wire_status(status: TxnStatus) -> TransactionStatus {
    match status {
        TxnStatus::Idle => TransactionStatus::Idle,
        TxnStatus::InTransaction => TransactionStatus::Transaction,
        TxnStatus::Failed => TransactionStatus::Error,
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
        let db = Arc::clone(&self.db);
        let slot = client
            .session_extensions()
            .get_or_insert_with(move || SessionSlot(Mutex::new(db.session())));
        let sql = query.to_owned();
        // Commits block until fsync: keep them off the async workers.
        let (outputs, error, status) = tokio::task::spawn_blocking(move || {
            let mut session = slot.0.lock().expect("session lock poisoned");
            let (outputs, error) = session.execute_partial(&sql);
            (outputs, error, session.status())
        })
        .await
        .map_err(|e| PgWireError::ApiError(Box::new(e)))?;

        let responses = outputs
            .into_iter()
            .map(to_response)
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
        Err(PgWireError::UserError(Box::new(error_info(&error))))
    }
}
