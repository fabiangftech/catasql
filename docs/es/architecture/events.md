# Arquitectura — Motor de eventos

## Conceptos

```mermaid
classDiagram
    class Topic {
      id
      name
      partitions: u32
      retention
      compression
      event_schema
    }
    class Partition {
      topic_id
      number
      next_offset
      low_offset
    }
    class Subscription {
      name
      topic_id
      consumer_group
      filter_version
      start_from
      auto_ack
      retry_policy
      flow_control
    }
    class ConsumerGroup {
      id
      generation
      members
    }
    class Member {
      member_id
      member_epoch
      assigned_partitions
      lease_expires_at
    }
    class Offset {
      group
      partition
      committed_offset
    }
    Topic "1" --> "*" Partition
    Topic "1" --> "*" Subscription
    Subscription "1" --> "1" ConsumerGroup
    ConsumerGroup "1" --> "*" Member
    ConsumerGroup "1" --> "*" Offset
```

## Publicación

1. `PUBLISH` (o una regla `AFTER`) valida el payload contra el esquema de eventos del topic (si existe) y calcula `partition = hash(key) % partitions`. Sin clave, la partición se asigna en round-robin por sesión.
2. El evento queda **en buffer** dentro de la transacción. Todavía no tiene offset.
3. En el commit, el secuenciador asigna `offset = next_offset[t,p]++` y escribe `e|t|p|offset` en el mismo batch.
4. Después del fsync, el dispatcher avanza `visible_offset[t,p]` y despierta a los consumidores en espera.

Consecuencias:

- Un evento de una transacción abortada nunca existe.
- Los offsets son densos, sin huecos.
- El orden está garantizado **por partición**, en orden de commit.

## Consumo y confirmación (ACK)

```mermaid
sequenceDiagram
    autonumber
    participant C as Consumidor (miembro m1, epoch 7)
    participant G as Coordinador del grupo
    participant E as events
    participant T as transaction
    C->>G: join(group='inventory-service')
    G-->>C: asignación {p0,p1}, generation 12, epoch 7
    C->>E: CONSUME FROM order_events GROUP … LIMIT 100
    E-->>C: eventos p0[120..219] (en vuelo, plazo de ack = now + ack_wait)
    C->>T: BEGIN · UPDATE stock … · PUBLISH … · ACK p0@219 · COMMIT
    T->>T: validar fencing: (generation 12, epoch 7) sigue siendo dueño de p0
    T-->>C: committed (offset p0=220 almacenado en el mismo batch)
    Note over G: expira el lease de m1 → rebalanceo → generation 13
    C->>T: ACK p1@50 con generation 12
    T-->>C: ERROR CQ011 stale_assignment (fenced)
```

| Propiedad | Regla |
|---|---|
| Progreso | `o|group|topic|partition` se confirma en el mismo batch que los efectos secundarios del consumidor |
| Fencing | Cada ACK lleva `(generation, member_epoch)`. Un token obsoleto se rechaza con `CQ011`. |
| ACK acumulativo | `ACK … OFFSET n` avanza el offset confirmado a `n+1`, pero solo si todos los mensajes anteriores de esa partición ya recibieron ACK o se enviaron a dead-letter. En caso contrario, el ACK se registra en `p` hasta que se cierren los huecos. |
| NACK | Escribe `p|…|offset` con `attempts+1` y `next_delivery_at = now + backoff`. Se crea un timer `k`. |
| Espera de ACK | Los mensajes que siguen en vuelo después de `ack_wait` se vuelven a entregar (al estilo JetStream). |
| Máximo de entregas | Después de `max_attempts`, el evento se copia al `dead_letter_topic` con su id original, correlation id, intentos y motivo, y luego recibe ACK. |
| Auto ack | Solo para `SUBSCRIBE` con `auto_ack = TRUE`. El offset se confirma cuando se entrega el lote (at-most-once para ese lote). |

## Rebalanceo

El rebalanceo sigue el modelo de KIP-848: incremental y dirigido por el coordinador, sin stop-the-world.

```mermaid
stateDiagram-v2
    [*] --> Stable
    Stable --> Reconciling: un miembro se une / sale / expira su lease
    Reconciling --> Revoking: calcular la asignación objetivo
    Revoking --> Assigning: particiones liberadas por el dueño anterior (o expiración del lease)
    Assigning --> Stable: el nuevo dueño confirma la asignación (epoch++)
```

## Filtros

`SUBSCRIBE TO topic WHERE <predicate>` compila el predicado con el compilador de reglas (mismo IR y mismas reglas de determinismo). Los eventos que no coinciden se **omiten y se cuentan como confirmados** para esa suscripción, de modo que el lag nunca se acumula por eventos filtrados. Cuando un filtro cambia, la versión de filtro de la suscripción también cambia, y esa versión se registra en el valor del offset.

## CDC (`CREATE STREAM … ON TABLE`)

Un stream es un conjunto de **hooks AFTER internos** que se agregan a la ruta de escritura de la tabla. En la misma transacción, agregan al topic de destino un evento por cada fila modificada: `{op, txn_id, commit_ts, old?, new?, schema_version}`. Los eventos CDC se distinguen de los eventos de dominio por el header `catasql.kind = 'cdc'`.

## Suscripción SQL con snapshot inicial

```mermaid
sequenceDiagram
    participant C as Cliente
    participant S as Servidor
    C->>S: SUBSCRIBE TO (SELECT …) WITH (snapshot = TRUE)
    S->>S: fijar snapshot en ts0
    S-->>C: filas del snapshot @ ts0
    S->>S: registrar plan delta desde el change log 'c' > ts0
    loop cada commit que afecta las entradas
      S-->>C: delta (+fila / -fila) con commit_ts
    end
    C->>S: checkpoint(commit_ts) — solo suscripciones durables
```

Cuando el checkpoint es más antiguo que la retención del change log, la suscripción falla con `CQ012 snapshot_expired`, y el cliente debe tomar un nuevo snapshot (re-snapshot).

## Resumen de semánticas de entrega

| Ruta | Garantía |
|---|---|
| Publish → topic | Exactly once por transacción confirmada |
| Topic → consumidor dentro de la base de datos (ACK transaccional) | Efectos internos exactly once por (evento, grupo) |
| Topic → consumidor externo (driver) | At-least-once; el cliente deduplica por `(topic, partition, offset)` o por id de evento |
| Topic → webhook / conector | At-least-once con un header `Idempotency-Key` |
