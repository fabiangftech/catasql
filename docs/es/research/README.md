# Investigación — Resumen y método

## Método

La investigación se llevó a cabo en **cinco líneas de investigación paralelas**, cada una a cargo de un agente de investigación independiente. A cada agente se le pidió:

1. Verificar el estado del arte actual (a diciembre de 2026) usando fuentes primarias: documentación oficial, crates.io/docs.rs, papers y blogs de ingeniería.
2. Comparar las opciones en una tabla con criterios explícitos.
3. Terminar con una recomendación concreta para CataSQL y la lista de fuentes que consultó.

Luego, los resultados se consolidaron en los [Architecture Decision Records](/es/decisions/).

```mermaid
flowchart LR
    Q[Spec RFC 0001] --> T1[Línea 1<br/>Almacenamiento y MVCC]
    Q --> T2[Línea 2<br/>Protocolo y drivers]
    Q --> T3[Línea 3<br/>Reglas, eventos, workflows]
    Q --> T5[Línea 5<br/>Distribución]
    Q --> T4[Línea 4<br/>Pruebas y benchmarking]
    T1 & T2 & T3 & T4 & T5 --> C[Consolidación]
    C --> ADR[ADRs 0001–0008]
    C --> ARCH[Documentos de arquitectura]
```

> Las líneas 3 y 5 fueron investigadas por el mismo agente y se documentan en dos documentos.

| # | Línea | Documento |
|---|---|---|
| 1 | Motores de almacenamiento, MVCC, codificación de claves, runtime asíncrono | [storage.md](/es/research/storage.md) |
| 2 | Wire protocol de PostgreSQL, JDBC y drivers multilenguaje | [protocol.md](/es/research/protocol.md) |
| 3 | Motores de reglas, logs de eventos, workflows durables, posicionamiento | [engines.md](/es/research/engines.md) |
| 4 | Corrección, simulación, estrés, benchmarks, CI | [testing.md](/es/research/testing.md) |
| 5 | Raft, Multi-Raft, transacciones entre shards, relojes | [distribution.md](/es/research/distribution.md) |

## Hallazgos clave

| Área | Hallazgo | Consecuencia |
|---|---|---|
| Almacenamiento | fjall 3.x (LSM en Rust puro) soporta batches atómicos entre keyspaces y range deletes | Un solo write batch cubre filas, eventos y offsets |
| MVCC | El MVCC interno del motor no puede producir versiones de commit explícitas | MVCC propio: `key ‖ ~commit_ts` + commit sequencer + OCC |
| Eventos | Los offsets asignados en el momento del commit son densos y ordenados | Keyspace de log nativo en lugar de una tabla outbox |
| Protocolo | Ninguna base de datos compatible con PostgreSQL escribe drivers nuevos; certifican, envuelven (wrap) o hacen fork de los existentes | Servidor pgwire + wrappers delgados por lenguaje |
| Streaming | LISTEN/NOTIFY no tiene ACK ni backpressure | `SUBSCRIBE` basado en cursores (v0.x) → streaming copy-both (v1.0) |
| Reglas | La mayoría de las reglas de negocio son tablas de decisión sin estado; Rete solo compensa para joins entre hechos | IR compilado de tablas de decisión + índice de candidatos estilo alpha |
| Workflows | Reproducir (replay) código de usuario (Temporal) causa problemas de determinismo; DBOS demuestra que las filas por paso en la base de datos funcionan | Máquinas de estados declarativas almacenadas como filas MVCC |
| Distribución | La cadencia de releases de openraft es incierta; raft-rs está probado | Consenso detrás de un trait; timestamps HLC desde v0.1 |
| Pruebas | El DST debe diseñarse desde el inicio | Trait `Env` para reloj, disco, red y RNG en v0.1 |
| Runtime | Las ganancias de thread-per-core se dan principalmente en la latencia de cola, con un alto costo de complejidad | Tokio para v0.1 |

## Posicionamiento en una frase

> *Una sola transacción abarca la escritura en la tabla, la publicación del evento, el commit del offset, la decisión de la regla y la transición del workflow.* Ninguno de los productos revisados (Materialize, RisingWave, Redpanda, SurrealDB, Supabase Realtime, KurrentDB, Convex, DBOS) combina las cinco.

## Advertencias

Algunos datos de los informes provienen de resúmenes de búsqueda y están marcados como tales en la sección "Preguntas abiertas" de cada documento. Las cifras de rendimiento de los proveedores son afirmaciones de esos proveedores. Las versiones de las librerías deben volver a verificarse en crates.io antes de fijarlas.
