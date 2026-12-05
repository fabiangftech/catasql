# Benchmark baseline (v0.1 step 9)

The first measurement of catasqld, next to a stock PostgreSQL 16 on the same machine and disk. **It is a baseline for engineering, not a claim:** CataSQL is pre-release, and these numbers exist to find what to fix first.

Raw data: `benchmarks/reports/2026-12-04-2553f4a.json`. Reproduce: `make -C infra all STACK=bench TTL_MINUTES=150` ([Infrastructure](/en/infra/)).

## Setup

| | |
|---|---|
| Server | `i4i.2xlarge`: Xeon Platinum 8375C, 8 vCPU, 61 GiB; local NVMe (instance store), ext4 `noatime`; kernel 7.0 (Ubuntu 24.04) |
| fsync latency | 33 µs (`fdatasync`, `pg_test_fsync` on the same disk) |
| Load generator | `c7i.2xlarge` (8 vCPU) in the same subnet |
| catasqld | commit `2553f4a`, release build, rustc 1.100.1, defaults: REPEATABLE READ, fsync per group commit |
| PostgreSQL | 16.15 (Ubuntu), `shared_buffers = 8GB`, `synchronous_commit = on`, `wal_sync_method = fdatasync`; otherwise defaults (READ COMMITTED) |
| Tool | pgbench 16.15, `-M prepared`, `--max-tries=1000` (retries `40001`) |

**Method.** pgbench data at scale 10 (1M accounts), loaded once per system. For each workload and client count: a 10 s warm-up, then three 30 s windows. The tables give the median TPS of the three windows (min–max in the JSON). Latency percentiles come from 5% of transactions, sampled across all three windows. Open-loop runs use 16 clients at a fixed rate (half of catasqld's closed-loop rate at 16 clients), the same rate for both systems, with latency counted from each transaction's scheduled start.

**Workloads** (`benchmarks/pgbench/`):

- `select`: one read by primary key.
- `update`: pgbench's simple-update. One account update and read, plus a history insert, in one transaction; no hot rows.
- `tpcb`: pgbench's tpcb-like. It also updates one of 100 tellers and one of 10 branches, which are the hot rows.

The schema differs from `pgbench -i` because CataSQL needs a primary key on every table and has no `timestamp` or `char(n)` yet. `pgbench_history` gets a random `bigint` key and no `mtime`. go-tpc (TPC-C) does not run yet: it needs `numeric`, `timestamp`, `char(n)`, `SELECT … FOR UPDATE`, row-value `IN` and tables without a primary key.

**Correctness.** After all runs, each system's balances match its history exactly: accounts = sum of all deltas; tellers = branches = sum of `tpcb` deltas. That covers 3.3 M (catasqld) and 8.6 M (PostgreSQL) committed transactions, retries included. No transaction failed for good.

## Results

Closed loop (clients as fast as they go). Latency in ms.

| Workload | Clients | catasqld TPS | PostgreSQL TPS | catasqld p50 / p99 / p99.9 | PostgreSQL p50 / p99 / p99.9 |
|---|---|---|---|---|---|
| select | 1 | 2,737 | 3,613 | 0.37 / 0.73 / 0.81 | 0.25 / 0.58 / 0.67 |
| select | 16 | 53,529 | 105,730 | 0.29 / 0.49 / 0.62 | 0.15 / 0.35 / 0.47 |
| select | 64 | 73,738 | 190,585 | 0.78 / 2.4 / 3.8 | 0.32 / 0.65 / 1.0 |
| update | 1 | 450 | 736 | 2.2 / 3.0 / 3.2 | 1.6 / 2.4 / 2.6 |
| update | 16 | 9,732 | 17,252 | 1.6 / 2.2 / 2.7 | 0.85 / 2.0 / 2.5 |
| update | 64 | 14,082 | 32,095 | 4.5 / 7.1 / 9.5 | 1.9 / 3.9 / 5.4 |

`tpcb`, the hot-row workload. Retried = share of transactions that hit `40001` at least once.

| Clients | catasqld (REPEATABLE READ) | PostgreSQL REPEATABLE READ | PostgreSQL READ COMMITTED |
|---|---|---|---|
| 1 | 314 TPS, p99 4.1 ms | 456 TPS, p99 3.3 ms | 467 TPS, p99 3.4 ms |
| 16 | 2,923 TPS, p99 26 ms, 54% retried | 5,627 TPS, p99 16 ms, 49% retried | 9,498 TPS, p99 4.0 ms |
| 64 | 1,472 TPS, p99 264 ms, 78% retried | 3,847 TPS, p99 108 ms, 74% retried | 12,478 TPS, p99 28 ms |

Open loop, 16 clients at a fixed rate:

| Workload | Rate | catasqld p50 / p99 / p99.9 / max | PostgreSQL p50 / p99 / p99.9 / max |
|---|---|---|---|
| select | 26,764/s | 0.43 / 1.6 / 2.5 / 5.3 | 0.24 / 0.53 / 1.1 / 4.4 |
| update | 4,866/s | 1.5 / 7.5 / **541** / 629 | 0.81 / 2.7 / 4.6 / 7.6 |

## Findings

1. **Write stalls of 300–600 ms.** Rare, but in every write workload: `update` max 308 ms (16 clients) and 350 ms (64). At a fixed rate, the p99.9 is 541 ms against PostgreSQL's 4.6 ms. Something blocks all commits for hundreds of milliseconds now and then. Suspects: a fjall memtable flush or compaction, or a journal rotation, in the commit path. **First thing to fix.**
2. **Throughput scales worse with clients.** Against PostgreSQL, catasqld goes from 76% (1 client) to 39% (64 clients) on reads, and from 61% to 44% on writes. Needs profiling under load. Candidates: per-statement transaction and planning costs, locking in the executor and protocol, and the single sequencer thread.
3. **Per-statement overhead.** About 0.1 ms more than PostgreSQL for one point read with one client (p50 0.37 vs. 0.25 ms). It adds up in multi-statement transactions: `update` has 5 round trips.
4. **Hot rows: optimistic concurrency at the same isolation level is about 2× behind, not 8×.** PostgreSQL at READ COMMITTED queues writers on row locks and keeps scaling. At REPEATABLE READ it aborts with `40001` too, and loses as much throughput as catasqld does (both retry ~75% at 64 clients). catasqld's extra loss comes from failing at COMMIT, after all the work, where PostgreSQL fails at the conflicting `UPDATE`. Waiting for, or failing early on, a write-write conflict known to the sequencer would close part of the gap. READ COMMITTED, which catasqld does not have, is the bigger lever for this kind of workload.
5. **Group commit works.** With one client a write transaction is bounded by its 5 network round trips, not by fsync (33 µs). With 64 clients, 14 k write transactions/s share far fewer fsyncs.

Targets from RFC 0001 §5 stay hypotheses; this report sets the starting point to compare later runs against, always on the same instance types.
