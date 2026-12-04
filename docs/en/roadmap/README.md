# Roadmap — Versions and milestones

> No dates are committed. A version ships when its **exit criteria** pass. Security basics and crash recovery are part of v0.1, not deferred.

```mermaid
flowchart LR
    V01[v0.1<br/>Relational core] --> V02[v0.2<br/>Event engine] --> V03[v0.3<br/>Rule engine] --> V04[v0.4<br/>Temporal & simulation]
    V04 --> V05[v0.5<br/>Distribution] --> V06[v0.6<br/>Workflows & integrations] --> V07[v0.7+<br/>Advanced] --> V10[v1.0<br/>Production]
```

## v0.1 — Relational core (single node)

| Track | Deliverables |
|---|---|
| Engine | `core` (`Env`), `storage` (fjall + key codec), `transaction` (MVCC, sequencer, OCC, group commit), `catalog`, `parser`, `planner`, `executor` |
| SQL | DDL, CRUD, PK/UNIQUE/NOT NULL/CHECK, B-tree indexes, joins, aggregates, `EXPLAIN` |
| Protocol | pgwire, SCRAM, TLS, extended query, portals, cancel; `pg_type`/`pg_namespace` |
| Security | Roles, `GRANT`/`REVOKE` on tables |
| Drivers | Stock drivers certified (L1). Wrapper skeletons in `drivers/*` with SQL passthrough |
| Testing | L0–L6, `stress/crash` kill -9 + LazyFS |
| Packaging | Multi-arch Docker image on GHCR (`deploy/docker/`), release binaries |

**Exit criteria:** the sqllogictest core corpus passes, the Hermitage matrix matches the documented one, no acknowledged commit is lost in 10k crash cycles, and pgbench runs.

## v0.2 — Event engine

Topics, `PUBLISH`, subscriptions, `CONSUME`/`ACK`/`NACK`, fencing, retry/DLQ, replay, CDC, `BEGIN EVENT TRANSACTION`, idempotency keys, `IF VERSION`, `FOR UPDATE`, `COPY`, compression.
Drivers: `publish`/`subscribe`/`ack` in cursor mode in all wrappers.

**Exit criteria:** the Jepsen `queue` workload passes on a single node with kill faults; driver conformance `topics/` is green in all languages.

## v0.3 — Rule engine

Rulesets, strategies, validation/transform/after rules, event-reactive rules, decision tables, versioning, `EXPLAIN RULESET`, event schema registry, JSONB, SQL functions, `pg_catalog` L3.

**Exit criteria:** the determinism property tests pass, cycle and budget limits are enforced, and the `rules-bulk` benchmark is reported.

## v0.4 — Temporal and simulation

`AS OF`, history, causality, `RESTORE ROWS`, `BEGIN SIMULATION`, `COMPARE RULESET`, SQL subscriptions with snapshot, aggregate rules, bulk evaluation, partitioning, TTL, snapshots.

## v0.5 — Distribution

Multi-Raft, hash sharding, co-location, replicated tables, router, bounded-staleness reads, rebalancing. **Single-shard transactions only.**

**Exit criteria:** the Jepsen `append`, `bank` and `queue` workloads pass with partitions and clock skew.

## v0.6 — Workflows and integrations

Workflows (states, transitions, timers, signals, sagas), scheduler and jobs, delayed events, webhooks, Kafka/PG-CDC connectors, circuit breakers, placement policies, cross-shard transactions (experimental). **Streaming extension preview** in drivers.

## v0.7+ — Advanced capabilities

Incremental materialized views, branching, vector/HNSW, full-text, storage tiers, columnar, WASM UDFs.

## v1.0 — Production

RLS, tenants, masking, audit, rate limits, resource groups, online migrations, backups/PITR, **streaming extension v1 in all drivers**, a published DBeaver driver, a full benchmark report, and a 24 h soak.

## Differentiation priorities

1. Atomicity across data, rules, events and ACK.
2. Native, typed, compiled, versioned rule engine.
3. Persistent subscriptions and scalable consumers.
4. Simulation, explainability and causality.
5. MVCC reads and configurable consistency.
6. Durable workflows on the same platform.
