# Investigación — Reglas, eventos y workflows

> Línea de investigación 3 de 5. Pregunta: *¿qué diseños de motores de reglas, brokers basados en logs y sistemas de ejecución durable debería tomar prestados CataSQL? ¿Cómo los unificamos dentro de una sola transacción MVCC?*

## 1. Motor de reglas

### Estado del arte

| Sistema | Modelo | Qué tomar prestado |
|---|---|---|
| **GoRules ZEN Engine** (Rust; bindings para Node/Python/Go) | JDM: un grafo de tablas de decisión, expresiones y funciones. Hit policies *first* / *collect*. Las celdas de una fila se combinan con AND. | La forma de las tablas de decisión y la sintaxis de celdas con pruebas unarias como `> 10, < 20`. La cifra de "1M+ evals/s" es una afirmación del propio proveedor. |
| **DMN / FEEL** (estándar OMG) | Hit policies: Unique, First, Priority, Any, Collect, Rule order. Grafos de requisitos de decisión. | El vocabulario de hit policies, que se mapea a `STRATEGY` de CataSQL. No se necesita una implementación completa de FEEL. |
| **Drools Phreak** | Sucesor perezoso y orientado a objetivos de Rete. Las reglas comienzan desvinculadas, memoria de staging por segmento, máscaras de bits, cola de prioridad (salience). | Vinculación perezosa para reglas reactivas a eventos. Nodos alpha compartidos. |
| **rust-rule-engine** (RETE-UL, GRL) | Indexación de memoria alpha y beta | Solo como referencia (un único mantenedor). |
| **cel-rust** (`cel`) | Expresiones no Turing-completas, verificables por tipos y seguras para sandbox | Podría convertirse en la base semántica para guards, filtros y condiciones de reglas. |
| **evalexpr** | Dinámico y simple | No recomendado: sus tipos son demasiado débiles. |

### Recomendación para CataSQL

- **Compilar, nunca interpretar texto por fila.** Parsear → verificar tipos contra los esquemas de tablas o eventos → bajar a un IR tipado (un DAG de tablas de decisión y expresiones). Las versiones son **inmutables y con hash de contenido**. La activación es una fila del catálogo, por lo que es transaccional.
- **Índice de candidatos estilo alpha.** Agrupar las pruebas de igualdad y de rango por columna en índices hash o de intervalos, por tabla y operación. Los predicados idénticos se comparten entre reglas. Una fila se evalúa solo contra sus reglas candidatas.
- **Las tablas de decisión sin estado son la ruta rápida.** Los joins beta completos de Rete se agregan solo para una correlación real entre hechos (la spec dice lo mismo en "RETE only when justified").
- **Determinismo.** Las reglas no pueden leer el reloj de pared ni usar aleatoriedad o I/O. `now()` es el tiempo de evaluación de la transacción (o del evento). Los empates se resuelven con `(priority DESC, rule_id ASC)`. El dinero usa `DECIMAL`, nunca floats.
- **Explicabilidad.** Cada evaluación puede emitir una traza: hash del ruleset, filas que coincidieron, celdas que pasaron o fallaron, resultado de la hit policy, entradas (redactadas según los permisos). Simular significa ejecutar una versión candidata contra el historial del log de eventos y comparar (diff) las decisiones.

## 2. Motor de eventos

### Estado del arte

| Sistema | Idea clave | Relevancia |
|---|---|---|
| **Kafka 4.x** | Particiones como logs ordenados por offset. Offsets almacenados como datos. **KIP-848**: rebalanceo de consumidores incremental del lado del servidor (GA en 4.0). **KIP-890**: incremento de epoch en cada transacción, haciendo fencing de productores zombi. | Copiar el modelo de particiones, grupos, member-epoch y fencing. |
| **Redpanda** | Un grupo Raft por partición, thread-per-core | Da forma a la fase distribuida. |
| **WarpStream** | Agentes sin estado sobre object storage; mayor latencia (según el proveedor: ~400–600 ms p99) | Tiering de segmentos sellados (capa fría). |
| **NATS JetStream** | ACK por mensaje, AckWait, MaxDeliver, `Term` | ACK/NACK por mensaje sobre los offsets. |
| **Pulsar** | Suscripciones shared / key-shared | Suscripciones tipo cola sobre un log (conocimiento previo, no verificado en esta sesión). |
| **Debezium outbox** | Una tabla outbox escrita en la misma transacción, enrutada mediante CDC del WAL | En otros sistemas debe hacerse a mano; nativo en CataSQL. |
| **Replicación lógica de PostgreSQL** | Slots más pgoutput. Failover slots desde PG17. | Lección: los slots rezagados pueden llenar el disco. Acotar la retención (`max_slot_wal_keep_size`). |

### Recomendación para CataSQL

- **Los topics son objetos de almacenamiento nativos** en el mismo keyspace y en el mismo commit que las tablas. `PUBLISH` dentro de una transacción entrega el patrón outbox gratis, sin un salto adicional de CDC.
- **Los offsets de los grupos de consumidores son filas.** Hacer commit de los offsets y de los datos de negocio en conjunto entrega efectos *internos* exactly-once sin un coordinador de transacciones externo.
- Modelo tipo Kafka: particionamiento por hash de la clave, un coordinador de grupos con asignación incremental, epochs de miembro y de generación, y un fencing token verificado en cada ACK.
- Entrega tipo JetStream: ACK/NACK por mensaje, ack-wait, max-deliver → DLQ, backoff exponencial (mediante un índice de timers), replay por offset o timestamp.
- Más adelante: tiering de segmentos sellados a object storage, más una salida opcional compatible con el wire de Kafka o con pgoutput.

## 3. Workflows durables

| Sistema | Modelo | Lección |
|---|---|---|
| **Temporal** | Historial basado en event sourcing con replay determinista del código. El SDK de Rust llegó a GA en 2026 (según un titular del blog de Temporal; el post no se leyó). | El determinismo del replay de código es una fuente conocida de problemas para los usuarios, y requiere un clúster separado. |
| **Restate** | Binario único en Rust, log replicado embebido (Bifrost), un partition processor por log | Un modelo de partition processor que co-ubica el estado y el log. |
| **DBOS** | Postgres es el orquestador. Una fila de checkpoint por paso. Un paso de base de datos y su checkpoint hacen commit en conjunto. | Exactly-once para los pasos de base de datos, at-least-once para los externos. Renombrar o reordenar pasos rompe las instancias en ejecución. |
| **AWS Step Functions** | Máquinas de estados declarativas (ASL), Retry/Catch, Wait, saga mediante Catch | Un modelo declarativo, versionable como datos. |

### Recomendación para CataSQL

- Usar **máquinas de estados declarativas** almacenadas como objetos versionados del catálogo (como en `CREATE WORKFLOW … STATES …` de la spec), no código de usuario reproducido (replay).
- El estado de la instancia, el journal de pasos, los timers (indexados por `fire_at`), la bandeja de señales y la pila de compensaciones son **tablas MVCC comunes**. Una transición = una transacción.
- Las llamadas externas pasan por eventos de salida y conectores, con una clave de idempotencia `(instance, step, attempt)`. Son at-least-once, y esto está documentado.
- Sagas: las compensaciones se ejecutan en orden inverso, se registran en el journal y se reintentan.
- Cada instancia está fijada a una versión. La migración es explícita (`MIGRATE WORKFLOW INSTANCE`).
- En la fase distribuida, las instancias se distribuyen en shards por clave, junto a sus datos y a las particiones de sus topics.

## 4. Posicionamiento

| Producto | Qué es | Brecha que cubre CataSQL |
|---|---|---|
| Materialize | Mantenimiento incremental de vistas (IVM) sobre Differential Dataflow; licencia BSL | Sin topics con ACK/DLQ, reglas ni workflows |
| RisingWave | SQL de streaming, almacenamiento S3/LSM, wire de PG | Orientado a analítica, no es un sistema de registro OLTP |
| Redpanda | API de Kafka, Raft por partición | Sin transacciones relacionales |
| SurrealDB 3.x | Multimodelo, LIVE SELECT | Sin grupos de consumidores ni offsets durables, reglas ni workflows |
| Supabase Realtime | WAL → clientes, best-effort | Sin replay ni ACK; los cambios se pierden durante las desconexiones |
| KurrentDB (antes EventStoreDB) | Streams de event sourcing, suscripciones persistentes | No es relacional, no hay joins SQL sobre el estado |
| Convex | Backend reactivo en TypeScript | Una plataforma de aplicaciones, no una base de datos de propósito general |
| DBOS | Workflows en Postgres | Solo workflows; sin topics ni reglas nativas |

**Pitch:** *una sola transacción abarca la escritura en la tabla, la publicación del evento, el commit del offset, la decisión de la regla y la transición del workflow.* Ningún producto revisado combina las cinco. CataSQL **no compite con Materialize ni con RisingWave en IVM ni analítica en v1**.

## Fuentes

- https://github.com/gorules/zen · https://docs.rs/crate/zen-engine/2.0.1 · https://docs.gorules.io/learn/getting-started/what-is-gorules
- https://docs.redhat.com/en/documentation/red_hat_decision_manager/7.13/html/developing_decision_services_in_red_hat_decision_manager/phreak-algorithm-con_decision-engine
- https://docs.rs/crate/rust-rule-engine/1.14.0 · https://docs.rs/crate/cel/0.14.4
- https://kafka.apache.org/40/operations/consumer-rebalance-protocol/ · https://cwiki.apache.org/confluence/display/KAFKA/KIP-848:+The+Next+Generation+of+the+Consumer+Rebalance+Protocol · https://cwiki.apache.org/confluence/display/KAFKA/KIP-890:+Transactions+Server-Side+Defense
- https://docs.redpanda.com/24.3/get-started/architecture · https://docs.warpstream.com/warpstream/overview/architecture · https://docs.nats.io/learn/jetstream/acknowledgment
- https://debezium.io/documentation/reference/2.4/transformations/outbox-event-router.html · https://www.postgresql.org/docs/17/logical-replication-failover.html
- https://supabase.com/docs/guides/realtime/architecture · https://docs.dbos.dev/architecture · https://www.dbos.dev/blog/why-workflows-should-be-postgres-rows
- https://restate.dev/blog/the-anatomy-of-a-durable-execution-stack-from-first-principles/ · https://temporal.io/blog/build-durable-applications-rust-temporal-rust-sdk-now-generally-available
- https://docs.risingwave.com/reference/risingwave-materialize-comparison · https://surrealdb.com/blog/introducing-surrealdb-3-0--the-future-of-ai-agent-memory · https://www.kurrent.io/releases/kurrentdb/26-1/ · https://github.com/get-convex/convex-backend
