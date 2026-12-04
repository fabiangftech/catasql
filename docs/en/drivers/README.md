# Drivers — Strategy and compatibility matrix

## Strategy (see [ADR 0004](/en/decisions/0004-drivers.md))

CataSQL ships **thin, idiomatic wrappers over proven PostgreSQL drivers**, the same approach CockroachDB and YugabyteDB use. Each wrapper:

1. Delegates SQL, pooling, types and TLS to the stock driver: **it reuses everything**.
2. Adds the CataSQL API: `publish`, `subscribe`, `ack`/`nack`, `evaluate`, `signal`, and typed errors.
3. Implements the [streaming extension](/en/protocol/streaming.md) when the server supports it, and otherwise falls back to cursor mode.
4. Passes the shared [conformance corpus](/en/testing/integration.md).

```mermaid
flowchart TB
    subgraph java["drivers/java"]
      JW[catasql-jdbc<br/>io.catasql.jdbc.Driver] --> PGJ[pgjdbc]
    end
    subgraph typescript["drivers/typescript"]
      TW["@catasql/client"] --> NPG[node-postgres]
    end
    subgraph python["drivers/python"]
      PW[catasql] --> PSY[psycopg 3]
    end
    subgraph go["drivers/go"]
      GW[catasql] --> PGX[pgx v5]
    end
    subgraph rust["crates/client"]
      RW[catasql-client] --> TPG[tokio-postgres]
    end
    JW & TW & PW & GW & RW -->|PG wire v3 + streaming ext| S[(catasqld)]
```

## Language matrix

| Language | Folder | Package | Delegate | Min runtime | Subscribe API |
|---|---|---|---|---|---|
| Java | `drivers/java` | `io.catasql:catasql-jdbc` | pgjdbc 42.7.x | Java 17 | `CataSubscription` + `Flow.Publisher` |
| TypeScript | `drivers/typescript` | `@catasql/client` | node-postgres (`pg`) | Node 20 | `AsyncIterable<CataEvent>` |
| Python | `drivers/python` | `catasql` | psycopg 3 | Python 3.10 | `async for` / `for` |
| Go | `drivers/go` | `github.com/<org>/catasql/drivers/go` | pgx v5 | Go 1.23 | `sub.Next(ctx)`, `range sub.Events(ctx)` |
| Rust | `crates/client` | `catasql-client` | tokio-postgres | MSRV of the workspace | `Stream<Item = Result<Event>>` |
| .NET | `drivers/dotnet` | `CataSQL.Client` | Npgsql | .NET 8 | `IAsyncEnumerable<CataEvent>` (after v1.0) |

## Common API surface

| Concept | Java | TypeScript | Python | Go | Rust |
|---|---|---|---|---|---|
| Connect | `DriverManager.getConnection("jdbc:catasql://…")` | `new CataClient({…})` | `await catasql.connect(dsn)` | `catasql.Connect(ctx, dsn)` | `catasql_client::connect(dsn).await` |
| Publish | `cata.publish(topic, key, payload)` | `client.publish(topic, {key, payload})` | `await conn.publish(...)` | `conn.Publish(ctx, …)` | `client.publish(…).await` |
| Subscribe | `cata.subscribe(name, opts)` | `client.subscribe(name, opts)` | `conn.subscribe(name, …)` | `conn.Subscribe(ctx, name, opts)` | `client.subscribe(name, opts)` |
| ACK | `event.ack()` | `await ev.ack()` | `await ev.ack()` | `ev.Ack(ctx)` | `ev.ack().await` |
| Transactional ACK | `cata.ack(event)` inside a JDBC tx | `tx.ack(ev)` | `await tx.ack(ev)` | `tx.Ack(ctx, ev)` | `tx.ack(&ev).await` |
| Evaluate ruleset | `cata.evaluate("pricing_rules", Map)` | `client.evaluate(...)` | `await conn.evaluate(...)` | `conn.Evaluate(ctx, …)` | `client.evaluate(…).await` |
| Errors | `CataSQLException` | `CataError` | `catasql.Error` | `*catasql.Error` | `catasql_client::Error` |

## Compatibility with stock drivers (no wrapper)

| Capability | Stock driver | CataSQL wrapper |
|---|:---:|:---:|
| SQL, transactions, prepared statements | ✅ | ✅ |
| `PUBLISH`, `ACK`, `EVALUATE` as SQL | ✅ | ✅ (typed helpers) |
| Topic consumption (cursor mode) | ✅ | ✅ |
| Streaming with credit flow control | ❌ | ✅ |
| Typed CataSQL errors (`CQxxx`) | SQLSTATE only | ✅ |
| Automatic retry of `40001` | ❌ | ✅ (opt-in) |

## Server × driver compatibility

| Server \ Driver | 0.1.x | 0.2.x | 1.0.x |
|---|---|---|---|
| 0.1 | ✅ | SQL only | SQL only |
| 0.2 | ✅ (no topics API) | ✅ | cursor mode |
| 1.0 | ✅ SQL | ✅ cursor mode | ✅ streaming |
