# ADR 0003 — Protocolo wire de PostgreSQL mediante pgwire + extensión de streaming

- Estado: Aceptada
- Fecha: 2026-12-04

## Contexto
Las aplicaciones, las herramientas (psql, DBeaver, pgbench, go-tpc, BenchBase, SQLancer) y los drivers de todos los lenguajes ya hablan PostgreSQL. Un protocolo propio implicaría reconstruir todo ese ecosistema.

## Decisión
- Implementar **PG wire v3/3.2** con **pgwire** (versión fijada) en `crates/protocol`.
- Reportar `server_version = 16.0 (CataSQL x.y)` y usar los OIDs de tipo reales de PostgreSQL.
- Exponer las funcionalidades de CataSQL primero como **sentencias SQL** (funcionan con cualquier driver), incluido el consumo de topics basado en cursores.
- Agregar una **extensión de streaming copy-both** (flujo basado en créditos, frames de ACK), negociada con `catasql.protocol_version`. Vista previa en v0.6, v1 en v1.0.
- LISTEN/NOTIFY nunca se usa como canal de entrega.

## Alternativas consideradas
| Opción | Por qué no |
|---|---|
| Solo un protocolo binario propio (gRPC/personalizado) | Se pierden psql, BI, ORMs, benchmarks y los drivers estándar |
| Codec escrito a mano sobre `postgres-protocol` | Más trabajo; pgwire ya cubre SCRAM, COPY, extended query y copy-both |
| Protocolo wire de Kafka para los topics | Fuera del alcance de v1. Podría agregarse más adelante como salida. |

## Consecuencias
- Reservar esfuerzo para la emulación de `pg_catalog`/`information_schema` (L3) para v0.3.
- Los cambios de API de pgwire previos a 1.0 se absorben únicamente dentro de `crates/protocol`.
