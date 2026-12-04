# Especificación — Garantías

## Atomicidad

| Garantía | Enunciado |
|---|---|
| Commit unificado | Filas, índices, catálogo, eventos, offsets/ACK, estado de workflows, timers, claves de idempotencia y auditoría comparten **un único** commit |
| Sin eventos fantasma | Un evento de una transacción sin commit o abortada nunca es visible ni se entrega |
| Éxito durable | El cliente recibe éxito solo después de que el commit es durable según la política de `durability` configurada (por defecto: fsync) |
| Caída antes del commit | La transacción nunca ocurrió. Las reglas reactivas a eventos o los pasos de workflow pueden volver a ejecutarse. |
| Caída después del commit | Un ACK duplicado no vuelve a aplicar los efectos internos |

## Aislamiento

Consulta la matriz de anomalías de aislamiento en [Transacciones](/es/architecture/transactions.md). El aislamiento por defecto es `READ COMMITTED`, como en PostgreSQL.

## Consistencia de lectura

| Política | Promesa |
|---|---|
| `committed` (por defecto) | La lectura ve solo datos con commit, en un snapshot |
| `strong` | Lectura linealizable (líder + read index en el clúster) |
| `bounded_staleness` | Los datos tienen como máximo `max_staleness` de antigüedad; si no, se aplica el `fallback` o la lectura falla con `CQ041` |
| `eventual` | Datos con commit, posiblemente desactualizados; **nunca** una lectura sucia |

Una política de tabla más débil **no puede** debilitar una transacción más estricta sin autorización.

## Entrega de eventos

| Camino | Semántica |
|---|---|
| Publicación | Exactamente una vez por transacción con commit |
| Orden | Por partición, en orden de commit. Sin orden global. |
| Consumidores dentro de la base de datos (ACK transaccional) | Efectos exactamente una vez por (evento, grupo) |
| Consumidores externos | Al menos una vez (at-least-once). Clave de deduplicación: `(topic, partition, offset)` o `event_id`. |
| Webhooks y conectores | Al menos una vez, con un `Idempotency-Key` |
| Retención | Los eventos que superan su retención desaparecen. Leerlos produce `CQ010 offset_expired`. |

## Reglas

| Propiedad | Garantía |
|---|---|
| Determinismo | Mismas entradas + mismo hash de versión + mismo instante de evaluación = misma salida |
| Orden | `(priority DESC, rule_id ASC)` |
| Fijación de versión | Una transacción usa las versiones de reglas que estaban activas en su `read_ts` |
| Ejecución acotada | Se aplican presupuestos de activaciones, profundidad y tiempo |
| Sin I/O externo | Las reglas solo pueden publicar eventos; nunca hacen llamadas externas |

## Workflows

| Propiedad | Garantía |
|---|---|
| Atomicidad del paso | La entrada, el cambio de estado, los efectos SQL, los eventos de salida, los timers y el commit del offset se confirman juntos |
| Transición única | Entre señales y timeouts concurrentes para el mismo estado esperado, solo uno hace commit |
| Señales duplicadas | Se deduplican por `event_id` |
| Timers durables | Sobreviven a reinicios y se disparan efectivamente como máximo una vez |
| Efectos externos | Al menos una vez vía eventos; las sagas compensan de forma lógica, no mágica |

## No garantías (explícitas)

- No hay ACID global entre CataSQL y sistemas externos (Kafka, PostgreSQL, servicios HTTP).
- No hay entrega exactamente una vez a través de la red.
- En v0.5 no hay transacciones multi-shard (fallan con `CQ040`).
- Los objetivos de rendimiento no son garantías (ver [Roadmap](/es/roadmap/)).
