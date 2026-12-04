# Drivers — Estrategia y matriz de compatibilidad

## Estrategia (ver [ADR 0004](/es/decisions/0004-drivers.md))

CataSQL distribuye **wrappers delgados e idiomáticos sobre drivers de PostgreSQL probados**, el mismo enfoque que usan CockroachDB y YugabyteDB. Cada wrapper:

1. Delega SQL, pooling, tipos y TLS al driver estándar: **lo reutiliza todo**.
2. Agrega la API de CataSQL: `publish`, `subscribe`, `ack`/`nack`, `evaluate`, `signal` y errores tipados.
3. Implementa la [extensión de streaming](/es/protocol/streaming.md) cuando el servidor la soporta y, en caso contrario, recurre al modo cursor.
4. Aprueba el [corpus de conformidad](/es/testing/integration.md) compartido.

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
    JW & TW & PW & GW & RW -->|PG wire v3 + extensión de streaming| S[(catasqld)]
```

## Matriz de lenguajes

| Lenguaje | Carpeta | Paquete | Delegado | Runtime mínimo | API de suscripción |
|---|---|---|---|---|---|
| Java | `drivers/java` | `io.catasql:catasql-jdbc` | pgjdbc 42.7.x | Java 17 | `CataSubscription` + `Flow.Publisher` |
| TypeScript | `drivers/typescript` | `@catasql/client` | node-postgres (`pg`) | Node 20 | `AsyncIterable<CataEvent>` |
| Python | `drivers/python` | `catasql` | psycopg 3 | Python 3.10 | `async for` / `for` |
| Go | `drivers/go` | `github.com/<org>/catasql/drivers/go` | pgx v5 | Go 1.23 | `sub.Next(ctx)`, `range sub.Events(ctx)` |
| Rust | `crates/client` | `catasql-client` | tokio-postgres | MSRV del workspace | `Stream<Item = Result<Event>>` |
| .NET | `drivers/dotnet` | `CataSQL.Client` | Npgsql | .NET 8 | `IAsyncEnumerable<CataEvent>` (después de v1.0) |

## Superficie de API común

| Concepto | Java | TypeScript | Python | Go | Rust |
|---|---|---|---|---|---|
| Conectar | `DriverManager.getConnection("jdbc:catasql://…")` | `new CataClient({…})` | `await catasql.connect(dsn)` | `catasql.Connect(ctx, dsn)` | `catasql_client::connect(dsn).await` |
| Publicar | `cata.publish(topic, key, payload)` | `client.publish(topic, {key, payload})` | `await conn.publish(...)` | `conn.Publish(ctx, …)` | `client.publish(…).await` |
| Suscribirse | `cata.subscribe(name, opts)` | `client.subscribe(name, opts)` | `conn.subscribe(name, …)` | `conn.Subscribe(ctx, name, opts)` | `client.subscribe(name, opts)` |
| ACK | `event.ack()` | `await ev.ack()` | `await ev.ack()` | `ev.Ack(ctx)` | `ev.ack().await` |
| ACK transaccional | `cata.ack(event)` dentro de una tx JDBC | `tx.ack(ev)` | `await tx.ack(ev)` | `tx.Ack(ctx, ev)` | `tx.ack(&ev).await` |
| Evaluar ruleset | `cata.evaluate("pricing_rules", Map)` | `client.evaluate(...)` | `await conn.evaluate(...)` | `conn.Evaluate(ctx, …)` | `client.evaluate(…).await` |
| Errores | `CataSQLException` | `CataError` | `catasql.Error` | `*catasql.Error` | `catasql_client::Error` |

## Compatibilidad con drivers estándar (sin wrapper)

| Capacidad | Driver estándar | Wrapper CataSQL |
|---|:---:|:---:|
| SQL, transacciones, prepared statements | ✅ | ✅ |
| `PUBLISH`, `ACK`, `EVALUATE` como SQL | ✅ | ✅ (helpers tipados) |
| Consumo de topics (modo cursor) | ✅ | ✅ |
| Streaming con control de flujo por créditos | ❌ | ✅ |
| Errores tipados de CataSQL (`CQxxx`) | Solo SQLSTATE | ✅ |
| Reintento automático de `40001` | ❌ | ✅ (opt-in) |

## Compatibilidad servidor × driver

| Servidor \ Driver | 0.1.x | 0.2.x | 1.0.x |
|---|---|---|---|
| 0.1 | ✅ | Solo SQL | Solo SQL |
| 0.2 | ✅ (sin API de topics) | ✅ | modo cursor |
| 1.0 | ✅ SQL | ✅ modo cursor | ✅ streaming |
