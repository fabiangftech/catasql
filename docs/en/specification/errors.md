# Specification — Errors and SQLSTATE

Every error has:

- a **SQLSTATE** (5 characters);
- a stable **name**;
- a message;
- optional `detail` and `hint` fields;
- CataSQL-specific fields sent in the `ErrorResponse` (field `V`: `catasql_code`, plus `rule`, `ruleset_version`, `topic`, `partition`, `offset` when relevant).

Standard PostgreSQL codes are reused whenever the meaning matches, so drivers, ORMs and retry libraries work unchanged. CataSQL-specific conditions use the class **`CQ`**.

## Reused PostgreSQL codes

| SQLSTATE | Name | When |
|---|---|---|
| `23502` / `23503` / `23505` / `23514` | not_null / foreign_key / unique / check violation | Constraints |
| `25006` | read_only_sql_transaction | Write inside `READ ONLY`, or on a `SET READ ONLY` object |
| `40001` | serialization_failure | OCC conflict. **The client may retry.** |
| `40P01` | deadlock_detected | Explicit-lock cycles |
| `28000` / `28P01` | invalid_authorization_specification / invalid_password | Login: unknown or `NOLOGIN` role (trust mode), failed SCRAM |
| `0LP01` | invalid_grant_operation | Role membership cycle; privilege that does not apply to the object |
| `2BP01` | dependent_objects_still_exist | `DROP ROLE` of a role that owns objects or holds privileges |
| `42501` | insufficient_privilege | Authorization |
| `42939` | reserved_name | `CREATE ROLE public`, `none` or `pg_*` |
| `55006` | object_in_use | `DROP ROLE` of the current or session user |
| `42601` | syntax_error | Parser |
| `42P01` / `42703` | undefined_table / undefined_column | Binder |
| `53000` / `53200` | insufficient_resources / out_of_memory | Resource groups |
| `55P03` | lock_not_available | `NOWAIT` |
| `57014` | query_canceled | Timeout or cancel |
| `0A000` | feature_not_supported | Unimplemented PostgreSQL feature |

## CataSQL class `CQ`

| SQLSTATE | Name | Retry? |
|---|---|---|
| `CQ001` | rule_rejected (REJECT in a rule; detail has rule + version) | No |
| `CQ002` | assertion_failed (`ASSERT … ELSE REJECT`) | No |
| `CQ003` | version_mismatch (`IF VERSION`) | Re-read first |
| `CQ010` | offset_expired | No (reset offset) |
| `CQ011` | stale_assignment (fenced consumer) | Rejoin the group |
| `CQ012` | snapshot_expired (subscription must take a new snapshot) | Re-snapshot |
| `CQ013` | event_schema_violation | No |
| `CQ014` | topic_backpressure (producer throttled) | Yes, with backoff |
| `CQ020` | idempotency_key_reused (different request) | No |
| `CQ021` | idempotent_replay (informational notice: the result was replayed) | — |
| `CQ030` | non_deterministic_rule | No |
| `CQ031` | rule_cycle | No |
| `CQ032` | rule_budget_exceeded | No |
| `CQ033` | rule_ambiguous_priority | No |
| `CQ034` | wasm_limit_exceeded | No |
| `CQ040` | multi_shard_not_supported | No |
| `CQ041` | consistency_unavailable (staleness bound not met) | Yes |
| `CQ042` | placement_violation (residency) | No |
| `CQ050` | invalid_workflow_transition | No (reconcile) |
| `CQ051` | workflow_instance_paused | After resume |
| `CQ052` | duplicate_workflow_signal (notice) | — |
| `CQ060` | quota_exceeded / rate_limited | Yes, with backoff |
| `CQ070` | incompatible_schema_version | No |

## Driver mapping

| Driver | How to read the CataSQL code |
|---|---|
| JDBC | `SQLException.getSQLState()`; `CataSQLException.getCataCode()` via `unwrap` |
| TypeScript | `err.code` (SQLSTATE), `err.catasql?.code` |
| Python | `exc.sqlstate`, `exc.diag` / `exc.catasql_code` |
| Go | `*pgconn.PgError.Code`; `catasql.AsError(err).CataCode` |
| Rust | `Error::code()` → `SqlState`, `Error::catasql_code()` |
