# Testing — Integración y conformidad

## `tests/integration` (Rust)

Un crate del workspace (`catasql-tests`) que inicia el servidor en dos modos:

| Modo | Cómo | Propósito |
|---|---|---|
| Embebido | `catasql_server::Server::start_in_process(Env::real())` | Rápido; aserciones directas sobre la API |
| Wire | Levanta el servidor; se conecta con `tokio-postgres` + `catasql-client` | Las mismas pruebas sobre PG wire |

```text
tests/integration/
├── Cargo.toml
└── src/
    ├── relational/      # DDL, DML, restricciones
    ├── transactions/    # savepoints, OCC, idempotencia
    ├── events/          # publish, consume, ack, nack, dlq, replay, cdc
    ├── rules/           # estrategias, validación, versionado, explain
    ├── workflows/       # transiciones, timers, compensación
    └── harness.rs
```

## `tests/logic` (sqllogictest)

```text
# tests/logic/events/ack.slt
statement ok
CREATE TOPIC t WITH (partitions = 1);

statement ok
PUBLISH TO t KEY 'k' VALUES (n = 1);

query IT
SELECT "offset", payload->>'n' FROM TOPIC t;
----
0 1

statement error CQ011
ACK EVENT FROM t GROUP 'g' PARTITION 0 OFFSET 0 WITH (generation = 999);
```

El runner implementa `sqllogictest::AsyncDB` tanto para el modo embebido como para el modo wire. Directivas personalizadas cubren scripts con múltiples conexiones (`connection a`, `connection b`), que usa la suite Hermitage en `tests/isolation`.

## `tests/conformance` (drivers)

Un corpus YAML neutral respecto del lenguaje, ejecutado por un pequeño runner dentro de cada driver:

```yaml
# tests/conformance/cases/subscribe_ack_redelivery.yaml
name: unacked event is redelivered after ack_wait
requires: { server: ">=0.2", features: [topics] }
setup:
  - sql: CREATE TOPIC orders WITH (partitions = 1)
  - sql: CREATE SUBSCRIPTION s ON TOPIC orders WITH (consumer_group = 'g', ack_wait = '1 second')
  - sql: PUBLISH TO orders KEY 'o1' VALUES (n = 1)
steps:
  - subscribe: { name: s, as: sub }
  - next:  { from: sub, expect: { offset: 0, attempt: 1 } }
  - sleep: 1500ms
  - next:  { from: sub, expect: { offset: 0, attempt: 2 } }
  - ack:   { from: sub, offset: 0 }
  - next:  { from: sub, timeout: 500ms, expect: none }
```

```mermaid
flowchart LR
    CORPUS[(tests/conformance/cases/*.yaml)] --> RJ[drivers/java/conformance<br/>JUnit 5]
    CORPUS --> RT[drivers/typescript/conformance<br/>vitest]
    CORPUS --> RP[drivers/python/conformance<br/>pytest]
    CORPUS --> RG[drivers/go/conformance<br/>go test]
    CORPUS --> RR[pruebas de crates/client]
    IMG[imagen de catasqld construida desde el PR] --> TC[Testcontainers] --> RJ & RT & RP & RG & RR
```

### Áreas del corpus

| Área | Ejemplos |
|---|---|
| `types/` | Ida y vuelta para cada tipo, en texto y binario, NULLs, arrays, precisión de DECIMAL |
| `sql/` | Prepared statements, portals y fetch size, cancelación, timeouts |
| `transactions/` | Reintento ante `40001`, savepoints, claves de idempotencia |
| `topics/` | Publish, consume, ack, nack, DLQ, fencing, rebalanceo |
| `streaming/` | Flujo de créditos, keepalive, revocación, fallback de versión de protocolo |
| `errors/` | Mapeo de SQLSTATE + código `CQ` |
| `stock/` | Los mismos casos se ejecutan con pgjdbc, pg, psycopg y pgx **estándar** (sin wrapper) para resguardar la compatibilidad L1/L2 |

> **Hoy:** `tests/conformance/stock/` tiene un programa de smoke test por driver estándar: `java/` (pgjdbc), `go/` (pgx v5), `python/` (psycopg 3) y `typescript/` (node-postgres). Los cuatro corren el mismo escenario:
>
> - login SCRAM;
> - un `INSERT` preparado con tipos de parámetros inferidos;
> - una lectura por PK;
> - `NULL` e `Infinity`;
> - el SQLSTATE `23505`;
> - un rollback.
>
> `tests/conformance/stock/run.sh` levanta un `catasqld` desechable y corre cada driver cuyo toolchain esté instalado. CI corre los cuatro. El corpus YAML reemplazará estos programas cuando existan los wrappers.
