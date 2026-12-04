# Investigación — Pruebas, estrés, benchmarking y CI

> Línea de investigación 4 de 5. Pregunta: *¿cómo demuestran las bases de datos serias su corrección, durabilidad y rendimiento, y cuáles de esas técnicas debería adoptar CataSQL desde el primer día?*

## 1. Herramientas de corrección

| Herramienta | Qué encuentra | Quién la usa | Uso en CataSQL |
|---|---|---|---|
| **sqllogictest-rs** (archivos golden `.slt`) | Resultados de consultas incorrectos, regresiones | DataFusion, Databend, RisingWave, iceberg-rust | Suite principal de regresión SQL. Implementar `AsyncDB` tanto **embebido** como **sobre el wire**, para que un mismo corpus pruebe ambas rutas. Agregar registros personalizados para `PUBLISH`, `CONSUME`, `ACK`, `EVALUATE` y workflows. |
| **SQLancer** (oráculos TLP, NoREC, PQS) | Bugs lógicos en el optimizador y el ejecutor | Encontró cientos de bugs en SQLite, PostgreSQL, TiDB… | Escribir un provider de CataSQL (Java, sobre JDBC) basado en el provider de PostgreSQL. Comenzar con TLP + NoREC. PQS es el más costoso de implementar y su README lo marca como sin mantenimiento. |
| Máquinas de estados de **proptest** | Divergencias respecto de un modelo de referencia | Ampliamente usado en Rust | Comparar el comportamiento de MVCC con un modelo `BTreeMap` + ejecutor serial. Verificar que el ACK sea idempotente y que el replay de workflows sea determinista. |
| **cargo-fuzz / AFL++** | Caídas y panics ante entradas malformadas | La mayoría de las bases de datos en Rust | Objetivos de fuzzing: parser SQL, decodificador del wire, decodificadores de claves/WAL, DSL de reglas, definiciones de workflows. |
| **loom** | Todos los entrelazamientos de estructuras concurrentes pequeñas | tokio | Latches, colas lock-free, GC por épocas. |
| **shuttle** | Planificaciones aleatorias (PCT), reproducibles | AWS | Componentes concurrentes más grandes (lock manager, dispatcher de suscripciones). |
| **Miri** | Comportamiento indefinido en `unsafe` | Ecosistema Rust | Ejecución nightly sobre el código del buffer pool y del layout de páginas. |

## 2. Deterministic simulation testing (DST)

FoundationDB estableció el patrón: todo el clúster se ejecuta en un solo thread sobre una red, un disco y un reloj simulados, con fallas inyectadas. Cada falla se reproduce a partir de una **semilla (seed)**. El VOPR de TigerBeetle aplica la misma idea; es determinista a partir de seed + commit y además corrompe lecturas y escrituras de disco.

| Opción | Tipo | Notas |
|---|---|---|
| **madsim** | Reemplazo directo de tokio (`cfg(madsim)`) | Usado por RisingWave. `MADSIM_TEST_CHECK_DETERMINISTIC=1` vuelve a ejecutar una seed para demostrar que es determinista. |
| **turmoil** | Simulación de hosts y red de tokio-rs | Particiones y reparación. Sistema de archivos simulado detrás de `unstable-fs`. |
| **Antithesis** | Hipervisor determinista comercial | Ejecuta contenedores sin modificar de forma determinista. etcd lo usó. Encaja más adelante, una vez que exista Raft. |

**Consecuencia de diseño (adoptada):** cada fuente de no determinismo se ubica detrás de un trait que el runtime inyecta:

```rust
pub trait Clock: Send + Sync { fn now(&self) -> Timestamp; fn sleep(&self, d: Duration) -> Sleep; }
pub trait Disk: Send + Sync { /* open, write_at, fsync, rename, read_at */ }
pub trait Transport: Send + Sync { /* connect, send, recv */ }
pub struct Env { pub clock: Arc<dyn Clock>, pub disk: Arc<dyn Disk>, pub net: Arc<dyn Transport>, pub rng: SeededRng }
```

La regla `disallowed-methods` de Clippy prohíbe `std::time::Instant::now`, `rand::thread_rng` y `tokio::fs` fuera de los adaptadores de runtime de `core`. El disco simulado pierde los datos no sincronizados ante una caída simulada, y también modela escrituras parciales (torn writes) y errores de fsync.

## 3. Aislamiento, consistencia y recuperación ante caídas

- **Hermitage** es un conjunto de entrelazamientos guionizados de dos sesiones, uno por anomalía (G0, G1a/b/c, OTV, PMP, P4 lost update, G-single, G2-item, G2). Portarlo a un runner multiconexión y **publicar la matriz de anomalías** que CataSQL garantiza en cada nivel de aislamiento.
- **Jepsen + Elle** inyectan particiones, terminación de procesos, pausas y desfase de relojes. Elle revisa los historiales de transacciones registrados en busca de anomalías de Adya. El análisis de Jepsen sobre MySQL 8.0.34 (G2-item y lost update bajo Repeatable Read) muestra el tipo de bug que esto encuentra. Ejecutarlo primero en el nodo único y luego en el clúster Raft.
- **Pruebas de caída:**
  1. Un loop de `kill -9` bajo carga, verificado contra un log del lado del cliente con los commits confirmados.
  2. **LazyFS** (FUSE, VLDB 2024, integrado en Jepsen) descarta los datos que se escribieron pero nunca se sincronizaron con fsync.
  3. **dm-flakey / dm-error** hacen que la I/O falle o se descarte. Política: **una falla de fsync es fatal**: panic y luego recuperación desde el log (la lección del "fsyncgate" de PostgreSQL).
  4. **ALICE** (OSDI'14) es una checklist de supuestos sobre el orden de rename/fsync.

## 4. Benchmarks y estrés

| Área | Herramienta | Requisito |
|---|---|---|
| OLTP | go-tpc (`-d postgres`), BenchBase (JDBC: TPC-C, YCSB, TATP, SmallBank) | Compatibilidad con el wire de PG |
| Carga simple | pgbench, sysbench (driver pgsql) | Compatibilidad con el wire de PG |
| Clave-valor | YCSB / go-ycsb (workloads A–F) | Driver |
| Streaming | OpenMessaging Benchmark (OMB) | Un driver OMB de CataSQL, para medir la latencia publish→ACK frente a Kafka y Pulsar |
| API / soak | k6 | Endpoints HTTP (admin, webhooks) |
| Micro | criterion o divan (conteo de asignaciones), opcionalmente CodSpeed | Dentro de cada crate |

**Reglas de reporte:**

- Registrar el hardware: CPU, RAM, modelo de disco y latencia de fsync, sistema de archivos, kernel, tipo de instancia.
- Registrar el build: SHA de git, flags de compilación y configuración.
- Hacer primero un calentamiento, luego ejecutar ventanas fijas, al menos 3 ejecuciones, y reportar la varianza.
- Reportar el throughput junto con p50, p95, p99, p99.9 y máximo a partir de **histogramas HDR**.
- Usar carga **open-loop** (tasa constante) para evitar la omisión coordinada (coordinated omission).
- Almacenar los resultados crudos como JSON junto al commit.
- No ejecutar macro benchmarks en runners de CI compartidos.

## 5. Conformidad de drivers

Mantener un corpus neutral respecto del lenguaje en `tests/conformance/` (YAML), al estilo del unified test format de MongoDB. Cada caso enumera la preparación, las operaciones (consulta, prepare/bind, transacciones, subscribe, ACK/NACK, reentrega, cancelación, round-trips de tipos) y los resultados o códigos SQLSTATE esperados. Un pequeño runner en cada driver ejecuta el corpus. **Testcontainers** levanta la imagen del servidor construida a partir del PR.

## 6. CI (GitHub Actions)

| Cadencia | Jobs |
|---|---|
| Cada PR | fmt, clippy `-D warnings`, `cargo-deny`, `cargo-audit`, `cargo nextest` (Linux + macOS, stable + MSRV), doctests, slt + Hermitage, ~100 seeds de DST, loom/shuttle, `cargo llvm-cov`, matriz de drivers, diff de criterion contra `main` |
| Nightly | Barridos largos de DST, cargo-fuzz (con tiempo acotado por objetivo), Miri, SQLancer (~1 h), loops de kill -9 + LazyFS, macro benchmarks de 30–60 min en runners self-hosted. Las fallas abren un issue con la seed. |
| Semanal / pre-release | Jepsen + Elle, soak de 24 h, reporte completo de TPC-C / YCSB / OMB |

## Recomendación

1. Construir la abstracción `Env` (reloj, disco, red, RNG) en **v0.1**. Agregarla más tarde implica una reescritura.
2. Usar sqllogictest-rs + Hermitage como base de corrección desde el primer SELECT.
3. Hablar el wire protocol de PG temprano, para que pgbench, go-tpc, BenchBase y SQLancer funcionen sin costo adicional.
4. Tratar las pruebas de caída (kill -9, LazyFS) como parte de la "Definition of Done" de **v0.1**.

Consulta el plan resultante en [Estrategia de pruebas](/es/testing/).

## Preguntas abiertas

- No se confirmó la lista actual de bases de datos soportadas por SQLancer.
- No se confirmó si LazyFS puede hacer que el propio `fsync` devuelva errores. Para eso, usar dm-flakey/dm-error.
- No se revisaron los últimos releases de go-tpc ni de BenchBase.

## Fuentes

- https://github.com/risinglightdb/sqllogictest-rs · https://docs.rs/datafusion-sqllogictest · https://databend.com/blog/tags/sqllogictest
- https://github.com/sqlancer/sqlancer · https://arxiv.org/html/2503.21424v1
- https://github.com/awslabs/shuttle · https://github.com/madsim-rs/madsim · https://docs.rs/crate/turmoil/0.7.2/source/README.md
- https://docs.tigerbeetle.com/about/vopr · https://tigerbeetle.com/blog/2026-08-20-protocol-aware-dst
- https://antithesis.com/resources/deterministic_simulation_testing/ · https://www.cncf.io/blog/2025/09/25/autonomous-testing-of-etcds-robustness/
- https://github.com/ept/hermitage · https://jepsen.io/analyses/mysql-8.0.34 · https://arxiv.org/abs/2003.10554
- https://www.vldb.org/pvldb/vol17/p3017-ramos.pdf · https://jepsen-io.github.io/jepsen/jepsen.lazyfs.html · https://jepsen.io/analyses/nats-2.12.1
- https://usenix.org/node/186195 · https://github.com/pingcap/go-tpc · https://www.github.com/cmu-db/benchbase
- https://openmessaging.cloud/docs/benchmarks/ · https://github.com/nvzqz/divan · https://github.com/taiki-e/install-action
- https://java.testcontainers.org/features/startup_and_waits/ · https://node.testcontainers.org/features/wait-strategies/ · https://pkg.go.dev/github.com/testcontainers/testcontainers-go/wait
