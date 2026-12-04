//! Authorization (v0.1 step 8): who the session is, role statements,
//! `GRANT`/`REVOKE`, and the privilege check every plan goes through.
//!
//! Semantics follow PostgreSQL, with two simplifications:
//! - `CREATEROLE` lets a role create, alter, drop and grant any
//!   non-superuser role (PostgreSQL 15 and earlier; 16 also requires
//!   `ADMIN OPTION` on the role).
//! - No grant options and no column privileges: only an object's owner (or
//!   a superuser) grants on it.
//!
//! Superusers skip every privilege check. An object's owner, and any role
//! that inherits from it, holds every privilege on it.

use catasql_catalog::acl::{self, Privileges};
use catasql_catalog::{SchemaDef, TableDef, Value};
use catasql_core::{Error, Result, SqlState};
use catasql_parser::ast::{
    self, AlterRoleOperation, GrantObjects, Grantee, GranteeName, GranteesType, Ident, ObjectName,
    ObjectType, Owner, Password, RoleOption, Statement,
};
use catasql_planner::{Node, Plan};
use catasql_security::{Principal, Role, ScramVerifier, undefined_role};
use catasql_storage::KvEngine;
use catasql_transaction::Transaction;

use crate::Output;

/// Who a session is.
#[derive(Debug, Clone)]
pub(crate) struct Identity {
    /// The role that logged in. `SET SESSION AUTHORIZATION` needs it to be
    /// a superuser.
    pub(crate) authenticated: String,
    /// Embedded session: the authenticated role is a built-in superuser
    /// with no role row.
    pub(crate) trusted: bool,
    /// `session_user`.
    pub(crate) session_user: String,
    /// `current_user`: privileges are checked against it (`SET ROLE`).
    pub(crate) current_user: String,
}

impl Identity {
    pub(crate) fn new(user: String, trusted: bool) -> Self {
        Self {
            authenticated: user.clone(),
            trusted,
            session_user: user.clone(),
            current_user: user,
        }
    }

    fn is_internal(&self, name: &str) -> bool {
        self.trusted && name == self.authenticated
    }

    fn principal_of<E: KvEngine>(&self, txn: &Transaction<E>, name: &str) -> Result<Principal> {
        if self.is_internal(name) {
            Ok(Principal::internal(name))
        } else {
            Principal::load(txn, name)
        }
    }

    /// The current role, resolved in the snapshot of `txn`.
    pub(crate) fn principal<E: KvEngine>(&self, txn: &Transaction<E>) -> Result<Principal> {
        self.principal_of(txn, &self.current_user)
    }

    /// Resolves `CURRENT_USER`, `CURRENT_ROLE` and `SESSION_USER` written
    /// where a role name goes.
    fn role_name(&self, i: &Ident) -> String {
        if i.quote_style.is_none() {
            match i.value.to_ascii_lowercase().as_str() {
                "current_user" | "current_role" => return self.current_user.clone(),
                "session_user" => return self.session_user.clone(),
                _ => {}
            }
        }
        catasql_planner::ident(i)
    }
}

fn denied(message: impl Into<String>) -> Error {
    Error::new(SqlState::INSUFFICIENT_PRIVILEGE, message)
}

fn unsupported(what: &str) -> Error {
    Error::new(
        SqlState::FEATURE_NOT_SUPPORTED,
        format!("{what} is not supported yet"),
    )
}

// ---------------------------------------------------------------- SET ROLE

/// Statements that change or show who the session is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IdentityStatement {
    /// `SET ROLE r` (`None`: `SET ROLE NONE`, `RESET ROLE`).
    SetRole(Option<String>),
    /// `SET SESSION AUTHORIZATION u` (`None`: `DEFAULT`, `RESET`).
    SetSessionAuthorization(Option<String>),
    ShowRole,
    ShowSessionAuthorization,
    ShowIsSuperuser,
}

/// Recognizes `SET ROLE`, `SET SESSION AUTHORIZATION`, their `RESET`
/// forms and `SHOW`. `None` for any other statement.
pub(crate) fn identity_statement(stmt: &Statement) -> Option<Result<IdentityStatement>> {
    use IdentityStatement as I;
    use ast::{ContextModifier, Reset, Set, SetSessionAuthorizationParamKind as Kind};
    let local = || Err(unsupported("SET LOCAL for roles"));
    Some(match stmt {
        Statement::Set(Set::SetRole {
            context_modifier,
            role_name,
        }) => match context_modifier {
            Some(ContextModifier::Local) => local(),
            _ => Ok(I::SetRole(role_name.as_ref().map(catasql_planner::ident))),
        },
        Statement::Set(Set::SetSessionAuthorization(p)) => match (&p.scope, &p.kind) {
            (ContextModifier::Local, _) => local(),
            (_, Kind::Default) => Ok(I::SetSessionAuthorization(None)),
            (_, Kind::User(u)) => Ok(I::SetSessionAuthorization(Some(catasql_planner::ident(u)))),
        },
        Statement::Reset(r) => match &r.reset {
            Reset::SessionAuthorization => Ok(I::SetSessionAuthorization(None)),
            Reset::ConfigurationParameter(name)
                if name.to_string().eq_ignore_ascii_case("role") =>
            {
                Ok(I::SetRole(None))
            }
            _ => return None,
        },
        Statement::ShowVariable { variable } => match variable.as_slice() {
            [v] if v.value.eq_ignore_ascii_case("role") => Ok(I::ShowRole),
            [v] if v.value.eq_ignore_ascii_case("session_authorization") => {
                Ok(I::ShowSessionAuthorization)
            }
            [v] if v.value.eq_ignore_ascii_case("is_superuser") => Ok(I::ShowIsSuperuser),
            _ => return None,
        },
        _ => return None,
    })
}

/// Applies an [`IdentityStatement`], checking membership in `txn`'s
/// snapshot.
pub(crate) fn change_identity<E: KvEngine>(
    txn: &Transaction<E>,
    identity: &mut Identity,
    stmt: IdentityStatement,
) -> Result<Output> {
    use IdentityStatement as I;
    let show = |name: &str, value: String| Output::Rows {
        columns: vec![(name.to_owned(), catasql_catalog::DataType::Text)],
        rows: vec![vec![Value::Text(value)]],
    };
    match stmt {
        I::SetRole(None) => identity.current_user = identity.session_user.clone(),
        I::SetRole(Some(role)) => {
            catasql_security::require_role(txn, &role)?;
            let session = identity.principal_of(txn, &identity.session_user.clone())?;
            if !session.superuser
                && !catasql_security::is_member(txn, &identity.session_user, &role)?
            {
                return Err(denied(format!("permission denied to set role \"{role}\"")));
            }
            identity.current_user = role;
        }
        I::SetSessionAuthorization(user) => {
            let user = user.unwrap_or_else(|| identity.authenticated.clone());
            if user != identity.authenticated {
                let original = identity.principal_of(txn, &identity.authenticated.clone())?;
                if !original.superuser {
                    return Err(denied("permission denied to set session authorization"));
                }
                catasql_security::require_role(txn, &user)?;
            }
            identity.session_user = user.clone();
            identity.current_user = user;
        }
        I::ShowRole => {
            let role = if identity.current_user == identity.session_user {
                "none".to_owned()
            } else {
                identity.current_user.clone()
            };
            return Ok(show("role", role));
        }
        I::ShowIsSuperuser => {
            let on = identity.principal(txn)?.superuser;
            return Ok(show(
                "is_superuser",
                if on { "on" } else { "off" }.to_owned(),
            ));
        }
        I::ShowSessionAuthorization => {
            return Ok(show("session_authorization", identity.session_user.clone()));
        }
    }
    Ok(Output::command("SET"))
}

// ---------------------------------------------------------------- privilege checks

/// Every privilege on `def` if `p` owns it, otherwise what was granted.
fn table_privileges(p: &Principal, def: &TableDef) -> Privileges {
    if p.acts_as(&def.owner) {
        acl::TABLE_ALL
    } else {
        acl::granted(&def.acl, &p.roles)
    }
}

fn schema_privileges(p: &Principal, schema: &SchemaDef) -> Privileges {
    if p.superuser || (!schema.owner.is_empty() && p.acts_as(&schema.owner)) {
        acl::SCHEMA_ALL
    } else {
        acl::granted(&schema.acl, &p.roles)
    }
}

fn require_schema<E: KvEngine>(
    txn: &Transaction<E>,
    p: &Principal,
    want: Privileges,
) -> Result<()> {
    let schema = catasql_catalog::get_schema(txn)?;
    if schema_privileges(p, &schema) & want != want {
        return Err(denied(format!(
            "permission denied for schema {}",
            schema.name
        )));
    }
    Ok(())
}

fn require_owner(p: &Principal, def: &TableDef, kind: &str, name: &str) -> Result<()> {
    if p.acts_as(&def.owner) {
        Ok(())
    } else {
        Err(denied(format!("must be owner of {kind} {name}")))
    }
}

fn scanned<'a>(node: &'a Node, out: &mut Vec<&'a TableDef>) {
    match node {
        Node::Scan { scan, .. } => out.push(&scan.table),
        n => n.children().into_iter().for_each(|c| scanned(c, out)),
    }
}

/// Table privileges `plan` needs.
fn needs(plan: &Plan) -> Vec<(&TableDef, Privileges)> {
    let reads = |e: Option<&catasql_planner::Expr>| e.is_some_and(|e| !e.columns().is_empty());
    match plan {
        Plan::Select(s) => {
            let mut tables = Vec::new();
            scanned(&s.root, &mut tables);
            tables.into_iter().map(|t| (t, acl::SELECT)).collect()
        }
        Plan::Explain { plan, .. } => needs(plan),
        Plan::Insert { table, .. } => vec![(table, acl::INSERT)],
        Plan::Update {
            scan, assignments, ..
        } => {
            // Reading columns (in WHERE or SET) also needs SELECT.
            let select =
                reads(scan.filter.as_ref()) || assignments.iter().any(|(_, e)| reads(Some(e)));
            vec![(
                &scan.table,
                acl::UPDATE | if select { acl::SELECT } else { 0 },
            )]
        }
        Plan::Delete { scan } => {
            let select = reads(scan.filter.as_ref());
            vec![(
                &scan.table,
                acl::DELETE | if select { acl::SELECT } else { 0 },
            )]
        }
        _ => Vec::new(),
    }
}

/// Fails with `42501` unless `p` may run `plan`.
pub(crate) fn check_plan<E: KvEngine>(
    txn: &Transaction<E>,
    p: &Principal,
    plan: &Plan,
) -> Result<()> {
    if p.superuser {
        return Ok(());
    }
    let tables = needs(plan);
    if !tables.is_empty() {
        require_schema(txn, p, acl::USAGE)?;
    }
    for (def, want) in tables {
        let missing = want & !table_privileges(p, def);
        if missing != 0 {
            return Err(denied(format!("permission denied for table {}", def.name)));
        }
    }
    match plan {
        Plan::CreateTable { .. } => require_schema(txn, p, acl::CREATE),
        Plan::CreateIndex { table, .. } => {
            require_schema(txn, p, acl::USAGE)?;
            match catasql_catalog::get_table(txn, table)? {
                Some(def) => require_owner(p, &def, "table", table),
                None => Ok(()),
            }
        }
        Plan::DropTable { names, .. } => {
            require_schema(txn, p, acl::USAGE)?;
            for name in names {
                if let Some(def) = catasql_catalog::get_table(txn, name)? {
                    require_owner(p, &def, "table", name)?;
                }
            }
            Ok(())
        }
        Plan::DropIndex { names, .. } => {
            require_schema(txn, p, acl::USAGE)?;
            for name in names {
                if let Some(table) = catasql_catalog::index_owner(txn, name)?
                    && let Some(def) = catasql_catalog::get_table(txn, &table)?
                {
                    require_owner(p, &def, "index", name)?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------- role statements

/// Command tag of a statement handled by [`execute`], or `None`.
pub(crate) fn dcl_tag(stmt: &Statement) -> Option<&'static str> {
    Some(match stmt {
        Statement::CreateRole(_) => "CREATE ROLE",
        Statement::AlterRole { .. } => "ALTER ROLE",
        Statement::Drop {
            object_type: ObjectType::Role | ObjectType::User,
            ..
        } => "DROP ROLE",
        Statement::Grant(_) => "GRANT",
        Statement::Revoke(_) => "REVOKE",
        Statement::GrantRole(_) => "GRANT ROLE",
        Statement::RevokeRole(_) => "REVOKE ROLE",
        Statement::AlterTable(a)
            if a.operations.len() == 1
                && matches!(a.operations[0], ast::AlterTableOperation::OwnerTo { .. }) =>
        {
            "ALTER TABLE"
        }
        _ => return None,
    })
}

/// Runs a statement for which [`dcl_tag`] is `Some`.
pub(crate) fn execute<E: KvEngine>(
    txn: &mut Transaction<E>,
    stmt: &Statement,
    identity: &Identity,
) -> Result<Output> {
    let p = identity.principal(txn)?;
    let tag = dcl_tag(stmt).unwrap_or("?");
    match stmt {
        Statement::CreateRole(c) => create_role(txn, c, &p, identity)?,
        Statement::AlterRole { name, operation } => {
            alter_role(txn, &identity.role_name(name), operation, &p, identity)?
        }
        Statement::Drop {
            names, if_exists, ..
        } => drop_roles(txn, names, *if_exists, &p, identity)?,
        Statement::Grant(g) => {
            if g.with_grant_option {
                return Err(unsupported("WITH GRANT OPTION"));
            }
            if g.granted_by.is_some() || g.as_grantor.is_some() {
                return Err(unsupported("GRANTED BY"));
            }
            if g.current_grants.is_some() {
                return Err(unsupported("COPY CURRENT GRANTS"));
            }
            privileges(
                txn,
                &g.privileges,
                g.objects.as_ref(),
                &g.grantees,
                true,
                &p,
                identity,
            )?
        }
        Statement::Revoke(r) => {
            if r.grant_option_for {
                return Err(unsupported("REVOKE GRANT OPTION FOR"));
            }
            if r.granted_by.is_some() {
                return Err(unsupported("GRANTED BY"));
            }
            privileges(
                txn,
                &r.privileges,
                r.objects.as_ref(),
                &r.grantees,
                false,
                &p,
                identity,
            )?
        }
        Statement::GrantRole(g) => {
            if !g.options.is_empty() {
                return Err(unsupported("WITH ADMIN/INHERIT/SET OPTION"));
            }
            if g.granted_by.is_some() {
                return Err(unsupported("GRANTED BY"));
            }
            membership(txn, &g.roles, &g.grantees, true, &p, identity)?
        }
        Statement::RevokeRole(r) => {
            if r.option_for.is_some() {
                return Err(unsupported("REVOKE … OPTION FOR"));
            }
            if r.granted_by.is_some() {
                return Err(unsupported("GRANTED BY"));
            }
            membership(txn, &r.roles, &r.grantees, false, &p, identity)?
        }
        Statement::AlterTable(a) => {
            if let ast::AlterTableOperation::OwnerTo { new_owner } = &a.operations[0] {
                let owner = match new_owner {
                    Owner::Ident(i) => identity.role_name(i),
                    Owner::CurrentRole | Owner::CurrentUser => identity.current_user.clone(),
                    Owner::SessionUser => identity.session_user.clone(),
                };
                alter_owner(txn, &a.name, a.if_exists, &owner, &p)?;
            }
        }
        _ => return Err(Error::internal("not a role statement")),
    }
    Ok(Output::command(tag))
}

/// Whether `p` may create, alter, drop or grant `role`.
fn can_manage(p: &Principal, role: &Role) -> bool {
    p.superuser || (p.create_role && !role.superuser)
}

fn password(p: &Password) -> Result<Option<ScramVerifier>> {
    let text = match p {
        Password::NullPassword => return Ok(None),
        Password::Password(ast::Expr::Value(v)) => match &v.value {
            ast::Value::SingleQuotedString(s) => s.clone(),
            _ => return Err(unsupported("a non-string password")),
        },
        Password::Password(_) => return Err(unsupported("a password expression")),
    };
    // PostgreSQL: "empty string is not a valid password, clearing password".
    if text.is_empty() {
        return Ok(None);
    }
    if let Some(verifier) = ScramVerifier::parse(&text) {
        return verifier.map(Some);
    }
    if text.len() == 35 && text.starts_with("md5") {
        return Err(unsupported("MD5 password hashes"));
    }
    ScramVerifier::new(&text).map(Some)
}

/// Attributes CataSQL does not implement: only their negative forms pass.
fn reject_unsupported(option: &str, value: Option<bool>) -> Result<()> {
    if value == Some(true) {
        return Err(unsupported(option));
    }
    Ok(())
}

fn create_role<E: KvEngine>(
    txn: &mut Transaction<E>,
    c: &ast::CreateRole,
    p: &Principal,
    identity: &Identity,
) -> Result<()> {
    reject_unsupported("CREATEDB", c.create_db)?;
    reject_unsupported("REPLICATION", c.replication)?;
    reject_unsupported("BYPASSRLS", c.bypassrls)?;
    if c.connection_limit.is_some() {
        return Err(unsupported("CONNECTION LIMIT"));
    }
    if c.valid_until.is_some() {
        return Err(unsupported("VALID UNTIL"));
    }
    if !c.admin.is_empty() {
        return Err(unsupported("ADMIN in CREATE ROLE"));
    }
    if c.authorization_owner.is_some() {
        return Err(unsupported("AUTHORIZATION in CREATE ROLE"));
    }
    if !p.create_role {
        return Err(denied("permission denied to create role"));
    }
    if c.superuser == Some(true) && !p.superuser {
        return Err(denied("permission denied to create role"));
    }
    let verifier = c.password.as_ref().map(password).transpose()?.flatten();
    for name in &c.names {
        let name = match name.0.as_slice() {
            [ast::ObjectNamePart::Identifier(i)] => catasql_planner::ident(i),
            _ => {
                return Err(Error::new(
                    SqlState::SYNTAX_ERROR,
                    format!("invalid role name {name}"),
                ));
            }
        };
        catasql_security::check_role_name(&name)?;
        if c.if_not_exists && catasql_security::get_role(txn, &name)?.is_some() {
            continue;
        }
        let mut role = Role {
            superuser: c.superuser.unwrap_or(false),
            can_login: c.login.unwrap_or(false),
            create_role: c.create_role.unwrap_or(false),
            inherit: c.inherit.unwrap_or(true),
            password: verifier.clone(),
            ..Role::new(name.clone())
        };
        // IN ROLE: the new role joins these.
        for group in c.in_role.iter().chain(&c.in_group) {
            let group = identity.role_name(group);
            let target = catasql_security::require_role(txn, &group)?;
            if !can_manage(p, &target) {
                return Err(denied(format!(
                    "permission denied to grant role \"{group}\""
                )));
            }
            if !role.member_of.contains(&group) {
                role.member_of.push(group);
            }
        }
        catasql_security::create_role(txn, &role)?;
        // ROLE / USER: these join the new role.
        for member in c.role.iter().chain(&c.user) {
            let member = identity.role_name(member);
            let mut m = catasql_security::require_role(txn, &member)?;
            if !m.member_of.contains(&name) {
                m.member_of.push(name.clone());
                catasql_security::put_role(txn, &m)?;
            }
        }
    }
    Ok(())
}

fn alter_role<E: KvEngine>(
    txn: &mut Transaction<E>,
    name: &str,
    op: &AlterRoleOperation,
    p: &Principal,
    identity: &Identity,
) -> Result<()> {
    let mut role = catasql_security::require_role(txn, name)?;
    match op {
        AlterRoleOperation::WithOptions { options } => {
            let own_password =
                name == p.name && options.iter().all(|o| matches!(o, RoleOption::Password(_)));
            let touches_superuser = options
                .iter()
                .any(|o| matches!(o, RoleOption::SuperUser(_)));
            if !own_password && (!can_manage(p, &role) || (touches_superuser && !p.superuser)) {
                return Err(denied("permission denied to alter role"));
            }
            for option in options {
                match option {
                    RoleOption::Login(b) => role.can_login = *b,
                    RoleOption::SuperUser(b) => role.superuser = *b,
                    RoleOption::CreateRole(b) => role.create_role = *b,
                    RoleOption::Inherit(b) => role.inherit = *b,
                    RoleOption::Password(pw) => role.password = password(pw)?,
                    RoleOption::CreateDB(b) => reject_unsupported("CREATEDB", Some(*b))?,
                    RoleOption::Replication(b) => reject_unsupported("REPLICATION", Some(*b))?,
                    RoleOption::BypassRLS(b) => reject_unsupported("BYPASSRLS", Some(*b))?,
                    RoleOption::ConnectionLimit(_) => return Err(unsupported("CONNECTION LIMIT")),
                    RoleOption::ValidUntil(_) => return Err(unsupported("VALID UNTIL")),
                }
            }
            catasql_security::put_role(txn, &role)
        }
        AlterRoleOperation::RenameRole { role_name } => {
            let new = catasql_planner::ident(role_name);
            if name == identity.session_user {
                return Err(unsupported("renaming the session user"));
            }
            if name == identity.current_user {
                return Err(unsupported("renaming the current user"));
            }
            if !can_manage(p, &role) {
                return Err(denied("permission denied to rename role"));
            }
            catasql_security::check_role_name(&new)?;
            if catasql_security::get_role(txn, &new)?.is_some() {
                return Err(Error::new(
                    SqlState::DUPLICATE_OBJECT,
                    format!("role \"{new}\" already exists"),
                ));
            }
            rename_role(txn, role, &new)
        }
        _ => Err(unsupported(&format!("ALTER ROLE {op}"))),
    }
}

/// Renames a role and every reference to it: memberships, table owners and
/// privileges.
fn rename_role<E: KvEngine>(txn: &mut Transaction<E>, mut role: Role, new: &str) -> Result<()> {
    let old = std::mem::replace(&mut role.name, new.to_owned());
    catasql_security::delete_role(txn, &old);
    catasql_security::put_role(txn, &role)?;
    for mut r in catasql_security::list_roles(txn)? {
        if r.member_of.contains(&old) {
            for m in r.member_of.iter_mut().filter(|m| **m == old) {
                *m = new.to_owned();
            }
            catasql_security::put_role(txn, &r)?;
        }
    }
    for mut def in catasql_catalog::list_tables(txn)? {
        if def.owner == old || def.acl.iter().any(|i| i.grantee == old) {
            if def.owner == old {
                def.owner = new.to_owned();
            }
            acl::rename(&mut def.acl, &old, new);
            catasql_catalog::update_table(txn, &def)?;
        }
    }
    let mut schema = catasql_catalog::get_schema(txn)?;
    if schema.acl.iter().any(|i| i.grantee == old) {
        acl::rename(&mut schema.acl, &old, new);
        catasql_catalog::update_schema(txn, &schema)?;
    }
    Ok(())
}

fn drop_roles<E: KvEngine>(
    txn: &mut Transaction<E>,
    names: &[ObjectName],
    if_exists: bool,
    p: &Principal,
    identity: &Identity,
) -> Result<()> {
    if !p.create_role {
        return Err(denied("permission denied to drop role"));
    }
    for name in names {
        let name = catasql_planner::object_name(name)?;
        let Some(role) = catasql_security::get_role(txn, &name)? else {
            if if_exists {
                continue;
            }
            return Err(undefined_role(&name));
        };
        if name == identity.current_user {
            return Err(Error::new(
                SqlState::OBJECT_IN_USE,
                "current user cannot be dropped",
            ));
        }
        if name == identity.session_user {
            return Err(Error::new(
                SqlState::OBJECT_IN_USE,
                "session user cannot be dropped",
            ));
        }
        if !can_manage(p, &role) {
            return Err(denied("permission denied to drop role"));
        }
        let depends = catasql_catalog::list_tables(txn)?
            .iter()
            .any(|t| t.owner == name || t.acl.iter().any(|i| i.grantee == name))
            || catasql_catalog::get_schema(txn)?
                .acl
                .iter()
                .any(|i| i.grantee == name);
        if depends {
            return Err(Error::new(
                SqlState::DEPENDENT_OBJECTS_STILL_EXIST,
                format!("role \"{name}\" cannot be dropped because some objects depend on it"),
            ));
        }
        for mut r in catasql_security::list_roles(txn)? {
            if r.member_of.contains(&name) {
                r.member_of.retain(|m| *m != name);
                catasql_security::put_role(txn, &r)?;
            }
        }
        catasql_security::delete_role(txn, &name);
    }
    Ok(())
}

/// A grantee: `Some(role)`, or `None` for `PUBLIC`.
fn grantee(g: &Grantee, identity: &Identity) -> Result<Option<String>> {
    match (&g.grantee_type, &g.name) {
        (GranteesType::Public, _) => Ok(None),
        (
            GranteesType::None | GranteesType::Role | GranteesType::User | GranteesType::Group,
            Some(GranteeName::ObjectName(name)),
        ) => match name.0.as_slice() {
            [ast::ObjectNamePart::Identifier(i)] => {
                let name = identity.role_name(i);
                Ok((name != acl::PUBLIC || i.quote_style.is_some()).then_some(name))
            }
            _ => Err(Error::new(
                SqlState::SYNTAX_ERROR,
                format!("invalid role name {name}"),
            )),
        },
        _ => Err(unsupported(&format!("grantee {g}"))),
    }
}

/// `GRANT`/`REVOKE` role membership.
fn membership<E: KvEngine>(
    txn: &mut Transaction<E>,
    roles: &[Ident],
    grantees: &[Grantee],
    grant: bool,
    p: &Principal,
    identity: &Identity,
) -> Result<()> {
    for role in roles {
        let role = identity.role_name(role);
        let target = catasql_security::require_role(txn, &role)?;
        if !can_manage(p, &target) {
            let verb = if grant { "grant" } else { "revoke" };
            return Err(denied(format!(
                "permission denied to {verb} role \"{role}\""
            )));
        }
        for g in grantees {
            let member = grantee(g, identity)?.ok_or_else(|| undefined_role(acl::PUBLIC))?;
            let mut m = catasql_security::require_role(txn, &member)?;
            if grant {
                // A cycle would make every role in it a member of itself.
                if catasql_security::is_member(txn, &role, &member)? {
                    return Err(Error::new(
                        SqlState::INVALID_GRANT_OPERATION,
                        format!("role \"{role}\" is a member of role \"{member}\""),
                    ));
                }
                if !m.member_of.contains(&role) {
                    m.member_of.push(role.clone());
                    catasql_security::put_role(txn, &m)?;
                }
            } else if m.member_of.contains(&role) {
                m.member_of.retain(|r| *r != role);
                catasql_security::put_role(txn, &m)?;
            }
        }
    }
    Ok(())
}

/// The privilege set named in `GRANT`/`REVOKE` for an object kind.
fn privilege_set(privileges: &ast::Privileges, kind: &str, all: Privileges) -> Result<Privileges> {
    let actions = match privileges {
        ast::Privileges::All { .. } => return Ok(all),
        ast::Privileges::Actions(a) => a,
    };
    let mut set = 0;
    for action in actions {
        use ast::Action as A;
        let (bit, columns) = match action {
            A::Select { columns } => (acl::SELECT, columns.is_some()),
            A::Insert { columns } => (acl::INSERT, columns.is_some()),
            A::Update { columns } => (acl::UPDATE, columns.is_some()),
            A::References { columns } => (acl::REFERENCES, columns.is_some()),
            A::Delete => (acl::DELETE, false),
            A::Truncate => (acl::TRUNCATE, false),
            A::Trigger => (acl::TRIGGER, false),
            A::Usage => (acl::USAGE, false),
            A::Create { obj_type: None } => (acl::CREATE, false),
            other => {
                return Err(Error::new(
                    SqlState::INVALID_GRANT_OPERATION,
                    format!("invalid privilege type {other} for {kind}"),
                ));
            }
        };
        if columns {
            return Err(unsupported("column privileges"));
        }
        if bit & all == 0 {
            return Err(Error::new(
                SqlState::INVALID_GRANT_OPERATION,
                format!(
                    "invalid privilege type {} for {kind}",
                    acl::privilege_name(bit)
                ),
            ));
        }
        set |= bit;
    }
    Ok(set)
}

fn schema_name(name: &ObjectName) -> Result<()> {
    let n = name.to_string();
    let n = match name.0.as_slice() {
        [ast::ObjectNamePart::Identifier(i)] => catasql_planner::ident(i),
        _ => n,
    };
    if n == catasql_catalog::PUBLIC_SCHEMA {
        Ok(())
    } else {
        Err(Error::new(
            SqlState::INVALID_SCHEMA_NAME,
            format!("schema \"{n}\" does not exist"),
        ))
    }
}

/// `GRANT`/`REVOKE` privileges on objects.
fn privileges<E: KvEngine>(
    txn: &mut Transaction<E>,
    privileges: &ast::Privileges,
    objects: Option<&GrantObjects>,
    grantees: &[Grantee],
    grant: bool,
    p: &Principal,
    identity: &Identity,
) -> Result<()> {
    let mut names = Vec::with_capacity(grantees.len());
    for g in grantees {
        let name = grantee(g, identity)?.unwrap_or_else(|| acl::PUBLIC.to_owned());
        if name != acl::PUBLIC {
            catasql_security::require_role(txn, &name)?;
        }
        names.push(name);
    }
    let apply = |list: &mut Vec<catasql_catalog::AclItem>, set: Privileges| {
        for name in &names {
            if grant {
                acl::grant(list, name, set);
            } else {
                acl::revoke(list, name, set);
            }
        }
    };
    let tables: Vec<TableDef> = match objects {
        Some(GrantObjects::Tables(list)) => {
            let mut defs = Vec::with_capacity(list.len());
            for name in list {
                let name = catasql_planner::object_name(name)?;
                match catasql_catalog::get_table(txn, &name)? {
                    Some(def) => defs.push(def),
                    None if catasql_catalog::index_owner(txn, &name)?.is_some() => {
                        return Err(Error::new(
                            SqlState::new(b"42809"),
                            format!("\"{name}\" is not a table"),
                        ));
                    }
                    None => {
                        return Err(Error::new(
                            SqlState::UNDEFINED_TABLE,
                            format!("relation \"{name}\" does not exist"),
                        ));
                    }
                }
            }
            defs
        }
        Some(GrantObjects::AllTablesInSchema { schemas }) => {
            for s in schemas {
                schema_name(s)?;
            }
            catasql_catalog::list_tables(txn)?
        }
        Some(GrantObjects::Schemas(schemas)) => {
            let set = privilege_set(privileges, "schema", acl::SCHEMA_ALL)?;
            for s in schemas {
                schema_name(s)?;
            }
            let mut schema = catasql_catalog::get_schema(txn)?;
            if !(p.superuser || (!schema.owner.is_empty() && p.acts_as(&schema.owner))) {
                return Err(denied(format!(
                    "permission denied for schema {}",
                    schema.name
                )));
            }
            apply(&mut schema.acl, set);
            return catasql_catalog::update_schema(txn, &schema);
        }
        Some(other) => {
            let kind = other.to_string();
            let kind = kind.split_whitespace().next().unwrap_or("this object");
            return Err(unsupported(&format!("GRANT on {kind}")));
        }
        None => {
            return Err(Error::new(
                SqlState::SYNTAX_ERROR,
                "GRANT and REVOKE need ON <object>",
            ));
        }
    };
    let set = privilege_set(privileges, "table", acl::TABLE_ALL)?;
    if !p.superuser {
        require_schema(txn, p, acl::USAGE)?;
    }
    for mut def in tables {
        if !p.acts_as(&def.owner) {
            return Err(denied(format!("permission denied for table {}", def.name)));
        }
        apply(&mut def.acl, set);
        catasql_catalog::update_table(txn, &def)?;
    }
    Ok(())
}

/// `ALTER TABLE t OWNER TO r`.
fn alter_owner<E: KvEngine>(
    txn: &mut Transaction<E>,
    table: &ObjectName,
    if_exists: bool,
    owner: &str,
    p: &Principal,
) -> Result<()> {
    let name = catasql_planner::object_name(table)?;
    let Some(mut def) = catasql_catalog::get_table(txn, &name)? else {
        if if_exists {
            return Ok(());
        }
        return Err(Error::new(
            SqlState::UNDEFINED_TABLE,
            format!("relation \"{name}\" does not exist"),
        ));
    };
    catasql_security::require_role(txn, owner)?;
    if !p.superuser {
        require_owner(p, &def, "table", &name)?;
        if !catasql_security::is_member(txn, &p.name, owner)? {
            return Err(denied(format!("must be able to SET ROLE \"{owner}\"")));
        }
        require_schema(txn, p, acl::CREATE)?;
    }
    def.owner = owner.to_owned();
    catasql_catalog::update_table(txn, &def)
}
