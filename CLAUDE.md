# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Language

- **Talk to the user in Spanish.** This covers chat replies, questions, summaries and status updates.
- **Write in English:** code, identifiers, comments, rustdoc, commit messages, PR descriptions, and your internal reasoning.
- **Docs are the exception.** They are bilingual: every change goes to both `docs/en` (English) and `docs/es` (Spanish).

## Current state

v0.1 is in progress. Steps 1–3 of the build order (`docs/en/lifecycle/README.md`) are done:

- `crates/core`: `Env` (clock + seeded RNG), HLC-shaped `Timestamp`/`HlcClock`, SQLSTATE `Error`.
- `crates/storage`:
  - the `KvEngine`/`KvSnapshot` traits;
  - `MemoryEngine` (tests) and `FjallEngine` (fjall 3, persistent);
  - the memcomparable key codec in `codec.rs`.
- `crates/transaction`:
  - `TxnManager` + `Transaction`: MVCC with keys stored as `key ‖ ~commit_ts`;
  - snapshot reads with read-your-own-writes, and `scan_prefix`;
  - a single sequencer thread that does group commit (one fsynced batch per group) and first-committer-wins conflicts (`40001`);
  - `last_commit_ts` recovery.
- `crates/catalog`: `TableDef`/`Column`/`DataType`/`Value`; tables are MVCC rows in the `meta` keyspace (transactional DDL), rows are postcard-encoded at `t ‖ table_id ‖ pk`.
- `crates/parser` (sqlparser 0.64, PostgreSQL dialect) → `crates/planner` (binder, PG-style literal coercion) → `crates/executor` (`Database` + `Session`: autocommit, `BEGIN`/`COMMIT`/`ROLLBACK`, failed state `25P02`).
  - SQL at step 3: `CREATE TABLE` (PK required), `INSERT … VALUES`, `SELECT` by PK (extended in step 5, below).
- `tests/integration`: MVCC storage test, kill -9 durability test (`tests/crash.rs` drives the `crashwriter` binary), SQL persistence test, and the slt runner (`tests/logic.rs`).
- `tests/logic/*.slt`: sqllogictest files, run on both `MemoryEngine` and fjall. Match errors by SQLSTATE: `statement error (23505)`. Use `connection <name>` for multi-session tests.

- Step 4a (wire, simple query) is done:
  - `crates/security`: roles stored as MVCC rows (`m ‖ "role" ‖ name`) with SCRAM-SHA-256 verifiers (salt, iterations, StoredKey, ServerKey); salts from the OS CSPRNG (`ring`).
  - `crates/protocol`: pgwire 0.42 (`server-api-ring`) handlers; one executor `Session` per connection in pgwire's session extensions; SQL runs on the connection task, and commits are awaited through `CommitTicket` (no thread waits for fsync); `socket.rs` is pgwire's connection loop with output corked until the client has no pipelined input (one `send()` per round trip); errors keep SQLSTATE; `ReadyForQuery` uses the session's real transaction state.
  - `crates/server` (`catasqld`): flags and env vars matching the Docker contract, bootstrap superuser on first start, graceful SIGTERM. `crates/cli`: `catasql ping`.
  - `tests/integration/tests/wire.rs`: tokio-postgres (stock driver) over SCRAM.

- Step 4b (extended query) is done:
  - `planner/src/params.rs`: `$n` types are inferred from context (INSERT target column, `WHERE col = $n`, casts) unless the client declares them; an untyped parameter gives `42P18`. `planner::describe` reports parameter types and result columns; `plan_with_params` binds values.
  - `executor`: `Session::prepare`/`execute_prepared`; `settings.rs` handles `SET`/`SHOW`/`RESET`/`DISCARD ALL`; `SELECT` without `FROM` (constants, casts, `version()`, `current_user`, …) becomes `Plan::Values`.
  - `protocol/src/handler.rs`: `ExtendedQueryHandler` with a `QueryParser`; parameters decoded in text or binary, results in the format each column requests. Portal `max_rows` is ignored (all rows are sent).
  - `tests/conformance/stock/`: smoke programs for stock pgjdbc, pgx, psycopg 3 and node-postgres; `run.sh` starts a throwaway catasqld; CI job `drivers` runs all four.

- Step 4c (Docker) is done:
  - `deploy/docker/Dockerfile`: `rust:1-bookworm` builder → `distroless/cc-debian12:nonroot`; the build context is the repo root (`.dockerignore` keeps out `target/`, `.env` and `.git/`).
  - `deploy/docker/smoke.sh <image>` checks the health check, psql, a wrong password, SIGTERM and a restart on the same volume. The `docker.yml` workflow runs it when `crates/` or `deploy/docker/` change.
  - Nothing is published yet: multi-arch publishing with signing comes with `v0.1.0`. Metrics, `CATASQL_LOG` and TLS are still missing.

- `crates/client` (first slice): `Client::connect("catasql://…")`; `postgresql://` and libpq strings are accepted for compatibility. Typed `Error::sqlstate()`/`is_retryable()`, `transaction_with_retry` (retries on `40001`), and `Deref` to `tokio_postgres::Client`. Docs and examples lead with `catasql://`.

- Step 5 (indexes, `UPDATE`/`DELETE`, constraints) is done:
  - `transaction`: read checks. `Transaction::validate_key` and `validate_prefix` make the commit fail with `40001` if someone committed there after `read_ts`. DML validates its table's catalog key (`catalog::depend_on_table`), and `CREATE INDEX`/`DROP` validate the ranges they copy or delete. Step 6 (SERIALIZABLE) builds on this.
  - `catalog`:
    - `TableDef` has `checks` (SQL text) and `indexes` (`IndexDef`), and `Column` has `default` (SQL text).
    - Index entries live in the `index` keyspace: `u ‖ id ‖ values` for unique indexes, `i ‖ id ‖ values ‖ row key` for non-unique ones, and an entry with a NULL takes the non-unique layout. The value is the row key.
    - Tables and indexes share one name space; ids come from `next_table_id`.
  - `planner/src/expr.rs`: typed `Expr` (binding + evaluation). Untyped literals and `$n` take their type from context; integer overflow gives `22003` and division by zero `22012`; logic is three-valued. `bind.rs` picks the access path: PK get, then the index with the most leading columns fixed by `col = const` (a fully fixed unique index wins), then a scan. The filter is always re-applied.
  - `executor/src/exec.rs`: row and index writes go in the same write set. Constraints are checked per row (NOT NULL → CHECK → PK/UNIQUE). `UPDATE`/`DELETE` collect the matching rows first, and an UPDATE always writes a new version so concurrent updates conflict.
  - Tests:
    - `tests/logic/{dml,constraints,indexes}.slt`;
    - `tests/isolation/hermitage.slt`, the Hermitage matrix, which matches PostgreSQL REPEATABLE READ (the slt runner reads both folders);
    - planner access-path unit tests.

- Step 6 (SERIALIZABLE) is done:
  - `transaction`: `Isolation::{Snapshot, Serializable}` via `Transaction::set_isolation`. Serializable transactions record every `get` key and `scan_prefix` prefix as read checks. Read-only transactions skip validation, so they never fail.
  - `transaction/src/recent.rs`: the sequencer's recent-writes index (newest `commit_ts` per key after a horizon, bounded by `TxnOptions::recent_writes`). Older snapshots fall back to storage checks.
  - `executor/src/settings.rs`: `Level`/`TxnModes`. `BEGIN`/`SET TRANSACTION`/`SET SESSION CHARACTERISTICS`/`default_transaction_isolation`/`default_transaction_read_only`; `25001` if the level changes after the first query; `READ ONLY` → `25006`.
  - Tests: `tests/isolation/serializable.slt` (Hermitage at SERIALIZABLE: everything prevented); `tests/integration/tests/serializable.rs` (8-thread write skew; the REPEATABLE READ variant is `#[ignore]`d and shows the anomaly).

- Step 7 (joins, aggregates, `EXPLAIN`) is done (design: `docs/en/architecture/query.md`):
  - `planner/src/node.rs`: the `SELECT` operator tree (`Node`: Scan, HashJoin, NestedLoop, Aggregate, Filter, Project, Distinct, Sort, Limit). A join's row is left ++ right; column positions are global across the `FROM` clause.
  - `planner/src/query.rs`: `SELECT` binding. Left-deep joins in `FROM` order, `WHERE` pushdown that respects outer joins, equalities become hash keys. Aggregates and `GROUP BY` expressions are rewritten to marker identifiers in the AST before binding, so other column references give `42803`.
  - `planner/src/explain.rs`: PostgreSQL text layout without costs; filters folded into the node below; `ANALYZE` counts rows per node in preorder.
  - `executor/src/query.rs`: materializing executor (`Runner`).
  - Tests: `tests/logic/{joins,aggregates,order,explain,joinmethods}.slt`; a wire test for typed aggregates, parameters in joins/`LIMIT` and `EXPLAIN`.

- Step 8 (roles + `GRANT`) is done (design: "Today (v0.1 step 8)" in `docs/en/architecture/security.md`):
  - `security`: `Role` has `create_role`, `inherit` and `member_of` (membership lives in the member's row). `Principal::load` computes the INHERIT closure per statement; `Principal::internal` is the embedded superuser. `ScramVerifier::parse`/`to_text` handle PostgreSQL's `SCRAM-SHA-256$…` form.
  - `catalog`: `TableDef` has `owner` and `acl` (`catalog::acl`: privilege bit flags, `PUBLIC` = grantee `"public"`). Schema `public` is a `SchemaDef` row, absent until its privileges change (default: `USAGE` for PUBLIC, `CREATE` for superusers only).
  - `executor/src/auth.rs`: `Identity` (authenticated / session / current user, `trusted` for embedded sessions), role DDL, `GRANT`/`REVOKE`, `ALTER TABLE … OWNER TO`, `SET ROLE`/`SET SESSION AUTHORIZATION`, and `check_plan` (runs after planning, before execution).
  - `Database::session()` is the embedded superuser `catasql` (no role row); the wire uses `Database::session_as(user, db)`. Trust mode checks the role exists and has `LOGIN`; `catasqld` bootstraps the superuser in trust mode too (no password).
  - `parser`: `CREATE USER` is pre-dispatched to `CREATE ROLE … LOGIN` (sqlparser parses it with Snowflake's grammar).
  - Tests: `tests/logic/{roles,privileges}.slt` (sessions switch with `SET SESSION AUTHORIZATION`; in slt a `connection` line applies to the next record only), `tests/integration/tests/roles.rs` (logins, grants and revokes over the wire, trust mode).

- Step 9 (benchmark baseline) is done: `docs/en/testing/baseline.md`, raw data in `benchmarks/reports/`.
  - `infra/stacks/bench` (server `i4i.2xlarge` with local NVMe + loadgen `c7i.2xlarge`); the Makefile runs `infra/scripts/<stack>-server.sh` on the server first when a stack outputs `server_ip`. `infra/scripts/bench.sh` compares catasqld with a stock PostgreSQL 16 on the same disk using pgbench (`benchmarks/pgbench/`), then checks the balance invariant.
  - go-tpc does not run yet (needs numeric, timestamp, char, `FOR UPDATE`, row-value `IN`, tables without a PK).
  - Findings to work on, in order: write stalls of 300–600 ms (p99.9), throughput scaling with clients (39–44% of PostgreSQL at 64 clients), per-statement overhead, late (commit-time) write-write conflicts.

- Performance work after step 9 (A/B runs with `make -C infra all STACK=bench SCENARIO=tune BASE_REF=<ref>`):
  - `transaction`: `Transaction::catalog_version()`, the commit timestamp of the last `Meta` write (`None` if this transaction wrote `Meta` or the catalog changed after its snapshot). Everything cached from the catalog is keyed by it.
  - `planner::plan_generic`: `$n` stays `Expr::Param`; `Access::Get`/`Index` hold key expressions, resolved per execution by `planner::key_values`. `executor`: `Prepared` caches its generic plan and the session caches its `Principal`, both per catalog version (`exec::plan_for`, `principal_for`); `EXPLAIN` and `LIMIT $n` are planned every time.
  - `storage`: `FjallOptions` (block cache `CATASQL_CACHE_MB`, hidden `CATASQL_STORAGE_THREADS`/`CATASQL_JOURNAL_MB`); snapshot reads go to the trees at the snapshot's seqno (no per-iterator registration); commits use `fdatasync`. `catasqld` uses mimalloc.
  - Write stalls: `vendor/lsmtree` is `lsm-tree` 3.1.10 patched (`[patch.crates-io]`) to free memtables released by version maintenance off the version lock; it took p99.9 at 9,000 updates/s from 332 ms to 5.2 ms (PostgreSQL: 4.3 ms). The sequencer logs groups slower than 50 ms (`slow commit`). `tune.sh` takes fixed-rate cases (`update:16@9000`) and `TRACE=1`.

The other crates are documented stubs. v0.1 steps 1–9 are done; next comes the work on the baseline findings and the v0.1 exit criteria.

**Known limitations, intentional for now:**

- A writer that PostgreSQL would block instead continues and fails with `40001` at COMMIT.
- SERIALIZABLE is backward validation, not SSI: a writer whose read was overwritten by an earlier commit always fails, even without a cycle, and full scans conflict per table. More retries than PostgreSQL, same guarantee. `DEFERRABLE` is not parsed by sqlparser.
- The catalog is postcard-encoded with no format version: data directories from before step 5 cannot be read (pre-release, no migration).
- No foreign keys, `RETURNING`, `ON CONFLICT`, `ALTER TABLE`, subqueries, `WITH`, set operations or window functions yet. Float columns cannot be keys or indexed.
- No `numeric` type: `sum(bigint)` returns `bigint` and `avg(int)` returns `double precision`. Text sorts by bytes (C collation). No join reordering and no cost model; every operator materializes its rows.
- On fjall, `DeleteRange` is expanded into point deletes.
- After a failed fsync the manager refuses all further commits until the process restarts.
- pgwire reports the SCRAM failure as `user ""` (it takes the name from the SCRAM message, which libpq leaves empty).
- Extended query ignores `max_rows` (no `PortalSuspended`); no `CancelRequest` or TLS yet.
- Statements run on Tokio worker threads: a long scan, join or `CREATE INDEX` keeps one worker busy until it ends (fine while data fits in memory; heavy queries will need their own pool).
- A concurrent duplicate-PK insert fails at commit with `40001` (optimistic), where PostgreSQL would block and report `23505`.
- Authorization: `CREATEROLE` manages every non-superuser role (PostgreSQL ≤ 15 rules); no grant options, `ADMIN OPTION` or column privileges; `SET ROLE` is not undone by `ROLLBACK`; no `pg_roles`/`pg_class`, so psql's `\du`/`\dp` fail. Data directories from before step 8 cannot be read (`Role` and `TableDef` changed).

**Sources of truth:**

- Functional: `docs/rfcs/0001-feature-specification.md`. It is in Spanish and uses the older name "CataDB" (a synonym of CataSQL).
- Technical design: `docs/en/` and `docs/es/`, plus the ADRs in `docs/en/decisions/`.

## Commands

The toolchain is pinned in `rust-toolchain.toml` (1.100.1, edition 2024), and rustup installs it automatically.

```bash
cargo build --workspace
cargo test --workspace                              # CI uses: cargo nextest run --workspace
cargo test -p catasql-storage                       # one crate
cargo test -p catasql-storage codec::tests::roundtrip   # one test
cargo test -p catasql-tests --test mvcc_storage     # one integration test file
cargo test -p catasql-tests --test logic             # SQL logic tests (tests/logic/*.slt, tests/isolation/*.slt)
CARGO_INCREMENTAL=0 cargo test --workspace            # when disk is short: target/ stays under 1 GB
cargo test -p catasql-tests --test serializable -- --nocapture --include-ignored   # write skew: SERIALIZABLE vs REPEATABLE READ
CATASQL_CRASH_CYCLES=30 CATASQL_SEED=7 cargo test -p catasql-tests --test crash -- --nocapture   # kill -9 durability
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
CATASQL_PASSWORD=pencil cargo run -p catasql-server -- --data-dir /tmp/catasql   # catasqld on 127.0.0.1:5432
psql "postgresql://catasql:pencil@127.0.0.1:5432/catasql"                          # connect with stock psql
cargo test -p catasql-tests --test wire               # tokio-postgres end-to-end (SCRAM, simple + extended query)
tests/conformance/stock/run.sh                        # stock pgjdbc/pgx/psycopg/node-postgres smoke (skips missing toolchains)
docker build -f deploy/docker/Dockerfile -t catasql . && deploy/docker/smoke.sh catasql   # image smoke (needs docker + psql)
```

CI (`.github/workflows/ci.yml`) runs fmt, clippy, cargo-deny and nextest on Linux and macOS.

## Rust workspace rules

- **Workspace-wide lints** (`[workspace.lints]`): `unsafe_code = "forbid"` and `clippy::disallowed_methods = "deny"`. Every crate opts in with `[lints] workspace = true`.
- **`clippy.toml` denies** `Instant::now`, `SystemTime::now` and `thread::sleep`. Time goes through `Env::clock`. The only sanctioned call site is `crates/core/src/env/real.rs`. This keeps deterministic simulation possible (ADR 0008).
- `SeededRng` is **not** cryptographically secure. Secrets must come from a CSPRNG in `security`.
- **New crates:** each one is a folder `crates/<word>` with the package name `catasql-<word>`. Add it to `[workspace] members`. Add it to `[workspace.dependencies]`, with both `path` and `version` (cargo-deny rejects wildcard path deps), only once another crate depends on it (cargo warns about unused entries).
- **Dependency direction:** dependencies point down, and `core` depends on nothing internal (graph in `docs/en/repository/README.md`). `storage` never knows about SQL.
- **Key encodings must stay memcomparable.** Any change to `codec.rs` needs its property tests (order preservation and round-trip) to keep passing.

## Docs site

The site is built with docsify, and nothing gets compiled. `docs/index.html` loads:

- the search plugin;
- Prism highlighting for SQL, Rust, Java, TypeScript, Python, Go, TOML, Bash and YAML;
- Mermaid 11 via `docsify-mermaid`.

Each language has its own sidebar (`docs/en/_sidebar.md`, `docs/es/_sidebar.md`), mapped through `alias` in `index.html`. The language switch is `docs/_navbar.md`.

```bash
npx docsify-cli serve docs --port 3000   # http://localhost:3000/#/en/ or /#/es/
```

Validate Mermaid diagrams with `@mermaid-js/mermaid-cli`: extract each ```mermaid block to a `.mmd` file and run `mmdc -i file.mmd -o file.svg`. Two pitfalls break rendering: a `;` inside `sequenceDiagram` messages, and `&` / `#` in unquoted node labels.

## Documentation rules

- **Bilingual mirror.** Every page exists in both `docs/en/<area>/<page>.md` and `docs/es/<area>/<page>.md`, with identical file names and heading structure. A change to one language must be applied to the other.
- **Links** are root-absolute docsify paths: `/en/architecture/storage.md` in English pages, `/es/...` in Spanish pages, and `/rfcs/...` shared. Relative links break with the shared sidebars.
- **Diagrams are Mermaid only**, with no binary images.
- **Spanish terminology:** keep the usual English terms (commit, offset, snapshot, topic, driver, wrapper, ruleset). Use "secuenciador de commits" and "grupo de consumidores".
- A new architecture decision gets a new ADR in both `decisions/` folders, and must be added to both `README.md` indexes and both sidebars.

## One-word folder rule

**Every folder in the repo is named with a single lowercase English word**: `core`, `storage`, `java`, `typescript`, `integration`, `stress`. No hyphens, underscores or abbreviations.

- File names and registry package names are exempt (`catasql-core`, `@catasql/client`, `io.catasql:catasql-jdbc`).
- Rust crates live in `crates/<word>` and are published as `catasql-<word>`. The prefix avoids clashing with Rust's built-in `core`.

## Planned architecture (big picture)

These ideas span many docs pages:

- **One commit = one atomic write batch.** Rows, index entries, events, `next_offset` counters, consumer offsets (ACKs), workflow state, timers, idempotency keys and audit records are all keys in a single tag-prefixed, memcomparable keyspace. It sits on fjall, behind a `KvEngine` trait.
  - Key layout: `docs/en/architecture/storage.md`.
- **Own MVCC.** Keys are `user_key ‖ ~commit_ts`. A single commit-sequencer thread does OCC validation, group commit and fsync, and **assigns topic offsets at commit time**, so offsets are dense and in commit order. `commit_ts` is HLC-shaped, so Raft can be added later (v0.5).
- **Deterministic core.** All clock, disk, network and RNG access goes through an `Env` abstraction in `crates/core`. Direct `Instant::now`, `thread_rng` and `tokio::fs` are banned (clippy `disallowed-methods`), so that deterministic simulation testing works from v0.1.
- **No external I/O inside transactions.** Webhooks, connectors and external workflow effects run after commit: at-least-once, with idempotency keys.
- **Protocol.** PostgreSQL wire v3 via `pgwire`, reporting `server_version = 16.0 (CataSQL x.y)` with real PostgreSQL OIDs. CataSQL features are SQL statements first (works with any stock driver). A copy-both streaming extension, with credit flow control and ACK frames, is negotiated through `catasql.protocol_version`.
- **Drivers are thin wrappers over stock PostgreSQL drivers, with no FFI core:**

  | Language | Folder | Wraps |
  |---|---|---|
  | Java | `drivers/java` | pgjdbc |
  | TypeScript | `drivers/typescript` | node-postgres |
  | Python | `drivers/python` | psycopg 3 |
  | Go | `drivers/go` | pgx v5 (tags must be `drivers/go/vX.Y.Z`) |
  | Rust | `crates/client` | tokio-postgres (reference implementation) |

  Cross-language behaviour is kept identical by the shared YAML corpus in `tests/conformance`.
- **Docker images (ADR 0012).** Multi-arch (amd64/arm64) distroless, non-root image on GHCR (`ghcr.io/fabiangftech/catasql`), built from `deploy/docker/`. It mirrors the `postgres` image contract: port 5432, volume `/var/lib/catasql`, `CATASQL_PASSWORD[_FILE]`; health check `catasql ping`. Lands with step 4, published from `v0.1.0` (`docs/en/deploy/README.md`).
- **Errors.** Reuse PostgreSQL SQLSTATEs (e.g. `40001` means the client may retry). CataSQL-specific errors use class `CQ` (`docs/en/specification/errors.md`).
- **Rules.** Compiled to an immutable, content-hashed IR. An alpha-style candidate index selects which rules to evaluate. Rules are deterministic: no wall-clock time, randomness or I/O.
- **Workflows.** Declarative state machines stored as MVCC rows. One step is one transaction.

## Test infrastructure (AWS) and build cycle

- Heavy tests run on **ephemeral AWS EC2 machines** that Terraform creates and destroys per run. Heavy tests are crash/LazyFS, Jepsen, soak, fuzz/SQLancer and macro benchmarks.
- The infrastructure lives in `infra/`:
  - `modules/`: `network`, `node`, `loadgen`, `control`, `artifacts`;
  - `stacks/`: `bench`, `stress`, `soak`, `jepsen`, `fuzz`;
  - `scripts/` and `images/`.
- Planned entry point: `make -C infra all STACK=<stack> SCENARIO=<name>` (up → run → collect → down). Every resource is tagged with `expires_at`, and destroy must run even when the run fails.
- **Implemented today:** `make -C infra all STACK=check` uploads the working tree (uncommitted files included, `.env` excluded) to one ephemeral `c7i.2xlarge` and runs fmt, clippy, all tests and 30 kill -9 cycles, then destroys it. Use it when the local machine is short on disk or CPU. Logs and per-run local state go to `infra/runs/<run_id>/`; `make -C infra down RUN_ID=<id>` cleans up a leftover run.
- **AWS credentials** are in the root `.env`, which is git-ignored and loaded by `infra/Makefile`. Never read, print or commit it. CI uses GitHub OIDC → IAM role, never static keys.
- The build/test cycle has four loops: inner (local) → PR (GitHub Actions) → nightly (AWS) → release (Jepsen + 24 h soak + exit criteria). See `docs/en/lifecycle/README.md`, `docs/en/infra/README.md` and ADR 0011.

## Commit conventions

Conventional commits, with the folder name as scope: `feat(events): …`, `fix(storage): …`, `docs: …`.
