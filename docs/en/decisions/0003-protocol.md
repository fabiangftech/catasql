# ADR 0003 — PostgreSQL wire protocol via pgwire + streaming extension

- Status: Accepted
- Date: 2026-12-04

## Context
Applications, tools (psql, DBeaver, pgbench, go-tpc, BenchBase, SQLancer) and drivers in every language already speak PostgreSQL. A custom protocol would mean rebuilding that entire ecosystem.

## Decision
- Implement **PG wire v3/3.2** with **pgwire** (pinned version) in `crates/protocol`.
- Report `server_version = 16.0 (CataSQL x.y)` and use real PostgreSQL type OIDs.
- Expose CataSQL features as **SQL statements** first (they work with every driver), including cursor-based topic consumption.
- Add a **copy-both streaming extension** (credit-based flow, ACK frames), negotiated with `catasql.protocol_version`. Preview in v0.6, v1 in v1.0.
- LISTEN/NOTIFY is never used as a delivery channel.

## Alternatives considered
| Option | Why not |
|---|---|
| Own binary protocol (gRPC/custom) only | Loses psql, BI, ORMs, benchmarks and the stock drivers |
| Hand-written codec on `postgres-protocol` | More work; pgwire already covers SCRAM, COPY, extended query and copy-both |
| Kafka wire protocol for topics | Out of scope for v1. May be added later as an egress. |

## Consequences
- Budget for `pg_catalog`/`information_schema` emulation (L3) by v0.3.
- pgwire's pre-1.0 API churn is absorbed inside `crates/protocol` only.
