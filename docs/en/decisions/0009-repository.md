# ADR 0009 — Monorepo with one-word folders

- Status: Accepted
- Date: 2026-12-04

## Context
The project has a Rust engine, five or more language drivers, several test families, stress tooling and bilingual docs. Contributors need to find things fast.

## Decision
- A single monorepo: `crates/`, `drivers/`, `tests/`, `stress/`, `benchmarks/`, `examples/`, `deploy/`, `tools/`, `docs/`.
- **Every folder name is a single lowercase English word** (`core`, `storage`, `java`, `typescript`, `integration`, `stress`…).
- Registry package names keep their own conventions (`catasql-core`, `@catasql/client`).
- Drivers are versioned independently, with path-prefixed tags (`drivers/go/vX.Y.Z` is mandatory for Go).

## Consequences
- Some names are less specific (`crates/client` rather than `rust-client`). Context comes from the parent folder.
- The CI path filters map one-to-one to folders (`drivers/python/**` → Python job).
