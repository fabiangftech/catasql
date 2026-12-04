# Especificación — Gramática (EBNF)

> Borrador de la gramática de las **extensiones de CataSQL** en v0.2–v0.6. El SQL estándar sigue el subconjunto de la gramática de PostgreSQL que acepta `sqlparser-rs`. El parser está en `crates/parser/src/dialect/`.

Notación: `[x]` opcional, `{x}` cero o más, `x | y` alternativa, `'kw'` palabra clave (no distingue mayúsculas de minúsculas).

## Elementos comunes

```ebnf
options        = 'WITH' '(' option { ',' option } ')' ;
option         = ident '=' ( literal | ident | 'SECRET' ident ) ;
duration       = string_literal ;              (* '30 seconds', '24 hours' *)
qualified_name = ident [ '.' ident ] ;
key_clause     = 'KEY' expr | 'KEY' 'BY' expr ;
```

## Transacciones

```ebnf
begin_stmt     = 'BEGIN' [ 'EVENT' 'TRANSACTION' | 'SIMULATION' ]
                 [ 'ISOLATION' 'LEVEL' iso_level ] [ 'READ' ( 'ONLY' | 'WRITE' ) ]
                 [ 'WITH' 'IDEMPOTENCY' 'KEY' string_literal ]
                 [ options ] ;                  (* on_conflict, max_retries *)
iso_level      = 'READ' 'COMMITTED' | 'REPEATABLE' 'READ' | 'SERIALIZABLE' ;
assert_stmt    = 'ASSERT' expr 'ELSE' 'REJECT' string_literal ;
versioned_upd  = update_stmt 'IF' 'VERSION' '=' integer ;
end_sim_stmt   = 'EXPLAIN' 'SIMULATION' | 'END' 'SIMULATION' ;
```

## Topics y eventos

```ebnf
create_topic   = 'CREATE' 'TOPIC' ident
                 [ 'PARTITION' 'BY' ident ] [ 'COLOCATE' 'WITH' qualified_name ]
                 [ options ] ;                  (* partitions, replicas, retention, compression *)
alter_topic    = 'ALTER' 'TOPIC' ident 'SET' ( 'RETENTION' '=' duration
                                             | 'COMPRESSION' '=' string_literal
                                             | 'EVENT' 'SCHEMA' ident [ options ] ) ;
publish_stmt   = 'PUBLISH' 'TO' ident [ key_clause ]
                 ( 'VALUES' '(' assignment { ',' assignment } ')' | select_stmt )
                 [ 'DELIVER' 'AFTER' 'INTERVAL' string_literal ] ;
assignment     = ident '=' expr ;
create_sub     = 'CREATE' 'SUBSCRIPTION' ident 'ON' 'TOPIC' ident [ 'WHERE' expr ] options ;
subscribe_stmt = 'SUBSCRIBE' 'TO' ( ident | '(' select_stmt ')' ) [ 'WHERE' expr ] [ options ] ;
consume_stmt   = 'CONSUME' 'FROM' ident 'GROUP' string_literal
                 [ 'LIMIT' integer ] [ 'INTO' ident ] ;
ack_stmt       = 'ACK' ( ident                                         (* ACK event *)
                       | 'EVENT' 'FROM' ident 'GROUP' string_literal
                         'PARTITION' integer 'OFFSET' integer ) ;
nack_stmt      = 'NACK' 'EVENT' 'FROM' ident 'GROUP' string_literal
                 'PARTITION' integer 'OFFSET' integer [ options ] ;    (* retry_after *)
reset_offset   = 'ALTER' 'SUBSCRIPTION' ident 'RESET' 'OFFSET' 'TO'
                 ( 'EARLIEST' | 'LATEST' | 'TIMESTAMP' string_literal ) ;
policy_stmt    = 'ALTER' 'SUBSCRIPTION' ident 'SET'
                 ( 'RETRY' 'POLICY' | 'FLOW' 'CONTROL' ) '(' option { ',' option } ')' ;
create_stream  = 'CREATE' 'STREAM' ident 'ON' 'TABLE' qualified_name
                 'FOR' dml_op { ',' dml_op } 'INTO' 'TOPIC' ident [ key_clause ] [ options ] ;
topic_source   = 'TOPIC' ident ;                (* utilizable en cláusulas FROM *)
dml_op         = 'INSERT' | 'UPDATE' | 'DELETE' ;
```

## Reglas

```ebnf
create_ruleset = 'CREATE' 'RULESET' ident 'VERSION' integer
                 ( 'FROM' 'VERSION' integer
                 | 'INPUT' '(' column_def { ',' column_def } ')'
                   'RETURNS' data_type 'STRATEGY' strategy ) ;
strategy       = 'FIRST_MATCH' | 'ALL_MATCH' | 'COLLECT' | 'MAX_SCORE'
               | 'CHAIN' | 'PRIORITY' | 'DECISION_TABLE' ;
create_rule    = 'CREATE' 'RULE' ident rule_target
                 [ 'PRIORITY' integer ]
                 [ 'VALID' 'FROM' string_literal 'UNTIL' string_literal ]
                 'WHEN' expr 'THEN' rule_action ;
rule_target    = 'IN' 'RULESET' ident
               | 'ON' 'TABLE' qualified_name ( 'BEFORE' | 'AFTER' ) ( dml_op { ',' dml_op } | 'EXPIRE' )
               | 'ON' 'TOPIC' ident ;
rule_action    = 'RETURN' expr
               | 'REJECT' string_literal
               | 'SET' set_item { ',' set_item }
               | 'PUBLISH' 'TO' ident options
               | atomic_block ;
atomic_block   = 'BEGIN' 'ATOMIC' { statement ';' } 'END' ;
evaluate_stmt  = 'EVALUATE' 'RULESET' ident
                 ( options | 'FOR' '(' select_stmt ')' [ options ] ) ;
evaluate_fn    = 'EVALUATE' '(' ident { ',' expr } ')' ;   (* expresión SQL *)
activate_stmt  = 'ALTER' 'RULESET' ident 'ACTIVATE' 'VERSION' integer ;
compare_stmt   = 'COMPARE' 'RULESET' ident 'VERSION' integer 'AGAINST' 'VERSION' integer
                 'FOR' '(' select_stmt ')' [ options ] ;
decision_table = 'CREATE' 'DECISION' 'TABLE' ident 'IN' 'RULESET' ident
                 'FROM' ( 'CSV' | 'JSON' ) string_literal [ options ] ;
```

## Temporalidad

```ebnf
as_of          = 'AS' 'OF' ( 'TIMESTAMP' string_literal | 'TRANSACTION' integer ) ;
history_stmt   = 'SELECT' 'HISTORY' 'FROM' qualified_name [ 'WHERE' expr ]
                 [ 'BETWEEN' 'TIMESTAMP' string_literal 'AND' 'TIMESTAMP' string_literal ] ;
restore_rows   = 'RESTORE' 'ROWS' 'FROM' qualified_name as_of [ 'WHERE' expr ] ;
```

## Workflows

```ebnf
create_wf      = 'CREATE' 'WORKFLOW' ident 'VERSION' integer
                 ( 'FROM' 'VERSION' integer
                 | 'INITIAL' 'STATE' string_literal
                   'STATES' '(' string_list ')' 'FINAL' 'STATES' '(' string_list ')'
                   'CONTEXT' '(' column_def { ',' column_def } ')' [ options ] ) ;
create_trans   = 'CREATE' 'TRANSITION' ident 'IN' 'WORKFLOW' ident
                 'FROM' string_literal 'TO' string_literal
                 ( 'ON' 'EVENT' string_literal | 'AFTER' 'INTERVAL' string_literal )
                 [ 'WHEN' expr ]
                 'THEN' ( atomic_block | statement | 'EXECUTE' 'TRANSITION' 'ACTION' ident ) ;
start_wf       = 'START' 'WORKFLOW' ident 'KEY' string_literal options ;
signal_wf      = 'SIGNAL' 'WORKFLOW' ident 'KEY' string_literal
                 'EVENT' string_literal [ options ] ;
wf_sub         = 'CREATE' 'WORKFLOW' 'SUBSCRIPTION' ident 'ON' 'TOPIC' ident
                 [ 'WHERE' expr ] 'ROUTE' 'TO' 'WORKFLOW' ident 'KEY' 'BY' expr ;
```

## Políticas de lectura

```ebnf
select_opts    = select_stmt options ;          (* consistency, max_staleness, fallback, priority, timeout *)
read_policy    = 'ALTER' 'TABLE' qualified_name 'SET' 'READ' 'POLICY' '(' option { ',' option } ')' ;
read_only      = 'ALTER' ( 'DATABASE' | 'SCHEMA' | 'TABLE' ) qualified_name
                 [ 'ALTER' 'PARTITION' ident ] 'SET' 'READ' ( 'ONLY' | 'WRITE' ) ;
```

## Notas de implementación del parser

- CataSQL extiende `sqlparser-rs` con un `Dialect` propio y un **pre-despacho** según las primeras palabras clave (`PUBLISH`, `CONSUME`, `ACK`, `NACK`, `EVALUATE`, `SIGNAL`, `START WORKFLOW`, `CREATE TOPIC|RULE|RULESET|WORKFLOW|TRANSITION|STREAM|SUBSCRIPTION|…`). Todo lo demás se delega al dialecto de PostgreSQL.
- El sufijo `WITH (...)` en `SELECT` se interpreta como una lista de opciones a nivel de sentencia, no como un CTE.
- La gramática se congela por versión menor. Todo cambio requiere un RFC y nuevos casos en `tests/logic/parser/*.slt`.
