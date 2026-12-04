# Arquitectura — Motor de reglas

## Pipeline

```mermaid
flowchart LR
    SQL[CREATE RULESET / RULE<br/>DECISION TABLE] --> P[parser]
    P --> AST[AST tipado]
    AST --> SEM[Verificación semántica<br/>tipos · NULL · determinismo · ciclos]
    SEM --> IR[IR de reglas<br/>DAG de tablas + expresiones]
    IR --> HASH[Hash de contenido<br/>versión inmutable]
    HASH --> REG[(registry<br/>filas del catálogo)]
    REG --> IDX[Índice de candidatas<br/>por tabla · operación · columna]
    IDX --> EV[evaluador]
    EV --> ACT[Acciones<br/>RETURN · REJECT · SET · PUBLISH · bloque ATOMIC]
    EV --> TR[Traza<br/>opcional]
```

Organización del código: `crates/rules/src/{compiler,matcher,evaluator,registry,simulator}/`.

## Compilación

| Paso | Salida | Errores |
|---|---|---|
| Parse | AST (`RulesetDef`, `RuleDef`, `DecisionTable`) | Error de sintaxis `42601` |
| Bind | Columnas y tipos resueltos contra `INPUT (...)`, `NEW`/`OLD`, o el esquema del evento | `42703` columna no definida |
| Verificación de determinismo | Rechaza funciones volátiles (`now()` → momento de evaluación, `random()`, E/S, WASM no determinista) | `CQ030 non_deterministic_rule` |
| Verificación de ciclos | Grafo estático de regla → PUBLISH → topic → regla | `CQ031 rule_cycle` (estático), presupuesto en tiempo de ejecución `CQ032` |
| Lower | IR: predicados como árboles de expresiones tipadas; tablas de decisión como arreglos columnares de condiciones | |
| Hash | `blake3(IR)` = identidad de la versión | |

## Índice de candidatas (red alfa)

Para cada `(table, operation)` y cada topic, el matcher construye:

- **Índice de igualdad:** `column = const` → `HashMap<value, Vec<rule_id>>`
- **Índice de rangos:** `column {<,<=,>,>=,BETWEEN} const` → interval tree
- **Lista residual:** reglas con predicados no indexables (se evalúan siempre)
- **Filtro de columnas:** para `UPDATE`, se omiten las reglas cuyas columnas referenciadas no cambiaron. Los predicados `IS DISTINCT FROM` sobre `NEW/OLD` cuentan como referencias.

Los predicados idénticos se evalúan una vez por fila y se comparten entre reglas.

## Estrategias (hit policies)

| Estrategia | Equivalente DMN | Salida |
|---|---|---|
| `FIRST_MATCH` | First | Primera coincidencia por `(priority DESC, rule_id ASC)` |
| `PRIORITY` | Priority | Salida de mayor prioridad; empates → error `CQ033` |
| `ALL_MATCH` | Rule order | Todas las salidas que coinciden, en orden |
| `COLLECT` | Collect (+ SUM/MIN/MAX/COUNT) | Valor agregado |
| `MAX_SCORE` | — | Salida con la expresión de puntaje máxima |
| `CHAIN` | — | La salida de cada regla alimenta a la siguiente (profundidad acotada) |
| `DECISION_TABLE` | Unique/First por tabla | Una fila de una tabla de decisión |

## Fases de ejecución dentro de una sentencia DML

```mermaid
sequenceDiagram
    participant X as executor
    participant M as matcher
    participant E as evaluador
    participant T as buffer de la txn
    X->>M: candidates(table, op, changed_cols)
    M-->>X: [reglas transform], [reglas validate], [reglas after]
    X->>E: fase 1 TRANSFORM (SET NEW.x = …) en orden de prioridad
    X->>E: fase 2 VALIDATE (REJECT …) → abortar la sentencia si hay rechazo
    X->>T: escribir fila + índices
    X->>E: fase 3 AFTER (PUBLISH …, bloques ATOMIC) → efectos en buffer
    Note over X,T: restricciones diferidas y reglas de agregación se reverifican en COMMIT
```

## Versionado y fijación (pinning)

- `CREATE RULESET … VERSION n` crea una versión inmutable. `ALTER RULESET … ACTIVATE VERSION n` es una escritura en el catálogo, por lo que es transaccional.
- Cada transacción fija las versiones activas que lee, en su `read_ts`. Activar una versión a mitad de una transacción no afecta a esa transacción.
- El historial de decisiones (`system.rule_decisions`, cuando el tracing está activado) almacena `(ruleset, version_hash, inputs_ref, output, commit_ts)`.

## Explicabilidad

`EXPLAIN RULESET … WITH (…)` ejecuta el evaluador en modo traza y devuelve:

| Columna | Significado |
|---|---|
| `ruleset`, `version` | Nombre más número de versión y hash |
| `rule`, `priority` | Cada regla candidata |
| `result` | `TRUE` / `FALSE` / `SKIPPED` (no alcanzada) / `NOT_CANDIDATE` (descartada por el índice) |
| `predicates` | Valores por predicado. Enmascarados según los privilegios de columna. |
| `duration_us` | Tiempo de evaluación |

## Simulación y comparación

```mermaid
flowchart LR
    SNAP[Snapshot @ ts] --> V1[Evaluar versión 1]
    SNAP --> V2[Evaluar versión 2]
    V1 & V2 --> DIFF[Diff de decisiones<br/>match_rate · filas modificadas · conflictos]
```

`BEGIN SIMULATION` se ejecuta con un **buffer de escritura descartable**: la validación del commit se ejecuta, pero el batch nunca se escribe. Los eventos publicados van a un sink simulado en memoria, y los conectores y webhooks quedan deshabilitados.

## Límites

| Límite | Por defecto | SQLSTATE al excederse |
|---|---|---|
| Activaciones por transacción | 10,000 | `CQ032` |
| Profundidad de CHAIN | 16 | `CQ032` |
| Tiempo de evaluación por fila | 10 ms | `57014` |
| Fuel / memoria WASM | según la definición de la función | `CQ034` |
