# Visión general — Visión y alcance

## Nomenclatura

| Nombre | Significado |
|---|---|
| **CataSQL** | El proyecto, el servidor (`catasqld`), la CLI (`catasql`) y el dialecto SQL |
| **CataDB** | El nombre que usa el [RFC 0001](/rfcs/0001-feature-specification.md) para el motor. Se trata como sinónimo; la documentación nueva usa **CataSQL**. |

## Visión

CataSQL no intenta reproducir todo PostgreSQL. Su objetivo es **eliminar el código de pegamento** que hoy necesitan las aplicaciones orientadas a eventos: una base de datos más un broker, un outbox, CDC, un motor de reglas y un motor de workflows, cada uno con sus propios modos de falla.

```mermaid
flowchart LR
    subgraph Hoy
      APP1[Servicio] --> DB[(PostgreSQL)]
      APP1 --> OUT[Poller del outbox]
      OUT --> K[(Kafka)]
      K --> APP2[Consumidor]
      APP1 --> RE[Motor de reglas]
      APP1 --> WF[Motor de workflows]
    end
    subgraph Con CataSQL
      S1[Servicio] --> C[(CataSQL<br/>filas · reglas · eventos · workflows)]
      C --> S2[Consumidor]
    end
```

## Pilares

| Pilar | Descripción |
|---|---|
| Relacional | SQL, índices, restricciones, transacciones ACID |
| Transaccional | Los cambios de filas, los eventos y los ACK de consumidores hacen commit de forma atómica |
| Reactivo | Topics, suscripciones persistentes, filtros SQL, CDC |
| Reglas nativas | Reglas tipadas, compiladas, versionadas y explicables |
| Temporal | Historial, consultas `AS OF`, causalidad |
| Simulación segura | Ejecución hipotética (what-if) y comparación de reglas sin efectos secundarios |
| Distribuido | Los datos, las reglas y los eventos escalan por shard (v0.5+) |
| Observable | Métricas, trazas, auditoría y diagnóstico mediante SQL |

## Diferenciador principal

```sql
BEGIN EVENT TRANSACTION;
CONSUME FROM order_events GROUP 'inventory-service' INTO event;
UPDATE inventory.stock SET quantity = quantity - event.quantity
 WHERE product_id = event.product_id;
ASSERT ROW_COUNT() = 1 ELSE REJECT 'Product not found';
PUBLISH TO inventory_events KEY event.product_id
  VALUES (event_type = 'StockReserved', product_id = event.product_id);
ACK event;
COMMIT;   -- todo o nada: update + publish + ack
```

## Alcance

| Dentro del alcance (v1.0) | Explícitamente fuera del alcance (v1.0) |
|---|---|
| Motor ACID de un solo nodo con MVCC y recuperación | Compatibilidad completa con PostgreSQL (extensiones, PL/pgSQL, todos los catálogos) |
| Topics nativos, suscripciones, DLQ, CDC | Competir con Kafka en throughput bruto para streams no transaccionales |
| Motor de reglas, simulación, explicabilidad | Competir con Materialize o RisingWave en mantenimiento incremental de vistas / analítica |
| Workflows durables, timers, sagas | ACID global entre sistemas externos heterogéneos |
| Sharding con transacciones de un solo shard, Raft | Tolerancia a fallas bizantinas |
| Drivers: Java (JDBC), TypeScript, Python, Go, Rust | Drivers para todos los lenguajes (.NET llega después de 1.0) |

## Glosario

| Término | Definición |
|---|---|
| **commit_ts** | Timestamp de commit monótono asignado por el commit sequencer (con forma de HLC) |
| **Commit sequencer** | Tarea única que valida y ordena los commits y asigna los offsets |
| **Topic / partición / offset** | Un log de eventos ordenado y durable dividido en particiones; un offset es una posición dentro de una partición |
| **Grupo de consumidores** | Conjunto de consumidores que comparten las particiones de una suscripción; el progreso se almacena por (grupo, partición) |
| **ACK / NACK** | Confirmación positiva o negativa de un evento; es transaccional cuando se realiza dentro de `BEGIN … COMMIT` |
| **DLQ** | Topic de dead-letter para los eventos que superaron su política de reintentos |
| **Ruleset** | Colección versionada y tipada de reglas con una estrategia de evaluación (hit policy) |
| **Instancia de workflow** | Una máquina de estados en ejecución identificada por `(workflow, key)`, fijada a una versión del workflow |
| **Fencing token** | `(generation, member_epoch)` que invalida los ACK de consumidores obsoletos |
| **Simulación** | Ejecución sobre un snapshot cuyas escrituras y efectos externos se descartan |
| **DST** | Deterministic simulation testing (pruebas de simulación determinista) |
