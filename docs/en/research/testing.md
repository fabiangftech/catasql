# Research — Testing, stress, benchmarking and CI

> Research track 4 of 5. Question: *how do serious databases prove correctness, durability and performance, and which of those techniques should CataSQL adopt from day one?*

## 1. Correctness tooling

| Tool | What it finds | Who uses it | CataSQL use |
|---|---|---|---|
| **sqllogictest-rs** (`.slt` golden files) | Wrong query results, regressions | DataFusion, Databend, RisingWave, iceberg-rust | Main SQL regression suite. Implement `AsyncDB` both **embedded** and **over the wire**, so one corpus tests both paths. Add custom records for `PUBLISH`, `CONSUME`, `ACK`, `EVALUATE`, workflows. |
| **SQLancer** (TLP, NoREC, PQS oracles) | Logic bugs in the optimizer and executor | Found hundreds of bugs in SQLite, PostgreSQL, TiDB… | Write a CataSQL provider (Java, over JDBC) modelled on the PostgreSQL provider. Start with TLP + NoREC. PQS costs the most to implement and its README marks it unmaintained. |
| **proptest** state machines | Divergence from a reference model | Widespread in Rust | Compare MVCC behaviour with a `BTreeMap` + serial-executor model. Check that ACK is idempotent and that workflow replay is deterministic. |
| **cargo-fuzz / AFL++** | Crashes and panics on malformed input | Most Rust DBs | Fuzz targets: SQL parser, wire decoder, key/WAL decoders, rule DSL, workflow definitions. |
| **loom** | All interleavings of small concurrent structures | tokio | Latches, lock-free queues, epoch GC. |
| **shuttle** | Randomized (PCT) schedules, replayable | AWS | Larger concurrent components (lock manager, subscription dispatcher). |
| **Miri** | Undefined behaviour in `unsafe` | Rust ecosystem | Nightly run on the buffer pool and page-layout code. |

## 2. Deterministic simulation testing (DST)

FoundationDB set the pattern: the whole cluster runs in one thread on a simulated network, disk and clock, with injected faults. Every failure replays from a **seed**. TigerBeetle's VOPR applies the same idea; it is deterministic from seed + commit and also corrupts disk reads and writes.

| Option | Type | Notes |
|---|---|---|
| **madsim** | Drop-in tokio replacement (`cfg(madsim)`) | Used by RisingWave. `MADSIM_TEST_CHECK_DETERMINISTIC=1` re-runs a seed to prove it is deterministic. |
| **turmoil** | tokio-rs simulation of hosts and network | Partitions and repair. Simulated filesystem behind `unstable-fs`. |
| **Antithesis** | Commercial deterministic hypervisor | Runs unmodified containers deterministically. etcd used it. Fits later, once Raft exists. |

**Design consequence (adopted):** every source of non-determinism sits behind a trait that the runtime injects:

```rust
pub trait Clock: Send + Sync { fn now(&self) -> Timestamp; fn sleep(&self, d: Duration) -> Sleep; }
pub trait Disk: Send + Sync { /* open, write_at, fsync, rename, read_at */ }
pub trait Transport: Send + Sync { /* connect, send, recv */ }
pub struct Env { pub clock: Arc<dyn Clock>, pub disk: Arc<dyn Disk>, pub net: Arc<dyn Transport>, pub rng: SeededRng }
```

Clippy `disallowed-methods` forbids `std::time::Instant::now`, `rand::thread_rng` and `tokio::fs` outside the `core` runtime adapters. The simulated disk loses unsynced data on a simulated crash, and also models torn writes and fsync errors.

## 3. Isolation, consistency and crash recovery

- **Hermitage** is a set of scripted two-session interleavings, one per anomaly (G0, G1a/b/c, OTV, PMP, P4 lost update, G-single, G2-item, G2). Port it to a multi-connection runner and **publish the anomaly matrix** that CataSQL guarantees at each isolation level.
- **Jepsen + Elle** inject partitions, process kills, pauses and clock skew. Elle checks the recorded transaction histories for Adya anomalies. The Jepsen MySQL 8.0.34 analysis (G2-item and lost update under Repeatable Read) shows the kind of bug this finds. Run it on the single node first, then on the Raft cluster.
- **Crash tests:**
  1. A `kill -9` loop under load, verified against a client-side log of acknowledged commits.
  2. **LazyFS** (FUSE, VLDB 2024, built into Jepsen) drops data that was written but never fsynced.
  3. **dm-flakey / dm-error** make I/O fail or be dropped. Policy: **an fsync failure is fatal**: panic, then recover from the log (the lesson of PostgreSQL "fsyncgate").
  4. **ALICE** (OSDI'14) is a checklist for rename/fsync ordering assumptions.

## 4. Benchmarks and stress

| Area | Tool | Requirement |
|---|---|---|
| OLTP | go-tpc (`-d postgres`), BenchBase (JDBC: TPC-C, YCSB, TATP, SmallBank) | PG wire compatibility |
| Simple load | pgbench, sysbench (pgsql driver) | PG wire compatibility |
| Key-value | YCSB / go-ycsb (workloads A–F) | Driver |
| Streaming | OpenMessaging Benchmark (OMB) | A CataSQL OMB driver, for publish→ACK latency against Kafka and Pulsar |
| API / soak | k6 | HTTP endpoints (admin, webhooks) |
| Micro | criterion or divan (allocation counts), optionally CodSpeed | Inside each crate |

**Reporting rules:**

- Record the hardware: CPU, RAM, disk model and fsync latency, filesystem, kernel, instance type.
- Record the build: git SHA, build flags and configuration.
- Warm up first, then run fixed windows, at least 3 runs, and report the variance.
- Report throughput together with p50, p95, p99, p99.9 and max from **HDR histograms**.
- Use **open-loop** (constant-rate) load to avoid coordinated omission.
- Store the raw results as JSON next to the commit.
- Do not run macro benchmarks on shared CI runners.

## 5. Driver conformance

Keep a language-neutral corpus in `tests/conformance/` (YAML), in the style of MongoDB's unified test format. Each case lists the setup, the operations (query, prepare/bind, transactions, subscribe, ACK/NACK, redelivery, cancel, type round-trips) and the expected results or SQLSTATE codes. A small runner in each driver executes the corpus. **Testcontainers** starts the server image built from the PR.

## 6. CI (GitHub Actions)

| Cadence | Jobs |
|---|---|
| Every PR | fmt, clippy `-D warnings`, `cargo-deny`, `cargo-audit`, `cargo nextest` (Linux + macOS, stable + MSRV), doctests, slt + Hermitage, ~100 DST seeds, loom/shuttle, `cargo llvm-cov`, driver matrix, criterion diff against `main` |
| Nightly | Long DST sweeps, cargo-fuzz (time-boxed per target), Miri, SQLancer (~1 h), kill -9 + LazyFS loops, 30–60 min macro benchmarks on self-hosted runners. Failures open an issue with the seed. |
| Weekly / pre-release | Jepsen + Elle, 24 h soak, full TPC-C / YCSB / OMB report |

## Recommendation

1. Build the `Env` abstraction (clock, disk, network, RNG) in **v0.1**. Adding it later is a rewrite.
2. Use sqllogictest-rs + Hermitage as the correctness baseline from the first SELECT.
3. Speak the PG wire protocol early, so that pgbench, go-tpc, BenchBase and SQLancer all work for free.
4. Treat crash testing (kill -9, LazyFS) as part of **v0.1**'s "Definition of Done".

See the resulting plan in [Testing strategy](/en/testing/).

## Open questions

- SQLancer's current list of supported databases was not confirmed.
- Whether LazyFS can make `fsync` itself return errors was not confirmed. Use dm-flakey/dm-error for that.
- The latest go-tpc and BenchBase releases were not checked.

## Sources

- https://github.com/risinglightdb/sqllogictest-rs · https://docs.rs/datafusion-sqllogictest · https://databend.com/blog/tags/sqllogictest
- https://github.com/sqlancer/sqlancer · https://arxiv.org/html/2503.21424v1
- https://github.com/awslabs/shuttle · https://github.com/madsim-rs/madsim · https://docs.rs/crate/turmoil/0.7.2/source/README.md
- https://docs.tigerbeetle.com/about/vopr · https://tigerbeetle.com/blog/2026-08-20-protocol-aware-dst
- https://antithesis.com/resources/deterministic_simulation_testing/ · https://www.cncf.io/blog/2025/09/25/autonomous-testing-of-etcds-robustness/
- https://github.com/ept/hermitage · https://jepsen.io/analyses/mysql-8.0.34 · https://arxiv.org/abs/2003.10554
- https://www.vldb.org/pvldb/vol17/p3017-ramos.pdf · https://jepsen-io.github.io/jepsen/jepsen.lazyfs.html · https://jepsen.io/analyses/nats-2.12.1
- https://usenix.org/node/186195 · https://github.com/pingcap/go-tpc · https://www.github.com/cmu-db/benchbase
- https://openmessaging.cloud/docs/benchmarks/ · https://github.com/nvzqz/divan · https://github.com/taiki-e/install-action
- https://java.testcontainers.org/features/startup_and_waits/ · https://node.testcontainers.org/features/wait-strategies/ · https://pkg.go.dev/github.com/testcontainers/testcontainers-go/wait
