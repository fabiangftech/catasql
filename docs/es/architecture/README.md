# Arquitectura — Visión general del sistema

## Contexto

```mermaid
flowchart TB
    subgraph Clients [Clientes]
      J[Aplicaciones Java<br/>catasql-jdbc]
      T[Aplicaciones TypeScript<br/>@catasql/client]
      P[Aplicaciones Python<br/>catasql]
      G[Aplicaciones Go<br/>drivers/go]
      R[Aplicaciones Rust<br/>catasql-client]
      TOOLS[psql · DBeaver · pgbench · BI]
    end
    J & T & P & G & R & TOOLS -->|PostgreSQL wire v3 + extensión de streaming CataSQL| S[(catasqld)]
    S -->|webhooks, at-least-once| EXT[Servicios HTTP externos]
    S -->|conectores| K[(Kafka)]
    PGSRC[(PostgreSQL)] -->|conector CDC| S
    S -->|respaldos| OBJ[(Almacenamiento de objetos compatible con S3)]
    S -->|OTLP| OBS[Colector OpenTelemetry]
```

## Contenedores dentro de `catasqld`

```mermaid
flowchart TB
    NET[protocol<br/>pgwire · TLS · SCRAM · extensión de streaming] --> SES[Gestor de sesiones<br/>autenticación, tenant, límites]
    SES --> PAR[parser] --> PLN[planner<br/>binder · optimizador]
    PLN --> EXE[executor]
    EXE --> DATA[Motor de datos<br/>tablas, índices]
    EXE --> RUL[rules<br/>compilador · matcher · evaluador]
    EXE --> EVT[events<br/>topics · grupos · ACK]
    EXE --> WFL[workflows]
    EXE --> TMP[temporal]
    DATA & RUL & EVT & WFL & TMP --> TX[transaction<br/>MVCC · OCC · secuenciador de commits]
    TX --> STO[storage<br/>KvEngine · codec de claves]
    STO --> DISK[(fjall LSM<br/>journal + keyspaces)]
    TX -->|notificaciones de commit| DISP[Dispatcher]
    DISP --> SUBS[Suscriptores en espera]
    DISP --> CON[conectores · webhooks]
    SCH[scheduler<br/>jobs · timers · TTL] --> EXE
    CAT[catalog] -.-> PLN & RUL & EVT & WFL
    SEC[security] -.-> SES & EXE
    TEL[telemetry] -.-> NET & EXE & TX & STO
```

## Capas y responsabilidades

| Capa | Crate(s) | Responsabilidades |
|---|---|---|
| Red / Protocolo | `protocol`, `server` | Conexiones, TLS, SCRAM, PG wire v3, protocolo extendido, COPY, cancelación, extensión de streaming |
| SQL | `parser`, `planner`, `executor` | AST, binding, verificación de tipos, optimización, ejecución |
| Catálogo | `catalog` | Metadatos transaccionales: tablas, índices, topics, rulesets, workflows, roles, esquemas |
| Reglas | `rules` | Compilación, índice de candidatas, evaluación determinista, trazas, simulación |
| Eventos | `events` | Topics, particiones, asignación de offsets, grupos, asignación/fencing, reintentos/DLQ, CDC |
| Workflows | `workflows`, `scheduler` | Instancias, transiciones, timers, señales, compensaciones |
| Temporal | `temporal` | Historial, `AS OF`, grafo de causalidad, restauración de filas |
| Transacciones | `transaction` | Snapshots, conjuntos de lectura/escritura, validación OCC, secuenciación de commits, watermark de GC |
| Almacenamiento | `storage` | Trait `KvEngine`, backend fjall, codec de claves, borrados por rango, checkpoints |
| Runtime asíncrono | `server`, `connectors` | Dispatcher, webhooks, conectores, tareas de mantenimiento |
| Distribución | `cluster` | Router, grupos Raft, placement, rebalanceo (v0.5+) |
| Transversal | `security`, `telemetry`, `core` | Autorización, RLS, auditoría, métricas, tracing, `Env` |

## Ciclo de vida de una solicitud (consulta simple)

```mermaid
sequenceDiagram
    autonumber
    participant C as Cliente (driver)
    participant P as protocol
    participant Q as parser/planner
    participant X as executor
    participant T as transaction
    participant S as storage
    C->>P: Query("UPDATE products SET price = … WHERE sku = 'SKU-100'")
    P->>Q: parse + bind (snapshot del catálogo)
    Q->>X: plan físico
    X->>T: begin(read_ts) — autocommit implícito
    X->>S: scan del índice 'u'|idx_sku|'SKU-100' en read_ts
    X->>X: aplicar reglas BEFORE (transform/validate)
    X->>T: bufferizar escrituras (fila, índice, eventos de reglas AFTER)
    X->>T: commit()
    T->>T: validación OCC del read set vs. commits en (read_ts, now]
    T->>S: write_batch(rows+indexes+events+offsets, sync) [group commit]
    T-->>X: commit_ts
    X-->>P: CommandComplete("UPDATE 1")
    P-->>C: CommandComplete + ReadyForQuery
    T-)P: despertar suscriptores (asíncrono, después de la durabilidad)
```

## Principios de diseño

1. **Un commit, un batch.** Todos los efectos de una transacción (filas, índices, eventos, offsets, estado de workflows, timers, claves de idempotencia, auditoría) se codifican como claves en **un único** write batch atómico. → [Transacciones](/es/architecture/transactions.md)
2. **Núcleo determinista.** Todos los relojes, la aleatoriedad y la E/S pasan por `Env`, de modo que el servidor completo puede ejecutarse bajo simulación determinista. → [Testing](/es/testing/)
3. **Sin llamadas externas dentro de una transacción.** Los webhooks, los conectores y los pasos externos de workflows se ejecutan *después* del commit, son at-least-once y llevan claves de idempotencia.
4. **Compilar y luego ejecutar.** Los planes SQL, los rulesets, los filtros de eventos y los workflows se compilan a un IR versionado cuando se crean o se activan; nunca se interpretan fila por fila.
5. **Núcleo pequeño, módulos opcionales.** Las funcionalidades que van más allá de lo relacional + eventos (vectores, columnar, WASM, branching) son crates separados detrás de cargo features.
6. **Backends intercambiables.** `KvEngine` (almacenamiento) y `Replicator` (consenso) son traits.

## Modelo de hilos (v0.1)

| Hilo / tarea | Runtime | Rol |
|---|---|---|
| Tareas de conexión | Tokio multi-thread | Protocolo, parsing, planificación, ejecución, lecturas de fjall. Un commit se entrega al secuenciador y se espera (`CommitTicket`) sin ocupar un hilo |
| Secuenciador de commits | Hilo dedicado del SO | Validación OCC, asignación de offsets, group commit, fsync |
| Mantenimiento del almacenamiento | Hilos de trabajo de fjall | Flushes de memtables y compactaciones |
| Dispatcher | Tokio | Despierta suscriptores y long-polls, alimenta conectores |
| Scheduler | Tokio | Timers, jobs, TTL, activaciones de reintento/backoff |
| Pool analítico | Rayon | Scans paralelos, evaluación de reglas por lotes |
