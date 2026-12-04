# CataSQL documentation

> **Store. Decide. React. Scale.**
>
> CataSQL is a relational, reactive and rule-native database written in **Rust**. One transaction can modify rows, evaluate business rules, publish events and acknowledge consumed events — and all of it commits or rolls back together.

> [!NOTE]
> Status: **design phase (pre-v0.1)**. Everything here is a proposal. Nothing described is implemented yet. The functional source of truth is [RFC 0001](/rfcs/0001-feature-specification.md) (Spanish).

## How this documentation is organized

| Section | Folder | What you will find |
|---|---|---|
| Overview | `overview/` | Vision, pillars, scope, naming, glossary |
| Research | `research/` | State-of-the-art investigation (done with parallel research agents) and the options it compared |
| Specification | `specification/` | CataSQL dialect conventions, feature catalog, EBNF grammar, guarantees, errors, system tables |
| Architecture | `architecture/` | Components, data flow, key encoding, diagrams (Mermaid) |
| Protocol | `protocol/` | PostgreSQL wire compatibility and the CataSQL streaming extension |
| Drivers | `drivers/` | JDBC and client modules for TypeScript, Python, Go and Rust |
| Repository | `repository/` | Monorepo layout, folder paths and naming rules |
| Testing | `testing/` | Test pyramid, integration, conformance, stress and benchmarks |
| Infrastructure | `infra/` | Ephemeral AWS EC2 test machines managed with Terraform |
| Lifecycle | `lifecycle/` | How the project is built and tested: inner, PR, nightly (AWS) and release loops |
| Roadmap | `roadmap/` | Versions, milestones, exit criteria |
| Decisions | `decisions/` | Architecture Decision Records (ADR) |

## Reading paths

```mermaid
flowchart LR
    A[New to CataSQL] --> O[overview] --> S[specification/features] --> R[roadmap]
    B[Engine contributor] --> AR[architecture] --> T[architecture/transactions] --> ST[architecture/storage] --> TE[testing]
    C[Driver contributor] --> P[protocol] --> PS[protocol/streaming] --> D[drivers] --> I[testing/integration]
    D2[Decision maker] --> RS[research] --> AD[decisions]
```

## The one-word folder rule

Every folder in the repository — and in these docs — is named with **a single lowercase word**: `core`, `storage`, `events`, `java`, `typescript`, `tests`, `integration`, `stress`… See [Repository layout](/en/repository/).
