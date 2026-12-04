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
