# Investigación — Wire protocol y drivers de cliente

> Línea de investigación 2 de 5. Pregunta: *¿cómo se conectan a CataSQL las aplicaciones en Java, TypeScript, Python, Go, Rust (y más adelante .NET)? ¿Cómo entregamos módulos "tipo JDBC" para cada lenguaje sin escribir seis implementaciones del wire protocol?*

## 1. Lado del servidor: `pgwire`

**pgwire** (MIT/Apache-2.0, 0.42.x, nov. 2026, ~3,4M descargas) se presenta como *"like hyper, but for the postgres wire protocol."*

- **Protocolo:** versiones 3.0 y 3.2 (PostgreSQL 18).
- **Seguridad de la conexión:** TLS, incluido el SSL directo de PG17. **Autenticación:** cleartext, MD5, SCRAM-SHA-256(-PLUS) y SASL OAuth.
- **Consultas:** simple y extendida (Parse/Bind/Describe/Execute/Sync).
- **Otros mensajes:** COPY in/out/both, notificaciones, cancelación y mensajes de replicación lógica.
- **Usado por:** GreptimeDB, SpacetimeDB, PeerDB, risinglight, fly.io corrosion y otros.
- **Riesgo principal:** cambios en la API previos a 1.0. **Fijar la versión.**
- Vale la pena evaluar el proyecto complementario `pg_catalog` (una capa de emulación del catálogo).

## 2. Tres estrategias de drivers

```mermaid
flowchart TB
    subgraph A[Estrategia A — reutilizar los drivers estándar de PostgreSQL]
      A1[pgjdbc / pgx / psycopg / node-postgres / Npgsql / tokio-postgres] --> A2[Wrapper delgado de CataSQL por lenguaje]
    end
    subgraph B[Estrategia B — driver nativo por lenguaje]
      B1[Reimplementar el protocolo × 6 lenguajes]
    end
    subgraph C[Estrategia C — un único núcleo en Rust + FFI]
      C1[catasql-client Rust] --> C2[JNI / napi-rs / PyO3 / cgo / P/Invoke]
    end
```

| Criterio | A: estándar + wrapper | B: nativo ×N | C: núcleo Rust + FFI |
|---|---|---|---|
| Tiempo hasta el primer cliente funcional | **Días** | Meses por lenguaje | Semanas, más el empaquetado |
| Ecosistema (pools, ORMs, IDEs, BI) | **Heredado** | Debe reconstruirse | Parcialmente |
| Lenguaje puro, sin librerías nativas | **Sí** | Sí | No (binarios por SO/arquitectura) |
| GraalVM native-image / `CGO_ENABLED=0` | **Sí** | Sí | Difícil / **rompe Go** |
| Misma semántica de streaming en todas partes | Mediante spec + suite de conformidad | Mediante spec + suite de conformidad | **Por construcción** |
| Costo de mantenimiento | **Bajo** | Muy alto (~15–30k líneas cada uno) | Medio-alto (matriz de builds, panics en FFI) |

### Qué hace el mercado

| Base de datos | Enfoque |
|---|---|
| CockroachDB | Certifica los drivers estándar. `cockroachdb-jdbc` es un **wrapper** Type-4 **que delega en pgjdbc** y agrega reintentos; `cockroach-go/crdb` agrega un helper de reintentos. |
| YugabyteDB | "Smart drivers" = **forks** de pgjdbc/pgx con balanceo de carga consciente de la topología |
| CrateDB, QuestDB, RisingWave | Drivers estándar, con brechas documentadas |
| Materialize | Drivers estándar + `SUBSCRIBE` mediante `DECLARE CURSOR`/`FETCH` o `COPY … TO STDOUT`; su propia entrada en DBeaver |

**Lección:** nadie escribe un nuevo driver de wire protocol desde cero. Certifican los drivers estándar y luego los envuelven (wrap) o hacen fork de ellos.

## 3. Problemas de compatibilidad (a considerar en la planificación)

1. **Mensajes `ParameterStatus` de inicio:** `server_version` (reportar, por ejemplo, `16.0 (CataSQL 0.1.0)`; los drivers habilitan funcionalidades según este valor), `client_encoding=UTF8`, `standard_conforming_strings=on`, `DateStyle`, `integer_datetimes`, `TimeZone`.
2. **Introspección de tipos en `pg_catalog`:** asyncpg, Npgsql, postgres.js, pgjdbc y psycopg consultan `pg_type`, `pg_namespace`, `pg_range`… cuando encuentran un OID desconocido. Usar **OIDs reales de PostgreSQL**. Mapear los tipos exclusivos de CataSQL (`VECTOR`, eventos) a `text` / `jsonb` / `bytea` en el wire.
3. **Protocolo extendido:** sentencias con nombre (pgjdbc después de `prepareThreshold=5`; pgx y asyncpg siempre), `ParameterDescription`/`RowDescription` correctos y **portales con límite de filas** (`PortalSuspended`) para `setFetchSize`.
4. **Herramientas IDE** (DBeaver, DataGrip) ejecutan consultas pesadas a `information_schema` y `pg_catalog` a través de `DatabaseMetaData`. Probar esta ruta de conexión temprano.
5. **SCRAM-SHA-256** por defecto. MD5 y cleartext solo en desarrollo.
6. **COPY FROM STDIN** para cargas masivas (`CopyManager` de pgjdbc, `copy()` de psycopg, `CopyFrom` de pgx).
7. **LISTEN/NOTIFY no es un canal de entrega:** no tiene ACK, ni reentrega, ni backpressure, payloads de ~8 KB, y cada driver lo expone de forma distinta. A lo sumo, una señal para despertar.

## 4. Streaming de topics sobre el protocolo PostgreSQL

| Modelo | Cómo | ¿Funciona con drivers estándar? | ACK y control de flujo |
|---|---|---|---|
| **Cursor (estilo Materialize)** | `DECLARE c CURSOR FOR SUBSCRIBE …; FETCH 100 FROM c WITH (timeout='1s'); ACK …;` | **Sí, con todos** | El ACK es una sentencia SQL; basado en pull |
| **Copy-both (estilo replicación lógica)** | `SUBSCRIBE TO …` → `CopyBothResponse`; el servidor envía eventos `CopyData` y el cliente envía frames `CopyData` de ACK/crédito | Requiere código en el wrapper (pgjdbc ya tiene `PGReplicationStream` como modelo) | **Nativo**, basado en créditos |

## 5. APIs idiomáticas para funcionalidades no SQL

| Lenguaje | Forma de la API de subscribe/ACK |
|---|---|
| Java (JDBC) | `conn.unwrap(CataConnection.class).subscribe(...)` → `CataSubscription` (`AutoCloseable`, `poll`, `ack`, `nack`, `seek`) y un `Flow.Publisher<CataEvent>` con backpressure mediante `request(n)`. **Usar una conexión dedicada** (no el pool transaccional de HikariCP). |
| TypeScript | `for await (const ev of client.subscribe('orders', { maxInFlight: 100, signal })) { await ev.ack(); }` |
| Python | `async for ev in conn.subscribe("orders"): await ev.ack()`, más un iterador síncrono |
| Go | `ev, err := sub.Next(ctx)` y, con Go 1.23, `for ev, err := range sub.Events(ctx)`; un adaptador de canal es opcional |
| Rust | `Stream<Item = Result<Event>>` con `ev.ack().await` |

## 6. Empaquetado

| Lenguaje | Registro | Coordenadas (propuestas) | Nota |
|---|---|---|---|
| Java | Maven Central | `io.catasql:catasql-jdbc` | El Central Portal exige un namespace verificado (un dominio propio) y firma GPG |
| TypeScript | npm | `@catasql/client` | |
| Python | PyPI | `catasql` | |
| Go | Go modules | `github.com/<org>/catasql/drivers/go` | Los tags **deben** ser `drivers/go/vX.Y.Z`; v2+ requiere el sufijo de ruta `/v2` |
| Rust | crates.io | `catasql-client` | |
| .NET (más adelante) | NuGet | `CataSQL.Client` | Wrapper sobre Npgsql |

No verificado en esta pasada: los pasos del namespace de Maven Central y los detalles de NuGet/PyPI provienen de conocimiento general.

## Recomendación

- **v0.x:** pgwire en el servidor. Certificar pgjdbc, node-postgres, psycopg3/asyncpg, pgx v5 y tokio-postgres mediante la suite de conformidad. Exponer los topics mediante **cursores SQL** (`SUBSCRIBE`/`FETCH`/`ACK`), para que todos los drivers estándar funcionen desde el primer día. Entregar **wrappers delgados** por lenguaje que agreguen `subscribe/ack` idiomáticos.
- **v1.0:** una **extensión de streaming copy-both** con control de flujo basado en créditos y frames de ACK, implementada dentro de los wrappers (`catasql-jdbc` envuelve o delega en pgjdbc, y así sucesivamente).
- **Evitar un único núcleo FFI para Java y Go.** Los usuarios de JDBC esperan Java puro (GraalVM, Java 17 como base), y los usuarios de Go esperan builds sin cgo. Reconsiderarlo solo si la lógica del lado del cliente crece mucho (por ejemplo, enrutamiento en el cliente).

Consulta [Protocolo](/es/protocol/) y [Drivers](/es/drivers/).

## Fuentes

- https://github.com/sunng87/pgwire · https://crates.io/api/v1/crates/pgwire
- https://www.cockroachlabs.com/docs/v26.1/install-client-drivers.md · https://www.cockroachlabs.com/docs/v23.2/third-party-database-tools
- https://github-three-lyart.vercel.app/cockroachlabs-field/cockroachdb-jdbc (mirror; el repositorio canónico devolvió 404)
- https://docs.yugabyte.com/stable/drivers-orms/smart-drivers/ · https://docs.yugabyte.com/latest/drivers-orms/java/yugabyte-jdbc/
- https://github.com/crate/crate/blob/master/docs/interfaces/postgres.rst · https://questdb.com/docs/reference/api/postgres
- https://materialize.com/docs/serve-results/query-results/ · https://materialize.com/changelog/2023-07-23-dbeaver · https://docs.risingwave.com/sql/system-catalogs/pg-catalog
- https://jdbc.postgresql.org/documentation/server-prepare · https://openjdk.org/jeps/454 · https://github.com/mozilla/uniffi-rs
- https://napi.rs/docs/deep-dive/release · https://go.dev/ref/mod · https://go.dev/doc/modules/managing-source
