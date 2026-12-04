# Research — Summary and method

## Method

The research ran as **five parallel investigation tracks**, each handled by an independent research agent. Each agent was asked to:

1. Verify the current state of the art (as of December 2026) using primary sources: official docs, crates.io/docs.rs, papers and engineering blogs.
2. Compare the options in a table with explicit criteria.
3. End with a concrete recommendation for CataSQL and the list of sources it consulted.

The results were then consolidated into the [Architecture Decision Records](/en/decisions/).

```mermaid
flowchart LR
    Q[Spec RFC 0001] --> T1[Track 1<br/>Storage & MVCC]
    Q --> T2[Track 2<br/>Protocol & drivers]
    Q --> T3[Track 3<br/>Rules, events, workflows]
    Q --> T5[Track 5<br/>Distribution]
    Q --> T4[Track 4<br/>Testing & benchmarking]
    T1 & T2 & T3 & T4 & T5 --> C[Consolidation]
    C --> ADR[ADRs 0001–0008]
    C --> ARCH[Architecture docs]
```

> Tracks 3 and 5 were researched by the same agent and are written up as two documents.

| # | Track | Document |
|---|---|---|
| 1 | Storage engines, MVCC, key encoding, async runtime | [storage.md](/en/research/storage.md) |
| 2 | PostgreSQL wire protocol, JDBC and multi-language drivers | [protocol.md](/en/research/protocol.md) |
| 3 | Rule engines, event logs, durable workflows, positioning | [engines.md](/en/research/engines.md) |
| 4 | Correctness, simulation, stress, benchmarks, CI | [testing.md](/en/research/testing.md) |
| 5 | Raft, Multi-Raft, cross-shard transactions, clocks | [distribution.md](/en/research/distribution.md) |

## Key findings

| Area | Finding | Consequence |
|---|---|---|
| Storage | fjall 3.x (pure-Rust LSM) supports atomic batches across keyspaces and range deletes | One write batch covers rows, events and offsets |
| MVCC | Engine-internal MVCC cannot produce explicit commit versions | Own MVCC: `key ‖ ~commit_ts` + commit sequencer + OCC |
| Events | Offsets assigned at commit time are dense and ordered | Native log keyspace instead of an outbox table |
| Protocol | No PostgreSQL-compatible database writes new drivers; they certify, wrap or fork the stock ones | pgwire server + thin wrappers per language |
| Streaming | LISTEN/NOTIFY has no ACK and no backpressure | Cursor-based `SUBSCRIBE` (v0.x) → copy-both streaming (v1.0) |
| Rules | Most business rules are stateless decision tables; Rete pays off only for cross-fact joins | Compiled decision-table IR + alpha-style candidate index |
| Workflows | Replaying user code (Temporal) causes determinism problems; DBOS shows that per-step rows in the DB work | Declarative state machines stored as MVCC rows |
| Distribution | openraft's release cadence is uncertain; raft-rs is proven | Consensus behind a trait; HLC timestamps from v0.1 |
| Testing | DST must be designed in from the start | `Env` trait for clock, disk, network and RNG in v0.1 |
| Runtime | Thread-per-core gains are mostly in tail latency, at a high complexity cost | Tokio for v0.1 |

## Positioning in one sentence

> *One transaction spans the table write, event publish, offset commit, rule decision and workflow transition.* None of the products reviewed (Materialize, RisingWave, Redpanda, SurrealDB, Supabase Realtime, KurrentDB, Convex, DBOS) combines all five.

## Caveats

Some facts in the reports came from search summaries and are marked as such in each document's "Open questions" section. Vendor performance numbers are vendor claims. Library versions must be re-checked on crates.io before they are pinned.
