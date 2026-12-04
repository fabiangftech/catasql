# Research — Rules, events and workflows

> Research track 3 of 5. Question: *which designs from rule engines, log-based brokers and durable-execution systems should CataSQL borrow? How do we unify them inside a single MVCC transaction?*

## 1. Rule engine

### State of the art

| System | Model | What to borrow |
|---|---|---|
| **GoRules ZEN Engine** (Rust; Node/Python/Go bindings) | JDM: a graph of decision tables, expressions and functions. Hit policies *first* / *collect*. Cells in one row combine with AND. | The decision-table shape, and cell syntax with unary tests such as `> 10, < 20`. The "1M+ evals/s" figure is the vendor's own claim. |
| **DMN / FEEL** (OMG standard) | Hit policies: Unique, First, Priority, Any, Collect, Rule order. Decision requirement graphs. | The vocabulary of hit policies, which maps to CataSQL `STRATEGY`. A full FEEL implementation is not needed. |
| **Drools Phreak** | Lazy, goal-oriented successor of Rete. Rules start unlinked, staging memory per segment, bit masks, priority (salience) queue. | Lazy linking for event-reactive rules. Shared alpha nodes. |
| **rust-rule-engine** (RETE-UL, GRL) | Alpha and beta memory indexing | A reference only (single maintainer). |
| **cel-rust** (`cel`) | Non-Turing-complete, type-checkable, sandbox-safe expressions | Could become the semantic base for guards, filters and rule conditions. |
| **evalexpr** | Dynamic and simple | Not recommended: its types are too weak. |

### Recommendation for CataSQL

- **Compile, never interpret text per row.** Parse → type-check against table or event schemas → lower to a typed IR (a DAG of decision tables and expressions). Versions are **immutable and content-hashed**. Activation is a catalog row, so it is transactional.
- **Alpha-style candidate index.** Group equality and range tests by column into hash or interval indexes, per table and operation. Identical predicates are shared across rules. A row is evaluated only against its candidate rules.
- **Stateless decision tables are the fast path.** Full Rete beta joins are added only for real cross-fact correlation (the spec says the same in "RETE only when justified").
- **Determinism.** Rules cannot read the wall clock or use randomness or I/O. `now()` is the transaction's (or event's) evaluation time. Ties are broken by `(priority DESC, rule_id ASC)`. Money uses `DECIMAL`, never floats.
- **Explainability.** Every evaluation can emit a trace: ruleset hash, rows matched, cells that passed or failed, hit-policy result, inputs (redacted per permissions). Simulation means running a candidate version against the history in the event log and diffing the decisions.

## 2. Event engine

### State of the art

| System | Key idea | Relevance |
|---|---|---|
| **Kafka 4.x** | Partitions as ordered offset logs. Offsets stored as data. **KIP-848**: server-side, incremental consumer rebalance (GA in 4.0). **KIP-890**: epoch bump on every transaction, fencing zombie producers. | Copy the partition, group, member-epoch and fencing model. |
| **Redpanda** | One Raft group per partition, thread-per-core | Shapes the distributed phase. |
| **WarpStream** | Stateless agents over object storage; higher latency (vendor: ~400–600 ms p99) | Tiering of sealed segments (cold tier). |
| **NATS JetStream** | Per-message ACK, AckWait, MaxDeliver, `Term` | Per-message ACK/NACK layered on top of offsets. |
| **Pulsar** | Shared / key-shared subscriptions | Queue-like subscriptions over a log (background knowledge, not verified this session). |
| **Debezium outbox** | An outbox table written in the same transaction, routed by WAL CDC | Must be done by hand elsewhere; native in CataSQL. |
| **PostgreSQL logical replication** | Slots plus pgoutput. Failover slots since PG17. | Lesson: lagging slots can fill the disk. Bound the retention (`max_slot_wal_keep_size`). |

### Recommendation for CataSQL

- **Topics are native storage objects** in the same keyspace and commit as tables. `PUBLISH` inside a transaction gives the outbox pattern for free, with no extra CDC hop.
- **Consumer-group offsets are rows.** Committing offsets and business data together gives exactly-once *internal* effects with no external transaction coordinator.
- Kafka-like model: key-hash partitioning, a group coordinator with incremental assignment, member and generation epochs, and a fencing token checked on every ACK.
- JetStream-like delivery: per-message ACK/NACK, ack-wait, max-deliver → DLQ, exponential backoff (via a timer index), replay by offset or timestamp.
- Later: tier sealed segments to object storage, plus an optional Kafka-wire or pgoutput-compatible egress.

## 3. Durable workflows

| System | Model | Lesson |
|---|---|---|
| **Temporal** | Event-sourced history with deterministic replay of code. The Rust SDK went GA in 2026 (per a Temporal blog headline; post not read). | Code-replay determinism is a known source of user pain, and it needs a separate cluster. |
| **Restate** | Rust single binary, embedded replicated log (Bifrost), a partition processor per log | A partition-processor model that co-locates state and log. |
| **DBOS** | Postgres is the orchestrator. One checkpoint row per step. A DB step and its checkpoint commit together. | Exactly-once for database steps, at-least-once for external ones. Renaming or reordering steps breaks running instances. |
| **AWS Step Functions** | Declarative state machines (ASL), Retry/Catch, Wait, saga via Catch | A declarative model, versionable as data. |

### Recommendation for CataSQL

- Use **declarative state machines** stored as versioned catalog objects (as in the spec's `CREATE WORKFLOW … STATES …`), not replayed user code.
- Instance state, step journal, timers (indexed by `fire_at`), signal inbox and compensation stack are **ordinary MVCC tables**. One transition = one transaction.
- External calls go through outbound events and connectors, with an idempotency key `(instance, step, attempt)`. They are at-least-once, and this is documented.
- Sagas: compensations run in reverse order and are journaled and retried.
- Each instance is pinned to a version. Migration is explicit (`MIGRATE WORKFLOW INSTANCE`).
- In the distributed phase, instances are sharded by key next to their data and topic partitions.

## 4. Positioning

| Product | What it is | Gap CataSQL fills |
|---|---|---|
| Materialize | Incremental view maintenance (IVM) on Differential Dataflow; BSL license | No topics with ACK/DLQ, rules or workflows |
| RisingWave | Streaming SQL, S3/LSM storage, PG wire | Analytics-first, not an OLTP system of record |
| Redpanda | Kafka API, Raft per partition | No relational transactions |
| SurrealDB 3.x | Multi-model, LIVE SELECT | No durable consumer groups or offsets, rules or workflows |
| Supabase Realtime | WAL → clients, best-effort | No replay or ACK; changes are lost during disconnects |
| KurrentDB (formerly EventStoreDB) | Event-sourcing streams, persistent subscriptions | Not relational, no SQL joins on state |
| Convex | Reactive TypeScript backend | An app platform, not a general database |
| DBOS | Workflows in Postgres | Workflows only; no native topics or rules |

**Pitch:** *one transaction spans the table write, event publish, offset commit, rule decision and workflow transition.* No product reviewed combines all five. CataSQL **does not compete with Materialize or RisingWave on IVM or analytics in v1**.

## Sources

- https://github.com/gorules/zen · https://docs.rs/crate/zen-engine/2.0.1 · https://docs.gorules.io/learn/getting-started/what-is-gorules
- https://docs.redhat.com/en/documentation/red_hat_decision_manager/7.13/html/developing_decision_services_in_red_hat_decision_manager/phreak-algorithm-con_decision-engine
- https://docs.rs/crate/rust-rule-engine/1.14.0 · https://docs.rs/crate/cel/0.14.4
- https://kafka.apache.org/40/operations/consumer-rebalance-protocol/ · https://cwiki.apache.org/confluence/display/KAFKA/KIP-848:+The+Next+Generation+of+the+Consumer+Rebalance+Protocol · https://cwiki.apache.org/confluence/display/KAFKA/KIP-890:+Transactions+Server-Side+Defense
- https://docs.redpanda.com/24.3/get-started/architecture · https://docs.warpstream.com/warpstream/overview/architecture · https://docs.nats.io/learn/jetstream/acknowledgment
- https://debezium.io/documentation/reference/2.4/transformations/outbox-event-router.html · https://www.postgresql.org/docs/17/logical-replication-failover.html
- https://supabase.com/docs/guides/realtime/architecture · https://docs.dbos.dev/architecture · https://www.dbos.dev/blog/why-workflows-should-be-postgres-rows
- https://restate.dev/blog/the-anatomy-of-a-durable-execution-stack-from-first-principles/ · https://temporal.io/blog/build-durable-applications-rust-temporal-rust-sdk-now-generally-available
- https://docs.risingwave.com/reference/risingwave-materialize-comparison · https://surrealdb.com/blog/introducing-surrealdb-3-0--the-future-of-ai-agent-memory · https://www.kurrent.io/releases/kurrentdb/26-1/ · https://github.com/get-convex/convex-backend
