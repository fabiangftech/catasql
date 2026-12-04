# Roadmap — Versiones e hitos

> No hay fechas comprometidas. Una versión se publica cuando se cumplen sus **criterios de salida**. Los fundamentos de seguridad y la recuperación ante caídas forman parte de v0.1; no se posponen.

```mermaid
flowchart LR
    V01[v0.1<br/>Núcleo relacional] --> V02[v0.2<br/>Motor de eventos] --> V03[v0.3<br/>Motor de reglas] --> V04[v0.4<br/>Temporal y simulación]
    V04 --> V05[v0.5<br/>Distribución] --> V06[v0.6<br/>Workflows e integraciones] --> V07[v0.7+<br/>Avanzado] --> V10[v1.0<br/>Producción]
```

## v0.1 — Núcleo relacional (nodo único)

| Eje | Entregables |
|---|---|
| Motor | `core` (`Env`), `storage` (fjall + codec de claves), `transaction` (MVCC, secuenciador, OCC, group commit), `catalog`, `parser`, `planner`, `executor` |
| SQL | DDL, CRUD, PK/UNIQUE/NOT NULL/CHECK, índices B-tree, joins, agregaciones, `EXPLAIN` |
| Protocolo | pgwire, SCRAM, TLS, extended query, portals, cancelación; `pg_type`/`pg_namespace` |
| Seguridad | Roles, `GRANT`/`REVOKE` sobre tablas |
| Drivers | Drivers estándar certificados (L1). Esqueletos de wrappers en `drivers/*` con passthrough de SQL |
| Testing | L0–L6, `stress/crash` kill -9 + LazyFS |
| Empaquetado | Imagen Docker multi-arquitectura en GHCR (`deploy/docker/`), binarios de release |

**Criterios de salida:** el corpus central de sqllogictest pasa, la matriz Hermitage coincide con la documentada, no se pierde ningún commit confirmado en 10k ciclos de caída y pgbench se ejecuta.

## v0.2 — Motor de eventos

Topics, `PUBLISH`, suscripciones, `CONSUME`/`ACK`/`NACK`, fencing, reintento/DLQ, replay, CDC, `BEGIN EVENT TRANSACTION`, claves de idempotencia, `IF VERSION`, `FOR UPDATE`, `COPY`, compresión.
Drivers: `publish`/`subscribe`/`ack` en modo cursor en todos los wrappers.

**Criterios de salida:** la carga Jepsen `queue` pasa en un nodo único con fallas de tipo kill; la conformidad de drivers `topics/` está en verde en todos los lenguajes.

## v0.3 — Motor de reglas

Rulesets, estrategias, reglas de validación/transformación/posteriores, reglas reactivas a eventos, tablas de decisión, versionado, `EXPLAIN RULESET`, registro de esquemas de eventos, JSONB, funciones SQL, `pg_catalog` L3.

**Criterios de salida:** pasan las pruebas de propiedades de determinismo, se aplican los límites de ciclos y de presupuesto, y se reporta el benchmark `rules-bulk`.

## v0.4 — Temporal y simulación

`AS OF`, historial, causalidad, `RESTORE ROWS`, `BEGIN SIMULATION`, `COMPARE RULESET`, suscripciones SQL con snapshot, reglas de agregación, evaluación masiva, particionamiento, TTL, snapshots.

## v0.5 — Distribución

Multi-Raft, sharding por hash, co-ubicación, tablas replicadas, router, lecturas con bounded staleness, rebalanceo. **Solo transacciones de un único shard.**

**Criterios de salida:** las cargas Jepsen `append`, `bank` y `queue` pasan con particiones y desfase de reloj.

## v0.6 — Workflows e integraciones

Workflows (estados, transiciones, timers, señales, sagas), scheduler y jobs, eventos diferidos, webhooks, conectores Kafka/PG-CDC, circuit breakers, políticas de ubicación, transacciones entre shards (experimental). **Vista previa de la extensión de streaming** en los drivers.

## v0.7+ — Capacidades avanzadas

Vistas materializadas incrementales, branching, vector/HNSW, búsqueda de texto completo, niveles de almacenamiento, columnar, UDFs en WASM.

## v1.0 — Producción

RLS, tenants, enmascaramiento, auditoría, límites de tasa, grupos de recursos, migraciones en línea, backups/PITR, **extensión de streaming v1 en todos los drivers**, un driver de DBeaver publicado, un reporte de benchmark completo y un soak de 24 h.

## Prioridades de diferenciación

1. Atomicidad entre datos, reglas, eventos y ACK.
2. Motor de reglas nativo, tipado, compilado y versionado.
3. Suscripciones persistentes y consumidores escalables.
4. Simulación, explicabilidad y causalidad.
5. Lecturas MVCC y consistencia configurable.
6. Workflows durables en la misma plataforma.
