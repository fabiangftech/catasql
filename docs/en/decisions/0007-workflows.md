# ADR 0007 — Declarative workflows stored as MVCC rows

- Status: Accepted
- Date: 2026-12-04

## Context
Workflows can last days, must survive restarts, and must apply each step atomically with data, events and timers.

## Decision
- Workflows are **declarative state machines** (`CREATE WORKFLOW … STATES … TRANSITION …`), stored as versioned catalog objects.
- Instance state, the dedup inbox, timers and the step journal are ordinary MVCC keys. **One step = one transaction**.
- OCC on the instance key settles races between signals and timeouts.
- External effects go only through events and connectors, with idempotency keys.

## Alternatives considered
| Option | Why not |
|---|---|
| Temporal-style code replay | Determinism burden on users; separate cluster |
| Embedding Restate | Separate runtime; no shared transaction with tables |
| DBOS-style library | Library-side, not available to SQL users; the per-step-row idea is adopted |

## Consequences
- Workflow logic is limited to SQL, rules and events (no general-purpose code in v1). WASM steps may be considered later.
