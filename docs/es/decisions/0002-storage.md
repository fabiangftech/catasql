# ADR 0002 — fjall detrás de `KvEngine`; MVCC propio con claves con timestamp

- Estado: Aceptada
- Fecha: 2026-12-04

## Contexto
Filas, índices, eventos, offsets de consumidores, estado de workflows y timers deben confirmarse en **una única escritura atómica**. CDC, `AS OF`, los snapshots consistentes de suscripciones y la futura replicación con Raft necesitan **versiones de commit explícitas**.

## Decisión
1. Motor de almacenamiento: **fjall 3.x** (LSM en Rust puro, lotes atómicos entre keyspaces, borrados por rango), detrás de un trait `KvEngine` en `crates/storage`.
2. **MVCC propio:** las claves son `user_key ‖ ~commit_ts`, no se usa el MVCC interno del motor y un único **secuenciador de commits** realiza la validación OCC y el group commit.
3. **Una sola disposición de keyspace con prefijo de etiqueta y memcomparable** (ver [Almacenamiento](/es/architecture/storage.md)).
4. Sin WAL separado en v0.1: el journal de fjall es el log. El log de Raft asume ese rol en v0.5.

## Alternativas consideradas
| Opción | Por qué no (por ahora) |
|---|---|
| redb 5 | Un solo escritor + amplificación por copy-on-write en logs de eventos con muchas escrituras de tipo append; se mantiene como alternativa simple |
| RocksDB | Toolchain de C++, FFI, superficie de ajuste; se mantiene como **respaldo** |
| SurrealKV | Formato en disco no congelado |
| sled | Aún en alfa; su documentación no da garantías de formato en disco antes de 1.0 |
| MVCC nativo del motor | Sin versiones de commit explícitas para CDC, viaje en el tiempo ni Raft |
| Heap estilo PostgreSQL + VACUUM | Bloat, wraparound, complejidad |

## Consecuencias
- Un backend en memoria y un backend de disco simulado implementan el mismo trait para pruebas y DST.
- fjall debe superar la aceptación de v0.1 (pruebas de caída más perfiles de pgbench y TPC-C). De lo contrario, se activa el backend de RocksDB.
