//! Roles, SCRAM-SHA-256 verifiers (v0.1 step 4) and role membership
//! (step 8).
//!
//! Roles are MVCC rows in the `meta` keyspace (`m ‖ "role" ‖ name`), like the
//! rest of the catalog. A role stores a PostgreSQL-style verifier: salt,
//! iteration count, `StoredKey` and `ServerKey` (RFC 5802/7677). The
//! password and the salted password are never stored, so a stolen data
//! directory does not let anyone log in.
//!
//! Salts come from the operating system CSPRNG (`ring::rand::SystemRandom`),
//! never from the deterministic `SeededRng`.
//!
//! **Membership.** `GRANT r TO u` makes `u` a member of `r`; it is stored
//! in `u`'s row. A member with `INHERIT` holds the privileges of the roles it
//! belongs to, transitively through other `INHERIT` roles. A [`Principal`]
//! is that closure, computed per statement. Object privileges themselves
//! live with the objects (`catasql_catalog::acl`).

use std::num::NonZeroU32;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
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

    /// Parses a verifier in PostgreSQL's text form,
    /// `SCRAM-SHA-256$<iterations>:<salt>$<StoredKey>:<ServerKey>` (base64).
    /// Clients such as psql's `\password` send this instead of the
    /// password. `None` if `text` does not start with `SCRAM-SHA-256$`.
    pub fn parse(text: &str) -> Option<Result<Self>> {
        let rest = text.strip_prefix("SCRAM-SHA-256$")?;
        let invalid = || Error::new(SqlState::new(b"22023"), "invalid SCRAM secret");
        let parsed = (|| {
            let (head, keys) = rest.split_once('$')?;
            let (iterations, salt) = head.split_once(':')?;
            let (stored, server) = keys.split_once(':')?;
            let verifier = Self {
                salt: BASE64.decode(salt).ok()?,
                iterations: iterations.parse().ok().filter(|i| *i > 0)?,
                stored_key: BASE64.decode(stored).ok()?,
                server_key: BASE64.decode(server).ok()?,
            };
            (verifier.stored_key.len() == 32 && verifier.server_key.len() == 32).then_some(verifier)
        })();
        Some(parsed.ok_or_else(invalid))
    }

    /// PostgreSQL's text form, as accepted by [`parse`](Self::parse) and
    /// stored in `pg_authid.rolpassword`.
    pub fn to_text(&self) -> String {
        format!(
            "SCRAM-SHA-256${}:{}${}:{}",
            self.iterations,
            BASE64.encode(&self.salt),
            BASE64.encode(&self.stored_key),
            BASE64.encode(&self.server_key)
        )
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

/// A role: a user when it can log in, a group otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Role {
    pub name: String,
    pub superuser: bool,
    pub can_login: bool,
    /// `CREATEROLE`: may create, alter, drop and grant non-superuser roles.
    pub create_role: bool,
    /// `INHERIT`: holds the privileges of the roles it is a member of.
    pub inherit: bool,
    /// `None`: password authentication always fails for this role.
    pub password: Option<ScramVerifier>,
    /// Roles this one is a member of (`GRANT <role> TO <this>`).
    pub member_of: Vec<String>,
}

impl Role {
    /// A role with PostgreSQL's `CREATE ROLE` defaults: `NOLOGIN`,
    /// `INHERIT`, no password.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            superuser: false,
            can_login: false,
            create_role: false,
            inherit: true,
            password: None,
            member_of: Vec::new(),
        }
    }
}

/// Rejects names PostgreSQL reserves (`42939`).
pub fn check_role_name(name: &str) -> Result<()> {
    if name == "public" || name == "none" || name.starts_with("pg_") {
        return Err(Error::new(
            SqlState::RESERVED_NAME,
            format!("role name \"{name}\" is reserved"),
        ));
    }
    if name.is_empty() {
        return Err(Error::new(
            SqlState::new(b"42602"),
            "zero-length delimited identifier",
        ));
    }
    Ok(())
}

/// `42704 role "x" does not exist`.
pub fn undefined_role(name: &str) -> Error {
    Error::new(
        SqlState::UNDEFINED_OBJECT,
        format!("role \"{name}\" does not exist"),
    )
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

/// A role that must exist (`42704` otherwise).
pub fn require_role<E: KvEngine>(txn: &Transaction<E>, name: &str) -> Result<Role> {
    get_role(txn, name)?.ok_or_else(|| undefined_role(name))
}

/// Every role, in name order.
pub fn list_roles<E: KvEngine>(txn: &Transaction<E>) -> Result<Vec<Role>> {
    txn.scan_prefix(Keyspace::Meta, &role_prefix())?
        .into_iter()
        .map(|(_, raw)| {
            postcard::from_bytes(&raw).map_err(|e| Error::corrupted(format!("role entry: {e}")))
        })
        .collect()
}

pub fn create_role<E: KvEngine>(txn: &mut Transaction<E>, role: &Role) -> Result<()> {
    if get_role(txn, &role.name)?.is_some() {
        return Err(Error::new(
            SqlState::new(b"42710"),
            format!("role \"{}\" already exists", role.name),
        ));
    }
    put_role(txn, role)
}

/// Writes `role` (new or changed).
pub fn put_role<E: KvEngine>(txn: &mut Transaction<E>, role: &Role) -> Result<()> {
    let encoded = postcard::to_stdvec(role).map_err(|e| Error::internal(e.to_string()))?;
    txn.put(Keyspace::Meta, role_key(&role.name), encoded);
    Ok(())
}

pub fn delete_role<E: KvEngine>(txn: &mut Transaction<E>, name: &str) {
    txn.delete(Keyspace::Meta, role_key(name));
}

/// Roles reachable from `start` through membership, `start` included.
/// With `inherit_only`, only `INHERIT` roles pass on what they belong to.
/// Missing roles (dropped concurrently) are skipped.
fn closure<E: KvEngine>(
    txn: &Transaction<E>,
    start: &str,
    inherit_only: bool,
) -> Result<Vec<String>> {
    let mut seen = vec![start.to_owned()];
    let mut next = 0;
    while next < seen.len() {
        let name = seen[next].clone();
        next += 1;
        let Some(role) = get_role(txn, &name)? else {
            continue;
        };
        if inherit_only && !role.inherit {
            continue;
        }
        for parent in role.member_of {
            if !seen.contains(&parent) {
                seen.push(parent);
            }
        }
    }
    Ok(seen)
}

/// Whether `member` belongs to `role`, directly or not, ignoring `INHERIT`
/// (PostgreSQL's `is_member_of_role`: what `SET ROLE` needs).
pub fn is_member<E: KvEngine>(txn: &Transaction<E>, member: &str, role: &str) -> Result<bool> {
    Ok(closure(txn, member, false)?.iter().any(|r| r == role))
}

/// Who a statement runs as, with what it inherits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    pub name: String,
    pub superuser: bool,
    pub create_role: bool,
    /// Roles whose privileges apply: the role itself, the roles it inherits
    /// from, and `public`.
    pub roles: Vec<String>,
}

impl Principal {
    /// The built-in superuser of an embedded session, which has no role row
    /// (like PostgreSQL's single-user mode).
    pub fn internal(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            superuser: true,
            create_role: true,
            roles: vec![name.to_owned(), "public".to_owned()],
        }
    }

    /// Resolves `name` in the snapshot of `txn`. A role that no longer
    /// exists has no privileges beyond `public`'s.
    pub fn load<E: KvEngine>(txn: &Transaction<E>, name: &str) -> Result<Self> {
        let role = get_role(txn, name)?;
        let mut roles = if role.is_some() {
            closure(txn, name, true)?
        } else {
            vec![name.to_owned()]
        };
        roles.push("public".to_owned());
        Ok(Self {
            name: name.to_owned(),
            superuser: role.as_ref().is_some_and(|r| r.superuser),
            create_role: role.as_ref().is_some_and(|r| r.superuser || r.create_role),
            roles,
        })
    }

    /// Holds the privileges of `role` (PostgreSQL's `has_privs_of_role`):
    /// what owning an object through a group needs.
    pub fn acts_as(&self, role: &str) -> bool {
        self.superuser || self.roles.iter().any(|r| r == role)
    }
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
    fn verifiers_parse_from_postgres_text() {
        let v = ScramVerifier::derive("pencil", vec![1u8; 16], 4096);
        let text = v.to_text();
        assert_eq!(ScramVerifier::parse(&text).unwrap().unwrap(), v);
        assert!(ScramVerifier::parse("pencil").is_none());
        let bad = ScramVerifier::parse("SCRAM-SHA-256$0:AA==$AA==:AA==").unwrap();
        assert_eq!(bad.unwrap_err().state.as_str(), "22023");
    }

    #[test]
    fn principals_inherit_through_inherit_roles_only() {
        let (env, _) = Env::sim(1, 0);
        let mgr = TxnManager::open(Arc::new(MemoryEngine::new()), env).unwrap();
        let mut t = mgr.begin();
        // alice -> staff -> readers; staff is NOINHERIT.
        create_role(&mut t, &Role::new("readers")).unwrap();
        let staff = Role {
            inherit: false,
            member_of: vec!["readers".into()],
            ..Role::new("staff")
        };
        create_role(&mut t, &staff).unwrap();
        let alice = Role {
            member_of: vec!["staff".into()],
            ..Role::new("alice")
        };
        create_role(&mut t, &alice).unwrap();
        let p = Principal::load(&t, "alice").unwrap();
        assert_eq!(p.roles, ["alice", "staff", "public"]);
        assert!(p.acts_as("staff") && !p.acts_as("readers"));
        assert!(is_member(&t, "alice", "readers").unwrap());
        assert!(!is_member(&t, "readers", "alice").unwrap());
        let ghost = Principal::load(&t, "ghost").unwrap();
        assert_eq!(ghost.roles, ["ghost", "public"]);
        assert!(!ghost.superuser);
        assert_eq!(check_role_name("pg_x").unwrap_err().state.as_str(), "42939");
        assert_eq!(
            check_role_name("public").unwrap_err().state.as_str(),
            "42939"
        );
    }

    #[test]
    fn roles_are_stored_transactionally() {
        let (env, _) = Env::sim(1, 0);
        let mgr = TxnManager::open(Arc::new(MemoryEngine::new()), env).unwrap();
        assert!(!has_roles(&mgr.begin()).unwrap());
        let role = Role {
            superuser: true,
            can_login: true,
            password: Some(ScramVerifier::new("secret").unwrap()),
            ..Role::new("admin")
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
