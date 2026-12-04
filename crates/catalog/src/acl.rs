//! Privileges and access control lists, as in PostgreSQL's `aclitem[]`.
//!
//! An object's owner holds every privilege on it implicitly; the ACL lists
//! what was granted to other roles. The grantee [`PUBLIC`] stands for every
//! role (PostgreSQL reserves the name `public`, so no role can have it).

use serde::{Deserialize, Serialize};

/// A set of privileges (bit flags).
pub type Privileges = u16;

pub const SELECT: Privileges = 1 << 0;
pub const INSERT: Privileges = 1 << 1;
pub const UPDATE: Privileges = 1 << 2;
pub const DELETE: Privileges = 1 << 3;
pub const TRUNCATE: Privileges = 1 << 4;
pub const REFERENCES: Privileges = 1 << 5;
pub const TRIGGER: Privileges = 1 << 6;
pub const USAGE: Privileges = 1 << 7;
pub const CREATE: Privileges = 1 << 8;

/// `ALL` on a table.
pub const TABLE_ALL: Privileges =
    SELECT | INSERT | UPDATE | DELETE | TRUNCATE | REFERENCES | TRIGGER;
/// `ALL` on a schema.
pub const SCHEMA_ALL: Privileges = USAGE | CREATE;

/// The grantee that stands for every role.
pub const PUBLIC: &str = "public";

/// SQL names, in PostgreSQL's `aclitem` order.
const NAMES: [(Privileges, &str); 9] = [
    (SELECT, "SELECT"),
    (INSERT, "INSERT"),
    (UPDATE, "UPDATE"),
    (DELETE, "DELETE"),
    (TRUNCATE, "TRUNCATE"),
    (REFERENCES, "REFERENCES"),
    (TRIGGER, "TRIGGER"),
    (USAGE, "USAGE"),
    (CREATE, "CREATE"),
];

/// SQL name of a single privilege bit.
pub fn privilege_name(p: Privileges) -> &'static str {
    NAMES
        .iter()
        .find(|(bit, _)| *bit == p)
        .map_or("?", |(_, n)| n)
}

/// Each privilege in `set`, one bit at a time.
pub fn each(set: Privileges) -> impl Iterator<Item = Privileges> {
    NAMES
        .iter()
        .map(|(bit, _)| *bit)
        .filter(move |bit| set & bit != 0)
}

/// Privileges granted to one role (or [`PUBLIC`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AclItem {
    pub grantee: String,
    pub privileges: Privileges,
}

/// Adds `privileges` for `grantee`.
pub fn grant(acl: &mut Vec<AclItem>, grantee: &str, privileges: Privileges) {
    match acl.iter_mut().find(|i| i.grantee == grantee) {
        Some(item) => item.privileges |= privileges,
        None => acl.push(AclItem {
            grantee: grantee.to_owned(),
            privileges,
        }),
    }
}

/// Removes `privileges` from `grantee`; entries left empty are dropped.
pub fn revoke(acl: &mut Vec<AclItem>, grantee: &str, privileges: Privileges) {
    for item in acl.iter_mut().filter(|i| i.grantee == grantee) {
        item.privileges &= !privileges;
    }
    acl.retain(|i| i.privileges != 0);
}

/// Everything `acl` grants to any of `roles` (which should include
/// [`PUBLIC`]).
pub fn granted(acl: &[AclItem], roles: &[String]) -> Privileges {
    acl.iter()
        .filter(|i| roles.contains(&i.grantee))
        .fold(0, |acc, i| acc | i.privileges)
}

/// Renames `from` to `to` in `acl`.
pub fn rename(acl: &mut [AclItem], from: &str, to: &str) {
    for item in acl.iter_mut().filter(|i| i.grantee == from) {
        item.grantee = to.to_owned();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grant_and_revoke_merge_per_grantee() {
        let mut acl = Vec::new();
        grant(&mut acl, "alice", SELECT);
        grant(&mut acl, "alice", INSERT);
        grant(&mut acl, PUBLIC, SELECT);
        assert_eq!(acl.len(), 2);
        let alice = vec!["alice".to_owned(), PUBLIC.to_owned()];
        assert_eq!(granted(&acl, &alice), SELECT | INSERT);
        assert_eq!(granted(&acl, &["bob".to_owned()]), 0);
        revoke(&mut acl, "alice", TABLE_ALL);
        assert_eq!(acl.len(), 1);
        assert_eq!(granted(&acl, &alice), SELECT);
        assert_eq!(
            each(SELECT | DELETE)
                .map(privilege_name)
                .collect::<Vec<_>>(),
            ["SELECT", "DELETE"]
        );
    }
}
