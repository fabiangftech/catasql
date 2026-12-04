# Architecture — Event engine

## Concepts

```mermaid
classDiagram
    class Topic {
      id
      name
      partitions: u32
      retention
      compression
      event_schema
    }
    class Partition {
      topic_id
      number
      next_offset
      low_offset
    }
    class Subscription {
      name
      topic_id
      consumer_group
      filter_version
      start_from
      auto_ack
      retry_policy
      flow_control
    }
    class ConsumerGroup {
      id
      generation
      members
    }
    class Member {
      member_id
      member_epoch
      assigned_partitions
      lease_expires_at
    }
    class Offset {
      group
      partition
      committed_offset
    }
    Topic "1" --> "*" Partition
    Topic "1" --> "*" Subscription
    Subscription "1" --> "1" ConsumerGroup
    ConsumerGroup "1" --> "*" Member
    ConsumerGroup "1" --> "*" Offset
```

## Publishing

1. `PUBLISH` (or an `AFTER` rule) validates the payload against the topic's event schema (if any) and computes `partition = hash(key) % partitions`. Without a key, the partition is round-robin per session.
2. The event is **buffered** in the transaction. It has no offset yet.
3. At commit, the sequencer assigns `offset = next_offset[t,p]++` and writes `e|t|p|offset` in the same batch.
4. After fsync, the dispatcher advances `visible_offset[t,p]` and wakes the waiting consumers.

Consequences:

- An event from an aborted transaction never exists.
- Offsets are dense, with no gaps.
- Order is guaranteed **per partition**, in commit order.

## Consuming and acknowledging

```mermaid
sequenceDiagram
    autonumber
    participant C as Consumer (member m1, epoch 7)
    participant G as Group coordinator
    participant E as events
    participant T as transaction
    C->>G: join(group='inventory-service')
    G-->>C: assignment {p0,p1}, generation 12, epoch 7
    C->>E: CONSUME FROM order_events GROUP … LIMIT 100
    E-->>C: events p0[120..219] (in-flight, ack deadline = now + ack_wait)
    C->>T: BEGIN · UPDATE stock … · PUBLISH … · ACK p0@219 · COMMIT
    T->>T: validate fencing: (generation 12, epoch 7) still owns p0
    T-->>C: committed (offset p0=220 stored in same batch)
    Note over G: m1 lease expires → rebalance → generation 13
    C->>T: ACK p1@50 with generation 12
    T-->>C: ERROR CQ011 stale_assignment (fenced)
```

| Property | Rule |
|---|---|
| Progress | `o|group|topic|partition` is committed in the same batch as the consumer's side effects |
| Fencing | Every ACK carries `(generation, member_epoch)`. A stale token is rejected with `CQ011`. |
| Cumulative ACK | `ACK … OFFSET n` advances the committed offset to `n+1`, but only if every earlier message in that partition has been ACKed or dead-lettered. Otherwise the ACK is recorded in `p` until the gaps close. |
| NACK | Writes `p|…|offset` with `attempts+1` and `next_delivery_at = now + backoff`. A timer `k` is created. |
| Ack wait | Messages that are in flight past `ack_wait` are redelivered (JetStream-style). |
| Max deliveries | After `max_attempts`, the event is copied to the `dead_letter_topic` with its original id, correlation id, attempts and reason, and then it is ACKed. |
| Auto ack | Only for `SUBSCRIBE` with `auto_ack = TRUE`. The offset is committed when the batch is delivered (at-most-once for that batch). |

## Rebalancing

Rebalancing follows the KIP-848 model: incremental and coordinator-driven, with no stop-the-world.

```mermaid
stateDiagram-v2
    [*] --> Stable
    Stable --> Reconciling: member joins / leaves / lease expires
    Reconciling --> Revoking: compute target assignment
    Revoking --> Assigning: partitions released by old owner (or lease expiry)
    Assigning --> Stable: new owner acks assignment (epoch++)
```

## Filters

`SUBSCRIBE TO topic WHERE <predicate>` compiles the predicate with the rule compiler (same IR and determinism rules). Events that do not match are **skipped and counted as acknowledged** for that subscription, so lag never accumulates on filtered events. When a filter changes, the subscription's filter version changes too, and the version is recorded in the offset value.

## CDC (`CREATE STREAM … ON TABLE`)

A stream is a set of **internal AFTER hooks** that are added to the table's write path. In the same transaction, they append to the target topic one event per changed row: `{op, txn_id, commit_ts, old?, new?, schema_version}`. CDC events are distinguished from domain events by the `catasql.kind = 'cdc'` header.

## SQL subscription with initial snapshot

```mermaid
sequenceDiagram
    participant C as Client
    participant S as Server
    C->>S: SUBSCRIBE TO (SELECT …) WITH (snapshot = TRUE)
    S->>S: pin snapshot at ts0
    S-->>C: snapshot rows @ ts0
    S->>S: register delta plan from change log 'c' > ts0
    loop each commit affecting inputs
      S-->>C: delta (+row / -row) with commit_ts
    end
    C->>S: checkpoint(commit_ts) — durable subscriptions only
```

When the checkpoint is older than the change-log retention, the subscription fails with `CQ012 snapshot_expired`, and the client has to take a new snapshot (re-snapshot).

## Delivery semantics summary

| Path | Guarantee |
|---|---|
| Publish → topic | Exactly once per committed transaction |
| Topic → in-database consumer (transactional ACK) | Internal effects exactly once per (event, group) |
| Topic → external consumer (driver) | At-least-once; the client deduplicates by `(topic, partition, offset)` or event id |
| Topic → webhook / connector | At-least-once with an `Idempotency-Key` header |
