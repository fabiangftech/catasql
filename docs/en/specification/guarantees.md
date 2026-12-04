# Specification — Guarantees

## Atomicity

| Guarantee | Statement |
|---|---|
| Unified commit | Rows, indexes, catalog, events, offsets/ACKs, workflow state, timers, idempotency keys and audit share **one** commit |
| No phantom events | An event from an uncommitted or aborted transaction is never visible or delivered |
| Durable success | A client receives success only after the commit is durable under the configured `durability` policy (default: fsync) |
| Crash before commit | The transaction never happened. Event-reactive rules or workflow steps may run again. |
| Crash after commit | A duplicate ACK does not re-apply internal effects |

## Isolation

See the isolation anomaly matrix in [Transactions](/en/architecture/transactions.md). Default isolation is `READ COMMITTED`, as in PostgreSQL.

## Read consistency

| Policy | Promise |
|---|---|
| `committed` (default) | The read sees only committed data, at a snapshot |
| `strong` | Linearizable read (leader + read index in the cluster) |
| `bounded_staleness` | Data is at most `max_staleness` old; otherwise the `fallback` applies or the read fails with `CQ041` |
| `eventual` | Committed data, possibly stale; **never** a dirty read |

A weaker table policy **cannot** weaken a stricter transaction without authorization.

## Event delivery

| Path | Semantics |
|---|---|
| Publish | Exactly once per committed transaction |
| Order | Per partition, in commit order. No global order. |
| In-database consumers (transactional ACK) | Effects exactly once per (event, group) |
| External consumers | At-least-once. Dedup key: `(topic, partition, offset)` or `event_id`. |
| Webhooks and connectors | At-least-once, with an `Idempotency-Key` |
| Retention | Events past their retention are gone. Reading them gives `CQ010 offset_expired`. |

## Rules

| Property | Guarantee |
|---|---|
| Determinism | Same inputs + same version hash + same evaluation time = same output |
| Ordering | `(priority DESC, rule_id ASC)` |
| Version pinning | A transaction uses the rule versions that were active at its `read_ts` |
| Bounded execution | Activation, depth and time budgets are enforced |
| No external I/O | Rules can only publish events; they never call out |

## Workflows

| Property | Guarantee |
|---|---|
| Step atomicity | The input, state change, SQL effects, output events, timers and offset commit together |
| Single transition | Out of concurrent signals and timeouts for the same expected state, only one commits |
| Duplicate signals | Deduplicated by `event_id` |
| Durable timers | Survive restarts and fire at most once effectively |
| External effects | At-least-once via events; sagas compensate logically, not magically |

## Non-guarantees (explicit)

- No global ACID across CataSQL and external systems (Kafka, PostgreSQL, HTTP services).
- No exactly-once delivery over the network.
- In v0.5, no multi-shard transactions (they fail with `CQ040`).
- The performance targets are not guarantees (see [Roadmap](/en/roadmap/)).
