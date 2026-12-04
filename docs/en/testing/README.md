# Testing — Strategy

Derived from [research track 4](/en/research/testing.md). **Principle:** CataSQL's value is its *guarantees*, so the tests have to prove those guarantees under failure, not just run the happy path.

## Test pyramid

```mermaid
flowchart BT
    L0["L0 Static: fmt · clippy · cargo-deny · cargo-audit"]
    L1["L1 Unit + property (proptest) — in crates"]
    L2["L2 Concurrency model checking (loom · shuttle · Miri)"]
    L3["L3 SQL logic tests — tests/logic"]
    L4["L4 Integration — tests/integration"]
    L5["L5 Isolation anomalies — tests/isolation"]
    L6["L6 Deterministic simulation — tests/simulation"]
    L7["L7 Fuzzing + SQLancer — tests/fuzz"]
    L8["L8 Crash & durability — stress/crash"]
    L9["L9 Jepsen + Elle — stress/jepsen"]
    L10["L10 Driver conformance — tests/conformance + drivers/*"]
    L11["L11 Benchmarks + soak — benchmarks/ · stress/soak"]
    L0 --> L1 --> L2 --> L3 --> L4 --> L5 --> L6 --> L7 --> L8 --> L9 --> L10 --> L11
```

> Layers **L7–L9 and macro benchmarks (L11)** run on **ephemeral AWS EC2 machines** created and destroyed by Terraform (`infra/`). See [Infrastructure](/en/infra/) and the [build & test cycle](/en/lifecycle/).

| Layer | Folder | Cadence | Blocks merge? |
|---|---|---|:---:|
| L0 Static | CI | Every PR | ✅ |
| L1 Unit + property | `crates/*/src` (`#[cfg(test)]`) | Every PR | ✅ |
| L2 loom/shuttle | `crates/*` (`cfg(loom)`) | Every PR (short) | ✅ |
| L3 SQL logic | `tests/logic` | Every PR | ✅ |
| L4 Integration | `tests/integration` | Every PR | ✅ |
| L5 Isolation | `tests/isolation` | Every PR | ✅ |
| L6 Simulation | `tests/simulation` | 100 seeds per PR, millions nightly | ✅ (PR seeds) |
| L7 Fuzz / SQLancer | `tests/fuzz` | Nightly | Opens an issue |
| L8 Crash | `stress/crash` | Nightly | Opens an issue |
| L9 Jepsen | `stress/jepsen` | Weekly + before releases | Release gate |
| L10 Conformance | `tests/conformance`, `drivers/*/conformance` | Every PR touching protocol or drivers | ✅ |
| L11 Benchmarks | `benchmarks/`, `stress/soak` | PR (micro diff), nightly (macro) | Regression > 10% → review |

## Deterministic simulation (designed in from v0.1)

```mermaid
flowchart LR
    SEED[seed] --> ENV[Env: SimClock · SimDisk · SimNet · SeededRng]
    ENV --> SRV[catasqld in-process]
    WL[workload generator<br/>SQL · publish · consume · ack · signals] --> SRV
    FAULT[fault schedule<br/>crash · torn write · fsync error · partition] --> ENV
    SRV --> HIST[history log]
    HIST --> CHK[checkers<br/>model diff · Elle-style cycles · ACK invariants · workflow single-transition]
    CHK -->|fail| REPRO[print seed + minimized history]
```

Invariants checked in every simulation run:

1. Every acknowledged commit survives any crash.
2. No event becomes visible from an aborted transaction.
3. Offsets are dense and ordered per partition.
4. A consumer's internal effects happen exactly once per (event, group).
5. Out of concurrent transitions for the same workflow state, only one commits.
6. No isolation anomaly beyond what the configured level allows.

## Acceptance criteria mapping (RFC 0001 §8)

| RFC criterion | Test layer |
|---|---|
| Rollback leaves no data or events | L4, L6 |
| Reader sees only its snapshot | L5, L6 |
| Incompatible concurrent update → conflict | L5 |
| Durability after abrupt termination | L8, L6 |
| Committed event consumable after restart | L4, L8 |
| Crash before consumer commit → reprocess; after → no duplicate effects | L6, L9 |
| Stale ACK rejected | L4, L10 |
| Rule determinism, version pinning, cycle limits | L1, L4 |
| Simulation leaves no effects | L4 |
| Workflow restart, duplicate signal, timeout vs signal race | L6 |
| Failover, fencing, stale leader | L9 |
| Backup/restore consistency | L8 |
| Latency, memory and backpressure under load | L11 |
