# ADR 0008 — Deterministic simulation testing from v0.1

- Status: Accepted
- Date: 2026-12-04

## Context
CataSQL's value is its guarantees under failure. FoundationDB and TigerBeetle show that deterministic simulation finds bugs that ordinary tests cannot, but only when the code is designed for it from the start.

## Decision
- An `Env` abstraction in `crates/core` (Clock, Disk, Transport, seeded RNG), injected everywhere. Direct `Instant::now`, `thread_rng` and `tokio::fs` calls are banned via clippy `disallowed-methods`.
- A simulation harness in `tests/simulation` (madsim or turmoil, plus a simulated disk that loses unsynced data and injects torn writes and fsync errors).
- A test pyramid as described in [Testing](/en/testing/); Hermitage, sqllogictest, crash tests and Jepsen as release gates.

## Consequences
- A small up-front cost in v0.1 (traits, no global time).
- Every failure is reproducible from a seed.
