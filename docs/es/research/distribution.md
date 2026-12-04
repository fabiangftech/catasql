# Investigación — Distribución, consenso y transacciones entre shards

> Línea de investigación 5 de 5. Pregunta: *¿cómo debería escalar CataSQL más allá de un nodo (v0.5+) sin perder la atomicidad unificada de datos, reglas, eventos y offsets?*

## 1. Librerías de Raft en Rust

| Librería | Estilo | Madurez | Notas |
|---|---|---|---|
| **openraft** (Databend Labs) | Async/Tokio, orientada a eventos, almacenamiento y red intercambiables | Usada por el servicio de metadatos de Databend | El último release encontrado fue 0.9.x (junio de 2025). No hay una 1.0 confirmada. **Verificar en crates.io antes de elegirla.** |
| **raft-rs** (TiKV) | Solo la máquina de estados central; uno mismo provee la I/O | Probada a escala dentro del Multi-Raft de TiKV | Requiere más trabajo de integración, pero está probada en batalla |
| **Restate Bifrost** | "Consenso virtual" centrado en el log (Delos / Flexible Paxos) | En producción en Restate | Diseño de referencia, no un crate reutilizable |

**Regla de decisión:** encapsular el consenso detrás de un trait interno `Replicator` en el crate `cluster`, de modo que la librería pueda reemplazarse. Prototipar con openraft por su ergonomía; recurrir a raft-rs si el mantenimiento de openraft se estanca.

## 2. Multi-Raft y ubicación

Cada shard (rango o bucket de hash) es su propio grupo Raft, como ocurre con las regiones de TiKV o los rangos de CockroachDB. El diseño clave para CataSQL es la **co-ubicación**: las filas de una tabla, las particiones de topics con la misma clave de negocio y las instancias de workflow con esa clave viven todas en el mismo grupo de shard. Así, la mayoría de las transacciones hacen commit en un **único** shard (spec §50 `COLOCATE WITH`).

## 3. Transacciones entre shards

| Protocolo | Mecanismo | Ventajas | Desventajas |
|---|---|---|---|
| **Percolator** (TiKV) | 2PC con un lock primario; column families Lock/Write/Data; oráculo de timestamps central (TSO) | Simple, probado | El TSO es una dependencia central y agrega latencia |
| **Calvin** | Ordena globalmente las *entradas* de las transacciones antes de ejecutarlas de forma determinista | Sin 2PC; replica las entradas | Los conjuntos de lectura y escritura deben conocerse de antemano |
| **Spanner** | Commit-wait con TrueTime | Consistencia externa | Requiere relojes con incertidumbre acotada |
| **CockroachDB** | Timestamps HLC, write intents, **Parallel Commits** (registro STAGING) | Ahorra un round trip de consenso; sin TSO | Complejo; un nodo se apaga a sí mismo si su reloj se desvía más allá del offset máximo |

**HLC** (Kulkarni/Demirbas) es un reloj de 64 bits que preserva la causalidad y se mantiene cercano al tiempo físico.

## Recomendación

1. **v0.5:** Multi-Raft con shards por hash y co-ubicación; **solo transacciones de un único shard** (la spec permite esta restricción).
2. Los timestamps MVCC pasan a ser **HLC** desde el inicio de v0.1, para que la codificación de claves en disco no cambie cuando llegue la distribución (ver [Almacenamiento](/es/architecture/storage.md)).
3. **v0.6+:** escrituras entre shards con intents al estilo CockroachDB, un registro de transacción y parallel commits.
4. Considerar la **ejecución determinista al estilo Calvin** para reglas y pasos de workflow: sus conjuntos de lectura y escritura se conocen después de la compilación.
5. El offset de un topic equivale a la posición en el log replicado de la partición. El fencing token de un consumidor es (Raft term, member epoch).

## Fuentes

- https://gh.hhj520.top/databendlabs/openraft/releases (mirror de la página de releases de openraft) · https://github.com/tikv/tikv
- https://www.cockroachlabs.com/docs/stable/architecture/transaction-layer.md · https://www.cockroachlabs.com/blog/parallel-commits/
- https://www.cs.princeton.edu/courses/archive/fall19/cos418/papers/calvin.pdf · https://www.cse.buffalo.edu//~demirbas/publications/hlc.pdf
- https://restate.dev/blog/the-anatomy-of-a-durable-execution-stack-from-first-principles/
