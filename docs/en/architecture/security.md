# Architecture — Security

## Layers

```mermaid
flowchart LR
    C[Client] -->|TLS 1.3| N[protocol]
    N -->|SCRAM-SHA-256 / mTLS| AU[Authentication]
    AU --> SES[Session: principal, roles, tenant]
    SES --> AZ[Authorization<br/>privileges on tables, topics, rulesets, workflows]
    AZ --> RLS[Row-level security<br/>policies injected into plans]
    RLS --> MSK[Masking<br/>applied at projection and event serialization]
    MSK --> AUD[Audit<br/>'a' records in same commit]
```

## Authentication

| Method | Version |
|---|---|
| SCRAM-SHA-256 | v0.1 (default) |
| TLS (server certificate) | v0.1 |
| mTLS (client certificate → role mapping) | v0.6 |
| OAuth / OIDC bearer tokens (SASL OAUTHBEARER) | v1.0 |
| Cleartext, MD5 | Development profile only; refused when `profile = production` |

## Authorization model

| Object | Privileges |
|---|---|
| Database / schema | `CONNECT`, `CREATE`, `USAGE` |
| Table / view | `SELECT`, `INSERT`, `UPDATE`, `DELETE`, `TRUNCATE` (column-level for SELECT/UPDATE) |
| Topic | `PUBLISH`, `SUBSCRIBE`, `MANAGE` |
| Ruleset | `EXECUTE`, `MANAGE` |
| Workflow | `START`, `SIGNAL`, `MANAGE` |
| Connector / webhook | `MANAGE`; secrets are `USAGE` on `SECRET` objects |

**Topics cannot be used to bypass table permissions.** CDC topics inherit the source table's SELECT privileges and RLS policies, which are evaluated against the subscriber's principal.

## Today (v0.1 step 8)

What works now, with PostgreSQL's semantics unless noted. Code: `crates/security` (roles, membership) and `crates/executor/src/auth.rs` (statements and checks).

**Roles.** `CREATE ROLE`/`CREATE USER` (`USER` implies `LOGIN`), `ALTER ROLE`/`ALTER USER`, `ALTER ROLE … RENAME TO`, `DROP ROLE [IF EXISTS]`. Attributes: `LOGIN`, `SUPERUSER`, `CREATEROLE`, `INHERIT`, `PASSWORD` (also `PASSWORD NULL`, and a verifier in PostgreSQL's `SCRAM-SHA-256$…` text form, which is what psql's `\password` sends). Roles are MVCC rows, so role DDL is transactional.

**Login.** A role must exist and have `LOGIN`. With SCRAM a missing role, a `NOLOGIN` role and a wrong password all get the same `28P01`, so the answer does not reveal which roles exist. In trust mode (development only) the role must still exist and have `LOGIN` (`28000`).

**Membership.** `GRANT role TO role`, `REVOKE role FROM role`; cycles are refused (`0LP01`). A role with `INHERIT` (the default) holds the privileges of every role it belongs to, transitively; a `NOINHERIT` role must `SET ROLE` to use them.

**Ownership and privileges.**

| Object | Privileges | Default |
|---|---|---|
| Table | `SELECT`, `INSERT`, `UPDATE`, `DELETE`, `TRUNCATE`, `REFERENCES`, `TRIGGER`, `ALL` | Owner (the role that created it) has all; nobody else has any |
| Schema `public` | `USAGE`, `CREATE` | `USAGE` for `PUBLIC`; `CREATE` only for superusers (PostgreSQL 15+) |

- `GRANT … ON [TABLE] t, … | ALL TABLES IN SCHEMA public | SCHEMA public TO role | PUBLIC`, and `REVOKE … FROM`. Only the owner (or a member of the owning role) and superusers can grant on a table; only superusers on the schema.
- `ALTER TABLE t OWNER TO role`. Dropping or indexing a table needs ownership.

**What each statement needs.** Superusers skip every check.

| Statement | Needs |
|---|---|
| `SELECT`, `EXPLAIN [ANALYZE]` | `SELECT` on every table read |
| `INSERT` | `INSERT` |
| `UPDATE` | `UPDATE`, plus `SELECT` if `WHERE` or `SET` reads a column |
| `DELETE` | `DELETE`, plus `SELECT` if `WHERE` reads a column |
| `CREATE TABLE` | `CREATE` on schema `public` |
| `CREATE INDEX`, `DROP TABLE`, `DROP INDEX`, `GRANT` on a table | Ownership |
| Anything that names a table | `USAGE` on schema `public` |

Privileges are read from the statement's snapshot, so a `GRANT` or `REVOKE` applies to every open connection at its next statement.

**Identity.** `SET ROLE r` / `RESET ROLE` (the session user must be a member of `r`), `SET SESSION AUTHORIZATION` (only if the role that logged in is a superuser), `current_user`, `current_role`, `session_user`, `SHOW role`, `SHOW is_superuser`. `DISCARD ALL` resets the session authorization.

**Differences from PostgreSQL:**

- `CREATEROLE` manages every non-superuser role, as in PostgreSQL 15 and earlier (16 also requires `ADMIN OPTION` on the role).
- No grant options (`WITH GRANT OPTION`), no `WITH ADMIN OPTION`, no column privileges, no `CONNECT`/`TEMPORARY` on the database: `0A000`.
- `SET ROLE` and `SET SESSION AUTHORIZATION` are not undone by `ROLLBACK` (like every `SET` in CataSQL so far), and `SET LOCAL ROLE` is not supported.
- No `pg_roles`/`pg_class` catalog yet, so psql's `\du` and `\dp` do not work.
- Embedded sessions (`Database::session()`) run as a built-in superuser named `catasql` that has no role row, like PostgreSQL's single-user mode.

## Rules and workflows run as…

| Executor | Principal |
|---|---|
| `BEFORE`/`AFTER` table rules | The **owner** of the rule (definer rights), limited to the objects it declares |
| Event-reactive rules | The rule owner |
| Workflow transitions | The workflow owner. `SIGNAL` requires `SIGNAL` on the workflow. |
| Jobs | The job owner |

## Tenancy

The tenant is a session attribute (`SET TENANT` needs a privilege). Keys for idempotency, topics and workflow instances are tenant-prefixed. Quotas (`storage_quota`, `max_connections`, `max_tps`) are enforced in the session manager and in the sequencer.

## Secrets

`CREATE SECRET` values are encrypted at rest with a key from a pluggable KMS provider (file, env or cloud KMS). They are never returned by `SHOW`, and they are redacted from logs, traces, `EXPLAIN` and audit records.

## WASM UDF sandbox

- Runtime: wasmtime, with fuel metering and memory limits per function.
- No WASI filesystem or network unless explicitly granted (they are never granted inside rule evaluation).
- The module is stored by content hash. Upgrading a function creates a new version.

## Webhooks and SSRF

- Outbound destinations must match an allow-list (`ALTER SYSTEM SET webhook_allowed_hosts`).
- Private, loopback and link-local IP ranges are blocked by default. DNS is resolved once and pinned for each request.
- Requests are signed with HMAC (`X-CataSQL-Signature`) and carry an `Idempotency-Key`.
