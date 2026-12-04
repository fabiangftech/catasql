# Decisions — Architecture Decision Records

ADRs record *why* CataSQL is built the way it is. Each one links to the research behind it. A status changes only through a new ADR (an ADR is superseded, never edited away).

| ADR | Title | Status | Research |
|---|---|---|---|
| [0001](/en/decisions/0001-rust.md) | Rust + Tokio as language and runtime | Accepted | [storage](/en/research/storage.md) |
| [0002](/en/decisions/0002-storage.md) | fjall behind `KvEngine`; own MVCC with timestamped keys | Accepted | [storage](/en/research/storage.md) |
| [0003](/en/decisions/0003-protocol.md) | PostgreSQL wire protocol via pgwire + streaming extension | Accepted | [protocol](/en/research/protocol.md) |
| [0004](/en/decisions/0004-drivers.md) | Driver wrappers over stock PG drivers (no FFI core) | Accepted | [protocol](/en/research/protocol.md) |
| [0005](/en/decisions/0005-events.md) | Native event log keyspace; offsets assigned at commit | Accepted | [engines](/en/research/engines.md) |
| [0006](/en/decisions/0006-rules.md) | Compiled rule IR, decision tables first, Rete only when justified | Accepted | [engines](/en/research/engines.md) |
| [0007](/en/decisions/0007-workflows.md) | Declarative workflows as MVCC rows | Accepted | [engines](/en/research/engines.md) |
| [0008](/en/decisions/0008-testing.md) | Deterministic simulation from v0.1 | Accepted | [testing](/en/research/testing.md) |
| [0009](/en/decisions/0009-repository.md) | Monorepo with one-word folders | Accepted | — |
| [0010](/en/decisions/0010-distribution.md) | Multi-Raft behind a `Replicator` trait; HLC timestamps from v0.1 | Proposed | [distribution](/en/research/distribution.md) |
| [0011](/en/decisions/0011-infra.md) | Heavy tests on ephemeral AWS EC2 managed by Terraform (`infra/`) | Accepted | [testing](/en/research/testing.md) |
| [0012](/en/decisions/0012-docker.md) | Docker images as a first-class distribution channel (GHCR, distroless, multi-arch) | Accepted | — |

## Template

```markdown
# ADR NNNN — Title

- Status: Proposed | Accepted | Superseded by NNNN
- Date: YYYY-MM-DD

## Context
## Decision
## Alternatives considered
## Consequences
```
