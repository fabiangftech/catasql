# Testing — Stress and benchmarks

## Folders

```text
stress/
├── crash/       # kill -9 loops, LazyFS (lose unsynced writes), dm-flakey (fsync errors)
├── jepsen/      # Clojure Jepsen tests + Elle (list-append, rw-register), topic/ack workloads
└── soak/        # 24 h mixed workloads (OLTP + publish/consume + rules + workflows)
benchmarks/
├── pgbench/     # pgbench schema, loader and scripts (profile oltp-point)
├── tpcc/        # go-tpc (-d postgres) and BenchBase configs
├── ycsb/        # go-ycsb workloads A–F
├── streaming/   # OpenMessaging Benchmark driver for CataSQL
└── reports/     # JSON + .hlog per commit
```

Micro-benchmarks (criterion/divan) live next to the code: `crates/<name>/benches/`.

## Crash scenarios (`stress/crash`)

| Scenario | Injection | Verified invariant |
|---|---|---|
| `kill9-oltp` | SIGKILL every 5–30 s under a TPC-C-like load | Every commit acknowledged to the client is present after restart |
| `kill9-events` | SIGKILL during publish + consume + ack | No lost or duplicated internal effects; offsets dense |
| `lazyfs-unsynced` | LazyFS drops unsynced pages on crash | The same invariants as the kill -9 scenarios. Durability holds only with fsync. |
| `fsync-error` | dm-flakey/dm-error returns EIO on fsync | The process aborts (no "success after a failed fsync") and recovers cleanly |
| `disk-full` | Small loop device | Writes fail with `53100`; reads keep working; recovery after space is freed |

## Jepsen (`stress/jepsen`)

| Workload | Checker | Faults |
|---|---|---|
| `append` (list-append transactions) | Elle | kill, pause, clock skew; partitions (cluster) |
| `register` (rw-register) | Elle / Knossos | same |
| `queue` (publish → consume → ack) | Total-queue checker: no loss, duplicates bounded by at-least-once | kill, partition |
| `bank` (transfers + invariant) | Sum invariant | kill, partition |

## Load and performance

```mermaid
flowchart LR
    GEN[Open-loop generator<br/>constant rate] --> SUT[(catasqld)]
    SUT --> HDR[HDR histograms<br/>p50 · p95 · p99 · p99.9 · max]
    SUT --> MET[system.* metrics<br/>fsync latency · group size · lag · compaction]
    HDR & MET --> REP[benchmarks/reports/SHA.json]
    REP --> TREND[Trend dashboard / PR comment]
```

### Benchmark profiles

| Profile | Tool | Measures |
|---|---|---|
| `oltp-point` | pgbench custom script | Point reads/writes, p99 latency vs. TPS |
| `tpcc-w100` | go-tpc / BenchBase | tpmC, abort rate |
| `ycsb-a/b/f` | go-ycsb | KV-style mixes |
| `events-pubsub` | OMB driver | Publish→ACK end-to-end latency, throughput per partition |
| `rules-bulk` | Custom (`EVALUATE RULESET … FOR`) | Evaluations/s, candidates per row |
| `workflow-steps` | Custom | Transitions/s, timer firing lag |

### Where it runs

Crash, Jepsen, soak, fuzz and macro-benchmark runs execute on **ephemeral AWS EC2** stacks (`infra/stacks/{stress,jepsen,soak,fuzz,bench}`), created and destroyed by Terraform for each run. See [Infrastructure](/en/infra/).

### Reporting rules (mandatory)

- Record the hardware: CPU model and cores, RAM, disk model and measured fsync latency, filesystem, kernel, instance type.
- Record the build: git SHA, build profile and flags, full `catasqld.toml`.
- Warm up, then run fixed-duration windows, at least 3 runs, and report the variance.
- Report throughput together with the latency percentiles. Never report a mean alone.
- Use open-loop load to avoid coordinated omission.
- **Targets from RFC 0001 §5 are hypotheses to validate, not claims.** Until a report exists, no number appears in marketing or README files.

### Initial engineering targets (single node, to validate)

| Indicator | Target |
|---|---:|
| Simple transactions | up to 10,000 TPS/node |
| Indexed read p99 | < 10 ms |
| Local event delivery p99 | < 20 ms |
| Simple rule evaluations | > 100,000 / s / node |
