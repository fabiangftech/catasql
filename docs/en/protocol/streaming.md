# Protocol — CataSQL streaming extension (v1)

> Status: draft. It follows the PostgreSQL logical-replication pattern: a SQL command switches the connection into **copy-both** mode, and both sides then exchange `CopyData` frames. Implementation: `crates/protocol/src/streaming/`.

## Negotiation

The client sends `catasql.protocol_version=1` in the `StartupMessage`. The server answers with `ParameterStatus(catasql_protocol_version, 1)`. If the server does not support the extension, the wrapper falls back to **cursor mode** (see [Protocol](/en/protocol/)).

## Opening a stream

```sql
STREAM SUBSCRIPTION pricing_subscription
WITH (consumer_group = 'pricing-service', initial_credit = 500, ack_mode = 'individual');
```

The server replies with `CopyBothResponse`. From then on the connection is **dedicated** to the stream: wrappers must open it outside the transactional connection pool.

## Frame format

Every `CopyData` payload starts with a 1-byte frame type. Integers are big-endian.

### Server → client

| Type | Name | Body |
|---|---|---|
| `A` | Assignment | `generation:i64, member_epoch:i32, n:i16, partitions:[i32]` |
| `E` | Event | `partition:i32, offset:i64, commit_ts:i64, attempt:i16, key_len:i32, key, headers_len:i32, headers(json), payload_len:i32, payload` |
| `B` | Batch | `n:i32, E-bodies` (optional batching) |
| `R` | Revoke | `n:i16, partitions:[i32]` (stop processing; un-acked messages are redelivered elsewhere) |
| `K` | Keepalive | `server_ts:i64, reply_requested:u8` |
| `X` | Error | SQLSTATE + message (then the stream closes) |

### Client → server

| Type | Name | Body |
|---|---|---|
| `C` | Credit | `n:i32`, the number of extra events the client can accept |
| `a` | Ack | `generation:i64, partition:i32, offset:i64` (individual), or `cumulative:u8 = 1` |
| `n` | Nack | `generation:i64, partition:i32, offset:i64, retry_after_ms:i32` |
| `t` | Term | `generation:i64, partition:i32, offset:i64, reason` (send straight to DLQ) |
| `k` | Keepalive reply | `client_ts:i64` |

## Flow control

```mermaid
sequenceDiagram
    autonumber
    participant C as Client wrapper
    participant S as Server
    C->>S: STREAM SUBSCRIPTION … (initial_credit=3)
    S-->>C: CopyBothResponse
    S-->>C: A (generation 12, partitions [0,1])
    S-->>C: E p0@120
    S-->>C: E p0@121
    S-->>C: E p1@40
    Note over S: credit = 0 → server pauses (no unbounded buffering)
    C->>S: a p0@120
    C->>S: C +2
    S-->>C: E p0@122
    S-->>C: E p1@41
    S-->>C: R [1] (rebalance)
    C->>S: a p1@40 (generation 12, still valid until revoke completes)
    C->>S: CopyDone
    S-->>C: CommandComplete, ReadyForQuery
```

**Rules:**

- The server never sends more events than the outstanding credit, and it also respects `max_pending_bytes`.
- Un-ACKed events are redelivered after `ack_wait`, or after a rebalance.
- ACKs that carry a stale `generation` are rejected with an `X` frame (`CQ011`).

## Transactional ACK from the stream

A stream ACK is a standalone, durable commit of the offset (batched with group commit). To ACK **atomically with business writes**, the application uses a second, regular connection:

```sql
BEGIN;
UPDATE … ;
ACK EVENT FROM price_events GROUP 'pricing-service' PARTITION 0 OFFSET 120;
COMMIT;
```

and the wrapper marks that event as handled locally. The server ignores a later duplicate stream ACK for the same offset.

## Versioning

- `catasql_protocol_version` is an integer. New frame types are added only in new versions. Unknown frame types close the stream with `08P01 protocol_violation`.
- Every driver wrapper must pass the shared conformance corpus in `tests/conformance/streaming/`.
