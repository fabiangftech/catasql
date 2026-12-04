use std::collections::HashMap;
use std::fmt::Debug;
use std::sync::Arc;

use async_trait::async_trait;
use catasql_executor::Database;
use catasql_storage::KvEngine;
use futures::Sink;
use pgwire::api::ClientInfo;
use pgwire::api::auth::noop::NoopStartupHandler;
use pgwire::api::auth::sasl::SASLAuthStartupHandler;
use pgwire::api::auth::sasl::scram::{ScramAuth, ScramSecret};
use pgwire::api::auth::{
    AuthSource, DefaultServerParameterProvider, LoginInfo, Password, ServerParameterProvider,
    StartupHandler,
};
use pgwire::error::{ErrorInfo, PgWireError, PgWireResult};
use pgwire::messages::{PgWireBackendMessage, PgWireFrontendMessage};

use crate::{AuthMode, ServerConfig};

/// Looks up SCRAM verifiers in the catalog.
struct RoleSource<E: KvEngine> {
    db: Arc<Database<E>>,
    database: String,
}

impl<E: KvEngine> Debug for RoleSource<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoleSource")
            .field("database", &self.database)
            .finish()
    }
}

#[async_trait]
impl<E: KvEngine> AuthSource for RoleSource<E> {
    async fn get_password(&self, login: &LoginInfo) -> PgWireResult<Password> {
        // Only verifier-based SCRAM is supported; never hand out passwords.
        Err(PgWireError::InvalidPassword(
            login.user().unwrap_or_default().to_owned(),
        ))
    }

    async fn get_scram_secret(&self, login: &LoginInfo) -> PgWireResult<(ScramSecret, Option<()>)> {
        let user = login
            .user()
            .ok_or(PgWireError::UserNameRequired)?
            .to_owned();
        let database = login.database().unwrap_or(&user);
        if database != self.database {
            return Err(PgWireError::UserError(Box::new(ErrorInfo::new(
                "FATAL".to_owned(),
                "3D000".to_owned(),
                format!("database \"{database}\" does not exist"),
            ))));
        }
        // Same error whether the role is missing or has no password, so the
        // response does not reveal which roles exist.
        let invalid = || PgWireError::InvalidPassword(user.clone());
        let role = catasql_security::get_role(&self.db.begin(), &user)
            .map_err(|e| PgWireError::ApiError(Box::new(e)))?
            .filter(|r| r.can_login)
            .ok_or_else(invalid)?;
        let verifier = role.password.ok_or_else(invalid)?;
        Ok((
            ScramSecret::Verifier {
                salt: verifier.salt,
                iterations: verifier.iterations as usize,
                stored_key: verifier.stored_key,
                server_key: verifier.server_key,
            },
            None,
        ))
    }
}

/// Checks that a role may log in (exists, has `LOGIN`).
type LoginCheck = Arc<dyn Fn(&str) -> catasql_core::Result<()> + Send + Sync>;

/// Trust mode: no password, but the role must exist and have `LOGIN`, as
/// in PostgreSQL.
pub(crate) struct TrustStartup {
    check: LoginCheck,
}

#[async_trait]
impl NoopStartupHandler for TrustStartup {
    async fn post_startup<C>(
        &self,
        client: &mut C,
        _message: PgWireFrontendMessage,
    ) -> PgWireResult<()>
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        let user = client
            .metadata()
            .get(pgwire::api::METADATA_USER)
            .cloned()
            .unwrap_or_default();
        (self.check)(&user).map_err(|e| {
            PgWireError::UserError(Box::new(ErrorInfo::new(
                "FATAL".to_owned(),
                e.state.as_str().to_owned(),
                e.message,
            )))
        })
    }
}

/// The default parameters, with `is_superuser` from the role that logged in
/// (pgwire reports `on` for everyone).
pub(crate) struct RoleParameters {
    inner: DefaultServerParameterProvider,
    is_superuser: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl ServerParameterProvider for RoleParameters {
    fn server_parameters<C>(&self, client: &C) -> Option<HashMap<String, String>>
    where
        C: ClientInfo,
    {
        let mut params = self.inner.server_parameters(client)?;
        let user = client
            .metadata()
            .get(pgwire::api::METADATA_USER)
            .cloned()
            .unwrap_or_default();
        let on = if (self.is_superuser)(&user) {
            "on"
        } else {
            "off"
        };
        params.insert("is_superuser".to_owned(), on.to_owned());
        Some(params)
    }
}

pub(crate) enum Startup {
    Scram(SASLAuthStartupHandler<RoleParameters>),
    Trust(TrustStartup),
}

impl Startup {
    pub(crate) fn new<E: KvEngine>(db: Arc<Database<E>>, config: &ServerConfig) -> Self {
        match config.auth {
            AuthMode::Trust => Startup::Trust(TrustStartup {
                check: Arc::new(move |user: &str| db.check_login(user)),
            }),
            AuthMode::Scram => {
                let lookup = Arc::clone(&db);
                let is_superuser = Arc::new(move |user: &str| {
                    catasql_security::get_role(&lookup.begin(), user)
                        .ok()
                        .flatten()
                        .is_some_and(|r| r.superuser)
                });
                let source = Arc::new(RoleSource {
                    db,
                    database: config.database.clone(),
                });
                let mut inner = DefaultServerParameterProvider::default();
                inner.server_version = ServerConfig::server_version();
                let params = RoleParameters {
                    inner,
                    is_superuser,
                };
                Startup::Scram(
                    SASLAuthStartupHandler::new(Arc::new(params))
                        .with_scram(ScramAuth::new(source)),
                )
            }
        }
    }
}

#[async_trait]
impl StartupHandler for Startup {
    async fn on_startup<C>(
        &self,
        client: &mut C,
        message: PgWireFrontendMessage,
    ) -> PgWireResult<()>
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        match self {
            Startup::Scram(h) => h.on_startup(client, message).await,
            Startup::Trust(h) => h.on_startup(client, message).await,
        }
    }
}
