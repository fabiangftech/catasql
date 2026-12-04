# ADR 0005 — Native event log keyspace; offsets assigned at commit

- Status: Accepted
- Date: 2026-12-04

## Context
Events have to commit atomically with data, be consumable with Kafka-like semantics, and support exactly-once *internal* effects.

## Decision
- Topics are stored in the `e|topic|partition|offset` keyspace, inside the same write batch as row changes.
- **Offsets are assigned by the commit sequencer**, so they are dense and ordered by commit.
- Consumer-group offsets are versioned keys (`o|…`), committed in the consumer's transaction.
- A Kafka KIP-848-style group coordinator (incremental assignment, generation and member epochs, fencing on every ACK) and JetStream-style per-message ACK/NACK, ack-wait, max-deliver → DLQ.
- Retention via range deletes.

## Alternatives considered
| Option | Why not |
|---|---|
| Outbox table + poller | Latency, offset gaps, a second consumption system |
| Embedding Kafka/Redpanda | No shared transaction with table data |
| LISTEN/NOTIFY | No durability, ACK or backpressure |

## Consequences
- The sequencer is a hot path. It is benchmarked from v0.2 and partitioned per shard in v0.5.
- External consumers are at-least-once and must deduplicate by `(topic, partition, offset)`.
