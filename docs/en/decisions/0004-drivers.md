# ADR 0004 — Driver wrappers over stock PostgreSQL drivers (no FFI core)

- Status: Accepted
- Date: 2026-12-04

## Context
CataSQL needs "JDBC-like" modules for Java, TypeScript, Python, Go and Rust (.NET later). The options were: reuse plus wrap the stock drivers, write native drivers per language, or build one Rust core exposed through FFI.

## Decision
- Each language gets a **thin wrapper** that delegates to a proven driver:

  | Language | Folder | Delegates to |
  |---|---|---|
  | Java | `drivers/java` | pgjdbc |
  | TypeScript | `drivers/typescript` | node-postgres |
  | Python | `drivers/python` | psycopg 3 |
  | Go | `drivers/go` | pgx v5 |
  | Rust | `crates/client` | tokio-postgres |

- Each wrapper adds the CataSQL APIs (publish, subscribe, ack, evaluate, signal, typed errors) and the streaming extension.
- Behaviour is kept identical across languages by **one protocol spec plus a shared conformance corpus** (`tests/conformance`). The Rust client is the reference implementation.
- Whether pgjdbc is shaded into the Java JAR or declared as a dependency is decided before the first release, based on conflicts with applications that also use pgjdbc.

## Alternatives considered
| Option | Why not |
|---|---|
| Native driver per language (Type-4 JDBC from scratch, etc.) | ~15–30k lines each; no ecosystem gain |
| Rust core + FFI (JNI/FFM, napi-rs, PyO3, cgo) | Native binaries per OS/arch. Breaks `CGO_ENABLED=0` for Go. JDBC users expect pure Java (GraalVM, Java 17). Panics across FFI. |
| Forking drivers (YugabyteDB style) | High maintenance. Reserved for cases where wrapping is impossible. |

## Consequences
- The first usable clients exist from v0.1 (stock drivers), and the wrappers add value incrementally.
- Streaming code is ported 4 times. This is mitigated by the conformance corpus and the small frame set.
- Revisit an FFI core only if client-side logic grows significantly (e.g. client-side routing in the cluster phase).
