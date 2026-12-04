# Research — Wire protocol and client drivers

> Research track 2 of 5. Question: *how do applications in Java, TypeScript, Python, Go, Rust (and later .NET) connect to CataSQL? How do we ship "JDBC-like" modules for each language without writing six wire-protocol implementations?*

## 1. Server side: `pgwire`

**pgwire** (MIT/Apache-2.0, 0.42.x, Nov 2026, ~3.4M downloads) bills itself as *"like hyper, but for the postgres wire protocol."*

- **Protocol:** versions 3.0 and 3.2 (PostgreSQL 18).
- **Connection security:** TLS, including PG17 direct SSL. **Auth:** cleartext, MD5, SCRAM-SHA-256(-PLUS) and SASL OAuth.
- **Queries:** simple and extended (Parse/Bind/Describe/Execute/Sync).
- **Other messages:** COPY in/out/both, notifications, cancellation and logical-replication messages.
- **Used by:** GreptimeDB, SpacetimeDB, PeerDB, risinglight, fly.io corrosion and others.
- **Main risk:** pre-1.0 API churn. **Pin the version.**
- The companion project `pg_catalog` (a catalog emulation layer) is worth evaluating.

## 2. Three driver strategies

```mermaid
flowchart TB
    subgraph A[Strategy A — reuse stock PostgreSQL drivers]
      A1[pgjdbc / pgx / psycopg / node-postgres / Npgsql / tokio-postgres] --> A2[Thin CataSQL wrapper per language]
    end
    subgraph B[Strategy B — native driver per language]
      B1[Re-implement protocol × 6 languages]
    end
    subgraph C[Strategy C — single Rust core + FFI]
      C1[catasql-client Rust] --> C2[JNI / napi-rs / PyO3 / cgo / P/Invoke]
    end
```

| Criterion | A: stock + wrapper | B: native ×N | C: Rust core + FFI |
|---|---|---|---|
| Time to the first working client | **Days** | Months per language | Weeks, plus packaging |
| Ecosystem (pools, ORMs, IDEs, BI) | **Inherited** | Must be rebuilt | Partially |
| Pure language, no native libraries | **Yes** | Yes | No (per-OS/arch binaries) |
| GraalVM native-image / `CGO_ENABLED=0` | **Yes** | Yes | Hard / **breaks Go** |
| Same streaming semantics everywhere | Via spec + conformance suite | Via spec + conformance suite | **By construction** |
| Maintenance cost | **Low** | Very high (~15–30k lines each) | Medium-high (build matrix, FFI panics) |

### What the market does

| Database | Approach |
|---|---|
| CockroachDB | Certifies stock drivers. `cockroachdb-jdbc` is a Type-4 **wrapper delegating to pgjdbc** that adds retries; `cockroach-go/crdb` adds a retry helper. |
| YugabyteDB | "Smart drivers" = **forks** of pgjdbc/pgx with topology-aware load balancing |
| CrateDB, QuestDB, RisingWave | Stock drivers, with documented gaps |
| Materialize | Stock drivers + `SUBSCRIBE` via `DECLARE CURSOR`/`FETCH` or `COPY … TO STDOUT`; its own DBeaver entry |

**Lesson:** nobody writes a new wire driver from scratch. They certify stock drivers, then wrap or fork them.

## 3. Compatibility pitfalls (to budget for)

1. **Startup `ParameterStatus` messages:** `server_version` (report e.g. `16.0 (CataSQL 0.1.0)`; drivers gate features on it), `client_encoding=UTF8`, `standard_conforming_strings=on`, `DateStyle`, `integer_datetimes`, `TimeZone`.
2. **`pg_catalog` type introspection:** asyncpg, Npgsql, postgres.js, pgjdbc and psycopg query `pg_type`, `pg_namespace`, `pg_range`… when they meet an unknown OID. Use **real PostgreSQL OIDs**. Map CataSQL-only types (`VECTOR`, events) to `text` / `jsonb` / `bytea` on the wire.
3. **Extended protocol:** named statements (pgjdbc after `prepareThreshold=5`; pgx and asyncpg always), correct `ParameterDescription`/`RowDescription`, and **portals with a row limit** (`PortalSuspended`) for `setFetchSize`.
4. **IDE tools** (DBeaver, DataGrip) run heavy `information_schema` and `pg_catalog` queries through `DatabaseMetaData`. Test this connection path early.
5. **SCRAM-SHA-256** by default. MD5 and cleartext only in development.
6. **COPY FROM STDIN** for bulk loads (pgjdbc `CopyManager`, psycopg `copy()`, pgx `CopyFrom`).
7. **LISTEN/NOTIFY is not a delivery channel:** no ACK, no redelivery, no backpressure, ~8 KB payloads, and every driver exposes it differently. At most a wake-up hint.

## 4. Streaming topics over the PostgreSQL protocol

| Model | How | Works with stock drivers? | ACK and flow control |
|---|---|---|---|
| **Cursor (Materialize-style)** | `DECLARE c CURSOR FOR SUBSCRIBE …; FETCH 100 FROM c WITH (timeout='1s'); ACK …;` | **Yes, all of them** | ACK is a SQL statement; pull-based |
| **Copy-both (logical-replication-style)** | `SUBSCRIBE TO …` → `CopyBothResponse`; the server sends `CopyData` events, the client sends `CopyData` ACK/credit frames | Needs wrapper code (pgjdbc already has `PGReplicationStream` as a model) | **Native**, credit-based |

## 5. Idiomatic APIs for non-SQL features

| Language | Subscribe/ACK API shape |
|---|---|
| Java (JDBC) | `conn.unwrap(CataConnection.class).subscribe(...)` → `CataSubscription` (`AutoCloseable`, `poll`, `ack`, `nack`, `seek`) and a `Flow.Publisher<CataEvent>` with `request(n)` backpressure. **Use a dedicated connection** (not the HikariCP transactional pool). |
| TypeScript | `for await (const ev of client.subscribe('orders', { maxInFlight: 100, signal })) { await ev.ack(); }` |
| Python | `async for ev in conn.subscribe("orders"): await ev.ack()`, plus a sync iterator |
| Go | `ev, err := sub.Next(ctx)` and Go 1.23 `for ev, err := range sub.Events(ctx)`; a channel adapter is optional |
| Rust | `Stream<Item = Result<Event>>` with `ev.ack().await` |

## 6. Packaging

| Language | Registry | Coordinates (proposed) | Note |
|---|---|---|---|
| Java | Maven Central | `io.catasql:catasql-jdbc` | The Central Portal requires a verified namespace (an owned domain) and GPG signing |
| TypeScript | npm | `@catasql/client` | |
| Python | PyPI | `catasql` | |
| Go | Go modules | `github.com/<org>/catasql/drivers/go` | Tags **must** be `drivers/go/vX.Y.Z`; v2+ needs a `/v2` path suffix |
| Rust | crates.io | `catasql-client` | |
| .NET (later) | NuGet | `CataSQL.Client` | Wrapper over Npgsql |

Not verified this pass: the Maven Central namespace steps and the NuGet/PyPI details come from general knowledge.

## Recommendation

- **v0.x:** pgwire on the server. Certify pgjdbc, node-postgres, psycopg3/asyncpg, pgx v5 and tokio-postgres through the conformance suite. Expose topics through **SQL cursors** (`SUBSCRIBE`/`FETCH`/`ACK`), so every stock driver works on day one. Ship **thin wrappers** per language that add idiomatic `subscribe/ack`.
- **v1.0:** a **copy-both streaming extension** with credit-based flow control and ACK frames, implemented inside the wrappers (`catasql-jdbc` wraps or delegates to pgjdbc, and so on).
- **Avoid a single FFI core for Java and Go.** JDBC users expect pure Java (GraalVM, Java 17 baseline), and Go users expect cgo-free builds. Revisit only if client-side logic grows large (e.g. client-side routing).

See [Protocol](/en/protocol/) and [Drivers](/en/drivers/).

## Sources

- https://github.com/sunng87/pgwire · https://crates.io/api/v1/crates/pgwire
- https://www.cockroachlabs.com/docs/v26.1/install-client-drivers.md · https://www.cockroachlabs.com/docs/v23.2/third-party-database-tools
- https://github-three-lyart.vercel.app/cockroachlabs-field/cockroachdb-jdbc (mirror; the canonical repo returned 404)
- https://docs.yugabyte.com/stable/drivers-orms/smart-drivers/ · https://docs.yugabyte.com/latest/drivers-orms/java/yugabyte-jdbc/
- https://github.com/crate/crate/blob/master/docs/interfaces/postgres.rst · https://questdb.com/docs/reference/api/postgres
- https://materialize.com/docs/serve-results/query-results/ · https://materialize.com/changelog/2023-07-23-dbeaver · https://docs.risingwave.com/sql/system-catalogs/pg-catalog
- https://jdbc.postgresql.org/documentation/server-prepare · https://openjdk.org/jeps/454 · https://github.com/mozilla/uniffi-rs
- https://napi.rs/docs/deep-dive/release · https://go.dev/ref/mod · https://go.dev/doc/modules/managing-source
