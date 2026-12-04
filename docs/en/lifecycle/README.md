# Lifecycle — Build and test cycle

CataSQL is built in **vertical slices**. Each feature goes all the way from spec to tests before the next one starts. Every change then passes through four nested loops, and each loop is slower, more expensive and more thorough than the one before.

```mermaid
flowchart LR
    subgraph L1[1 Inner loop: local, minutes]
      E[edit] --> C[cargo check + clippy] --> U[unit + property tests] --> S[slt for the touched area]
      S --> E
    end
    subgraph L2[2 PR loop: GitHub Actions, under 30 min]
      P1[L0 static] --> P2[L1-L5 unit, logic, integration, isolation] --> P3[DST 100 seeds] --> P4[driver conformance] --> P5[micro-bench diff]
    end
    subgraph L3[3 Nightly loop: ephemeral AWS EC2, hours]
      N1[terraform up] --> N2[crash, fuzz, SQLancer, long DST, macro bench] --> N3[results to S3] --> N4[terraform down]
    end
    subgraph L4[4 Release loop: weekly and pre-release, 1-2 days]
      R1[Jepsen cluster] --> R2[24 h soak] --> R3[full benchmark report] --> R4[exit criteria]
    end
    L1 -->|push| L2 -->|merge to main| L3 -->|green streak| L4 -->|tag| REL[(release vX.Y)]
```

## 1. Inner loop (local)

Goal: feedback in seconds to minutes.

```bash
cargo check -p catasql-<crate>
cargo clippy -p catasql-<crate> -- -D warnings
cargo nextest run -p catasql-<crate>                     # unit + property tests of one crate
cargo nextest run -p catasql-<crate> <test_name>          # a single test
cargo run -p catasql-tests --bin slt -- tests/logic/<area>/   # sqllogictest for one area
cargo run -p catasql-server -- --config dev.toml          # local catasqld on :5432
psql "postgresql://dev@localhost:5432/dev"                # try it with a stock client
```

- Write the `.slt` case **before** or together with the code. It is the executable spec.
- If the behaviour changes, update `docs/en` and `docs/es` in the same branch.

## 2. PR loop (CI)

Triggered by every push to a PR. It is a **merge gate**: everything must be green.

| Stage | Content | Path filter |
|---|---|---|
| Static | fmt, clippy, cargo-deny, cargo-audit, `terraform fmt/validate` | always / `infra/**` |
| Tests | nextest (Linux + macOS), doctests, slt, Hermitage, integration | `crates/**`, `tests/**` |
| Simulation | 100 DST seeds, loom/shuttle | `crates/**` |
| Drivers | Conformance corpus per changed driver against the PR's image | `drivers/<lang>/**`, `crates/protocol/**` |
| Performance | criterion/divan diff against `main` (>10% regression → review) | `crates/**` |
| Docs | Mermaid render check, link check, en/es mirror check | `docs/**` |

## 3. Nightly loop (AWS, ephemeral)

Triggered every night on `main` (and on demand for a branch with the `run-aws` label). It uses the stacks in [`infra/`](/en/infra/):

```mermaid
sequenceDiagram
    autonumber
    participant GH as GitHub Actions (cron)
    participant AWS as infra/ (Terraform)
    participant EC2 as Ephemeral EC2
    participant REP as Reports and issues
    GH->>GH: build release binaries for main HEAD
    GH->>AWS: make all STACK=stress, fuzz, bench (in parallel)
    AWS->>EC2: create machines (tagged, with expiry)
    EC2->>EC2: kill -9 loops, LazyFS, fsync errors, cargo-fuzz, SQLancer, DST sweeps, TPC-C, YCSB, OMB
    EC2-->>GH: results (S3)
    GH->>AWS: terraform destroy (always)
    GH->>REP: commit benchmarks/reports/SHA.json, open issues with seeds and reproducers
```

**Rules:**

- A nightly failure opens an issue with the **seed / reproducer**. Fixing it gets priority over new features.
- A benchmark regression above the agreed threshold blocks the next release until it is explained.

## 4. Release loop

Runs weekly and before every tag. It is the gate for each roadmap version.

1. **Jepsen + Elle** on the `jepsen` stack (5 nodes + control), with kills, pauses, clock skew and partitions (from v0.5).
2. **24 h soak** on the `soak` stack: mixed OLTP, publish/consume, rules and workflows, watching memory, lag and compaction.
3. **Full benchmark report** (TPC-C, YCSB, OMB, rule evaluation) with the hardware, the build and the percentiles.
4. Check the **exit criteria** of the target version in the [Roadmap](/en/roadmap/).
5. Tag `vX.Y.Z` (server); driver tags follow when their conformance is green.
6. Publish the release binaries and the signed multi-arch [Docker image](/en/deploy/) (`X.Y.Z`, `X.Y`, `latest`).

## Feature lifecycle (vertical slice)

```mermaid
stateDiagram-v2
    [*] --> Spec: RFC section exists
    Spec --> Design: ADR if architecture changes
    Design --> Tests: slt + integration cases written
    Tests --> Code: implement in crates
    Code --> PR: inner loop green
    PR --> Main: PR loop green + review
    Main --> Hardened: N consecutive green nightlies on AWS
    Hardened --> Released: release loop + exit criteria
    Released --> [*]
    PR --> Code: CI red
    Main --> Code: nightly regression / issue
```

## Order of construction for v0.1

Each step can be shown working on its own before the next one starts:

| Step | Slice | Proven by |
|---|---|---|
| 1 | `core::Env` + memory `KvEngine` + key codec | Property tests, DST skeleton |
| 2 | fjall backend + commit sequencer + MVCC reads | Crash tests (kill -9) on AWS `stress` |
| 3 | Catalog + `CREATE TABLE` + `INSERT`/`SELECT` by PK (embedded) | slt |
| 4 | pgwire server, SCRAM, simple + extended query | psql, pgjdbc/pgx/psycopg stock (conformance `stock/`) |
| 5 | Secondary indexes, `UPDATE`/`DELETE`, constraints | slt, Hermitage |
| 6 | Isolation levels + OCC validation | Hermitage matrix, DST |
| 7 | Joins, aggregates, `EXPLAIN` | slt corpus |
| 8 | Roles + `GRANT` | Integration |
| 9 | pgbench + go-tpc baseline on AWS `bench` | First benchmark report |

When the v0.1 exit criteria pass, v0.2 (event engine) starts with the same loop.
