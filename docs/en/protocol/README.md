# Protocol — PostgreSQL wire compatibility

CataSQL speaks the **PostgreSQL frontend/backend protocol v3** (and 3.2), implemented with [`pgwire`](https://github.com/sunng87/pgwire) in `crates/protocol`. Any stock PostgreSQL driver can connect. The CataSQL-specific features are exposed:

1. **As SQL statements** (`PUBLISH`, `CONSUME`, `ACK`, `EVALUATE`, `SIGNAL WORKFLOW`…), which work with **every** driver.
2. **Through the streaming extension** (copy-both sub-protocol), used by the CataSQL driver wrappers for low-latency subscriptions. → [Streaming extension](/en/protocol/streaming.md)

## Connection startup

```mermaid
sequenceDiagram
    autonumber
    participant D as Driver
    participant S as catasqld
    D->>S: SSLRequest (or direct TLS)
    S-->>D: 'S'
    D->>S: StartupMessage(user, database, application_name, [catasql.protocol_version=1])
    S-->>D: AuthenticationSASL (SCRAM-SHA-256)
    D->>S: SASLInitialResponse / SASLResponse
    S-->>D: AuthenticationOk
    S-->>D: ParameterStatus × N
    S-->>D: BackendKeyData(pid, secret)
    S-->>D: ReadyForQuery('I')
```

### ParameterStatus sent at startup

| Parameter | Value | Why |
|---|---|---|
| `server_version` | `16.0 (CataSQL 0.1.0)` | Drivers gate features on the major version |
| `server_encoding` / `client_encoding` | `UTF8` | Required |
| `standard_conforming_strings` | `on` | Required by pgjdbc and pgx |
| `DateStyle` | `ISO, MDY` | Date parsing |
| `integer_datetimes` | `on` | Binary timestamps |
| `TimeZone` | session TZ (default `UTC`) | |
| `IntervalStyle` | `postgres` | |
| `catasql_version` | `0.1.0` | Wrappers detect CataSQL |
| `catasql_protocol_version` | negotiated (`0` = none) | Enables the streaming extension |

## Supported message flows

| Flow | v0.1 | Notes |
|---|:---:|---|
| Simple query (`Q`) | ✅ | Multi-statement strings run in one implicit transaction, as in PostgreSQL |
| Extended query (`P`/`B`/`D`/`E`/`S`) | ✅ | Named and unnamed statements and portals |
| Portal row limits (`PortalSuspended`) | ✅ | Needed for `setFetchSize`, cursors |
| Binary format | ✅ for core types | Text for everything else |
| `COPY FROM STDIN` / `TO STDOUT` | v0.2 | CSV and text |
| `CancelRequest` | ✅ | Cooperative cancel → `57014` |
| `NotificationResponse` (LISTEN/NOTIFY) | v0.3 | **Wake-up hint only**, never a delivery channel |
| Copy-both (streaming extension) | v1.0 (v0.6 preview) | See [streaming](/en/protocol/streaming.md) |
| Replication protocol | — | Not planned; CDC is exposed through topics |

### What works today (v0.1 step 4b)

- **Simple and extended query**, with SCRAM-SHA-256 login.
- **Parameter types are inferred** for `$n`, as PostgreSQL does:
  - from the target column of an `INSERT`;
  - from the column in `WHERE col = $n`;
  - from an explicit cast (`$1::int8`).

  A type the client declares in `Parse` takes precedence. A parameter with no context (`SELECT $1`) fails with `42P18`.
- **Parameters and results** work in text and binary format for `bool`, `int2`, `int4`, `int8`, `float4`/`float8` and `text`/`varchar`.
- **`SELECT` without `FROM`** handles:
  - constants and casts;
  - `version()`, `current_database()`, `current_schema()`, `current_user`.
- **`SET` / `SHOW` / `RESET` / `DISCARD ALL`** work on session parameters.
  - `server_version` and the other read-only parameters fail with `55P02`.
  - Any `client_encoding` other than UTF8 fails with `0A000`.
- **Isolation level:**
  - `BEGIN ISOLATION LEVEL READ COMMITTED | REPEATABLE READ` runs under snapshot isolation; `SERIALIZABLE` adds read validation ([Transactions](/en/architecture/transactions.md)).
  - `SET TRANSACTION`, `SET SESSION CHARACTERISTICS AS TRANSACTION`, `default_transaction_isolation` and `SHOW transaction_isolation` behave as in PostgreSQL. Changing the level after the first query fails with `25001`.
  - `READ ONLY` transactions (and `default_transaction_read_only`) refuse writes and DDL with `25006`. `DEFERRABLE` is not parsed yet; it is not needed, since read-only serializable transactions never fail.
- **Not yet supported:**
  - portal row limits (`max_rows`): every row is sent at once;
  - `CancelRequest`;
  - TLS.
- **Stock drivers:** pgjdbc, pgx, psycopg 3 and node-postgres pass the smoke tests in `tests/conformance/stock/` in CI.

## Session-level settings

```sql
SET catasql.default_consistency = 'committed';
SET catasql.statement_timeout = '5s';
SET catasql.tenant = 'retail_chile';          -- needs privilege
SET catasql.trace_rules = on;                  -- per-session rule tracing
```

## Topic consumption with stock drivers (cursor mode)

This mode works with **any** PostgreSQL driver, without the CataSQL wrapper:

```sql
BEGIN;
DECLARE c CURSOR FOR SUBSCRIBE TO price_events WITH (consumer_group = 'pricing-service');
FETCH 100 FROM c WITH (timeout = '1s');   -- blocks up to 1 s if there is nothing
-- … process rows (topic, partition, offset, key, headers, payload, commit_ts) …
ACK EVENT FROM price_events GROUP 'pricing-service' PARTITION 3 OFFSET 15482;
COMMIT;
```

Row shape returned by `FETCH` / `CONSUME`:

| Column | Type |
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
