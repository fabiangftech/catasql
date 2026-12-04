# Investigación — Almacenamiento, MVCC, WAL y núcleo transaccional

> Línea de investigación 1 de 5. Pregunta: *¿qué motor de almacenamiento embebido, qué diseño de MVCC y qué codificación de claves permiten que filas, índices, eventos y offsets de consumidores hagan commit en **una sola** escritura atómica?*

## 1. Motores de almacenamiento embebidos en Rust (dic. 2026)

| Motor | Estructura | Transacciones | Durabilidad | Mantenimiento | Licencia | Idoneidad para v0.1 |
|---|---|---|---|---|---|---|
| **fjall 3.1.x** | LSM, un árbol por keyspace, journal compartido | Lecturas sobre snapshot; un solo escritor (serializable) o múltiples escritores optimistas; **batches atómicos entre keyspaces** | Journal a buffers del SO por defecto; `PersistMode::SyncAll` fuerza fsync | Activo, Rust puro | MIT/Apache-2.0 | **Alta**: intensivo en escritura, range deletes para retención, sin toolchain de C++ |
| **redb 5.0** | B+trees copy-on-write (similar a LMDB) | ACID, MVCC, **un solo escritor**, savepoints | Seguro ante caídas; un fsync por commit | Activo, formato estable | MIT/Apache-2.0 | Buena, pero el escritor único y la amplificación del copy-on-write perjudican a los logs con muchos appends |
| **RocksDB** (`rust-rocksdb` 0.54) | LSM (C++) | WriteBatch atómico entre column families; DB transaccionales pesimistas y optimistas | WAL, group commit | El más probado en batalla (TiKV, las primeras versiones de CockroachDB) | Apache-2.0 / GPLv2 | **Respaldo**: build de C++, FFI, enorme superficie de ajuste |
| **LMDB / heed 0.23** | B+tree con mmap | Un escritor, lectores sin bloqueos | Síncrona | Mantenido por Meilisearch | MIT / OpenLDAP | Lecturas rápidas; tamaño de mapa fijo; dependencia de C |
| **SurrealKV 1.4** | LSM + value log | SI, MVCC, OCC, lecturas versionadas | `Eventual` por defecto | Activo; el **formato no está congelado** | Apache-2.0 | Interesante para time travel; riesgo de cambios de formato |
| **sled** | Similar a Bw-tree | Limitadas | — | Aún en 1.0-alpha; su documentación indica que las versiones previas a 1.0 no garantizan el formato en disco | MIT/Apache | **Evitar** |

## 2. Comparación de diseños de MVCC

```mermaid
flowchart LR
    subgraph PG[PostgreSQL]
      A1[Versiones en el heap<br/>xmin/xmax] --> A2[VACUUM, bloat,<br/>xid wraparound]
    end
    subgraph INNO[InnoDB / Oracle]
      B1[Actualización en el lugar] --> B2[Undo log<br/>lectores largos retienen el undo]
    end
    subgraph KV[TiKV / CockroachDB]
      C1["key ‖ ~commit_ts"] --> C2[GC por compactación<br/>bajo el watermark]
    end
```

| Diseño | Ventajas | Desventajas | Veredicto |
|---|---|---|---|
| Versiones en el heap de PostgreSQL | Lecturas simples | VACUUM, bloat, wraparound | No copiar |
| Undo log (InnoDB/Oracle) | Filas actuales compactas | Requiere un motor basado en páginas propio | No para una capa KV |
| **Claves con timestamp (TiKV/CockroachDB)** | Versiones de commit explícitas para CDC, `AS OF`, snapshots; independiente del motor; se mapea a Raft más adelante | GC mediante el watermark de compactación | **Adoptar** |

**No dependemos del MVCC interno del motor**. CDC, time travel, snapshots consistentes de suscripciones y la futura replicación con Raft necesitan valores de `commit_ts` explícitos y deterministas.

## 3. Almacenamiento del log de eventos

| Opción | Ventajas | Desventajas |
|---|---|---|
| Tabla outbox transaccional + poller | Fácil | Latencia de polling; huecos de offset y visibilidad fuera de orden; un segundo sistema desde el cual consumir |
| **Keyspace de log nativo** | Semántica de Kafka en el mismo commit; offsets densos; retención mediante range delete | Debemos diseñar el particionamiento y la retención por nuestra cuenta |

El truco clave es que **los offsets los asigna el commit sequencer, no se asignan al momento de escribir**. Una transacción mantiene sus eventos en un buffer. Al hacer commit, el sequencer lee e incrementa `next_offset[topic, partition]` dentro del mismo batch. Por lo tanto, los offsets son densos y se vuelven visibles en orden de commit, sin huecos del tipo "asignado pero sin commit".

## 4. Lecciones de bases de datos en Rust

| Proyecto | Lección para CataSQL |
|---|---|
| TiKV | Percolator sobre column families de RocksDB, claves con timestamp invertido, Raft por región: la plantilla para el sharding |
| CockroachDB / Pebble | Sufijo de timestamp MVCC, HLC; tener un LSM propio termina compensando |
| SurrealDB | Backends KV intercambiables detrás de un único trait `Transaction`: **copiar esta abstracción desde el primer día** |
| GreptimeDB | Movió su WAL a Kafka porque el WAL embebido no podía atender a múltiples lectores. Esto confirma que el log debe ser una estructura de primera clase con múltiples lectores. |
| RisingWave (Hummock) | MVCC por épocas con GC basado en un low-watermark |
| Neon | tokio-epoll-uring: io_uring dentro de Tokio es posible, pero especializado |
| DataFusion / Arrow | Planificador OLAP maduro y extensible, pero el overhead por consulta es demasiado alto para OLTP puntual. **Opcional para analítica más adelante.** |
| sqlparser-rs 0.62 | El parser SQL de facto, mantenido bajo Apache DataFusion. Extender su dialecto para CataSQL. |

## 5. Runtime asíncrono

- **Tokio** es el estándar del ecosistema (pgwire, tonic, hyper). Todos los motores candidatos hacen I/O síncrona, por lo que se ejecutan en threads dedicados o con `spawn_blocking`.
- **Thread-per-core + io_uring:** Apache Iggy migró de Tokio a **compio** en febrero de 2026. La latencia de cola mejoró entre 32 y 92% (de P99 a P9999) y el throughput de fsync en 18%. El costo fueron panics por `RefCell` a través de await, balanceo de carga manual y pruebas deterministas más difíciles. Descartaron monoio (ralentizaba el desarrollo) y glommio (prácticamente sin mantenimiento).
- **Conclusión:** usar Tokio para v0.1. Mantener la API de almacenamiento síncrona y orientada a batches, para que migrar a thread-per-core más adelante sea posible.

## Recomendación (v0.1)

1. **fjall 3.x** detrás de un trait `KvEngine` (`snapshot`, `scan`, `write_batch(sync)`), con **RocksDB** como respaldo probado y **redb** como alternativa simple.
2. **MVCC propio** con `key ‖ ~commit_ts`, lecturas sobre snapshot en `read_ts`, **OCC con validación en el momento del commit** en un único **commit sequencer**, y **group commit** con fsync por grupo.
3. **Un solo keyspace memcomparable con prefijos de tag.** Filas, índices, eventos, contadores `next_offset` y offsets de consumidores hacen commit en **un solo write batch**. El journal del motor es el WAL en v0.1; más adelante el log de Raft pasa a ser el WAL.
4. Un **keyspace de log de eventos nativo**, no un outbox.
5. **Tokio** + **sqlparser-rs**. Un ejecutor de filas pequeño para OLTP; DataFusion solo más adelante, para analítica.

La estructura concreta se especifica en [Arquitectura → Almacenamiento](/es/architecture/storage.md).

## Preguntas abiertas

- No se abrieron fuentes primarias para Databend, Materialize, CockroachDB/Pebble, el patrón outbox ni openraft. Esos puntos provienen de conocimiento general.
- La licencia del fork `rust-rocksdb` y la versión de RocksDB incluida no aparecían en su página de docs.rs.
- El uso actual de io_uring en producción por parte de Neon no se confirmó más allá de 2024.

## Fuentes

- https://docs.rs/crate/redb/5.0.0 · https://github.com/cberner/redb · https://docs.rs/crate/fjall/latest · https://www.elektormagazine.com/news/fjall-3-0-embedded-storage
- https://docs.rs/crate/surrealkv/latest · https://docs.rs/crate/sled/latest · https://docs.rs/crate/rust-rocksdb/latest · https://docs.rs/crate/heed/latest
- https://tikv.org/deep-dive/distributed-transaction/percolator/ · https://tikv.github.io/sig-transaction/doc/tikv
- https://risingwavelabs.github.io/risingwave/design/state-store-overview.html · https://docs.greptime.com/user-guide/deployments-administration/wal/overview/
- https://iggy.apache.org/blogs/2026/02/27/thread-per-core-io_uring/ · https://github.com/DataDog/glommio
- https://release-catalog.apache.org/datafusion-sqlparser-rs/cle.json
