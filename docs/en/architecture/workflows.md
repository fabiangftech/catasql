# Architecture — Workflows

## Model

Workflows are **declarative state machines** stored as versioned catalog objects. They are not replays of user code (see [research](/en/research/engines.md)). An instance never holds a transaction open: **each step is its own transaction**.

```mermaid
stateDiagram-v2
    [*] --> CREATED
    CREATED --> RESERVED: OrderCreated
    RESERVED --> PAID: PaymentConfirmed
    RESERVED --> CANCELLED: PaymentFailed
    RESERVED --> CANCELLED: timeout 30 min
    PAID --> SHIPPED: ShipmentConfirmed
    SHIPPED --> [*]
    CANCELLED --> [*]
```

## Storage

| Data | Key | Notes |
|---|---|---|
| Definition (version) | `m|workflow|id|version` | Immutable IR: states, transitions, guards, actions, timers |
| Instance | `w|workflow_id|instance_key|~ts` | `{version, state, context, status: RUNNING/PAUSED/DONE/FAILED}`, MVCC-versioned (history for free) |
| Inbox / dedup | `d|tenant|wf:<id>|event_id` | Prevents a duplicate signal from applying twice |
| Timers | `k|fire_at|timer_id` | Created on entering a state, deleted on leaving it |
| Step journal | `c|commit_ts|seq` (kind = workflow_step) | Feeds `SHOW WORKFLOW HISTORY` and causality |

## One step = one transaction

```mermaid
sequenceDiagram
    autonumber
    participant SRC as Signal source (SIGNAL / subscription / timer)
    participant WF as workflows
    participant RU as rules
    participant TX as transaction
    SRC->>WF: deliver(event 'PaymentConfirmed', key 'order-123', event_id)
    WF->>TX: BEGIN
    WF->>TX: read instance @ read_ts (state = RESERVED, version 1)
    WF->>WF: dedup check event_id
    WF->>RU: evaluate guard (event.amount = context.total)
    WF->>TX: run ATOMIC block (UPDATE orders …, PUBLISH shipping_events …)
    WF->>TX: write instance state = PAID, cancel timer(payment_timeout)
    WF->>TX: ACK source offset (if from subscription)
    TX->>TX: COMMIT — OCC: instance key unchanged since read_ts
    alt conflict (e.g. timeout fired concurrently)
      TX-->>WF: 40001 → re-read instance: state ≠ RESERVED → route to reconciliation
    end
```

**Race between a signal and a timeout:** both transactions read the instance at `RESERVED` and both write the instance key. OCC lets exactly one commit. The loser re-reads the instance, finds that the transition is no longer valid, and follows the error policy (`reject` or the reconciliation topic).

## Guarantees per step

Each step commits these together, atomically:

1. The input event or signal, plus its dedup record.
2. The old state and the new state.
3. The SQL effects and the rule decisions.
4. The output events.
5. The timers that were created or cancelled.
6. The consumer offset and the step trace.

External effects (payments, shipping) only ever travel through output events and connectors, so they are at-least-once with idempotency keys `(workflow, instance, step, attempt)`.

## Sagas and compensation

- Transitions can declare a `COMPENSATION`. When an instance enters a failure state, its compensations run as **new transactions**, in reverse order of the completed steps. They are journaled, retried, and idempotent.
- When retries run out, `on_exhausted = 'pause_instance'` moves the instance to `PAUSED` and sends an event to `workflow_failures`.

## Versioning

| Action | Effect |
|---|---|
| `ALTER WORKFLOW … ACTIVATE VERSION 2` | New instances use v2. Running instances stay on their version. |
| `MIGRATE WORKFLOW INSTANCE … TO VERSION 2` | Checks that the current state exists in v2 and that the context matches v2's schema, then rewrites the instance in one transaction |

## Timers

The scheduler keeps a min-heap in memory that mirrors `k|…`, loaded at startup. When `fire_at <= now` (from `Env::clock`), it starts a step transaction that deletes the timer key. Deleting the timer and running its action happen in the same commit, so a timer fires at most once effectively, even when it is delivered more than once.
