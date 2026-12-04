# Specification — Conventions

The functional source of truth is [RFC 0001](/rfcs/0001-feature-specification.md), which has full SQL examples for all 94 feature groups (in Spanish). This section turns it into a **technical specification**:

| Page | Content |
|---|---|
| [Feature catalog](/en/specification/features.md) | All 94 features, with their syntax entry point, owning crate and target version |
| [Grammar](/en/specification/grammar.md) | EBNF for the CataSQL extensions |
| [Guarantees](/en/specification/guarantees.md) | Atomicity, isolation, delivery, determinism |
| [Errors](/en/specification/errors.md) | SQLSTATE mapping and the CataSQL `CQ` error class |
| [System catalog](/en/specification/catalog.md) | `system.*` tables and the `pg_catalog` emulation |

## Conventions

- **PostgreSQL compatibility is partial and explicit.** Standard SQL follows PostgreSQL semantics where it is implemented. Anything not implemented fails with `0A000 feature_not_supported`. It never silently does something different.
- **CataSQL extensions** (topics, rules, workflows, policies…) are new statements or `WITH (...)` options. They are marked `-- CataSQL extension` in examples.
- **Keywords** are case-insensitive. Identifiers follow PostgreSQL rules (folded to lowercase unless quoted).
- **Options** use `WITH (key = value, …)`. Durations are strings parsed as intervals (`'30 seconds'`, `'24 hours'`). Sizes are strings with units (`'64 MB'`).
- **Destructive statements** (`DROP`, `TRUNCATE`, `RESET OFFSET`, `RESTORE`) need explicit privileges and are always audited.
- **Money** uses `DECIMAL`. Rules reject `FLOAT` inputs for monetary columns when the column has the `money` domain.
- **Statement grammar, parameters and error codes are frozen per version** by an RFC before they are implemented.

## Compatibility levels

| Level | Meaning | Example |
|---|---|---|
| **L1 — Wire** | Stock PostgreSQL drivers connect, authenticate and run simple and extended queries | pgjdbc, pgx, psycopg |
| **L2 — Core SQL** | DDL, DML, joins, aggregates, CTEs, windows, transactions behave like PostgreSQL | sqllogictest corpus |
| **L3 — Catalog** | Enough `pg_catalog`/`information_schema` for drivers, ORMs and IDEs | DBeaver, Hibernate, Prisma |
| **L4 — Tools** | `COPY`, cancellation, `pgbench`, `psql` meta-commands | pgbench, go-tpc |

Target: L1 + partial L2 in v0.1, L3 in v0.3, L4 in v1.0.
