# ADR 0010 — Multi-Raft detrás de un trait `Replicator`; timestamps HLC desde v0.1

- Estado: Propuesta
- Fecha: 2026-12-04

## Contexto
La distribución llega en v0.5. Las decisiones tomadas en v0.1 (timestamps, lotes, offsets) determinan si se puede agregar sin reescribir la capa de almacenamiento.

## Decisión
- `commit_ts` tiene forma de HLC desde v0.1.
- El lote de escritura de la transacción es la unidad de replicación.
- El consenso queda detrás de un trait `Replicator` en `crates/cluster`. Prototipar con **openraft** y recurrir a **raft-rs** si el ritmo de mantenimiento de openraft (ningún release confirmado después de 0.9.x, junio de 2025) resulta preocupante.
- Sharding por hash con co-ubicación. **Transacciones de un único shard** en v0.5. Entre shards mediante intents y parallel commits (estilo CockroachDB) en v0.6+.

## Preguntas abiertas
- Elección final entre openraft y raft-rs (spike en v0.4).
- Ejecución determinista al estilo de Calvin para reglas y pasos de workflows (investigación).
