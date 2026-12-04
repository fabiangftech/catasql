# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Current state

The repository is in the **design phase**. There is no Rust code, no drivers and no tests yet: only the documentation site in `docs/`.

- **Functional source of truth:** `docs/rfcs/0001-feature-specification.md`. It is in Spanish, has 94 feature groups, and uses the older name "CataDB" (treat it as a synonym of CataSQL).
- **Technical design:** `docs/en/` and `docs/es/`.

When code is added, it must follow the planned layout in `docs/en/repository/README.md`, and the decisions in `docs/en/decisions/` (ADRs 0001–0010).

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
- **AWS credentials** are in the root `.env`, which is git-ignored and loaded by `infra/Makefile`. Never read, print or commit it. CI uses GitHub OIDC → IAM role, never static keys.
- The build/test cycle has four loops: inner (local) → PR (GitHub Actions) → nightly (AWS) → release (Jepsen + 24 h soak + exit criteria). See `docs/en/lifecycle/README.md`, `docs/en/infra/README.md` and ADR 0011.

## Commit conventions

Conventional commits, with the folder name as scope: `feat(events): …`, `fix(storage): …`, `docs: …`.
