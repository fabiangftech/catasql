# Specification — Grammar (EBNF)

> Draft grammar for the **CataSQL extensions** in v0.2–v0.6. Standard SQL follows the PostgreSQL grammar subset accepted by `sqlparser-rs`. The parser lives in `crates/parser/src/dialect/`.

Notation: `[x]` optional, `{x}` zero or more, `x | y` alternative, `'kw'` keyword (case-insensitive).

## Common

```ebnf
options        = 'WITH' '(' option { ',' option } ')' ;
option         = ident '=' ( literal | ident | 'SECRET' ident ) ;
duration       = string_literal ;              (* '30 seconds', '24 hours' *)
qualified_name = ident [ '.' ident ] ;
key_clause     = 'KEY' expr | 'KEY' 'BY' expr ;
```

## Transactions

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

## Topics and events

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
topic_source   = 'TOPIC' ident ;                (* usable in FROM clauses *)
dml_op         = 'INSERT' | 'UPDATE' | 'DELETE' ;
```

## Rules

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
evaluate_fn    = 'EVALUATE' '(' ident { ',' expr } ')' ;   (* SQL expression *)
activate_stmt  = 'ALTER' 'RULESET' ident 'ACTIVATE' 'VERSION' integer ;
compare_stmt   = 'COMPARE' 'RULESET' ident 'VERSION' integer 'AGAINST' 'VERSION' integer
                 'FOR' '(' select_stmt ')' [ options ] ;
decision_table = 'CREATE' 'DECISION' 'TABLE' ident 'IN' 'RULESET' ident
                 'FROM' ( 'CSV' | 'JSON' ) string_literal [ options ] ;
```

## Temporal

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

## Read policies

```ebnf
select_opts    = select_stmt options ;          (* consistency, max_staleness, fallback, priority, timeout *)
read_policy    = 'ALTER' 'TABLE' qualified_name 'SET' 'READ' 'POLICY' '(' option { ',' option } ')' ;
read_only      = 'ALTER' ( 'DATABASE' | 'SCHEMA' | 'TABLE' ) qualified_name
                 [ 'ALTER' 'PARTITION' ident ] 'SET' 'READ' ( 'ONLY' | 'WRITE' ) ;
```

## Parser implementation notes

- CataSQL extends `sqlparser-rs` with a custom `Dialect` and a **pre-dispatch** on the first keywords (`PUBLISH`, `CONSUME`, `ACK`, `NACK`, `EVALUATE`, `SIGNAL`, `START WORKFLOW`, `CREATE TOPIC|RULE|RULESET|WORKFLOW|TRANSITION|STREAM|SUBSCRIPTION|…`). Everything else is delegated to the PostgreSQL dialect.
- The `WITH (...)` suffix on `SELECT` is parsed as a statement-level option list, not as a CTE.
- The grammar is frozen per minor version. Every change needs an RFC and new `tests/logic/parser/*.slt` cases.
