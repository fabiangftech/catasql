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
    Seq->>KV: write_batch([A, B], SyncAll) — un fsync para el grupo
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

**Implementación v0.1:** para detectar conflictos escritura-escritura, el secuenciador revisa la versión confirmada más reciente de cada clave escrita en un snapshot nuevo del almacenamiento, además de las claves que ya escribieron las transacciones anteriores del mismo grupo. No hace falta ninguna estructura extra en memoria. Cuando llegue la validación del read set (SERIALIZABLE, paso 6), un **índice de escrituras recientes** deslizante (`key → last commit_ts`), acotado por el `read_ts` activo más antiguo, puede reemplazar las consultas al almacenamiento.

**Validación de lecturas (v0.1 paso 5).** Una transacción también puede declarar lecturas de las que depende su commit: una clave (`validate_key`) o todas las claves bajo un prefijo (`validate_prefix`). Si otra transacción hizo commit de una escritura ahí después de `read_ts`, el commit falla con `40001`. Hoy tiene dos usos:

- **El DML depende de la definición de su tabla.** Cada `INSERT`/`UPDATE`/`DELETE` valida la entrada de su tabla en el catálogo, así que una escritura planificada con un esquema viejo (por ejemplo, antes de que existiera un índice) no puede hacer commit después del DDL que lo cambió.
- **El DDL que copia datos valida el rango copiado.** `CREATE INDEX` valida el prefijo de filas de la tabla, y `DROP TABLE`/`DROP INDEX` validan lo que borran, así que el backfill no puede perder una fila confirmada en paralelo.

SERIALIZABLE (paso 6) usará el mismo mecanismo para el read set de las consultas normales.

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

**Medido hoy (v0.1 paso 5).** `tests/isolation/hermitage.slt` ejecuta los escenarios de [Hermitage](https://github.com/ept/hermitage) sobre ambos motores de almacenamiento. READ COMMITTED y REPEATABLE READ corren ambos como snapshot isolation (más fuerte que la columna READ COMMITTED, algo que el estándar permite), y los resultados coinciden con PostgreSQL REPEATABLE READ:

| Prevenidas | Permitidas |
|---|---|
| G0, G1a, G1b, G1c, OTV, PMP, P4, G-single | G2-item (write skew), G2 |

SERIALIZABLE se rechaza con `0A000` hasta el paso 6. Una diferencia con PostgreSQL: donde PostgreSQL bloquea al segundo escritor de una fila hasta que el primero termina, CataSQL lo deja continuar y lo hace fallar con `40001` en el `COMMIT`. La anomalía se previene igual.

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
