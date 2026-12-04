# Repositorio — Estructura y rutas

## La regla de carpetas de una sola palabra

> **Toda carpeta se nombra con una sola palabra en inglés y en minúsculas.** Sin guiones, sin guiones bajos, sin camelCase: `core`, `storage`, `events`, `java`, `typescript`, `integration`, `stress`.

Por qué: el nombre de una carpeta dice *qué es* de un vistazo, las rutas se mantienen cortas y fáciles de buscar con grep, y los mismos nombres se repiten en los crates de Rust, los drivers, los tests y la documentación.

| Permitido | No permitido |
|---|---|
| `crates/storage` | `crates/cata-storage`, `crates/storage_engine` |
| `drivers/typescript` | `drivers/node-client`, `drivers/ts` |
| `tests/integration` | `tests/integration-tests`, `tests/it` |
| `stress/crash` | `stress/kill9` |

Los *archivos* no tienen restricción (`0001-rust.md`, `Cargo.toml`, `key_codec.rs` están bien). Los *nombres de paquetes* en los registros mantienen sus convenciones habituales (`catasql-storage`, `@catasql/client`, `io.catasql:catasql-jdbc`).

## Árbol del monorepo

```text
catasql/
├── Cargo.toml                  # workspace de Rust
├── rust-toolchain.toml
├── deny.toml                   # cargo-deny: licencias, advisories
├── crates/                     # motor en Rust (un crate por carpeta)
│   ├── core/                   # catasql-core: valores, tipos, errores, ids, Env (clock/disk/net/rng)
│   ├── parser/                 # catasql-parser: sqlparser-rs + dialecto CataSQL → AST
│   ├── catalog/                # catasql-catalog: metadatos transaccionales
│   ├── planner/                # catasql-planner: binder, planes lógicos y físicos
│   ├── executor/               # catasql-executor: ejecutor de filas, operadores
│   ├── storage/                # catasql-storage: trait KvEngine, backend fjall, codec de claves
│   ├── transaction/            # catasql-transaction: MVCC, secuenciador de commits, OCC, GC
│   ├── events/                 # catasql-events: topics, particiones, grupos, ACK, DLQ, CDC
│   ├── rules/                  # catasql-rules
│   │   └── src/{compiler,matcher,evaluator,registry,simulator}/
│   ├── temporal/               # catasql-temporal: historial, AS OF, causalidad
│   ├── workflows/              # catasql-workflows: máquinas de estado, timers, sagas
│   ├── scheduler/              # catasql-scheduler: jobs, entrega diferida
│   ├── connectors/             # catasql-connectors: webhooks, sink de Kafka, CDC de PG
│   ├── security/               # catasql-security: authn, authz, RLS, enmascaramiento, auditoría
│   ├── cluster/                # catasql-cluster: router, Raft, ubicación (v0.5)
│   ├── telemetry/              # catasql-telemetry: OpenTelemetry, tablas system.*
│   ├── protocol/               # catasql-protocol: handlers de pgwire + extensión de streaming
│   ├── server/                 # catasql-server: binario `catasqld`
│   ├── client/                 # catasql-client: driver de Rust
│   └── cli/                    # catasql-cli: binario `catasql`
├── drivers/                    # módulos cliente para otros lenguajes
│   ├── java/                   # Maven: io.catasql:catasql-jdbc
│   ├── typescript/             # npm: @catasql/client
│   ├── python/                 # PyPI: catasql
│   ├── go/                     # módulo github.com/<org>/catasql/drivers/go
│   └── dotnet/                 # NuGet: CataSQL.Client (después de v1.0)
├── tests/
│   ├── integration/            # tests end-to-end en Rust (embebido + wire)
│   ├── logic/                  # corpus .slt de sqllogictest
│   ├── isolation/              # scripts de anomalías al estilo Hermitage
│   ├── conformance/            # corpus de drivers independiente del lenguaje (YAML)
│   ├── simulation/             # simulación determinista (madsim/turmoil)
│   └── fuzz/                   # targets y corpus de cargo-fuzz
├── stress/
│   ├── crash/                  # bucles kill -9, LazyFS, dm-flakey
│   ├── jepsen/                 # Jepsen + Elle (Clojure)
│   └── soak/                   # cargas mixtas de larga duración
├── benchmarks/
│   ├── tpcc/                   # configuraciones de go-tpc / BenchBase
│   ├── ycsb/                   # cargas de go-ycsb
│   ├── streaming/              # driver de OpenMessaging Benchmark
│   └── reports/                # resultados JSON + histogramas HDR por commit
├── examples/                   # ejemplos ejecutables (sql, java, typescript…)
├── deploy/
│   ├── docker/                 # Dockerfile, documentación del entrypoint (ADR 0012)
│   └── helm/
├── infra/                      # Terraform: máquinas de prueba EC2 efímeras en AWS (modules/, stacks/, scripts/, images/)
├── tools/                      # automatización de desarrollo estilo xtask
└── docs/                       # esta documentación (docsify, en/es)
```

## Referencia rápida de rutas

| Quieres… | Ruta |
|---|---|
| Cambiar cómo se codifican las claves | `crates/storage/src/codec/` |
| Cambiar la lógica de commit o de conflictos | `crates/transaction/src/sequencer/` |
| Agregar una sentencia de CataSQL | `crates/parser/src/dialect/` → `crates/planner/` → `crates/executor/` |
| Agregar una estrategia de reglas | `crates/rules/src/evaluator/` |
| Cambiar la extensión de streaming del wire | `crates/protocol/src/streaming/` + [protocol/streaming](/es/protocol/streaming.md) |
| Agregar una funcionalidad JDBC | `drivers/java/jdbc/src/main/java/io/catasql/jdbc/` |
| Agregar un test de regresión SQL | `tests/logic/<area>/*.slt` |
| Agregar un caso de conformidad de drivers | `tests/conformance/cases/*.yaml` |
| Agregar un escenario de estrés | `stress/soak/` o `stress/crash/` |
| Cambiar las máquinas de prueba en AWS | `infra/modules/` o `infra/stacks/<stack>/` + [Infraestructura](/es/infra/) |

## Grafo de dependencias entre crates

```mermaid
flowchart BT
    core
    storage --> core
    transaction --> storage
    catalog --> transaction
    parser --> core
    planner --> parser & catalog
    events --> transaction & catalog
    rules --> catalog & core
    temporal --> transaction
    workflows --> events & rules & transaction
    scheduler --> transaction
    executor --> planner & events & rules & temporal & workflows
    security --> catalog
    connectors --> events
    telemetry --> core
    protocol --> executor & security
    cluster --> transaction
    server --> protocol & scheduler & connectors & telemetry & cluster
    cli --> client
    client --> core
```

**Regla:** las dependencias apuntan solo *hacia abajo*. `core` no depende de nada interno. `storage` nunca sabe de SQL. `server` es el único crate que conecta todo.

## Nota sobre el nombre de los crates

La carpeta `crates/core` se publica como el paquete **`catasql-core`** (nombre de librería `catasql_core`). El prefijo evita colisionar con el crate `core` integrado de Rust.
