//! PostgreSQL wire protocol (v3) front end, built on `pgwire`.
//!
//! - **Startup:** SCRAM-SHA-256 against the roles in the catalog
//!   ([`catasql_security`]), or `trust` for local development.
//! - **Simple query:** each connection owns one executor [`Session`]. SQL
//!   runs on the connection's task; a commit is awaited (the sequencer's
//!   group fsync) without holding a thread.
//! - **Extended query:** Parse/Describe infer `$n` parameter types from
//!   context; Bind/Execute decode parameters (text or binary) and honour the
//!   requested result formats. Portal suspension (`max_rows`) is not
//!   supported yet. The CataSQL streaming extension comes in v0.2.
//!
//! - **Output:** responses are buffered and flushed once the client has no
//!   more pipelined input, as PostgreSQL does ([`socket`]).
//!
//! Errors keep their SQLSTATE. `ReadyForQuery` reports the session's real
//! transaction state (`I`, `T`, `E`), including after a failed `COMMIT`.

mod auth;
mod encode;
mod handler;
mod socket;

use std::net::SocketAddr;
use std::sync::Arc;

use catasql_executor::Database;
use catasql_storage::KvEngine;
use tokio::net::TcpListener;

pub use handler::Handlers;

/// How clients authenticate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    /// SCRAM-SHA-256 against catalog roles (default).
    Scram,
    /// No authentication. Local development only.
    Trust,
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// The only database name clients may connect to (v0.1 has one database).
    pub database: String,
    pub auth: AuthMode,
}

impl ServerConfig {
    /// `server_version` as reported to clients.
    pub fn server_version() -> String {
        catasql_executor::server_version()
    }
}

/// Accepts connections until `shutdown` resolves. Each connection runs on
/// its own task.
pub async fn serve<E: KvEngine>(
    listener: TcpListener,
    db: Arc<Database<E>>,
    config: ServerConfig,
    shutdown: impl std::future::Future<Output = ()>,
) -> std::io::Result<()> {
    let handlers = Arc::new(Handlers::new(db, config));
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (socket, peer): (_, SocketAddr) = match accepted {
                    Ok(pair) => pair,
                    // Transient (e.g. too many open files): keep serving.
                    Err(_) => continue,
                };
                let _ = socket.set_nodelay(true);
                let handlers = Arc::clone(&handlers);
                tokio::spawn(async move {
                    let _ = peer;
                    let _ = socket::process(socket, handlers).await;
                });
            }
            () = &mut shutdown => return Ok(()),
        }
    }
}
