# Testing — Integration and conformance

## `tests/integration` (Rust)

A workspace crate (`catasql-tests`) that starts the server in two modes:

| Mode | How | Purpose |
|---|---|---|
| Embedded | `catasql_server::Server::start_in_process(Env::real())` | Fast; direct API assertions |
| Wire | Spawns the server; connects with `tokio-postgres` + `catasql-client` | Same tests over PG wire |

```text
tests/integration/
├── Cargo.toml
└── src/
    ├── relational/      # DDL, DML, constraints
    ├── transactions/    # savepoints, OCC, idempotency
    ├── events/          # publish, consume, ack, nack, dlq, replay, cdc
    ├── rules/           # strategies, validation, versioning, explain
    ├── workflows/       # transitions, timers, compensation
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

The runner implements `sqllogictest::AsyncDB` for both the embedded and the wire mode. Custom directives cover multi-connection scripts (`connection a`, `connection b`), which the Hermitage suite in `tests/isolation` uses.

## `tests/conformance` (drivers)

A language-neutral YAML corpus, executed by a small runner inside each driver:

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
    CORPUS --> RR[crates/client tests]
    IMG[catasqld image built from PR] --> TC[Testcontainers] --> RJ & RT & RP & RG & RR
```

### Corpus areas

| Area | Examples |
|---|---|
| `types/` | Round-trips for every type, in text and binary, NULLs, arrays, DECIMAL precision |
| `sql/` | Prepared statements, portals and fetch size, cancel, timeouts |
| `transactions/` | Retry on `40001`, savepoints, idempotency keys |
| `topics/` | Publish, consume, ack, nack, DLQ, fencing, rebalance |
| `streaming/` | Credit flow, keepalive, revoke, protocol version fallback |
| `errors/` | SQLSTATE + `CQ` code mapping |
| `stock/` | The same cases run with **stock** pgjdbc, pg, psycopg and pgx (no wrapper) to guard L1/L2 compatibility |

> **Today:** `tests/conformance/stock/` holds one smoke program per stock driver: `java/` (pgjdbc), `go/` (pgx v5), `python/` (psycopg 3) and `typescript/` (node-postgres). All four run the same scenario:
>
> - SCRAM login;
> - a prepared `INSERT` with inferred parameter types;
> - a lookup by PK;
> - `NULL` and `Infinity`;
> - the `23505` SQLSTATE;
> - a rollback.
>
> `tests/conformance/stock/run.sh` starts a throwaway `catasqld` and runs every driver whose toolchain is installed. CI runs all four. The YAML corpus replaces these programs once the wrappers exist.
