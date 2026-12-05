# Architecture — Transactions and MVCC

## Model

| Aspect | Decision (v0.1) |
|---|---|
| Versioning | Multi-version keys: `user_key ‖ ~commit_ts` (newest first) |
| Timestamps | 64-bit HLC-shaped `commit_ts` issued by the commit sequencer (single node: physical ms << 16 \| logical) |
| Concurrency control | Optimistic (OCC). Read and write sets are validated at commit. |
| Isolation levels | `READ COMMITTED`, `REPEATABLE READ` (= snapshot isolation), `SERIALIZABLE` (SI + read-set validation) |
| Durability | Group commit; one fsync per group; success reported only after fsync |
| Explicit locks | `FOR UPDATE [NOWAIT \| SKIP LOCKED]` via an in-memory lock table + write-intent validation |
| Savepoints | Nested write-buffer frames, discarded on `ROLLBACK TO` |

## Transaction lifecycle

```mermaid
stateDiagram-v2
    [*] --> Active: BEGIN (read_ts = latest committed)
    Active --> Active: read @ read_ts / buffer write
    Active --> Validating: COMMIT
    Validating --> Aborted: conflict (SQLSTATE 40001)
    Validating --> Sequenced: assign commit_ts + offsets
    Sequenced --> Durable: group fsync OK
    Sequenced --> Failed: fsync error → process aborts, recovery on restart
    Durable --> Visible: publish watermark ≥ commit_ts
    Visible --> [*]
    Active --> Aborted: ROLLBACK / error
    Aborted --> [*]
```

## Commit sequencer

The commit sequencer is a single dedicated thread that owns the **commit order**. It receives commit requests through a bounded channel.

```mermaid
sequenceDiagram
    autonumber
    participant Tx1 as Txn A
    participant Tx2 as Txn B
    participant Seq as Commit sequencer
    participant KV as KvEngine (fjall)
    participant D as Dispatcher
    Tx1->>Seq: CommitRequest(read_ts, read_set, write_buffer, events)
    Tx2->>Seq: CommitRequest(...)
    Seq->>Seq: validate A: no key in A.read_set/write_set committed in (A.read_ts, now]
    Seq->>Seq: assign commit_ts(A) and offsets for A events (next_offset[t,p]++)
    Seq->>Seq: validate B (includes A's writes)
    Seq->>Seq: assign commit_ts(B)
    Seq->>KV: write_batch([A, B], SyncData)  — one fsync for the group
    KV-->>Seq: ok
    Seq-->>Tx1: committed(commit_ts A)
    Seq-->>Tx2: committed(commit_ts B)
    Seq->>D: visible_ts = commit_ts(B), new offsets per partition
```

**Validation rules:**

| Isolation | Rule |
|---|---|
| READ COMMITTED | Write-write conflicts only (first committer wins). Each statement takes a fresh `read_ts`. |
| REPEATABLE READ | Write-write conflicts on keys written since `read_ts` |
| SERIALIZABLE | REPEATABLE READ + read-set (point keys + scanned ranges) must be unchanged since `read_ts` |

**v0.1 implementation:** the sequencer keeps a **recent-writes index** in memory: the newest `commit_ts` of every key committed after a *horizon*, including the earlier transactions of the same group. A key check is one map lookup and a prefix check is a short range walk, with no storage reads inside the commit thread.

- The index is bounded (`TxnOptions::recent_writes`, 100 000 keys by default). Past the bound it drops the oldest commits and moves the horizon forward.
- A transaction whose `read_ts` is older than the horizon is checked against a storage snapshot instead. The result is the same, only slower.

**Read checks (v0.1 step 5).** A transaction can also declare reads its commit depends on: one key (`validate_key`) or every key under a prefix (`validate_prefix`). If another transaction committed a write there after `read_ts`, the commit fails with `40001`. Two uses exist today:

- **DML depends on its table definition.** Every `INSERT`/`UPDATE`/`DELETE` validates the table's catalog entry, so a write planned against an old schema (for example, before an index existed) cannot commit after the DDL that changed it.
- **DDL that copies data validates the copied range.** `CREATE INDEX` validates the table's row prefix, and `DROP TABLE`/`DROP INDEX` validate what they delete, so a row committed concurrently cannot be missed by the backfill.

**SERIALIZABLE (v0.1 step 6)** uses the same mechanism for every read. A serializable transaction records each key it gets and each prefix it scans:

| Access path | Recorded |
|---|---|
| Primary key lookup | the row key (a miss too, so a later insert of that key conflicts) |
| Index lookup | the index prefix for the looked-up values (catches phantoms) and each row key fetched |
| Full scan | the table's row prefix (any write to the table conflicts) |
| Catalog | every catalog entry the planner read |

- **Writers.** At commit, if anything recorded changed after `read_ts`, the commit fails with `40001` (`could not serialize access due to read/write dependencies among transactions`). A committed serializable writer therefore behaves as if it ran entirely at its `commit_ts`, and writers are serial in `commit_ts` order.
- **Read-only transactions are never validated and never fail.** Their snapshot is a prefix of that serial order. This is what PostgreSQL offers only with `READ ONLY DEFERRABLE`, without the wait.
- **Compared with PostgreSQL's SSI,** this is backward validation: a writer that read a value someone else changed and committed first always fails, even when no cycle exists (PostgreSQL would commit both and order the reader first). Full scans also conflict at table granularity. Both cost retries, never correctness. Narrower ranges and SSI-style dependency tracking can reduce aborts later without changing the guarantee.
- As in PostgreSQL, the guarantee holds among SERIALIZABLE transactions. A REPEATABLE READ writer is not validated and can still take part in an anomaly.

## Unified atomicity

Every effect of a transaction lands in the same batch:

```mermaid
flowchart LR
    TX[Transaction write buffer] --> B{{One atomic write batch}}
    B --> R["'t' rows (new versions)"]
    B --> I["'i'/'u' index entries"]
    B --> E["'e' events (offsets assigned at commit)"]
    B --> N["'m' next_offset counters"]
    B --> O["'o' consumer offsets (ACK)"]
    B --> W["'w' workflow state + 'k' timers"]
    B --> K["'d' idempotency keys"]
    B --> H["'c' change records (CDC/history)"]
    B --> A["'a' audit records"]
```

## Isolation anomaly matrix (target, verified by `tests/isolation`)

| Anomaly | READ COMMITTED | REPEATABLE READ | SERIALIZABLE |
|---|:---:|:---:|:---:|
| G0 dirty write | ✗ | ✗ | ✗ |
| G1a/b/c dirty & intermediate reads | ✗ | ✗ | ✗ |
| P4 lost update | ✗ (first-committer-wins) | ✗ | ✗ |
| G-single read skew | possible | ✗ | ✗ |
| G2-item write skew | possible | **possible** | ✗ |
| Phantoms (G2) | possible | possible | ✗ |

✗ = prevented.

**Measured today (v0.1 step 6).** `tests/isolation/hermitage.slt` runs the [Hermitage](https://github.com/ept/hermitage) scenarios on both storage engines. Both READ COMMITTED and REPEATABLE READ run as snapshot isolation (stronger than the READ COMMITTED column, which the standard allows), and the results match PostgreSQL REPEATABLE READ:

| Prevented | Allowed |
|---|---|
| G0, G1a, G1b, G1c, OTV, PMP, P4, G-single | G2-item (write skew), G2 |

`tests/isolation/serializable.slt` runs the same scenarios at SERIALIZABLE: every anomaly is prevented, G2-item and G2 included, as in PostgreSQL SERIALIZABLE. `tests/integration/tests/serializable.rs` runs the write skew with eight threads and retries; the invariant always holds at SERIALIZABLE, while REPEATABLE READ breaks it (an ignored test shows it).

One difference from PostgreSQL: where PostgreSQL blocks the second writer of a row until the first finishes, CataSQL lets it continue and fails it with `40001` at `COMMIT`. The anomaly is prevented either way.

## Idempotency (`BEGIN WITH IDEMPOTENCY KEY`)

1. The key is hashed with `(tenant, scope)` and then looked up as `'d'|tenant|scope|key`.
2. If it is present with the same request fingerprint, the stored result is returned and nothing is executed.
3. If it is present with a different fingerprint, the transaction fails with `CQ020 idempotency_key_reused`.
4. If it is absent, the key and its result are written in the same batch as the transaction. Retention follows `idempotency_ttl` (default 24 h). Keys are purged by GC.

## Automatic retry (`BEGIN WITH (on_conflict = 'retry')`)

- The server re-runs the **whole** transaction body, but only when every statement was sent in one message (or as a server-side procedure), so it can re-execute without the client.
- Not allowed when the transaction consumed non-replayable inputs (for example `CONSUME … INTO` with auto ack, or `nextval`), or used `IF VERSION`.
- Bounded by `max_retries`, with jittered backoff.

## Garbage collection

`gc_watermark = min(oldest active read_ts, oldest pinned snapshot, history retention horizon)`. A periodic task deletes versions older than the newest version below the watermark. With an LSM backend, it can also be done with a compaction filter.

## Recovery

v0.1 relies on the fjall journal. On startup:

1. fjall replays its journal.
2. `last_commit_ts` and `next_offset` counters are read from `'m'`.
3. The `visible_ts` watermark is set to `last_commit_ts`.
4. The scheduler reloads timers from `'k'`.

No separate WAL exists in v0.1. In v0.5 the Raft log becomes the WAL. → [Cluster](/en/architecture/cluster.md)
