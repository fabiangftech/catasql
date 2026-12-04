# Decisiones — Architecture Decision Records

Los ADR registran *por qué* CataSQL está construido como está. Cada uno enlaza a la investigación que lo respalda. Un estado cambia solo mediante un nuevo ADR (un ADR se reemplaza, nunca se elimina editándolo).

| ADR | Título | Estado | Investigación |
|---|---|---|---|
| [0001](/es/decisions/0001-rust.md) | Rust + Tokio como lenguaje y runtime | Aceptada | [almacenamiento](/es/research/storage.md) |
| [0002](/es/decisions/0002-storage.md) | fjall detrás de `KvEngine`; MVCC propio con claves con timestamp | Aceptada | [almacenamiento](/es/research/storage.md) |
| [0003](/es/decisions/0003-protocol.md) | Protocolo wire de PostgreSQL mediante pgwire + extensión de streaming | Aceptada | [protocolo](/es/research/protocol.md) |
| [0004](/es/decisions/0004-drivers.md) | Wrappers de drivers sobre drivers PG estándar (sin núcleo FFI) | Aceptada | [protocolo](/es/research/protocol.md) |
| [0005](/es/decisions/0005-events.md) | Keyspace nativo de log de eventos; offsets asignados en el commit | Aceptada | [motores](/es/research/engines.md) |
| [0006](/es/decisions/0006-rules.md) | IR de reglas compilado, tablas de decisión primero, Rete solo cuando se justifique | Aceptada | [motores](/es/research/engines.md) |
| [0007](/es/decisions/0007-workflows.md) | Workflows declarativos como filas MVCC | Aceptada | [motores](/es/research/engines.md) |
| [0008](/es/decisions/0008-testing.md) | Simulación determinista desde v0.1 | Aceptada | [testing](/es/research/testing.md) |
| [0009](/es/decisions/0009-repository.md) | Monorepo con carpetas de una sola palabra | Aceptada | — |
| [0010](/es/decisions/0010-distribution.md) | Multi-Raft detrás de un trait `Replicator`; timestamps HLC desde v0.1 | Propuesta | [distribución](/es/research/distribution.md) |
| [0011](/es/decisions/0011-infra.md) | Pruebas pesadas en EC2 efímeras de AWS administradas con Terraform (`infra/`) | Aceptada | [pruebas](/es/research/testing.md) |
| [0012](/es/decisions/0012-docker.md) | Imágenes Docker como canal de distribución de primera clase (GHCR, distroless, multi-arquitectura) | Aceptada | — |

## Plantilla

```markdown
# ADR NNNN — Título

- Estado: Propuesta | Aceptada | Reemplazada por NNNN
- Fecha: AAAA-MM-DD

## Contexto
## Decisión
## Alternativas consideradas
## Consecuencias
```
