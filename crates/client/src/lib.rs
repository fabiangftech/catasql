//! Rust driver: wraps `tokio-postgres` and adds the CataSQL APIs.
//! Reference implementation of the streaming extension.
//!
//! Design: <https://fabiangftech.github.io/catasql/#/en/drivers/rust>
//!
//! Today (v0.1) it provides:
//! - `catasql://` connection strings; `postgresql://` and libpq
//!   `key=value` strings are accepted for compatibility;
//! - errors that carry a typed SQLSTATE ([`Error::sqlstate`],
//!   [`Error::is_retryable`]);
//! - [`Client::transaction_with_retry`], which retries a transaction on
//!   `40001` and the other retryable codes.
//!
//! Every SQL method of `tokio-postgres` is available through `Deref`.
//!
//! ```no_run
//! # async fn demo() -> catasql_client::Result<()> {
//! let mut client = catasql_client::Client::connect("catasql://app:secret@localhost/retail").await?;
//! client.execute("INSERT INTO products VALUES ($1, $2)", &[&1_i64, &"SKU-100"]).await?;
//! let total: i64 = client
//!     .transaction_with_retry(5, async |tx| {
//!         let row = tx.query_one("SELECT stock FROM products WHERE id = $1", &[&1_i64]).await?;
//!         Ok(row.get(0))
//!     })
//!     .await?;
//! # let _ = total;
//! # Ok(())
//! # }
//! ```

use std::ops::{Deref, DerefMut};
use std::time::Duration;

pub use catasql_core::SqlState;
use tokio::task::JoinHandle;
pub use tokio_postgres;
use tokio_postgres::config::SslMode;
use tokio_postgres::{Config, NoTls, SimpleQueryMessage, Transaction};

/// URL scheme of CataSQL connection strings.
pub const SCHEME: &str = "catasql";
/// User assumed when the connection string names none (the server's
/// default bootstrap superuser).
pub const DEFAULT_USER: &str = "catasql";

/// Errors returned by the client.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid connection string: {0}")]
    InvalidDsn(String),
    #[error("not supported yet: {0}")]
    Unsupported(String),
    #[error(transparent)]
    Postgres(#[from] tokio_postgres::Error),
}

impl Error {
    /// The server's SQLSTATE, if the error came from the server.
    pub fn sqlstate(&self) -> Option<SqlState> {
        match self {
            Error::Postgres(e) => e.code().and_then(|c| SqlState::from_code(c.code())),
            _ => None,
        }
    }

    /// `true` when the transaction may be retried as a whole (`40001`,
    /// `40P01` and the retryable `CQ` codes).
    pub fn is_retryable(&self) -> bool {
        self.sqlstate().is_some_and(|s| s.is_retryable())
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Parses a connection string into a `tokio-postgres` [`Config`].
///
/// Accepted forms:
/// - `catasql://user:password@host:port/database?param=value` (preferred);
/// - `postgresql://…` and `postgres://…` (compatibility);
/// - libpq `key=value` strings (`host=… user=…`).
///
/// Defaults: host `localhost`, port 5432, user [`DEFAULT_USER`],
/// `application_name=catasql-client`. TLS is not available yet, so
/// `sslmode=require` is refused instead of silently connecting in clear text.
pub fn parse_dsn(dsn: &str) -> Result<Config> {
    let dsn = dsn.trim();
    let normalized = match dsn.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case(SCHEME) => {
            format!("postgresql://{rest}")
        }
        Some((scheme, _))
            if scheme.eq_ignore_ascii_case("postgresql")
                || scheme.eq_ignore_ascii_case("postgres") =>
        {
            dsn.to_owned()
        }
        Some((scheme, _)) => {
            return Err(Error::InvalidDsn(format!(
                "unknown scheme \"{scheme}\" (use {SCHEME}://)"
            )));
        }
        None => dsn.to_owned(),
    };
    let mut config: Config = normalized
        .parse()
        .map_err(|e: tokio_postgres::Error| Error::InvalidDsn(e.to_string()))?;
    if config.get_hosts().is_empty() {
        config.host("localhost");
    }
    if config.get_user().is_none() {
        config.user(DEFAULT_USER);
    }
    if config.get_application_name().is_none() {
        config.application_name("catasql-client");
    }
    match config.get_ssl_mode() {
        SslMode::Require => {
            return Err(Error::Unsupported(
                "TLS (sslmode=require); the server does not offer TLS before v0.1.0".into(),
            ));
        }
        // No TLS connector yet: skip the SSLRequest round trip.
        _ => {
            config.ssl_mode(SslMode::Disable);
        }
    }
    Ok(config)
}

/// A connection to CataSQL.
#[derive(Debug)]
pub struct Client {
    inner: tokio_postgres::Client,
    connection: JoinHandle<()>,
    server_version: String,
}

impl Client {
    /// Connects and authenticates (SCRAM-SHA-256). See [`parse_dsn`] for the
    /// accepted connection strings. Must run inside a Tokio runtime.
    pub async fn connect(dsn: &str) -> Result<Self> {
        Self::connect_with(&parse_dsn(dsn)?).await
    }

    pub async fn connect_with(config: &Config) -> Result<Self> {
        let (inner, connection) = config.connect(NoTls).await?;
        // The connection future drives the socket; errors surface on the
        // next call through `inner`.
        let connection = tokio::spawn(async move {
            let _ = connection.await;
        });
        let mut client = Self {
            inner,
            connection,
            server_version: String::new(),
        };
        client.server_version = client
            .inner
            .simple_query("SHOW server_version")
            .await?
            .into_iter()
            .find_map(|m| match m {
                SimpleQueryMessage::Row(row) => row.get(0).map(str::to_owned),
                _ => None,
            })
            .unwrap_or_default();
        Ok(client)
    }

    /// `server_version` as reported by the server, e.g. `16.0 (CataSQL 0.1.0)`.
    pub fn server_version(&self) -> &str {
        &self.server_version
    }

    /// The CataSQL version, or `None` when the server is not CataSQL (for
    /// example a plain PostgreSQL reached through `postgresql://`).
    pub fn catasql_version(&self) -> Option<&str> {
        let start = self.server_version.find("(CataSQL ")? + "(CataSQL ".len();
        let rest = &self.server_version[start..];
        Some(&rest[..rest.find(')')?])
    }

    /// Runs `body` in a transaction and commits it. When the body or the
    /// commit fails with a retryable SQLSTATE (`40001`, …), the transaction is
    /// rolled back and run again, up to `attempts` times in total, with a short
    /// exponential backoff. Other errors are returned at once.
    ///
    /// `body` may run more than once, so it must not have side effects outside
    /// the transaction.
    pub async fn transaction_with_retry<T>(
        &mut self,
        attempts: u32,
        mut body: impl AsyncFnMut(&Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        let attempts = attempts.max(1);
        let mut attempt = 1;
        loop {
            let result: Result<T> = async {
                let tx = self.inner.transaction().await?;
                let value = body(&tx).await?;
                tx.commit().await?;
                Ok(value)
            }
            .await;
            match result {
                Err(e) if e.is_retryable() && attempt < attempts => {
                    tokio::time::sleep(backoff(attempt)).await;
                    attempt += 1;
                }
                other => return other,
            }
        }
    }

    /// The underlying `tokio-postgres` client.
    pub fn inner(&self) -> &tokio_postgres::Client {
        &self.inner
    }
}

/// 5 ms, 10 ms, 20 ms, … capped at 200 ms.
fn backoff(attempt: u32) -> Duration {
    Duration::from_millis((5u64 << attempt.min(6).saturating_sub(1)).min(200))
}

impl Deref for Client {
    type Target = tokio_postgres::Client;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for Client {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.connection.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_postgres::config::Host;

    fn host(c: &Config) -> String {
        match &c.get_hosts()[0] {
            Host::Tcp(h) => h.clone(),
            #[allow(unreachable_patterns)]
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn catasql_scheme() {
        let c =
            parse_dsn("catasql://app:secret@db.example:6543/retail?application_name=svc").unwrap();
        assert_eq!(host(&c), "db.example");
        assert_eq!(c.get_ports(), [6543]);
        assert_eq!(c.get_user(), Some("app"));
        assert_eq!(c.get_password(), Some(&b"secret"[..]));
        assert_eq!(c.get_dbname(), Some("retail"));
        assert_eq!(c.get_application_name(), Some("svc"));
    }

    #[test]
    fn defaults_and_compatible_forms() {
        let c = parse_dsn("CATASQL://").unwrap();
        assert_eq!(host(&c), "localhost");
        assert_eq!(c.get_user(), Some(DEFAULT_USER));
        assert_eq!(c.get_application_name(), Some("catasql-client"));
        assert_eq!(c.get_ssl_mode(), SslMode::Disable);
        for dsn in [
            "postgresql://u@h/d",
            "postgres://u@h/d",
            "host=h user=u dbname=d",
        ] {
            let c = parse_dsn(dsn).unwrap();
            assert_eq!(
                (host(&c), c.get_user(), c.get_dbname()),
                ("h".into(), Some("u"), Some("d"))
            );
        }
    }

    #[test]
    fn rejected_forms() {
        assert!(matches!(
            parse_dsn("mysql://u@h/d"),
            Err(Error::InvalidDsn(_))
        ));
        assert!(matches!(
            parse_dsn("catasql://h:notaport/d"),
            Err(Error::InvalidDsn(_))
        ));
        assert!(matches!(
            parse_dsn("catasql://h/d?sslmode=require"),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn sqlstate_parsing_and_backoff() {
        assert_eq!(
            SqlState::from_code("40001"),
            Some(SqlState::SERIALIZATION_FAILURE)
        );
        assert!(SqlState::from_code("4000").is_none());
        assert!(SqlState::from_code("4000a").is_none());
        assert_eq!(backoff(1), Duration::from_millis(5));
        assert_eq!(backoff(3), Duration::from_millis(20));
        assert_eq!(backoff(30), Duration::from_millis(160));
    }
}
