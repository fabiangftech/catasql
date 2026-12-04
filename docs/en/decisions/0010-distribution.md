# ADR 0010 — Multi-Raft behind a `Replicator` trait; HLC timestamps from v0.1

- Status: Proposed
- Date: 2026-12-04

## Context
Distribution arrives in v0.5. Choices made in v0.1 (timestamps, batches, offsets) decide whether it can be added without rewriting the storage layer.

## Decision
- `commit_ts` is HLC-shaped from v0.1.
- The transaction write batch is the unit of replication.
- Consensus sits behind a `Replicator` trait in `crates/cluster`. Prototype with **openraft**, and fall back to **raft-rs** if openraft's maintenance cadence (no release confirmed after 0.9.x, June 2025) is a concern.
- Hash sharding with co-location. **Single-shard transactions** in v0.5. Cross-shard via intents and parallel commits (CockroachDB-style) in v0.6+.

## Open questions
- openraft vs raft-rs final choice (spike in v0.4).
- Calvin-style deterministic execution for rules and workflow steps (research).
