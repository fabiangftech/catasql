# ADR 0006 — Compiled rule IR; decision tables first; Rete only when justified

- Status: Accepted
- Date: 2026-12-04

## Context
Rules must be typed, deterministic, versioned, explainable and fast (target: >100k simple evaluations per second per node). Most business rules are stateless decision tables.

## Decision
- Compile rules into a typed IR (a DAG of decision tables and expressions), **content-hashed and immutable** per version.
- An alpha-network-style **candidate index** (equality hash, range intervals, residual list, changed-column filter).
- Hit-policy vocabulary aligned with DMN (`FIRST_MATCH`, `PRIORITY`, `COLLECT`, …).
- Expression semantics based on CEL principles (non-Turing-complete, type-checked). The `cel` crate will be evaluated for reuse.
- Rete/Phreak-style beta networks only for cross-fact correlations (post v0.4, if needed).
- No I/O, randomness or wall-clock time inside rules.

## Alternatives considered
| Option | Why not |
|---|---|
| Embed GoRules ZEN | A separate JSON model (JDM); doesn't share the SQL type system or the transaction context. Kept as a design reference. |
| Interpret SQL text per row | Too slow; not explainable |
| Full Rete from day one | Memory and complexity cost not justified for decision tables |

## Consequences
- `EXPLAIN RULESET` and simulation reuse the evaluator in trace mode.
- Strict determinism checks may reject some functions inside rules (`CQ030`).
