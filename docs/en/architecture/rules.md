# Architecture — Rule engine

## Pipeline

```mermaid
flowchart LR
    SQL[CREATE RULESET / RULE<br/>DECISION TABLE] --> P[parser]
    P --> AST[Typed AST]
    AST --> SEM[Semantic check<br/>types · NULL · determinism · cycles]
    SEM --> IR[Rule IR<br/>DAG of tables + expressions]
    IR --> HASH[Content hash<br/>immutable version]
    HASH --> REG[(registry<br/>catalog rows)]
    REG --> IDX[Candidate index<br/>per table · op · column]
    IDX --> EV[evaluator]
    EV --> ACT[Actions<br/>RETURN · REJECT · SET · PUBLISH · ATOMIC block]
    EV --> TR[Trace<br/>optional]
```

Code layout: `crates/rules/src/{compiler,matcher,evaluator,registry,simulator}/`.

## Compilation

| Step | Output | Errors |
|---|---|---|
| Parse | AST (`RulesetDef`, `RuleDef`, `DecisionTable`) | Syntax error `42601` |
| Bind | Columns and types resolved against `INPUT (...)`, `NEW`/`OLD`, or the event schema | `42703` undefined column |
| Determinism check | Rejects volatile functions (`now()` → evaluation time, `random()`, I/O, non-deterministic WASM) | `CQ030 non_deterministic_rule` |
| Cycle check | Static graph of rule → PUBLISH → topic → rule | `CQ031 rule_cycle` (static), runtime budget `CQ032` |
| Lower | IR: predicates as typed expression trees; decision tables as columnar condition arrays | |
| Hash | `blake3(IR)` = version identity | |

## Candidate index (alpha network)

For each `(table, operation)` and each topic, the matcher builds:

- **Equality index:** `column = const` → `HashMap<value, Vec<rule_id>>`
- **Range index:** `column {<,<=,>,>=,BETWEEN} const` → interval tree
- **Residual list:** rules with non-indexable predicates (evaluated always)
- **Column filter:** for `UPDATE`, rules whose referenced columns did not change are skipped. `IS DISTINCT FROM` predicates on `NEW/OLD` count as references.

Identical predicates are evaluated once per row and shared across rules.

## Strategies (hit policies)

| Strategy | DMN equivalent | Output |
|---|---|---|
| `FIRST_MATCH` | First | First match by `(priority DESC, rule_id ASC)` |
| `PRIORITY` | Priority | Highest-priority output; ties → error `CQ033` |
| `ALL_MATCH` | Rule order | Every matching output, in order |
| `COLLECT` | Collect (+ SUM/MIN/MAX/COUNT) | Aggregated value |
| `MAX_SCORE` | — | Output with the max score expression |
| `CHAIN` | — | The output of each rule feeds the next (bounded depth) |
| `DECISION_TABLE` | Unique/First per table | A row of a decision table |

## Execution phases within a DML statement

```mermaid
sequenceDiagram
    participant X as executor
    participant M as matcher
    participant E as evaluator
    participant T as txn buffer
    X->>M: candidates(table, op, changed_cols)
    M-->>X: [transform rules], [validate rules], [after rules]
    X->>E: phase 1 TRANSFORM (SET NEW.x = …) in priority order
    X->>E: phase 2 VALIDATE (REJECT …) → abort statement on reject
    X->>T: write row + indexes
    X->>E: phase 3 AFTER (PUBLISH …, ATOMIC blocks) → buffered effects
    Note over X,T: deferred constraints and aggregate rules re-checked at COMMIT
```

## Versioning and pinning

- `CREATE RULESET … VERSION n` creates an immutable version. `ALTER RULESET … ACTIVATE VERSION n` is a catalog write, so it is transactional.
- Each transaction pins the active versions it reads, at its `read_ts`. Activating a version in the middle of a transaction does not affect that transaction.
- Decision history (`system.rule_decisions`, when tracing is on) stores `(ruleset, version_hash, inputs_ref, output, commit_ts)`.

## Explainability

`EXPLAIN RULESET … WITH (…)` runs the evaluator in trace mode and returns:

| Column | Meaning |
|---|---|
| `ruleset`, `version` | Name plus version number and hash |
| `rule`, `priority` | Each candidate rule |
| `result` | `TRUE` / `FALSE` / `SKIPPED` (not reached) / `NOT_CANDIDATE` (filtered out by the index) |
| `predicates` | Per-predicate values. Masked according to column privileges. |
| `duration_us` | Evaluation time |

## Simulation and comparison

```mermaid
flowchart LR
    SNAP[Snapshot @ ts] --> V1[Evaluate version 1]
    SNAP --> V2[Evaluate version 2]
    V1 & V2 --> DIFF[Decision diff<br/>match_rate · changed rows · conflicts]
```

`BEGIN SIMULATION` runs with a **discarding write buffer**: commit validation runs, but the batch is never written. Published events go to an in-memory simulated sink, and connectors and webhooks are disabled.

## Limits

| Limit | Default | SQLSTATE when exceeded |
|---|---|---|
| Activations per transaction | 10,000 | `CQ032` |
| CHAIN depth | 16 | `CQ032` |
| Evaluation time per row | 10 ms | `57014` |
| WASM fuel / memory | per function definition | `CQ034` |
