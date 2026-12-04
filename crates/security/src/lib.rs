//! Authentication: roles and SCRAM-SHA-256 verifiers (v0.1 step 4).
//!
//! Roles are MVCC rows in the `meta` keyspace (`m ‖ "role" ‖ name`), like the
//! rest of the catalog. A role stores a PostgreSQL-style verifier: salt,
//! iteration count, `StoredKey` and `ServerKey` (RFC 5802/7677). The
//! password and the salted password are never stored, so a stolen data
//! directory does not let anyone log in.
//!
//! Salts come from the operating system CSPRNG (`ring::rand::SystemRandom`),
//! never from the deterministic `SeededRng`.
//! Authorization (`GRANT`/`REVOKE`) arrives later in v0.1.

use std::num::NonZeroU32;

use catasql_core::{Error, Result, SqlState};
use catasql_storage::codec::{KeyWriter, tag};
use catasql_storage::{Keyspace, KvEngine};
use catasql_transaction::Transaction;
use ring::rand::SecureRandom;
use ring::{digest, hmac, pbkdf2};
use serde::{Deserialize, Serialize};

/// PostgreSQL's default `scram_iterations`.
pub const SCRAM_ITERATIONS: u32 = 4096;
const SALT_LEN: usize = 16;

/// A SCRAM-SHA-256 verifier, as stored by PostgreSQL in `pg_authid`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScramVerifier {
    pub salt: Vec<u8>,
    pub iterations: u32,
    pub stored_key: Vec<u8>,
    pub server_key: Vec<u8>,
}

impl std::fmt::Debug for ScramVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScramVerifier")
            .field("iterations", &self.iterations)
            .finish_non_exhaustive()
    }
}

impl ScramVerifier {
    /// Derives a verifier with a fresh random salt.
    pub fn new(password: &str) -> Result<Self> {
        let mut salt = vec![0u8; SALT_LEN];
        ring::rand::SystemRandom::new()
            .fill(&mut salt)
            .map_err(|_| Error::internal("CSPRNG unavailable"))?;
        Ok(Self::derive(password, salt, SCRAM_ITERATIONS))
    }

    /// Deterministic derivation (tests and known vectors).
    pub fn derive(password: &str, salt: Vec<u8>, iterations: u32) -> Self {
        // PostgreSQL applies SASLprep and falls back to the raw bytes when the
        // password is not valid for it; clients do the same.
        let normalized = stringprep::saslprep(password)
            .map(|p| p.into_owned())
            .unwrap_or_else(|_| password.to_owned());
        let mut salted = [0u8; 32];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            NonZeroU32::new(iterations.max(1)).expect("non-zero"),
            &salt,
            normalized.as_bytes(),
            &mut salted,
        );
        let key = hmac::Key::new(hmac::HMAC_SHA256, &salted);
        let client_key = hmac::sign(&key, b"Client Key");
        let server_key = hmac::sign(&key, b"Server Key");
        let stored_key = digest::digest(&digest::SHA256, client_key.as_ref());
        Self {
            salt,
            iterations,
            stored_key: stored_key.as_ref().to_vec(),
            server_key: server_key.as_ref().to_vec(),
        }
    }
}

/// A login role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Role {
    pub name: String,
    pub superuser: bool,
    pub can_login: bool,
    /// `None`: password authentication always fails for this role.
    pub password: Option<ScramVerifier>,
}

fn role_prefix() -> Vec<u8> {
    let mut w = KeyWriter::with_tag(tag::META);
    w.str("role");
    w.finish()
}

fn role_key(name: &str) -> Vec<u8> {
    let mut w = KeyWriter::with_tag(tag::META);
    w.str("role").str(name);
    w.finish()
}

pub fn get_role<E: KvEngine>(txn: &Transaction<E>, name: &str) -> Result<Option<Role>> {
    txn.get(Keyspace::Meta, &role_key(name))?
        .map(|raw| {
            postcard::from_bytes(&raw).map_err(|e| Error::corrupted(format!("role {name:?}: {e}")))
        })
        .transpose()
}

/// `true` once at least one role exists (the server has been bootstrapped).
pub fn has_roles<E: KvEngine>(txn: &Transaction<E>) -> Result<bool> {
    Ok(!txn.scan_prefix(Keyspace::Meta, &role_prefix())?.is_empty())
}

pub fn create_role<E: KvEngine>(txn: &mut Transaction<E>, role: &Role) -> Result<()> {
    if get_role(txn, &role.name)?.is_some() {
        return Err(Error::new(
            SqlState::new(b"42710"),
            format!("role \"{}\" already exists", role.name),
        ));
    }
    let encoded = postcard::to_stdvec(role).map_err(|e| Error::internal(e.to_string()))?;
    txn.put(Keyspace::Meta, role_key(&role.name), encoded);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use catasql_core::Env;
    use catasql_storage::MemoryEngine;
    use catasql_transaction::TxnManager;

    use super::*;

    /// Interoperability with real clients is covered by the wire test
    /// (`tests/integration/tests/wire.rs`), which logs in with tokio-postgres.
    #[test]
    fn derivation_is_deterministic_and_password_sensitive() {
        let salt = vec![7u8; 16];
        let v = ScramVerifier::derive("pencil", salt.clone(), 4096);
        assert_eq!(v.stored_key.len(), 32);
        assert_eq!(v.server_key.len(), 32);
        assert_eq!(v, ScramVerifier::derive("pencil", salt.clone(), 4096));
        assert_ne!(v, ScramVerifier::derive("pencil2", salt, 4096));
    }

    #[test]
    fn salts_are_random() {
        let a = ScramVerifier::new("x").unwrap();
        let b = ScramVerifier::new("x").unwrap();
        assert_ne!(a.salt, b.salt);
        assert!(
            !format!("{a:?}").contains("stored_key"),
            "Debug must not print key material"
        );
    }

    #[test]
    fn roles_are_stored_transactionally() {
        let (env, _) = Env::sim(1, 0);
        let mgr = TxnManager::open(Arc::new(MemoryEngine::new()), env).unwrap();
        assert!(!has_roles(&mgr.begin()).unwrap());
        let role = Role {
            name: "admin".into(),
            superuser: true,
            can_login: true,
            password: Some(ScramVerifier::new("secret").unwrap()),
        };
        let mut t = mgr.begin();
        create_role(&mut t, &role).unwrap();
        t.commit().unwrap();
        let t = mgr.begin();
        assert!(has_roles(&t).unwrap());
        assert_eq!(get_role(&t, "admin").unwrap(), Some(role.clone()));
        let mut t = mgr.begin();
        assert_eq!(
            create_role(&mut t, &role).unwrap_err().state.as_str(),
            "42710"
        );
    }
}
