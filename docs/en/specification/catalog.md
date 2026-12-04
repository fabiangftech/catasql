# Specification — System catalog

## `system.*` (CataSQL-native, read-only views)

| Table | Content | Target |
|---|---|---|
| `system.nodes` | Nodes, roles, health | v0.1 (one row) |
| `system.connections` | Sessions, user, tenant, state, current statement | v0.1 |
| `system.transactions` | Active transactions, `read_ts`, age, isolation | v0.1 |
| `system.transaction_metrics` | Commits, aborts by cause, retries, group-commit size, fsync latency | v0.1 |
| `system.query_metrics` | Latency histograms, throughput, errors by statement fingerprint | v0.1 |
| `system.storage` | Size per keyspace, LSM levels, compaction backlog, tiers | v0.1 |
| `system.locks` | Explicit locks and waiters | v0.2 |
| `system.topics` | Partitions, `low_offset`/`next_offset`, size, retention | v0.2 |
| `system.consumer_lag` | Per (topic, group, partition): committed offset, lag, in-flight, oldest unacked age | v0.2 |
| `system.subscriptions` | Status, filter version, members, generation | v0.2 |
| `system.rules` | Rulesets, versions, hashes, active flag | v0.3 |
| `system.rule_metrics` | Candidates, hits, evaluation time per rule | v0.3 |
| `system.rule_decisions` | Trace of decisions (when tracing is enabled) | v0.3 |
| `system.causality` | Edges: event → rule → transaction → event | v0.4 |
| `system.shards` / `system.replication` | Placement, leaders, quorum, apply lag | v0.5 |
| `system.jobs` | Schedules, runs, timers | v0.6 |
| `system.workflows` | Instances by state, failures, timers | v0.6 |
| `system.audit` | Audited operations | v1.0 |

## `pg_catalog` / `information_schema` emulation

These views make stock drivers, ORMs and IDEs work. They are **views over the CataSQL catalog**, not separate storage.

| View | Needed by | Target |
|---|---|---|
| `pg_type`, `pg_namespace` | All drivers: type introspection, arrays | v0.1 |
| `pg_class`, `pg_attribute`, `pg_index` | ORMs, `DatabaseMetaData`, psql `\d` | v0.2 |
| `pg_proc`, `pg_range`, `pg_enum` | asyncpg, Npgsql, pgjdbc metadata | v0.3 |
| `pg_settings`, `pg_database`, `pg_roles` | IDEs (DBeaver, DataGrip) | v0.3 |
| `information_schema.tables/columns/…` | ORMs, migration tools | v0.3 |

Type OIDs are the real PostgreSQL OIDs (`bool`=16, `int8`=20, `text`=25, `numeric`=1700, `uuid`=2950, `jsonb`=3802, `timestamptz`=1184…). CataSQL-only types travel as:

| CataSQL type | Wire type |
|---|---|
| `VECTOR(n)` | `text` (`'[0.1,0.2,…]'`), binary as `float4[]` |
| Event envelope | `jsonb` |
| Rule trace | `jsonb` |
