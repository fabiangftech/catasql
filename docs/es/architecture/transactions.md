# Arquitectura — Transacciones y MVCC

## Modelo

| Aspecto | Decisión (v0.1) |
|---|---|
| Versionado | Claves multiversión: `user_key ‖ ~commit_ts` (la más reciente primero) |
| Timestamps | `commit_ts` de 64 bits con forma de HLC, emitido por el secuenciador de commits (nodo único: ms físicos << 16 \| lógico) |
| Control de concurrencia | Optimista (OCC). Los conjuntos de lectura y escritura se validan en el commit. |
| Niveles de aislamiento | `READ COMMITTED`, `REPEATABLE READ` (= snapshot isolation), `SERIALIZABLE` (SI + validación del read set) |
| Durabilidad | Group commit; un fsync por grupo; el éxito se informa solo después del fsync |
| Locks explícitos | `FOR UPDATE [NOWAIT \| SKIP LOCKED]` mediante una tabla de locks en memoria + validación de intenciones de escritura |
| Savepoints | Frames anidados del buffer de escritura, descartados en `ROLLBACK TO` |

## Ciclo de vida de una transacción

```mermaid
stateDiagram-v2
    [*] --> Active: BEGIN (read_ts = último confirmado)
    Active --> Active: lectura @ read_ts / escritura en buffer
    Active --> Validating: COMMIT
    Validating --> Aborted: conflicto (SQLSTATE 40001)
    Validating --> Sequenced: asignar commit_ts + offsets
    Sequenced --> Durable: fsync del grupo OK
    Sequenced --> Failed: error de fsync → el proceso aborta, recuperación al reiniciar
    Durable --> Visible: publicar watermark ≥ commit_ts
    Visible --> [*]
    Active --> Aborted: ROLLBACK / error
    Aborted --> [*]
```

## Secuenciador de commits

El secuenciador de commits es un único hilo dedicado que es dueño del **orden de commit**. Recibe las solicitudes de commit a través de un canal acotado.

```mermaid
sequenceDiagram
    autonumber
    participant Tx1 as Txn A
    participant Tx2 as Txn B
    participant Seq as Secuenciador de commits
    participant KV as KvEngine (fjall)
    participant D as Dispatcher
    Tx1->>Seq: CommitRequest(read_ts, read_set, write_buffer, events)
    Tx2->>Seq: CommitRequest(...)
    Seq->>Seq: validar A: ninguna clave de A.read_set/write_set confirmada en (A.read_ts, now]
    Seq->>Seq: asignar commit_ts(A) y offsets para los eventos de A (next_offset[t,p]++)
    Seq->>Seq: validar B (incluye las escrituras de A)
    Seq->>Seq: asignar commit_ts(B)
    Seq->>KV: write_batch([A, B], SyncData) — un fsync para el grupo
    KV-->>Seq: ok
    Seq-->>Tx1: committed(commit_ts A)
    Seq-->>Tx2: committed(commit_ts B)
    Seq->>D: visible_ts = commit_ts(B), nuevos offsets por partición
```

**Reglas de validación:**

| Aislamiento | Regla |
|---|---|
| READ COMMITTED | Solo conflictos escritura-escritura (gana el primero en hacer commit). Cada sentencia toma un `read_ts` nuevo. |
| REPEATABLE READ | Conflictos escritura-escritura sobre claves escritas desde `read_ts` |
| SERIALIZABLE | REPEATABLE READ + el read set (claves puntuales + rangos escaneados) debe permanecer sin cambios desde `read_ts` |

**Implementación v0.1:** el secuenciador mantiene en memoria un **índice de escrituras recientes**: el `commit_ts` más reciente de cada clave confirmada después de un *horizonte*, incluidas las transacciones anteriores del mismo grupo. Verificar una clave es una búsqueda en el mapa y verificar un prefijo es un recorrido corto de un rango, sin lecturas del almacenamiento dentro del hilo de commits.

- El índice está acotado (`TxnOptions::recent_writes`, 100 000 claves por defecto). Al pasar el límite descarta los commits más antiguos y adelanta el horizonte.
- Una transacción cuyo `read_ts` es anterior al horizonte se verifica contra un snapshot del almacenamiento. El resultado es el mismo, solo que más lento.

**Validación de lecturas (v0.1 paso 5).** Una transacción también puede declarar lecturas de las que depende su commit: una clave (`validate_key`) o todas las claves bajo un prefijo (`validate_prefix`). Si otra transacción hizo commit de una escritura ahí después de `read_ts`, el commit falla con `40001`. Hoy tiene dos usos:

- **El DML depende de la definición de su tabla.** Cada `INSERT`/`UPDATE`/`DELETE` valida la entrada de su tabla en el catálogo, así que una escritura planificada con un esquema viejo (por ejemplo, antes de que existiera un índice) no puede hacer commit después del DDL que lo cambió.
- **El DDL que copia datos valida el rango copiado.** `CREATE INDEX` valida el prefijo de filas de la tabla, y `DROP TABLE`/`DROP INDEX` validan lo que borran, así que el backfill no puede perder una fila confirmada en paralelo.

**SERIALIZABLE (v0.1 paso 6)** usa el mismo mecanismo para cada lectura. Una transacción serializable registra cada clave que lee y cada prefijo que recorre:

| Camino de acceso | Se registra |
|---|---|
| Búsqueda por clave primaria | la clave de la fila (también si no existe, así un insert posterior de esa clave choca) |
| Búsqueda por índice | el prefijo del índice para los valores buscados (detecta fantasmas) y cada clave de fila leída |
| Scan completo | el prefijo de filas de la tabla (cualquier escritura en la tabla choca) |
| Catálogo | cada entrada del catálogo que leyó el planner |

- **Escritores.** En el commit, si algo registrado cambió después de `read_ts`, el commit falla con `40001` (`could not serialize access due to read/write dependencies among transactions`). Así, un escritor serializable confirmado se comporta como si hubiera corrido entero en su `commit_ts`, y los escritores quedan en orden serial por `commit_ts`.
- **Las transacciones de solo lectura nunca se validan y nunca fallan.** Su snapshot es un prefijo de ese orden serial. Es lo que PostgreSQL ofrece solo con `READ ONLY DEFERRABLE`, sin la espera.
- **Comparado con el SSI de PostgreSQL,** esto es validación hacia atrás: un escritor que leyó un valor que otro cambió y confirmó antes siempre falla, aunque no haya ciclo (PostgreSQL confirmaría ambos y ordenaría primero al lector). Los scans completos además chocan a nivel de tabla. Las dos cosas cuestan reintentos, nunca corrección. Más adelante, rangos más finos y un seguimiento de dependencias al estilo SSI pueden reducir los abortos sin cambiar la garantía.
- Como en PostgreSQL, la garantía vale entre transacciones SERIALIZABLE. Un escritor REPEATABLE READ no se valida y todavía puede participar en una anomalía.

## Atomicidad unificada

Todos los efectos de una transacción terminan en el mismo batch:

```mermaid
flowchart LR
    TX[Buffer de escritura de la transacción] --> B{{Un único write batch atómico}}
    B --> R["'t' filas (nuevas versiones)"]
    B --> I["'i'/'u' entradas de índice"]
    B --> E["'e' eventos (offsets asignados en el commit)"]
    B --> N["'m' contadores next_offset"]
    B --> O["'o' offsets de consumidores (ACK)"]
    B --> W["'w' estado de workflows + 'k' timers"]
    B --> K["'d' claves de idempotencia"]
    B --> H["'c' registros de cambios (CDC/historial)"]
    B --> A["'a' registros de auditoría"]
```

## Matriz de anomalías de aislamiento (objetivo, verificada por `tests/isolation`)

| Anomalía | READ COMMITTED | REPEATABLE READ | SERIALIZABLE |
|---|:---:|:---:|:---:|
| G0 dirty write | ✗ | ✗ | ✗ |
| G1a/b/c dirty reads y lecturas intermedias | ✗ | ✗ | ✗ |
| P4 lost update | ✗ (gana el primero en hacer commit) | ✗ | ✗ |
| G-single read skew | posible | ✗ | ✗ |
| G2-item write skew | posible | **posible** | ✗ |
| Fantasmas (G2) | posible | posible | ✗ |

✗ = prevenida.

**Medido hoy (v0.1 paso 6).** `tests/isolation/hermitage.slt` ejecuta los escenarios de [Hermitage](https://github.com/ept/hermitage) sobre ambos motores de almacenamiento. READ COMMITTED y REPEATABLE READ corren ambos como snapshot isolation (más fuerte que la columna READ COMMITTED, algo que el estándar permite), y los resultados coinciden con PostgreSQL REPEATABLE READ:

| Prevenidas | Permitidas |
|---|---|
| G0, G1a, G1b, G1c, OTV, PMP, P4, G-single | G2-item (write skew), G2 |

`tests/isolation/serializable.slt` ejecuta los mismos escenarios en SERIALIZABLE: se previenen todas las anomalías, incluidas G2-item y G2, como en PostgreSQL SERIALIZABLE. `tests/integration/tests/serializable.rs` ejecuta el write skew con ocho hilos y reintentos; el invariante siempre se cumple en SERIALIZABLE, mientras que REPEATABLE READ lo rompe (un test ignorado lo muestra).

Una diferencia con PostgreSQL: donde PostgreSQL bloquea al segundo escritor de una fila hasta que el primero termina, CataSQL lo deja continuar y lo hace fallar con `40001` en el `COMMIT`. La anomalía se previene igual.

## Idempotencia (`BEGIN WITH IDEMPOTENCY KEY`)

1. La clave se hashea con `(tenant, scope)` y luego se busca como `'d'|tenant|scope|key`.
2. Si está presente con la misma huella (fingerprint) de solicitud, se devuelve el resultado almacenado y no se ejecuta nada.
3. Si está presente con una huella distinta, la transacción falla con `CQ020 idempotency_key_reused`.
4. Si no está presente, la clave y su resultado se escriben en el mismo batch que la transacción. La retención sigue `idempotency_ttl` (por defecto 24 h). Las claves se purgan mediante GC.

## Reintento automático (`BEGIN WITH (on_conflict = 'retry')`)

- El servidor vuelve a ejecutar el cuerpo **completo** de la transacción, pero solo cuando todas las sentencias se enviaron en un único mensaje (o como un procedimiento del lado del servidor), de modo que pueda reejecutarla sin el cliente.
- No se permite cuando la transacción consumió entradas no reproducibles (por ejemplo `CONSUME … INTO` con auto ack, o `nextval`), o usó `IF VERSION`.
- Acotado por `max_retries`, con backoff con jitter.

## Recolección de basura

`gc_watermark = min(oldest active read_ts, oldest pinned snapshot, history retention horizon)`. Una tarea periódica elimina las versiones más antiguas que la versión más reciente bajo el watermark. Con un backend LSM, también puede hacerse con un filtro de compactación.

## Recuperación

v0.1 depende del journal de fjall. Al iniciar:

1. fjall reproduce su journal.
2. `last_commit_ts` y los contadores `next_offset` se leen desde `'m'`.
3. El watermark `visible_ts` se fija en `last_commit_ts`.
4. El scheduler recarga los timers desde `'k'`.

En v0.1 no existe un WAL separado. En v0.5 el log de Raft pasa a ser el WAL. → [Clúster](/es/architecture/cluster.md)
