# ADR 0005 — Keyspace nativo de log de eventos; offsets asignados en el commit

- Estado: Aceptada
- Fecha: 2026-12-04

## Contexto
Los eventos deben confirmarse atómicamente junto con los datos, poder consumirse con semántica similar a Kafka y soportar efectos *internos* exactly-once.

## Decisión
- Los topics se almacenan en el keyspace `e|topic|partition|offset`, dentro del mismo lote de escritura que los cambios de filas.
- **Los offsets los asigna el secuenciador de commits**, por lo que son densos y están ordenados por commit.
- Los offsets de los grupos de consumidores son claves versionadas (`o|…`), confirmadas en la transacción del consumidor.
- Un coordinador de grupos al estilo de Kafka KIP-848 (asignación incremental, épocas de generación y de miembro, fencing en cada ACK) y ACK/NACK por mensaje al estilo de JetStream, ack-wait, max-deliver → DLQ.
- Retención mediante borrados por rango.

## Alternativas consideradas
| Opción | Por qué no |
|---|---|
| Tabla outbox + poller | Latencia, huecos en los offsets, un segundo sistema de consumo |
| Embeber Kafka/Redpanda | Sin transacción compartida con los datos de las tablas |
| LISTEN/NOTIFY | Sin durabilidad, ACK ni backpressure |

## Consecuencias
- El secuenciador es un camino crítico. Se somete a benchmarks desde v0.2 y se particiona por shard en v0.5.
- Los consumidores externos son at-least-once y deben deduplicar por `(topic, partition, offset)`.
