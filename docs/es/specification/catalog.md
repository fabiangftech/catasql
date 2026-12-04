# Especificación — Catálogo del sistema

## `system.*` (vistas nativas de CataSQL, de solo lectura)

| Tabla | Contenido | Objetivo |
|---|---|---|
| `system.nodes` | Nodos, roles, salud | v0.1 (una fila) |
| `system.connections` | Sesiones, usuario, tenant, estado, sentencia actual | v0.1 |
| `system.transactions` | Transacciones activas, `read_ts`, antigüedad, aislamiento | v0.1 |
| `system.transaction_metrics` | Commits, aborts por causa, reintentos, tamaño del group commit, latencia de fsync | v0.1 |
| `system.query_metrics` | Histogramas de latencia, throughput, errores por huella (fingerprint) de sentencia | v0.1 |
| `system.storage` | Tamaño por keyspace, niveles LSM, backlog de compactación, tiers | v0.1 |
| `system.locks` | Locks explícitos y procesos en espera | v0.2 |
| `system.topics` | Particiones, `low_offset`/`next_offset`, tamaño, retención | v0.2 |
| `system.consumer_lag` | Por (topic, grupo, partición): offset confirmado, lag, en vuelo, antigüedad del más antiguo sin ACK | v0.2 |
| `system.subscriptions` | Estado, versión del filtro, miembros, generación | v0.2 |
| `system.rules` | Rulesets, versiones, hashes, indicador de activo | v0.3 |
| `system.rule_metrics` | Candidatos, aciertos, tiempo de evaluación por regla | v0.3 |
| `system.rule_decisions` | Traza de decisiones (cuando el tracing está habilitado) | v0.3 |
| `system.causality` | Aristas: evento → regla → transacción → evento | v0.4 |
| `system.shards` / `system.replication` | Ubicación, líderes, quórum, lag de aplicación | v0.5 |
| `system.jobs` | Programaciones, ejecuciones, timers | v0.6 |
| `system.workflows` | Instancias por estado, fallas, timers | v0.6 |
| `system.audit` | Operaciones auditadas | v1.0 |

## Emulación de `pg_catalog` / `information_schema`

Estas vistas permiten que funcionen los drivers, ORM e IDE estándar. Son **vistas sobre el catálogo de CataSQL**, no un almacenamiento separado.

| Vista | Requerida por | Objetivo |
|---|---|---|
| `pg_type`, `pg_namespace` | Todos los drivers: introspección de tipos, arrays | v0.1 |
| `pg_class`, `pg_attribute`, `pg_index` | ORM, `DatabaseMetaData`, psql `\d` | v0.2 |
| `pg_proc`, `pg_range`, `pg_enum` | Metadatos de asyncpg, Npgsql, pgjdbc | v0.3 |
| `pg_settings`, `pg_database`, `pg_roles` | IDE (DBeaver, DataGrip) | v0.3 |
| `information_schema.tables/columns/…` | ORM, herramientas de migración | v0.3 |

Los OID de tipo son los OID reales de PostgreSQL (`bool`=16, `int8`=20, `text`=25, `numeric`=1700, `uuid`=2950, `jsonb`=3802, `timestamptz`=1184…). Los tipos exclusivos de CataSQL viajan como:

| Tipo CataSQL | Tipo en el wire |
|---|---|
| `VECTOR(n)` | `text` (`'[0.1,0.2,…]'`), en binario como `float4[]` |
| Sobre (envelope) del evento | `jsonb` |
| Traza de reglas | `jsonb` |
