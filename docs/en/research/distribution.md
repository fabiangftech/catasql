# Research — Distribution, consensus and cross-shard transactions

> Research track 5 of 5. Question: *how should CataSQL scale beyond one node (v0.5+) without losing the unified atomicity of data, rules, events and offsets?*

## 1. Raft libraries in Rust

| Library | Style | Maturity | Notes |
|---|---|---|---|
| **openraft** (Databend Labs) | Async/Tokio, event-driven, pluggable storage and network | Used by Databend's metadata service | Latest release found was 0.9.x (June 2025). No 1.0 confirmed. **Check crates.io before choosing it.** |
| **raft-rs** (TiKV) | Core state machine only; you supply the I/O | Proven at scale inside TiKV Multi-Raft | More work to integrate, but battle-tested |
| **Restate Bifrost** | Log-centric "virtual consensus" (Delos / Flexible Paxos) | Production in Restate | Reference design, not a reusable crate |

**Decision rule:** wrap consensus behind an internal `Replicator` trait in the `cluster` crate, so the library can be swapped. Prototype with openraft for ergonomics; fall back to raft-rs if openraft's maintenance stalls.

## 2. Multi-Raft and placement

Each shard (range or hash bucket) is its own Raft group, as with TiKV regions or CockroachDB ranges. The key design for CataSQL is **co-location**: a table's rows, the topic partitions keyed by the same business key, and workflow instances with that key all live in the same shard group. Most transactions then commit on a **single** shard (spec §50 `COLOCATE WITH`).

## 3. Cross-shard transactions

| Protocol | Mechanism | Pros | Cons |
|---|---|---|---|
| **Percolator** (TiKV) | 2PC with a primary lock; Lock/Write/Data column families; central timestamp oracle (TSO) | Simple, proven | The TSO is a central dependency and adds latency |
| **Calvin** | Globally order transaction *inputs* before executing them deterministically | No 2PC; replicates inputs | Read and write sets must be known up front |
| **Spanner** | TrueTime commit-wait | External consistency | Needs bounded-uncertainty clocks |
| **CockroachDB** | HLC timestamps, write intents, **Parallel Commits** (STAGING record) | Saves one consensus round trip; no TSO | Complex; a node shuts itself down if its clock drifts past the maximum offset |

**HLC** (Kulkarni/Demirbas) is a 64-bit clock that preserves causality and stays close to physical time.

## Recommendation

1. **v0.5:** Multi-Raft with hash shards and co-location; **single-shard transactions only** (the spec allows this restriction).
2. MVCC timestamps become **HLC** from the start of v0.1, so the on-disk key encoding does not change when distribution arrives (see [Storage](/en/architecture/storage.md)).
3. **v0.6+:** cross-shard writes with CockroachDB-style intents, a transaction record and parallel commits.
4. Consider **Calvin-style deterministic execution** for rules and workflow steps: their read and write sets are known after compilation.
5. A topic offset equals the position in the partition's replicated log. A consumer's fencing token is (Raft term, member epoch).

## Sources

- https://gh.hhj520.top/databendlabs/openraft/releases (mirror of the openraft releases page) · https://github.com/tikv/tikv
- https://www.cockroachlabs.com/docs/stable/architecture/transaction-layer.md · https://www.cockroachlabs.com/blog/parallel-commits/
- https://www.cs.princeton.edu/courses/archive/fall19/cos418/papers/calvin.pdf · https://www.cse.buffalo.edu//~demirbas/publications/hlc.pdf
- https://restate.dev/blog/the-anatomy-of-a-durable-execution-stack-from-first-principles/
