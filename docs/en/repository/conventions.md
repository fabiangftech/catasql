# Repository — Conventions

## Naming

| Element | Convention | Example |
|---|---|---|
| Folders | One lowercase word | `crates/transaction`, `drivers/python` |
| Rust crates | `catasql-<folder>` | `catasql-events` |
| Rust modules / files | `snake_case` | `key_codec.rs` |
| Binaries | `catasqld` (server), `catasql` (CLI) | |
| Java packages | `io.catasql.<area>` | `io.catasql.jdbc` |
| npm | `@catasql/<name>` | `@catasql/client` |
| Python | `catasql` | `import catasql` |
| Go | package `catasql` | `catasql.Connect(ctx, dsn)` |
| SQL system schema | `system.<snake_case>` | `system.consumer_lag` |
| Error codes | SQLSTATE 5 chars; CataSQL-specific class `CQ` | `CQ001` |

## Branching and commits

- Trunk-based on `main`, with short-lived branches `feature/<topic>`, `fix/<topic>` and `docs/<topic>`.
- Conventional commits: `feat(events): add NACK with retry_after`, `fix(storage): …`, `docs: …`. The scope is the **folder name** (`core`, `rules`, `java`, `typescript`…).
- Every PR that changes behaviour updates the relevant `docs/en` **and** `docs/es` page.

## Versioning

| Artifact | Scheme | Tag |
|---|---|---|
| Server + crates | SemVer, released together | `v0.1.0` |
| Java driver | SemVer, independent | `java/v0.1.0` |
| TypeScript driver | SemVer, independent | `typescript/v0.1.0` |
| Python driver | SemVer, independent | `python/v0.1.0` |
| Go driver | SemVer, **path-prefixed tag required by Go** | `drivers/go/v0.1.0` |
| Wire streaming extension | Integer protocol version negotiated at startup | `catasql.protocol_version=1` |

A **compatibility matrix** (server version × driver version) is published in [Drivers](/en/drivers/).

## Rust code rules

- `#![forbid(unsafe_code)]` by default. `unsafe` is allowed only in modules listed in `deny.toml` exceptions, and each block needs a `// SAFETY:` comment and Miri coverage.
- No direct `std::time::Instant::now()`, `rand::thread_rng()` or `tokio::fs`. Use `Env` (`crates/core/src/env/`). This is enforced with clippy `disallowed-methods`.
- No `HashMap` iteration where the order affects results. Use `BTreeMap` or `IndexMap`.
- Errors: `thiserror` in libraries, `anyhow` only in binaries and tests. Every user-facing error maps to a SQLSTATE.
- Formatting: `rustfmt` defaults. Lints: `clippy -D warnings`.
- Public items carry rustdoc; complex modules link to the relevant docs page.

## Documentation rules

- Bilingual: `docs/en/<area>/<page>.md` and `docs/es/<area>/<page>.md` keep **the same file names and headings structure**.
- Diagrams are written in **Mermaid** (no binary images, unless a screenshot is unavoidable).
- Architecture decisions get an ADR in `docs/<lang>/decisions/`.
- SQL examples that use CataSQL extensions are marked with `-- CataSQL extension`.
