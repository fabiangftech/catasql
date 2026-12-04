# ADR 0007 — Workflows declarativos almacenados como filas MVCC

- Estado: Aceptada
- Fecha: 2026-12-04

## Contexto
Los workflows pueden durar días, deben sobrevivir a reinicios y deben aplicar cada paso atómicamente junto con datos, eventos y timers.

## Decisión
- Los workflows son **máquinas de estados declarativas** (`CREATE WORKFLOW … STATES … TRANSITION …`), almacenadas como objetos versionados del catálogo.
- El estado de la instancia, el inbox de deduplicación, los timers y el journal de pasos son claves MVCC comunes. **Un paso = una transacción**.
- OCC sobre la clave de la instancia resuelve las carreras entre señales y timeouts.
- Los efectos externos pasan únicamente por eventos y conectores, con claves de idempotencia.

## Alternativas consideradas
| Opción | Por qué no |
|---|---|
| Replay de código al estilo de Temporal | Carga de determinismo sobre los usuarios; clúster separado |
| Embeber Restate | Runtime separado; sin transacción compartida con las tablas |
| Biblioteca al estilo de DBOS | Del lado de la biblioteca, no disponible para usuarios de SQL; se adopta la idea de una fila por paso |

## Consecuencias
- La lógica de los workflows se limita a SQL, reglas y eventos (sin código de propósito general en v1). Más adelante podrían considerarse pasos en WASM.
