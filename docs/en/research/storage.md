# Research — Storage, MVCC, WAL and transactional core

> Research track 1 of 5. Question: *which embedded storage engine, MVCC design and key encoding let rows, indexes, events and consumer offsets commit in **one** atomic write?*

## 1. Embedded storage engines in Rust (Dec 2026)

| Engine | Structure | Transactions | Durability | Maintenance | License | Fit for v0.1 |
|---|---|---|---|---|---|---|
| **fjall 3.1.x** | LSM, one tree per keyspace, shared journal | Snapshot reads; single-writer (serializable) or optimistic multi-writer; **atomic batches across keyspaces** | Journal to OS buffers by default; `PersistMode::SyncAll` forces fsync | Active, pure Rust | MIT/Apache-2.0 | **Strong**: write-heavy, range deletes for retention, no C++ toolchain |
| **redb 5.0** | Copy-on-write B+trees (LMDB-like) | ACID, MVCC, **one writer**, savepoints | Crash-safe; one fsync per commit | Active, stable format | MIT/Apache-2.0 | Good, but the single writer and copy-on-write amplification hurt append-heavy logs |
| **RocksDB** (`rust-rocksdb` 0.54) | LSM (C++) | WriteBatch atomic across column families; pessimistic and optimistic transaction DBs | WAL, group commit | The most battle-tested (TiKV, early CockroachDB) | Apache-2.0 / GPLv2 | **Fallback**: C++ build, FFI, huge tuning surface |
| **LMDB / heed 0.23** | mmap B+tree | One writer, lock-free readers | Synchronous | Maintained by Meilisearch | MIT / OpenLDAP | Fast reads; fixed map size; C dependency |
| **SurrealKV 1.4** | LSM + value log | SI, MVCC, OCC, versioned reads | `Eventual` by default | Active; the **format is not frozen** | Apache-2.0 | Interesting for time travel; format-churn risk |
| **sled** | Bw-tree-like | Limited | — | Still 1.0-alpha; its docs say pre-1.0 versions make no on-disk format guarantees | MIT/Apache | **Avoid** |

## 2. MVCC designs compared

```mermaid
flowchart LR
    subgraph PG[PostgreSQL]
      A1[Versions in heap<br/>xmin/xmax] --> A2[VACUUM, bloat,<br/>xid wraparound]
    end
    subgraph INNO[InnoDB / Oracle]
      B1[Update in place] --> B2[Undo log<br/>long readers pin undo]
    end
    subgraph KV[TiKV / CockroachDB]
      C1["key ‖ ~commit_ts"] --> C2[GC by compaction<br/>below watermark]
    end
```

| Design | Pros | Cons | Verdict |
|---|---|---|---|
| PostgreSQL heap versions | Simple reads | VACUUM, bloat, wraparound | Do not copy |
| Undo log (InnoDB/Oracle) | Compact current rows | Needs a page-based engine you own | Not for a KV layer |
| **Timestamped keys (TiKV/CockroachDB)** | Explicit commit versions for CDC, `AS OF`, snapshots; engine-agnostic; maps to Raft later | GC via compaction watermark | **Adopt** |

We **do not rely on the engine's internal MVCC**. CDC, time travel, consistent subscription snapshots and future Raft replication all need explicit, deterministic `commit_ts` values.

## 3. Event log storage

| Option | Pros | Cons |
|---|---|---|
| Transactional outbox table + poller | Easy | Polling latency; offset gaps and out-of-order visibility; a second system to consume from |
| **Native log keyspace** | Kafka semantics in the same commit; dense offsets; range-delete retention | Must design partitioning and retention ourselves |

The key trick is that **offsets are assigned by the commit sequencer, not at write time**. A transaction buffers its events. At commit, the sequencer reads and bumps `next_offset[topic, partition]` inside the same batch. Offsets are therefore dense and become visible in commit order, with no "assigned but not committed" gaps.

## 4. Lessons from Rust databases

| Project | Lesson for CataSQL |
|---|---|
| TiKV | Percolator on RocksDB column families, inverted-timestamp keys, Raft per region: the template for sharding |
| CockroachDB / Pebble | MVCC timestamp suffix, HLC; owning the LSM eventually pays off |
| SurrealDB | Pluggable KV backends behind one `Transaction` trait: **copy this abstraction from day one** |
| GreptimeDB | Moved its WAL to Kafka because the embedded WAL could not serve multiple readers. This confirms that the log must be a first-class, multi-reader structure. |
| RisingWave (Hummock) | Epoch MVCC with a low-watermark GC |
| Neon | tokio-epoll-uring: io_uring inside Tokio is possible but specialized |
| DataFusion / Arrow | Mature, extensible OLAP planner, but per-query overhead is too high for point OLTP. **Optional for analytics later.** |
| sqlparser-rs 0.62 | The de facto SQL parser, maintained under Apache DataFusion. Extend its dialect for CataSQL. |

## 5. Async runtime

- **Tokio** is the ecosystem default (pgwire, tonic, hyper). The candidate engines all do synchronous I/O, so they run on dedicated threads or `spawn_blocking`.
- **Thread-per-core + io_uring:** Apache Iggy moved from Tokio to **compio** in Feb 2026. Tail latency improved by 32–92% (P99 to P9999) and fsync throughput by 18%. The cost was `RefCell`-across-await panics, manual load balancing and harder deterministic testing. They rejected monoio (slowing development) and glommio (largely unmaintained).
- **Conclusion:** use Tokio for v0.1. Keep the storage API synchronous and batch-oriented, so that moving to thread-per-core later is possible.

## Recommendation (v0.1)

1. **fjall 3.x** behind a `KvEngine` trait (`snapshot`, `scan`, `write_batch(sync)`), with **RocksDB** as the proven fallback and **redb** as the simple alternative.
2. **Own MVCC** with `key ‖ ~commit_ts`, snapshot reads at `read_ts`, **OCC with commit-time validation** in a single **commit sequencer**, and **group commit** with fsync per group.
3. **One tag-prefixed, memcomparable keyspace.** Rows, indexes, events, `next_offset` counters and consumer offsets all commit in **one write batch**. The engine journal is the WAL in v0.1; the Raft log becomes the WAL later.
4. A **native event-log keyspace**, not an outbox.
5. **Tokio** + **sqlparser-rs**. A small row executor for OLTP; DataFusion only later, for analytics.

The concrete layout is specified in [Architecture → Storage](/en/architecture/storage.md).

## Open questions

- Primary sources for Databend, Materialize, CockroachDB/Pebble, the outbox pattern and openraft were not opened. Those points come from general knowledge.
- The `rust-rocksdb` fork's license and bundled RocksDB version were not shown on its docs.rs page.
- Neon's current use of io_uring in production was not confirmed past 2024.

## Sources

- https://docs.rs/crate/redb/5.0.0 · https://github.com/cberner/redb · https://docs.rs/crate/fjall/latest · https://www.elektormagazine.com/news/fjall-3-0-embedded-storage
- https://docs.rs/crate/surrealkv/latest · https://docs.rs/crate/sled/latest · https://docs.rs/crate/rust-rocksdb/latest · https://docs.rs/crate/heed/latest
- https://tikv.org/deep-dive/distributed-transaction/percolator/ · https://tikv.github.io/sig-transaction/doc/tikv
- https://risingwavelabs.github.io/risingwave/design/state-store-overview.html · https://docs.greptime.com/user-guide/deployments-administration/wal/overview/
- https://iggy.apache.org/blogs/2026/02/27/thread-per-core-io_uring/ · https://github.com/DataDog/glommio
- https://release-catalog.apache.org/datafusion-sqlparser-rs/cle.json
