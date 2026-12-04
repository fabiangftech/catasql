# Overview — Vision and scope

## Naming

| Name | Meaning |
|---|---|
| **CataSQL** | The project, the server (`catasqld`), the CLI (`catasql`) and the SQL dialect |
| **CataDB** | The name used in [RFC 0001](/rfcs/0001-feature-specification.md) for the engine. Treated as a synonym; new docs use **CataSQL**. |

## Vision

CataSQL does not try to reproduce all of PostgreSQL. It aims to **remove the glue code** that event-driven applications need today: a database plus a broker, an outbox, CDC, a rule engine and a workflow engine, each with its own failure modes.

```mermaid
flowchart LR
    subgraph Today
      APP1[Service] --> DB[(PostgreSQL)]
      APP1 --> OUT[Outbox poller]
      OUT --> K[(Kafka)]
      K --> APP2[Consumer]
      APP1 --> RE[Rule engine]
      APP1 --> WF[Workflow engine]
    end
    subgraph With CataSQL
      S1[Service] --> C[(CataSQL<br/>rows · rules · events · workflows)]
      C --> S2[Consumer]
    end
```

## Pillars

| Pillar | Description |
|---|---|
| Relational | SQL, indexes, constraints, ACID transactions |
| Transactional | Row changes, events and consumer ACKs commit atomically |
| Reactive | Topics, persistent subscriptions, SQL filters, CDC |
| Rule-native | Typed, compiled, versioned, explainable rules |
| Temporal | History, `AS OF` queries, causality |
| Safe simulation | What-if execution and rule comparison with no side effects |
| Distributed | Data, rules and events scale per shard (v0.5+) |
| Observable | Metrics, traces, audit and diagnostics through SQL |

## Core differentiator

```sql
BEGIN EVENT TRANSACTION;
CONSUME FROM order_events GROUP 'inventory-service' INTO event;
UPDATE inventory.stock SET quantity = quantity - event.quantity
 WHERE product_id = event.product_id;
ASSERT ROW_COUNT() = 1 ELSE REJECT 'Product not found';
PUBLISH TO inventory_events KEY event.product_id
  VALUES (event_type = 'StockReserved', product_id = event.product_id);
ACK event;
COMMIT;   -- all or nothing: update + publish + ack
```

## Scope

| In scope (v1.0) | Explicitly out of scope (v1.0) |
|---|---|
| Single-node ACID engine with MVCC and recovery | Full PostgreSQL compatibility (extensions, PL/pgSQL, every catalog) |
| Native topics, subscriptions, DLQ, CDC | Competing with Kafka on raw throughput for non-transactional streams |
| Rule engine, simulation, explainability | Competing with Materialize or RisingWave on incremental view maintenance / analytics |
| Durable workflows, timers, sagas | Global ACID across heterogeneous external systems |
| Sharding with single-shard transactions, Raft | Byzantine fault tolerance |
| Drivers: Java (JDBC), TypeScript, Python, Go, Rust | Drivers for every language (.NET follows after 1.0) |

## Glossary

| Term | Definition |
|---|---|
| **commit_ts** | Monotonic commit timestamp assigned by the commit sequencer (HLC-shaped) |
| **Commit sequencer** | Single task that validates and orders commits and assigns offsets |
| **Topic / partition / offset** | An ordered, durable event log split into partitions; an offset is a position in one partition |
| **Consumer group** | Set of consumers that share a subscription's partitions; progress is stored per (group, partition) |
| **ACK / NACK** | Positive or negative confirmation of an event; transactional when done inside `BEGIN … COMMIT` |
| **DLQ** | Dead-letter topic for events that exceeded their retry policy |
| **Ruleset** | Versioned, typed collection of rules with an evaluation strategy (hit policy) |
| **Workflow instance** | A running state machine identified by `(workflow, key)`, pinned to one workflow version |
| **Fencing token** | `(generation, member_epoch)` that invalidates ACKs from stale consumers |
| **Simulation** | Execution against a snapshot whose writes and external effects are discarded |
| **DST** | Deterministic simulation testing |
