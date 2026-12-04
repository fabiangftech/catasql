# Arquitectura — Workflows

## Modelo

Los workflows son **máquinas de estado declarativas** almacenadas como objetos versionados del catálogo. No son replays de código de usuario (ver [investigación](/es/research/engines.md)). Una instancia nunca mantiene una transacción abierta: **cada paso es su propia transacción**.

```mermaid
stateDiagram-v2
    [*] --> CREATED
    CREATED --> RESERVED: OrderCreated
    RESERVED --> PAID: PaymentConfirmed
    RESERVED --> CANCELLED: PaymentFailed
    RESERVED --> CANCELLED: timeout de 30 min
    PAID --> SHIPPED: ShipmentConfirmed
    SHIPPED --> [*]
    CANCELLED --> [*]
```

## Almacenamiento

| Datos | Clave | Notas |
|---|---|---|
| Definición (versión) | `m|workflow|id|version` | IR inmutable: estados, transiciones, guardas, acciones, timers |
| Instancia | `w|workflow_id|instance_key|~ts` | `{version, state, context, status: RUNNING/PAUSED/DONE/FAILED}`, versionada con MVCC (historial sin costo adicional) |
| Inbox / dedup | `d|tenant|wf:<id>|event_id` | Evita que una señal duplicada se aplique dos veces |
| Timers | `k|fire_at|timer_id` | Se crean al entrar en un estado y se eliminan al salir de él |
| Journal de pasos | `c|commit_ts|seq` (kind = workflow_step) | Alimenta `SHOW WORKFLOW HISTORY` y la causalidad |

## Un paso = una transacción

```mermaid
sequenceDiagram
    autonumber
    participant SRC as Origen de la señal (SIGNAL / suscripción / timer)
    participant WF as workflows
    participant RU as rules
    participant TX as transaction
    SRC->>WF: deliver(evento 'PaymentConfirmed', clave 'order-123', event_id)
    WF->>TX: BEGIN
    WF->>TX: leer instancia @ read_ts (state = RESERVED, versión 1)
    WF->>WF: verificación de dedup de event_id
    WF->>RU: evaluar guarda (event.amount = context.total)
    WF->>TX: ejecutar bloque ATOMIC (UPDATE orders …, PUBLISH shipping_events …)
    WF->>TX: escribir state = PAID en la instancia, cancelar timer(payment_timeout)
    WF->>TX: ACK del offset de origen (si proviene de una suscripción)
    TX->>TX: COMMIT — OCC: clave de la instancia sin cambios desde read_ts
    alt conflicto (p. ej. el timeout se disparó en forma concurrente)
      TX-->>WF: 40001 → releer instancia: state ≠ RESERVED → derivar a reconciliación
    end
```

**Carrera entre una señal y un timeout:** ambas transacciones leen la instancia en `RESERVED` y ambas escriben la clave de la instancia. OCC permite que exactamente una haga commit. La perdedora relee la instancia, detecta que la transición ya no es válida y sigue la política de errores (`reject` o el topic de reconciliación).

## Garantías por paso

Cada paso confirma lo siguiente en conjunto, de forma atómica:

1. El evento o señal de entrada, más su registro de dedup.
2. El estado anterior y el estado nuevo.
3. Los efectos SQL y las decisiones de reglas.
4. Los eventos de salida.
5. Los timers que se crearon o cancelaron.
6. El offset del consumidor y la traza del paso.

Los efectos externos (pagos, despachos) solo viajan a través de eventos de salida y conectores, por lo que son at-least-once con claves de idempotencia `(workflow, instance, step, attempt)`.

## Sagas y compensación

- Las transiciones pueden declarar una `COMPENSATION`. Cuando una instancia entra en un estado de falla, sus compensaciones se ejecutan como **transacciones nuevas**, en orden inverso a los pasos completados. Quedan registradas en el journal, se reintentan y son idempotentes.
- Cuando se agotan los reintentos, `on_exhausted = 'pause_instance'` mueve la instancia a `PAUSED` y envía un evento a `workflow_failures`.

## Versionado

| Acción | Efecto |
|---|---|
| `ALTER WORKFLOW … ACTIVATE VERSION 2` | Las instancias nuevas usan v2. Las instancias en ejecución se mantienen en su versión. |
| `MIGRATE WORKFLOW INSTANCE … TO VERSION 2` | Verifica que el estado actual exista en v2 y que el contexto coincida con el esquema de v2, y luego reescribe la instancia en una sola transacción |

## Timers

El scheduler mantiene en memoria un min-heap que refleja `k|…`, cargado al iniciar. Cuando `fire_at <= now` (según `Env::clock`), inicia una transacción de paso que elimina la clave del timer. Eliminar el timer y ejecutar su acción ocurren en el mismo commit, por lo que un timer se dispara efectivamente como máximo una vez, incluso cuando se entrega más de una vez.
