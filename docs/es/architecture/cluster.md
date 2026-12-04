# Arquitectura — Clúster (v0.5+)

> v0.1–v0.4 son de nodo único. Esta página fija las decisiones que **ya deben dar forma a v0.1**, para que la distribución pueda agregarse más adelante sin reescribirla.

## Decisiones de v0.1 tomadas pensando en el futuro

| Decisión | Por qué |
|---|---|
| `commit_ts` tiene forma de HLC (`physical_ms << 16 \| logical`) | Se convierte en un HLC real entre nodos sin cambiar la codificación de claves |
| Un write batch por transacción | Se convierte en el comando Raft replicado |
| Los offsets de los topics se asignan en el commit | Se convierten en posiciones en el log replicado de la partición |
| Abstracción `Env` (reloj, red) | Permite ejecutar el clúster bajo simulación determinista |
| Trait `Replicator` | Permite intercambiar openraft y raft-rs |

## Topología

```mermaid
flowchart TB
    LB[Balanceador de carga] --> RT1[Nodo router]
    LB --> RT2[Nodo router]
    RT1 & RT2 --> META[(Grupo Raft de metadatos<br/>catálogo · placement · mapa de shards)]
    RT1 & RT2 --> SA[Grupo de shard A<br/>líder + 2 followers]
    RT1 & RT2 --> SB[Grupo de shard B]
    RT1 & RT2 --> SC[Grupo de shard C]
    subgraph REPA[Réplicas del grupo de shard A]
      A1[(A líder)] --- A2[(A follower)] --- A3[(A follower)]
    end
    SA -.- REPA
```

- **Shard** = un bucket por hash o por rango de una clave de distribución. Cada shard es un grupo Raft (Multi-Raft).
- **Co-ubicación**: las tablas y los topics declarados con `COLOCATE WITH` comparten la misma función de sharding. Las filas de una clave, su partición de topic y sus instancias de workflow viven todas en el mismo grupo.
- **Tablas replicadas** (`DISTRIBUTE BY REPLICATION`) se copian a todos los nodos, con una versión de réplica y una política de lectura.

## Ruta de escritura (un solo shard)

```mermaid
sequenceDiagram
    participant C as Cliente
    participant R as Router
    participant L as Líder del shard
    participant F as Followers
    C->>R: UPDATE customer_transactions WHERE customer_id = X
    R->>R: shard = hash(X) → grupo B
    R->>L: reenviar
    L->>L: ejecutar + validación OCC (secuenciador local)
    L->>F: append del batch (Raft)
    F-->>L: ack (quórum)
    L->>L: aplicar batch en fjall, visible_ts++
    L-->>R: committed(commit_ts)
    R-->>C: OK
```

## Transacciones entre shards (v0.6+)

El plan sigue el modelo de CockroachDB: write intents, un registro de transacción en un shard coordinador y **parallel commits**. Hasta que esto se verifique con Jepsen, las transacciones que tocan más de un shard fallan con `CQ040 multi_shard_not_supported`.

**Opcional (investigación):** ejecución determinista al estilo Calvin para reglas y pasos de workflow, cuyos conjuntos de lectura y escritura se conocen después de la compilación.

## Lecturas

| Consistencia | Atendida por | Mecanismo |
|---|---|---|
| `strong` | Líder | Leader lease + read index |
| `bounded_staleness` | Cualquier réplica con `applied_ts ≥ now − max_staleness` | En caso contrario, `fallback = 'leader'` o error `CQ041` |
| `eventual` | Cualquier réplica | Nunca una lectura sucia: solo son visibles los batches confirmados y aplicados |

## Rebalanceo y failover

- Los shards se mueven agregando un learner, poniéndolo al día, transfiriendo el liderazgo y luego eliminando la réplica anterior. Los movimientos se limitan (`throttle = '100 MB/s'`).
- Los terms de Raft más los leader leases impiden que dos líderes hagan commit al mismo tiempo. El token de fencing del consumidor pasa a ser `(raft_term, generation, member_epoch)`.
- Un nodo se detiene a sí mismo si su reloj se desvía más allá de `max_clock_offset` (por defecto 500 ms).
