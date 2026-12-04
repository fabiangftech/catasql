# Especificación — Catálogo de funcionalidades

Cada fila asocia un grupo de funcionalidades del [RFC 0001](/rfcs/0001-feature-specification.md) con su **sintaxis de entrada**, su **crate responsable** (`crates/<name>`) y su **versión objetivo** (ver [Roadmap](/es/roadmap/)).

## I. Motor relacional

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 1 | Bases de datos y esquemas | `CREATE DATABASE`, `CREATE SCHEMA` | catalog | v0.1 |
| 2 | Tablas y tipos de datos | `CREATE TABLE` (numéricos, texto, bool, temporales, UUID, BYTEA, JSONB, ARRAY, VECTOR) | catalog, core | v0.1 (VECTOR v0.7) |
| 3 | Modificación de estructuras | `ALTER TABLE … ADD/ALTER/RENAME/DROP COLUMN`, `TRUNCATE` | catalog | v0.1 |
| 4 | CRUD, UPSERT, MERGE, RETURNING | `INSERT … ON CONFLICT`, `MERGE`, `RETURNING` | executor | v0.1 (MERGE v0.3) |
| 5 | Consultas avanzadas | JOIN, GROUP BY, funciones de ventana, CTE, operaciones de conjuntos | planner, executor | v0.1 → v0.3 |
| 6 | Índices | `CREATE [UNIQUE] INDEX … [WHERE] [USING]` | storage, planner | v0.1 (GIN/BRIN/HNSW después) |
| 7 | Vistas y materialización incremental | `CREATE MATERIALIZED VIEW … WITH (refresh='incremental')` | planner, events | v0.1 vistas, v0.7 incremental |

**Hoy (v0.1 paso 8):**

- **Tablas:** `CREATE TABLE` con `PRIMARY KEY`, `UNIQUE`, `NOT NULL`, `CHECK` y `DEFAULT`.
- **Índices:** `CREATE [UNIQUE] INDEX` (B-tree; todavía sin `WHERE`, `DESC` ni claves con expresiones), `DROP TABLE` y `DROP INDEX`.
- **Escrituras:** `INSERT … VALUES | DEFAULT VALUES`, `UPDATE … SET … WHERE`, `DELETE … WHERE`.
- **Consultas:** `SELECT` con:
  - joins inner, `LEFT`, `RIGHT`, `FULL` y cross, con `ON` o `USING`, y alias de tablas;
  - `GROUP BY`, `HAVING`, `count`/`sum`/`avg`/`min`/`max`/`bool_and`/`bool_or` con `DISTINCT` y `FILTER`;
  - `DISTINCT`, `ORDER BY` (`NULLS FIRST/LAST`), `LIMIT`/`OFFSET`/`FETCH FIRST`;
  - expresiones escalares: aritmética, `||`, comparaciones, `AND`/`OR`/`NOT`, `IS [NOT] NULL`, `IN (…)`, `BETWEEN`, `COALESCE`, casts.
- **`EXPLAIN [ANALYZE]`** con el formato de texto de PostgreSQL. → [Procesamiento de consultas](/es/architecture/query.md)
- **Roles y privilegios:** `CREATE`/`ALTER`/`DROP ROLE` y `USER`, membresía de roles, `GRANT`/`REVOKE` sobre tablas y el esquema `public`, dueños de tablas, `SET ROLE`, `SET SESSION AUTHORIZATION`. → [Seguridad](/es/architecture/security.md)

Las foreign keys, `RETURNING`, `ON CONFLICT`, las subconsultas, `WITH`, las operaciones de conjuntos y las funciones de ventana aún no están soportadas (`0A000`).

## II. Transacciones y concurrencia

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 8 | ACID y savepoints | `BEGIN`, `SAVEPOINT`, `ROLLBACK TO` | transaction | v0.1 |
| 9 | Niveles de aislamiento | `BEGIN ISOLATION LEVEL …`, `READ ONLY` | transaction | v0.1 |
| 10 | Lecturas no bloqueantes y consistencia configurable | `SELECT … WITH (consistency=…)`, `SET READ POLICY` | transaction, cluster | v0.1 (local), v0.5 (réplicas) |
| 11 | Locks explícitos | `FOR UPDATE [NOWAIT \| SKIP LOCKED]` | transaction | v0.2 |
| 12 | Modo de solo lectura por objeto | `ALTER … SET READ ONLY` | catalog | v0.2 |
| 13 | Control de concurrencia optimista | `UPDATE … IF VERSION = n`, `BEGIN WITH (on_conflict='retry')` | transaction | v0.2 |
| 14 | Idempotencia nativa | `BEGIN WITH IDEMPOTENCY KEY '…'` | transaction | v0.2 |

## III. Motor de eventos

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 15 | Topics y particiones | `CREATE TOPIC … WITH (partitions, retention…)` | events | v0.2 |
| 16 | Publicación individual y por lotes | `PUBLISH TO … KEY … VALUES (…)` / `… SELECT` | events | v0.2 |
| 17 | Suscripciones persistentes | `CREATE SUBSCRIPTION`, `SUBSCRIBE TO`, `PAUSE/RESUME` | events | v0.2 |
| 18 | Filtros SQL sobre eventos | `SUBSCRIBE TO … WHERE …` | events, rules | v0.2 |
| 19 | Consumo y ACK | `CONSUME FROM`, `ACK`, `NACK` | events | v0.2 |
| 20 | Reintentos y DLQ | `SET RETRY POLICY (…, dead_letter_topic)` | events, scheduler | v0.2 |
| 21 | SQL sobre topics | `SELECT … FROM TOPIC …` | planner, events | v0.2 |
| 22 | Replay y reseteo de offset | `RESET OFFSET TO EARLIEST \| TIMESTAMP` | events | v0.2 |
| 23 | CDC | `CREATE STREAM … ON TABLE … INTO TOPIC` | events | v0.2 |
| 24 | Suscripción SQL con snapshot | `SUBSCRIBE TO (SELECT …) WITH (snapshot=TRUE)` | events, executor | v0.4 |
| 25 | Registro de esquemas | `CREATE EVENT SCHEMA … VERSION n` | catalog, events | v0.3 |
| 26 | Transacciones unificadas de datos/reglas/eventos/offsets | `BEGIN EVENT TRANSACTION … ACK event; COMMIT` | transaction, events | v0.2 |

## IV. Motor de reglas

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 27 | Rulesets tipados | `CREATE RULESET … INPUT (…) RETURNS … STRATEGY …` | rules | v0.3 |
| 28 | Reglas de decisión y prioridades | `CREATE RULE … IN RULESET … PRIORITY n WHEN … THEN RETURN …` | rules | v0.3 |
| 29 | Evaluación individual y expresión SQL | `EVALUATE RULESET`, `EVALUATE(ruleset, …)` | rules, executor | v0.3 |
| 30 | Validación de datos | `CREATE RULE … ON TABLE … BEFORE … THEN REJECT` | rules | v0.3 |
| 31 | Transformación | `… THEN SET NEW.col = …` | rules | v0.3 |
| 32 | Publicación automática de eventos | `… AFTER UPDATE … THEN PUBLISH TO …` | rules, events | v0.3 |
| 33 | Reglas reactivas a eventos | `CREATE RULE … ON TOPIC … THEN BEGIN ATOMIC … END` | rules, events | v0.3 |
| 34 | Reglas temporales | `VALID FROM … UNTIL …` | rules | v0.3 |
| 35 | Reglas de agregación sobre filas | `WHEN (SELECT SUM(…) …) < n` | rules, executor | v0.4 |
| 36 | Evaluación masiva | `EVALUATE RULESET … FOR (SELECT …) WITH (batch_size…)` | rules | v0.4 |
| 37 | Tablas de decisión e importación | `CREATE DECISION TABLE … FROM CSV` | rules | v0.3 |
| 38 | Versionado y activación | `CREATE RULESET … VERSION n FROM VERSION m`, `ACTIVATE VERSION` | rules, catalog | v0.3 |
| 39 | Explicabilidad | `EXPLAIN RULESET … WITH (…)` | rules | v0.3 |

## V. Temporalidad e historial

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 40 | Viaje en el tiempo | `AS OF TIMESTAMP \| TRANSACTION` | temporal | v0.4 |
| 41 | Historial por fila | `SELECT HISTORY FROM … BETWEEN …` | temporal | v0.4 |
| 42 | Retención del historial | `ENABLE TEMPORAL HISTORY`, `SET HISTORY RETENTION` | temporal, storage | v0.4 |
| 43 | Causalidad | `EXPLAIN HISTORY`, `EXPLAIN TRANSACTION`, `system.causality` | temporal | v0.4 |
| 44 | Restauración de filas | `RESTORE ROWS FROM … AS OF …` | temporal | v0.4 |

## VI. Simulación y branching

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 45 | Simulación de transacciones | `BEGIN SIMULATION … EXPLAIN SIMULATION … END SIMULATION` | transaction, rules | v0.4 |
| 46 | Comparación de versiones de ruleset | `COMPARE RULESET … VERSION 1 AGAINST VERSION 2` | rules | v0.4 |
| 47 | Branching de base de datos | `CREATE BRANCH`, `MERGE BRANCH` | storage, catalog | v0.7+ |

## VII. Procesamiento distribuido y grandes volúmenes

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 48 | Sharding por clave | `DISTRIBUTE BY HASH(…) WITH (shards, replicas)` | cluster | v0.5 |
| 49 | Particionamiento y ciclo de vida | `PARTITION BY RANGE`, `SET AUTO PARTITION` | catalog, storage | v0.4 |
| 50 | Co-ubicación de datos y eventos | `COLOCATE WITH` | cluster | v0.5 |
| 51 | Tablas de referencia replicadas | `DISTRIBUTE BY REPLICATION` | cluster | v0.5 |
| 52 | Administración y rebalanceo | `SHOW SHARDS`, `REBALANCE SHARDS` | cluster | v0.5 |
| 53 | Ubicación y residencia | `SET PLACEMENT POLICY (…)` | cluster | v0.6 |
| 54 | Consultas paralelas | `WITH (parallelism, execution='distributed')` | executor, cluster | v0.5 |
| 55 | Carga y exportación masiva | `COPY`, `IMPORT INTO`, `EXPORT … TO` | executor, connectors | v0.1 (COPY), v0.6 (S3/Parquet) |

## VIII. Almacenamiento

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 56 | Niveles (tiers) de almacenamiento | `SET STORAGE POLICY (hot, warm, cold)` | storage | v0.7+ |
| 57 | Compresión | `SET COMPRESSION = 'zstd' \| 'lz4'` | storage | v0.2 |
| 58 | TTL y eventos de expiración | `WITH (ttl, ttl_column)`, `AFTER EXPIRE` | scheduler, rules | v0.4 |
| 59 | Tablas append-only | `WITH (append_only = TRUE)` | catalog | v0.2 |
| 60 | Motores especializados | `USING COLUMNAR \| LSM_TREE` | storage | v0.7+ |

## IX. Documentos y búsqueda

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 61 | JSON y JSONB | `->`, `->>`, `jsonb_set` | executor | v0.3 |
| 62 | JSON Schema | `CREATE JSON SCHEMA`, `SET JSON SCHEMA` | catalog | v0.4 |
| 63 | Búsqueda de texto completo | `to_tsvector`, `@@`, GIN | executor, storage | v0.7+ |
| 64 | Búsqueda vectorial | `VECTOR(n)`, `USING HNSW`, `cosine_distance` | executor, storage | v0.7+ |

## X. Programación de tareas

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 65 | Jobs programados | `CREATE JOB … SCHEDULE '<cron>' TIMEZONE …` | scheduler | v0.6 |
| 66 | Eventos programados y diferidos | `SCHEDULE EVENT … AT`, `DELIVER AFTER` | scheduler, events | v0.6 |
| 67 | Administración de jobs | `SHOW JOBS`, `PAUSE/RESUME/RUN JOB` | scheduler | v0.6 |

## XI. Workflows

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 68 | Máquinas de estado y transiciones | `CREATE WORKFLOW`, `CREATE TRANSITION` | workflows | v0.6 |
| 69 | Instancias, señales, suscripciones | `START WORKFLOW`, `SIGNAL WORKFLOW`, `CREATE WORKFLOW SUBSCRIPTION` | workflows | v0.6 |
| 70 | Compensaciones, timers, sagas | `CREATE COMPENSATION`, `AFTER INTERVAL`, `SET RETRY POLICY` | workflows, scheduler | v0.6 |

## XII. Integraciones

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 71 | Webhooks nativos | `CREATE WEBHOOK … ON TOPIC … TO 'https://…'` | connectors | v0.6 |
| 72 | Administración y seguridad de webhooks | `SHOW/PAUSE/RESUME WEBHOOK` | connectors, security | v0.6 |
| 73 | Conectores y CDC externo | `CREATE CONNECTOR … TYPE KAFKA \| POSTGRESQL_CDC` | connectors | v0.6 |

## XIII. Funciones

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 74 | Funciones SQL | `CREATE FUNCTION … LANGUAGE SQL` | catalog, executor | v0.3 |
| 75 | Funciones WebAssembly | `CREATE FUNCTION … LANGUAGE WASM` | executor, security | v0.7+ |

## XIV. Seguridad

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 76 | Usuarios, roles, privilegios | `CREATE ROLE`, `GRANT`, `REVOKE` | security | v0.1 |
| 77 | Privilegios sobre topics, reglas, workflows | `GRANT PUBLISH/SUBSCRIBE/EXECUTE/START/SIGNAL` | security | v0.2 → v0.6 |
| 78 | Seguridad a nivel de fila | `ENABLE ROW LEVEL SECURITY`, `CREATE POLICY` | security, planner | v1.0 |
| 79 | Multi-tenancy | `CREATE TENANT`, `SET TENANT` | security | v1.0 |
| 80 | Enmascaramiento de datos | `CREATE MASK` | security | v1.0 |
| 81 | Auditoría de operaciones | `CREATE AUDIT POLICY` | security | v1.0 |

## XV. Resiliencia

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 82 | Limitación de tasa (rate limiting) | `SET RATE LIMIT (…)` | server | v1.0 |
| 83 | Grupos de recursos y bulkheads | `CREATE RESOURCE GROUP` | server | v1.0 |
| 84 | Prioridad y timeout de consultas | `WITH (priority, timeout)` | executor | v0.3 |
| 85 | Circuit breakers | `SET CIRCUIT BREAKER (…)` | connectors | v0.6 |
| 86 | Backpressure | `SET FLOW CONTROL (…)` | events, protocol | v0.2 |

## XVI. Observabilidad y mantenimiento

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 87 | EXPLAIN / EXPLAIN ANALYZE | `EXPLAIN [ANALYZE]` | planner | v0.1 |
| 88 | EXPLAIN distribuido, de reglas y de streams | `EXPLAIN DISTRIBUTED \| RULESET \| STREAM \| SUBSCRIPTION \| WORKFLOW` | planner, rules, events | v0.3 → v0.6 |
| 89 | Catálogo y métricas vía SQL | `system.*` | telemetry | v0.1 → v1.0 |
| 90 | Mantenimiento y compactación | `ANALYZE`, `VACUUM`, `COMPACT`, `CHECKPOINT` | storage | v0.2 |
| 91 | Migraciones en línea | `WITH (migration='online')`, `CREATE INDEX CONCURRENTLY` | catalog | v1.0 |

## XVII. Respaldos y recuperación

| # | Funcionalidad | Sintaxis de entrada | Crate | Objetivo |
|---:|---|---|---|---|
| 92 | Snapshots | `CREATE SNAPSHOT … OF DATABASE` | storage | v0.4 |
| 93 | Respaldos completos e incrementales | `BACKUP DATABASE … TO 's3://…'` | storage, connectors | v1.0 |
| 94 | Restauración y PITR | `RESTORE DATABASE … AS OF TIMESTAMP` | storage | v1.0 |

## Cobertura por versión

```mermaid
pie title Funcionalidades por versión objetivo (primera entrega, 94 en total)
    "v0.1" : 14
    "v0.2" : 19
    "v0.3" : 16
    "v0.4" : 14
    "v0.5" : 5
    "v0.6" : 11
    "v0.7+" : 6
    "v1.0" : 9
```

> Las funcionalidades entregadas por etapas (por ejemplo #5, #10, #77, #89) se cuentan en su primera entrega.
