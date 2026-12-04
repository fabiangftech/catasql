# Protocolo — Compatibilidad con el wire de PostgreSQL

CataSQL habla el **protocolo frontend/backend v3 de PostgreSQL** (y 3.2), implementado con [`pgwire`](https://github.com/sunng87/pgwire) en `crates/protocol`. Cualquier driver estándar de PostgreSQL puede conectarse. Las funcionalidades específicas de CataSQL se exponen:

1. **Como sentencias SQL** (`PUBLISH`, `CONSUME`, `ACK`, `EVALUATE`, `SIGNAL WORKFLOW`…), que funcionan con **todos** los drivers.
2. **A través de la extensión de streaming** (subprotocolo copy-both), que usan los wrappers de driver de CataSQL para suscripciones de baja latencia. → [Extensión de streaming](/es/protocol/streaming.md)

## Inicio de la conexión

```mermaid
sequenceDiagram
    autonumber
    participant D as Driver
    participant S as catasqld
    D->>S: SSLRequest (o TLS directo)
    S-->>D: 'S'
    D->>S: StartupMessage(user, database, application_name, [catasql.protocol_version=1])
    S-->>D: AuthenticationSASL (SCRAM-SHA-256)
    D->>S: SASLInitialResponse / SASLResponse
    S-->>D: AuthenticationOk
    S-->>D: ParameterStatus × N
    S-->>D: BackendKeyData(pid, secret)
    S-->>D: ReadyForQuery('I')
```

### ParameterStatus enviados al inicio

| Parámetro | Valor | Por qué |
|---|---|---|
| `server_version` | `16.0 (CataSQL 0.1.0)` | Los drivers habilitan funcionalidades según la versión mayor |
| `server_encoding` / `client_encoding` | `UTF8` | Obligatorio |
| `standard_conforming_strings` | `on` | Requerido por pgjdbc y pgx |
| `DateStyle` | `ISO, MDY` | Interpretación de fechas |
| `integer_datetimes` | `on` | Timestamps binarios |
| `TimeZone` | TZ de la sesión (por defecto `UTC`) | |
| `IntervalStyle` | `postgres` | |
| `catasql_version` | `0.1.0` | Los wrappers detectan CataSQL |
| `catasql_protocol_version` | negociado (`0` = ninguno) | Habilita la extensión de streaming |

## Flujos de mensajes soportados

| Flujo | v0.1 | Notas |
|---|:---:|---|
| Consulta simple (`Q`) | ✅ | Los strings con varias sentencias se ejecutan en una transacción implícita, como en PostgreSQL |
| Consulta extendida (`P`/`B`/`D`/`E`/`S`) | ✅ | Sentencias y portales con nombre y sin nombre |
| Límites de filas en portales (`PortalSuspended`) | ✅ | Necesario para `setFetchSize` y cursores |
| Formato binario | ✅ para los tipos núcleo | Texto para todo lo demás |
| `COPY FROM STDIN` / `TO STDOUT` | v0.2 | CSV y texto |
| `CancelRequest` | ✅ | Cancelación cooperativa → `57014` |
| `NotificationResponse` (LISTEN/NOTIFY) | v0.3 | **Solo como aviso de activación**, nunca como canal de entrega |
| Copy-both (extensión de streaming) | v1.0 (preview en v0.6) | Ver [streaming](/es/protocol/streaming.md) |
| Protocolo de replicación | — | No planificado; el CDC se expone a través de topics |

### Qué funciona hoy (v0.1 paso 4b)

- **Simple query y extended query**, con login SCRAM-SHA-256.
- **Los tipos de los parámetros se infieren** para `$n`, como en PostgreSQL:
  - de la columna destino de un `INSERT`;
  - de la columna en `WHERE col = $n`;
  - de un cast explícito (`$1::int8`).

  Si el cliente declara un tipo en `Parse`, ese tipo tiene prioridad. Un parámetro sin contexto (`SELECT $1`) falla con `42P18`.
- **Parámetros y resultados** funcionan en formato texto y binario para `bool`, `int2`, `int4`, `int8`, `float4`/`float8` y `text`/`varchar`.
- **`SELECT` sin `FROM`** acepta:
  - constantes y casts;
  - `version()`, `current_database()`, `current_schema()`, `current_user`.
- **`SET` / `SHOW` / `RESET` / `DISCARD ALL`** funcionan sobre los parámetros de sesión.
  - `server_version` y los demás parámetros de solo lectura fallan con `55P02`.
  - Un `client_encoding` distinto de UTF8 falla con `0A000`.
- **Nivel de aislamiento:**
  - `BEGIN ISOLATION LEVEL READ COMMITTED | REPEATABLE READ` corre con snapshot isolation; `SERIALIZABLE` agrega validación de lecturas ([Transacciones](/es/architecture/transactions.md)).
  - `SET TRANSACTION`, `SET SESSION CHARACTERISTICS AS TRANSACTION`, `default_transaction_isolation` y `SHOW transaction_isolation` se comportan como en PostgreSQL. Cambiar el nivel después de la primera consulta falla con `25001`.
  - Las transacciones `READ ONLY` (y `default_transaction_read_only`) rechazan escrituras y DDL con `25006`. `DEFERRABLE` todavía no se reconoce; no hace falta, porque las transacciones serializables de solo lectura nunca fallan.
- **Todavía no soportado:**
  - límite de filas por portal (`max_rows`): se envían todas las filas de una vez;
  - `CancelRequest`;
  - TLS.
- **Drivers estándar:** pgjdbc, pgx, psycopg 3 y node-postgres pasan en CI los smoke tests de `tests/conformance/stock/`.

## Configuración a nivel de sesión

```sql
SET catasql.default_consistency = 'committed';
SET catasql.statement_timeout = '5s';
SET catasql.tenant = 'retail_chile';          -- requiere privilegio
SET catasql.trace_rules = on;                  -- tracing de reglas por sesión
```

## Consumo de topics con drivers estándar (modo cursor)

Este modo funciona con **cualquier** driver de PostgreSQL, sin el wrapper de CataSQL:

```sql
BEGIN;
DECLARE c CURSOR FOR SUBSCRIBE TO price_events WITH (consumer_group = 'pricing-service');
FETCH 100 FROM c WITH (timeout = '1s');   -- se bloquea hasta 1 s si no hay nada
-- … procesar filas (topic, partition, offset, key, headers, payload, commit_ts) …
ACK EVENT FROM price_events GROUP 'pricing-service' PARTITION 3 OFFSET 15482;
COMMIT;
```

Forma de las filas que devuelven `FETCH` / `CONSUME`:

| Columna | Tipo |
|---|---|
| `topic` | `text` |
| `partition` | `int4` |
| `offset` | `int8` |
| `event_id` | `uuid` |
| `key` | `text` |
| `headers` | `jsonb` |
| `payload` | `jsonb` |
| `commit_ts` | `timestamptz` |
| `delivery_attempt` | `int4` |
| `generation` | `int8` (fencing) |
