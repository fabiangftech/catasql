# Architecture — System overview

## Context

```mermaid
flowchart TB
    subgraph Clients
      J[Java apps<br/>catasql-jdbc]
      T[TypeScript apps<br/>@catasql/client]
      P[Python apps<br/>catasql]
      G[Go apps<br/>drivers/go]
      R[Rust apps<br/>catasql-client]
      TOOLS[psql · DBeaver · pgbench · BI]
    end
    J & T & P & G & R & TOOLS -->|PostgreSQL wire v3 + CataSQL streaming ext| S[(catasqld)]
    S -->|webhooks, at-least-once| EXT[External HTTP services]
    S -->|connectors| K[(Kafka)]
    PGSRC[(PostgreSQL)] -->|CDC connector| S
    S -->|backups| OBJ[(S3-compatible object storage)]
    S -->|OTLP| OBS[OpenTelemetry collector]
```

## Containers inside `catasqld`

```mermaid
flowchart TB
    NET[protocol<br/>pgwire · TLS · SCRAM · streaming ext] --> SES[Session manager<br/>auth, tenant, limits]
    SES --> PAR[parser] --> PLN[planner<br/>binder · optimizer]
    PLN --> EXE[executor]
    EXE --> DATA[Data engine<br/>tables, indexes]
    EXE --> RUL[rules<br/>compiler · matcher · evaluator]
    EXE --> EVT[events<br/>topics · groups · ACK]
    EXE --> WFL[workflows]
    EXE --> TMP[temporal]
    DATA & RUL & EVT & WFL & TMP --> TX[transaction<br/>MVCC · OCC · commit sequencer]
    TX --> STO[storage<br/>KvEngine · key codec]
    STO --> DISK[(fjall LSM<br/>journal + keyspaces)]
    TX -->|commit notifications| DISP[Dispatcher]
    DISP --> SUBS[Waiting subscribers]
    DISP --> CON[connectors · webhooks]
    SCH[scheduler<br/>jobs · timers · TTL] --> EXE
    CAT[catalog] -.-> PLN & RUL & EVT & WFL
    SEC[security] -.-> SES & EXE
    TEL[telemetry] -.-> NET & EXE & TX & STO
```

## Layers and responsibilities

| Layer | Crate(s) | Responsibilities |
|---|---|---|
| Network / Protocol | `protocol`, `server` | Connections, TLS, SCRAM, PG wire v3, extended protocol, COPY, cancellation, streaming extension |
| SQL | `parser`, `planner`, `executor` | AST, binding, type checking, optimization, execution |
| Catalog | `catalog` | Transactional metadata: tables, indexes, topics, rulesets, workflows, roles, schemas |
| Rules | `rules` | Compilation, candidate index, deterministic evaluation, traces, simulation |
| Events | `events` | Topics, partitions, offset assignment, groups, assignment/fencing, retry/DLQ, CDC |
| Workflows | `workflows`, `scheduler` | Instances, transitions, timers, signals, compensations |
| Temporal | `temporal` | History, `AS OF`, causality graph, row restore |
| Transactions | `transaction` | Snapshots, read/write sets, OCC validation, commit sequencing, GC watermark |
| Storage | `storage` | `KvEngine` trait, fjall backend, key codec, range deletes, checkpoints |
| Async runtime | `server`, `connectors` | Dispatcher, webhooks, connectors, maintenance tasks |
| Distribution | `cluster` | Router, Raft groups, placement, rebalancing (v0.5+) |
| Cross-cutting | `security`, `telemetry`, `core` | AuthZ, RLS, audit, metrics, tracing, `Env` |

## Request lifecycle (simple query)

```mermaid
sequenceDiagram
    autonumber
    participant C as Client (driver)
    participant P as protocol
    participant Q as parser/planner
    participant X as executor
    participant T as transaction
    participant S as storage
    C->>P: Query("UPDATE products SET price = … WHERE sku = 'SKU-100'")
    P->>Q: parse + bind (catalog snapshot)
    Q->>X: physical plan
    X->>T: begin(read_ts) — implicit autocommit
    X->>S: scan index 'u'|idx_sku|'SKU-100' at read_ts
    X->>X: apply BEFORE rules (transform/validate)
    X->>T: buffer writes (row, index, events from AFTER rules)
    X->>T: commit()
    T->>T: OCC validate read set vs. commits in (read_ts, now]
    T->>S: write_batch(rows+indexes+events+offsets, sync) [group commit]
    T-->>X: commit_ts
    X-->>P: CommandComplete("UPDATE 1")
    P-->>C: CommandComplete + ReadyForQuery
    T-)P: wake subscribers (async, after durability)
```

## Design principles

1. **One commit, one batch.** Every effect of a transaction (rows, indexes, events, offsets, workflow state, timers, idempotency keys, audit) is encoded as keys in **one** atomic write batch. → [Transactions](/en/architecture/transactions.md)
2. **Deterministic core.** All clocks, randomness and I/O go through `Env`, so the whole server can run under deterministic simulation. → [Testing](/en/testing/)
3. **No external calls inside a transaction.** Webhooks, connectors and external workflow steps run *after* commit, are at-least-once, and carry idempotency keys.
4. **Compile, then execute.** SQL plans, rulesets, event filters and workflows are compiled into versioned IR when they are created or activated, never interpreted per row.
5. **Small core, opt-in modules.** Features beyond relational + events (vector, columnar, WASM, branching) are separate crates behind cargo features.
6. **Pluggable backends.** `KvEngine` (storage) and `Replicator` (consensus) are traits.

## Threading model (v0.1)

| Thread / task | Runtime | Role |
|---|---|---|
| Connection tasks | Tokio multi-thread | Protocol, parsing, planning, execution, fjall reads. A commit is handed to the sequencer and awaited (`CommitTicket`) without holding a thread |
| Commit sequencer | Dedicated OS thread | OCC validation, offset assignment, group commit, fsync |
| Storage maintenance | fjall's worker threads | Memtable flushes and compactions |
| Dispatcher | Tokio | Wakes subscribers and long-polls, feeds connectors |
| Scheduler | Tokio | Timers, jobs, TTL, retry/backoff wake-ups |
| Analytics pool | Rayon | Parallel scans, batch rule evaluation |
