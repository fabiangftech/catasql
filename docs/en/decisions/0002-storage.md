# ADR 0002 — fjall behind `KvEngine`; own MVCC with timestamped keys

- Status: Accepted
- Date: 2026-12-04

## Context
Rows, indexes, events, consumer offsets, workflow state and timers must commit in **one atomic write**. CDC, `AS OF`, consistent subscription snapshots and future Raft replication all need **explicit commit versions**.

## Decision
1. Storage engine: **fjall 3.x** (pure-Rust LSM, atomic cross-keyspace batches, range deletes), behind a `KvEngine` trait in `crates/storage`.
2. **Own MVCC:** keys are `user_key ‖ ~commit_ts`, the engine's internal MVCC is not used, and a single **commit sequencer** performs OCC validation and group commit.
3. **One tag-prefixed, memcomparable keyspace layout** (see [Storage](/en/architecture/storage.md)).
4. No separate WAL in v0.1: the fjall journal is the log. The Raft log takes that role in v0.5.

## Alternatives considered
| Option | Why not (now) |
|---|---|
| redb 5 | Single writer + copy-on-write amplification for append-heavy event logs; kept as a simple alternative |
| RocksDB | C++ toolchain, FFI, tuning surface; kept as the **fallback** |
| SurrealKV | On-disk format not frozen |
| sled | Still alpha; its docs make no on-disk format guarantees before 1.0 |
| Engine-native MVCC | No explicit commit versions for CDC, time travel or Raft |
| PostgreSQL-style heap + VACUUM | Bloat, wraparound, complexity |

## Consequences
- A memory backend and a simulated-disk backend implement the same trait for tests and DST.
- fjall must pass v0.1 acceptance (crash tests plus pgbench and TPC-C profiles). Otherwise the RocksDB backend is activated.
