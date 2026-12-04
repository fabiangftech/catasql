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
    AuthSource, DefaultServerParameterProvider, LoginInfo, Password, StartupHandler,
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

/// Trust mode: no password.
pub(crate) struct TrustStartup;

impl NoopStartupHandler for TrustStartup {}

pub(crate) enum Startup {
    Scram(SASLAuthStartupHandler<DefaultServerParameterProvider>),
    Trust(TrustStartup),
}

impl Startup {
    pub(crate) fn new<E: KvEngine>(db: Arc<Database<E>>, config: &ServerConfig) -> Self {
        match config.auth {
            AuthMode::Trust => Startup::Trust(TrustStartup),
            AuthMode::Scram => {
                let source = Arc::new(RoleSource {
                    db,
                    database: config.database.clone(),
                });
                let mut params = DefaultServerParameterProvider::default();
                params.server_version = ServerConfig::server_version();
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
