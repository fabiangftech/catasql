# Repository — Layout and paths

## The one-word folder rule

> **Every folder is named with a single lowercase English word.** No hyphens, no underscores, no camelCase: `core`, `storage`, `events`, `java`, `typescript`, `integration`, `stress`.

Why: a folder name says *what it is* at a glance, paths stay short and greppable, and the same names repeat across the Rust crates, the drivers, the tests and the docs.

| Allowed | Not allowed |
|---|---|
| `crates/storage` | `crates/cata-storage`, `crates/storage_engine` |
| `drivers/typescript` | `drivers/node-client`, `drivers/ts` |
| `tests/integration` | `tests/integration-tests`, `tests/it` |
| `stress/crash` | `stress/kill9` |

*Files* are not restricted (`0001-rust.md`, `Cargo.toml`, `key_codec.rs` are fine). *Package names* in registries keep their usual conventions (`catasql-storage`, `@catasql/client`, `io.catasql:catasql-jdbc`).

## Monorepo tree

```text
catasql/
├── Cargo.toml                  # Rust workspace
├── rust-toolchain.toml
├── deny.toml                   # cargo-deny: licenses, advisories
├── crates/                     # Rust engine (one crate per folder)
│   ├── core/                   # catasql-core: values, types, errors, ids, Env (clock/disk/net/rng)
│   ├── parser/                 # catasql-parser: sqlparser-rs + CataSQL dialect → AST
│   ├── catalog/                # catasql-catalog: transactional metadata
│   ├── planner/                # catasql-planner: binder, logical & physical plans
│   ├── executor/               # catasql-executor: row executor, operators
│   ├── storage/                # catasql-storage: KvEngine trait, fjall backend, key codec
│   ├── transaction/            # catasql-transaction: MVCC, commit sequencer, OCC, GC
│   ├── events/                 # catasql-events: topics, partitions, groups, ACK, DLQ, CDC
│   ├── rules/                  # catasql-rules
│   │   └── src/{compiler,matcher,evaluator,registry,simulator}/
│   ├── temporal/               # catasql-temporal: history, AS OF, causality
│   ├── workflows/              # catasql-workflows: state machines, timers, sagas
│   ├── scheduler/              # catasql-scheduler: jobs, delayed delivery
│   ├── connectors/             # catasql-connectors: webhooks, Kafka sink, PG CDC
│   ├── security/               # catasql-security: authn, authz, RLS, masking, audit
│   ├── cluster/                # catasql-cluster: router, Raft, placement (v0.5)
│   ├── telemetry/              # catasql-telemetry: OpenTelemetry, system.* tables
│   ├── protocol/               # catasql-protocol: pgwire handlers + streaming extension
│   ├── server/                 # catasql-server: binary `catasqld`
│   ├── client/                 # catasql-client: Rust driver
│   └── cli/                    # catasql-cli: binary `catasql`
├── drivers/                    # Client modules for other languages
│   ├── java/                   # Maven: io.catasql:catasql-jdbc
│   ├── typescript/             # npm: @catasql/client
│   ├── python/                 # PyPI: catasql
│   ├── go/                     # module github.com/<org>/catasql/drivers/go
│   └── dotnet/                 # NuGet: CataSQL.Client (after v1.0)
├── tests/
│   ├── integration/            # Rust end-to-end tests (embedded + wire)
│   ├── logic/                  # sqllogictest .slt corpus
│   ├── isolation/              # Hermitage-style anomaly scripts
│   ├── conformance/            # language-neutral driver corpus (YAML)
│   ├── simulation/             # deterministic simulation (madsim/turmoil)
│   └── fuzz/                   # cargo-fuzz targets and corpora
├── stress/
│   ├── crash/                  # kill -9 loops, LazyFS, dm-flakey
│   ├── jepsen/                 # Jepsen + Elle (Clojure)
│   └── soak/                   # long-running mixed workloads
├── benchmarks/
│   ├── tpcc/                   # go-tpc / BenchBase configs
│   ├── ycsb/                   # go-ycsb workloads
│   ├── streaming/              # OpenMessaging Benchmark driver
│   └── reports/                # JSON results + HDR histograms per commit
├── examples/                   # runnable samples (sql, java, typescript…)
├── deploy/
│   ├── docker/                 # Dockerfile, entrypoint docs (ADR 0012)
│   └── helm/
├── infra/                      # Terraform: ephemeral AWS EC2 test machines (modules/, stacks/, scripts/, images/)
├── tools/                      # xtask-style dev automation
└── docs/                       # this documentation (docsify, en/es)
```

## Paths quick reference

| You want to… | Path |
|---|---|
| Change how keys are encoded | `crates/storage/src/codec/` |
| Change commit or conflict logic | `crates/transaction/src/sequencer/` |
| Add a CataSQL statement | `crates/parser/src/dialect/` → `crates/planner/` → `crates/executor/` |
| Add a rule strategy | `crates/rules/src/evaluator/` |
| Change the wire streaming extension | `crates/protocol/src/streaming/` + [protocol/streaming](/en/protocol/streaming.md) |
| Add a JDBC feature | `drivers/java/jdbc/src/main/java/io/catasql/jdbc/` |
| Add an SQL regression test | `tests/logic/<area>/*.slt` |
| Add a driver conformance case | `tests/conformance/cases/*.yaml` |
| Add a stress scenario | `stress/soak/` or `stress/crash/` |
| Change the AWS test machines | `infra/modules/` or `infra/stacks/<stack>/` + [Infrastructure](/en/infra/) |

## Crate dependency graph

```mermaid
flowchart BT
    core
    storage --> core
    transaction --> storage
    catalog --> transaction
    parser --> core
    planner --> parser & catalog
    events --> transaction & catalog
    rules --> catalog & core
    temporal --> transaction
    workflows --> events & rules & transaction
    scheduler --> transaction
    executor --> planner & events & rules & temporal & workflows
    security --> catalog
    connectors --> events
    telemetry --> core
    protocol --> executor & security
    cluster --> transaction
    server --> protocol & scheduler & connectors & telemetry & cluster
    cli --> client
    client --> core
```

**Rule:** dependencies point *down* only. `core` depends on nothing internal. `storage` never knows about SQL. `server` is the only crate that wires everything together.

## Crate naming note

Folder `crates/core` is published as package **`catasql-core`** (lib name `catasql_core`). The prefix avoids colliding with Rust's built-in `core` crate.
