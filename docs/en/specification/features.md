# Specification — Feature catalog

Each row maps a feature group from [RFC 0001](/rfcs/0001-feature-specification.md) to its **entry syntax**, its **owning crate** (`crates/<name>`) and its **target version** (see [Roadmap](/en/roadmap/)).

## I. Relational engine

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 1 | Databases & schemas | `CREATE DATABASE`, `CREATE SCHEMA` | catalog | v0.1 |
| 2 | Tables & data types | `CREATE TABLE` (numeric, text, bool, temporal, UUID, BYTEA, JSONB, ARRAY, VECTOR) | catalog, core | v0.1 (VECTOR v0.7) |
| 3 | Altering structures | `ALTER TABLE … ADD/ALTER/RENAME/DROP COLUMN`, `TRUNCATE` | catalog | v0.1 |
| 4 | CRUD, UPSERT, MERGE, RETURNING | `INSERT … ON CONFLICT`, `MERGE`, `RETURNING` | executor | v0.1 (MERGE v0.3) |
| 5 | Advanced queries | JOIN, GROUP BY, windows, CTE, set operations | planner, executor | v0.1 → v0.3 |
| 6 | Indexes | `CREATE [UNIQUE] INDEX … [WHERE] [USING]` | storage, planner | v0.1 (GIN/BRIN/HNSW later) |
| 7 | Views & incremental materialization | `CREATE MATERIALIZED VIEW … WITH (refresh='incremental')` | planner, events | v0.1 views, v0.7 incremental |

**Today (v0.1 step 8):**

- **Tables:** `CREATE TABLE` with `PRIMARY KEY`, `UNIQUE`, `NOT NULL`, `CHECK` and `DEFAULT`.
- **Indexes:** `CREATE [UNIQUE] INDEX` (B-tree; no `WHERE`, `DESC` or expression keys yet), `DROP TABLE` and `DROP INDEX`.
- **Writes:** `INSERT … VALUES | DEFAULT VALUES`, `UPDATE … SET … WHERE`, `DELETE … WHERE`.
- **Queries:** `SELECT` with:
  - inner, `LEFT`, `RIGHT`, `FULL` and cross joins, `ON` or `USING`, table aliases;
  - `GROUP BY`, `HAVING`, `count`/`sum`/`avg`/`min`/`max`/`bool_and`/`bool_or` with `DISTINCT` and `FILTER`;
  - `DISTINCT`, `ORDER BY` (`NULLS FIRST/LAST`), `LIMIT`/`OFFSET`/`FETCH FIRST`;
  - scalar expressions: arithmetic, `||`, comparisons, `AND`/`OR`/`NOT`, `IS [NOT] NULL`, `IN (…)`, `BETWEEN`, `COALESCE`, casts.
- **`EXPLAIN [ANALYZE]`** in PostgreSQL's text layout. → [Query processing](/en/architecture/query.md)
- **Roles and privileges:** `CREATE`/`ALTER`/`DROP ROLE` and `USER`, role membership, `GRANT`/`REVOKE` on tables and schema `public`, table owners, `SET ROLE`, `SET SESSION AUTHORIZATION`. → [Security](/en/architecture/security.md)

Foreign keys, `RETURNING`, `ON CONFLICT`, subqueries, `WITH`, set operations and window functions are not supported yet (`0A000`).

## II. Transactions and concurrency

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 8 | ACID & savepoints | `BEGIN`, `SAVEPOINT`, `ROLLBACK TO` | transaction | v0.1 |
| 9 | Isolation levels | `BEGIN ISOLATION LEVEL …`, `READ ONLY` | transaction | v0.1 |
| 10 | Non-blocking reads & configurable consistency | `SELECT … WITH (consistency=…)`, `SET READ POLICY` | transaction, cluster | v0.1 (local), v0.5 (replicas) |
| 11 | Explicit locks | `FOR UPDATE [NOWAIT \| SKIP LOCKED]` | transaction | v0.2 |
| 12 | Read-only mode per object | `ALTER … SET READ ONLY` | catalog | v0.2 |
| 13 | Optimistic concurrency control | `UPDATE … IF VERSION = n`, `BEGIN WITH (on_conflict='retry')` | transaction | v0.2 |
| 14 | Native idempotency | `BEGIN WITH IDEMPOTENCY KEY '…'` | transaction | v0.2 |

## III. Event engine

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 15 | Topics & partitions | `CREATE TOPIC … WITH (partitions, retention…)` | events | v0.2 |
| 16 | Single & batch publish | `PUBLISH TO … KEY … VALUES (…)` / `… SELECT` | events | v0.2 |
| 17 | Persistent subscriptions | `CREATE SUBSCRIPTION`, `SUBSCRIBE TO`, `PAUSE/RESUME` | events | v0.2 |
| 18 | SQL filters on events | `SUBSCRIBE TO … WHERE …` | events, rules | v0.2 |
| 19 | Consume & ACK | `CONSUME FROM`, `ACK`, `NACK` | events | v0.2 |
| 20 | Retry & DLQ | `SET RETRY POLICY (…, dead_letter_topic)` | events, scheduler | v0.2 |
| 21 | SQL over topics | `SELECT … FROM TOPIC …` | planner, events | v0.2 |
| 22 | Replay & offset reset | `RESET OFFSET TO EARLIEST \| TIMESTAMP` | events | v0.2 |
| 23 | CDC | `CREATE STREAM … ON TABLE … INTO TOPIC` | events | v0.2 |
| 24 | SQL subscription with snapshot | `SUBSCRIBE TO (SELECT …) WITH (snapshot=TRUE)` | events, executor | v0.4 |
| 25 | Schema registry | `CREATE EVENT SCHEMA … VERSION n` | catalog, events | v0.3 |
| 26 | Unified data/rules/events/offsets transactions | `BEGIN EVENT TRANSACTION … ACK event; COMMIT` | transaction, events | v0.2 |

## IV. Rule engine

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 27 | Typed rulesets | `CREATE RULESET … INPUT (…) RETURNS … STRATEGY …` | rules | v0.3 |
| 28 | Decision rules & priorities | `CREATE RULE … IN RULESET … PRIORITY n WHEN … THEN RETURN …` | rules | v0.3 |
| 29 | Single evaluation & SQL expression | `EVALUATE RULESET`, `EVALUATE(ruleset, …)` | rules, executor | v0.3 |
| 30 | Data validation | `CREATE RULE … ON TABLE … BEFORE … THEN REJECT` | rules | v0.3 |
| 31 | Transformation | `… THEN SET NEW.col = …` | rules | v0.3 |
| 32 | Automatic event publishing | `… AFTER UPDATE … THEN PUBLISH TO …` | rules, events | v0.3 |
| 33 | Event-reactive rules | `CREATE RULE … ON TOPIC … THEN BEGIN ATOMIC … END` | rules, events | v0.3 |
| 34 | Temporal rules | `VALID FROM … UNTIL …` | rules | v0.3 |
| 35 | Aggregate rules over rows | `WHEN (SELECT SUM(…) …) < n` | rules, executor | v0.4 |
| 36 | Bulk evaluation | `EVALUATE RULESET … FOR (SELECT …) WITH (batch_size…)` | rules | v0.4 |
| 37 | Decision tables & import | `CREATE DECISION TABLE … FROM CSV` | rules | v0.3 |
| 38 | Versioning & activation | `CREATE RULESET … VERSION n FROM VERSION m`, `ACTIVATE VERSION` | rules, catalog | v0.3 |
| 39 | Explainability | `EXPLAIN RULESET … WITH (…)` | rules | v0.3 |

## V. Temporality and history

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 40 | Time travel | `AS OF TIMESTAMP \| TRANSACTION` | temporal | v0.4 |
| 41 | Per-row history | `SELECT HISTORY FROM … BETWEEN …` | temporal | v0.4 |
| 42 | History retention | `ENABLE TEMPORAL HISTORY`, `SET HISTORY RETENTION` | temporal, storage | v0.4 |
| 43 | Causality | `EXPLAIN HISTORY`, `EXPLAIN TRANSACTION`, `system.causality` | temporal | v0.4 |
| 44 | Row restore | `RESTORE ROWS FROM … AS OF …` | temporal | v0.4 |

## VI. Simulation and branching

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 45 | Transaction simulation | `BEGIN SIMULATION … EXPLAIN SIMULATION … END SIMULATION` | transaction, rules | v0.4 |
| 46 | Ruleset version comparison | `COMPARE RULESET … VERSION 1 AGAINST VERSION 2` | rules | v0.4 |
| 47 | Database branching | `CREATE BRANCH`, `MERGE BRANCH` | storage, catalog | v0.7+ |

## VII. Distributed processing and large volumes

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 48 | Sharding by key | `DISTRIBUTE BY HASH(…) WITH (shards, replicas)` | cluster | v0.5 |
| 49 | Partitioning & lifecycle | `PARTITION BY RANGE`, `SET AUTO PARTITION` | catalog, storage | v0.4 |
| 50 | Data & event co-location | `COLOCATE WITH` | cluster | v0.5 |
| 51 | Replicated reference tables | `DISTRIBUTE BY REPLICATION` | cluster | v0.5 |
| 52 | Administration & rebalancing | `SHOW SHARDS`, `REBALANCE SHARDS` | cluster | v0.5 |
| 53 | Placement & residency | `SET PLACEMENT POLICY (…)` | cluster | v0.6 |
| 54 | Parallel queries | `WITH (parallelism, execution='distributed')` | executor, cluster | v0.5 |
| 55 | Bulk load & export | `COPY`, `IMPORT INTO`, `EXPORT … TO` | executor, connectors | v0.1 (COPY), v0.6 (S3/Parquet) |

## VIII. Storage

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 56 | Storage tiers | `SET STORAGE POLICY (hot, warm, cold)` | storage | v0.7+ |
| 57 | Compression | `SET COMPRESSION = 'zstd' \| 'lz4'` | storage | v0.2 |
| 58 | TTL & expiry events | `WITH (ttl, ttl_column)`, `AFTER EXPIRE` | scheduler, rules | v0.4 |
| 59 | Append-only tables | `WITH (append_only = TRUE)` | catalog | v0.2 |
| 60 | Specialized engines | `USING COLUMNAR \| LSM_TREE` | storage | v0.7+ |

## IX. Documents and search

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 61 | JSON & JSONB | `->`, `->>`, `jsonb_set` | executor | v0.3 |
| 62 | JSON Schema | `CREATE JSON SCHEMA`, `SET JSON SCHEMA` | catalog | v0.4 |
| 63 | Full-text search | `to_tsvector`, `@@`, GIN | executor, storage | v0.7+ |
| 64 | Vector search | `VECTOR(n)`, `USING HNSW`, `cosine_distance` | executor, storage | v0.7+ |

## X. Scheduling

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 65 | Scheduled jobs | `CREATE JOB … SCHEDULE '<cron>' TIMEZONE …` | scheduler | v0.6 |
| 66 | Scheduled & delayed events | `SCHEDULE EVENT … AT`, `DELIVER AFTER` | scheduler, events | v0.6 |
| 67 | Job administration | `SHOW JOBS`, `PAUSE/RESUME/RUN JOB` | scheduler | v0.6 |

## XI. Workflows

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 68 | State machines & transitions | `CREATE WORKFLOW`, `CREATE TRANSITION` | workflows | v0.6 |
| 69 | Instances, signals, subscriptions | `START WORKFLOW`, `SIGNAL WORKFLOW`, `CREATE WORKFLOW SUBSCRIPTION` | workflows | v0.6 |
| 70 | Compensations, timers, sagas | `CREATE COMPENSATION`, `AFTER INTERVAL`, `SET RETRY POLICY` | workflows, scheduler | v0.6 |

## XII. Integrations

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 71 | Native webhooks | `CREATE WEBHOOK … ON TOPIC … TO 'https://…'` | connectors | v0.6 |
| 72 | Webhook administration & security | `SHOW/PAUSE/RESUME WEBHOOK` | connectors, security | v0.6 |
| 73 | Connectors & external CDC | `CREATE CONNECTOR … TYPE KAFKA \| POSTGRESQL_CDC` | connectors | v0.6 |

## XIII. Functions

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 74 | SQL functions | `CREATE FUNCTION … LANGUAGE SQL` | catalog, executor | v0.3 |
| 75 | WebAssembly functions | `CREATE FUNCTION … LANGUAGE WASM` | executor, security | v0.7+ |

## XIV. Security

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 76 | Users, roles, privileges | `CREATE ROLE`, `GRANT`, `REVOKE` | security | v0.1 |
| 77 | Privileges on topics, rules, workflows | `GRANT PUBLISH/SUBSCRIBE/EXECUTE/START/SIGNAL` | security | v0.2 → v0.6 |
| 78 | Row-level security | `ENABLE ROW LEVEL SECURITY`, `CREATE POLICY` | security, planner | v1.0 |
| 79 | Multi-tenancy | `CREATE TENANT`, `SET TENANT` | security | v1.0 |
| 80 | Data masking | `CREATE MASK` | security | v1.0 |
| 81 | Operation audit | `CREATE AUDIT POLICY` | security | v1.0 |

## XV. Resilience

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 82 | Rate limiting | `SET RATE LIMIT (…)` | server | v1.0 |
| 83 | Resource groups & bulkheads | `CREATE RESOURCE GROUP` | server | v1.0 |
| 84 | Query priority & timeout | `WITH (priority, timeout)` | executor | v0.3 |
| 85 | Circuit breakers | `SET CIRCUIT BREAKER (…)` | connectors | v0.6 |
| 86 | Backpressure | `SET FLOW CONTROL (…)` | events, protocol | v0.2 |

## XVI. Observability and maintenance

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 87 | EXPLAIN / EXPLAIN ANALYZE | `EXPLAIN [ANALYZE]` | planner | v0.1 |
| 88 | Distributed, rule & stream EXPLAIN | `EXPLAIN DISTRIBUTED \| RULESET \| STREAM \| SUBSCRIPTION \| WORKFLOW` | planner, rules, events | v0.3 → v0.6 |
| 89 | Catalog & metrics via SQL | `system.*` | telemetry | v0.1 → v1.0 |
| 90 | Maintenance & compaction | `ANALYZE`, `VACUUM`, `COMPACT`, `CHECKPOINT` | storage | v0.2 |
| 91 | Online migrations | `WITH (migration='online')`, `CREATE INDEX CONCURRENTLY` | catalog | v1.0 |

## XVII. Backups and recovery

| # | Feature | Entry syntax | Crate | Target |
|---:|---|---|---|---|
| 92 | Snapshots | `CREATE SNAPSHOT … OF DATABASE` | storage | v0.4 |
| 93 | Full & incremental backups | `BACKUP DATABASE … TO 's3://…'` | storage, connectors | v1.0 |
| 94 | Restore & PITR | `RESTORE DATABASE … AS OF TIMESTAMP` | storage | v1.0 |

## Coverage by version

```mermaid
pie title Features by target version (first delivery, 94 total)
    "v0.1" : 14
    "v0.2" : 19
    "v0.3" : 16
    "v0.4" : 14
    "v0.5" : 5
    "v0.6" : 11
    "v0.7+" : 6
    "v1.0" : 9
```

> Features delivered in stages (for example #5, #10, #77, #89) are counted at their first delivery.
