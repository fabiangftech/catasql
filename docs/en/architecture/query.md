# Query processing

How a `SELECT` goes from SQL text to rows (v0.1 step 7). Code: `crates/planner` (binding, planning, `EXPLAIN`) and `crates/executor` (execution).

```mermaid
flowchart LR
    SQL[SQL text] --> P[parser<br/>sqlparser, PostgreSQL dialect]
    P --> B[binder<br/>names, types, aggregates]
    B --> T[operator tree<br/>scans · joins · aggregate · sort · limit]
    T --> X[executor<br/>reads through the transaction]
    T --> E[EXPLAIN]
```

## Binding

- **Names.** Every `FROM` table gets a fixed range of positions in the joined row, in `FROM` order. Unqualified names must be unique (`42702` otherwise). `USING` columns are merged: `*` lists them once, first.
- **Types.** Scalar expressions are typed as in PostgreSQL: untyped literals and `$n` parameters take their type from context, integer overflow is `22003`, logic is three-valued.
- **Grouping.** Aggregate calls and `GROUP BY` expressions in the select list, `HAVING` and `ORDER BY` are replaced by references to the aggregation output before binding. Any other column reference then fails with `42803`, as in PostgreSQL. `GROUP BY` accepts output positions and output names.
- **`ORDER BY`** accepts output positions, output names and arbitrary expressions; an expression not in the select list is computed as a hidden column (not allowed with `DISTINCT`, `42P10`).

## The operator tree

| Node | Does |
|---|---|
| Scan | Reads one table: primary key lookup, index lookup on the leading index columns fixed by `col = constant`, or a full scan. Applies the conditions pushed down to it. |
| Hash join | Equi-joins: loads the right side into a hash table on its keys and probes it with each left row. Inner, left, right and full. NULL keys never match. |
| Nested loop | Joins without a usable equality (for example `a.x < b.y`), and cross joins. Same four kinds. |
| Aggregate | `count`, `sum`, `avg`, `min`, `max`, `bool_and`/`bool_or`/`every`, with `DISTINCT` and `FILTER (WHERE …)`. Without `GROUP BY` it always returns one row. |
| Filter, Project, Distinct, Sort, Limit | As named. Sorting is stable; NULLs go last ascending and first descending unless `NULLS FIRST/LAST` says otherwise. |

The join tree is **left-deep in `FROM` order**: no join reordering yet. Writing the most selective table first is up to the query.

### Where conditions run

A `WHERE` condition runs as early as possible, but never below an outer join that can NULL-extend a table it reads:

| Condition reads | Placed |
|---|---|
| one table that no outer join NULL-extends | in that table's scan, where it can pick an index |
| several tables, last joined by an inner join | in that join; equalities between the two sides become hash keys |
| a table NULL-extended by its own `LEFT`/`FULL` join | in a filter right after that join |
| a table a later `RIGHT`/`FULL` join can NULL-extend | in a filter on top |

`ON` conditions stay with their join, except those that read only the join's new table on an inner or `LEFT` join, which go into its scan. A constant `false` empties the first scan.

## Execution

Every node materializes its rows. This is simple and enough for v0.1. Streaming execution (and spilling large sorts, hashes and aggregates to disk) comes with the benchmarks in step 9 and later.

All reads go through the transaction, so a SERIALIZABLE transaction records them automatically ([Transactions](/en/architecture/transactions.md)).

### Prepared statements and the plan cache

A prepared statement is bound once into a *generic plan*: each `$n` stays a parameter expression, evaluated with the values of each execution, and a primary-key or index lookup on `col = $n` takes its key from the parameter at run time (a NULL key matches nothing). Bind and Execute then only fill in the values, as PostgreSQL does from its sixth execution on.

The cache is keyed by the **catalog version**: the commit timestamp of the last transaction that wrote the catalog keyspace (tables, indexes, roles, privileges). Any DDL, `GRANT` or role change invalidates every cached plan. A transaction that changed the catalog itself, or whose snapshot is older than the latest catalog change, bypasses the cache. The session caches `current_user`'s privileges under the same version; the privilege check itself still runs on every execution.

Statements that need a parameter's value while planning (`LIMIT $1`) and `EXPLAIN` (which shows the values) are planned on every execution.

## EXPLAIN

`EXPLAIN` prints the tree in PostgreSQL's text layout, without costs (there is no cost model yet). `EXPLAIN ANALYZE` runs the query and adds `(actual rows=N loops=1)` to each node and `Rows Removed by Filter` where a filter is shown on its node. Options in parentheses (`ANALYZE`, `COSTS`, `VERBOSE`, `BUFFERS`, `TIMING`, `SUMMARY`, `SETTINGS`) are accepted; only `ANALYZE` changes the output.

```text
HashAggregate  (actual rows=1 loops=1)
  Group Key: c.name
  Filter: (count(*) > 1)
  Rows Removed by Filter: 1
  ->  Hash Left Join  (actual rows=3 loops=1)
        Hash Cond: (c.id = o.customer)
        ->  Seq Scan on customers c  (actual rows=2 loops=1)
        ->  Hash
              ->  Seq Scan on orders o  (actual rows=3 loops=1)
```

`EXPLAIN ANALYZE` of `INSERT`/`UPDATE`/`DELETE` is not supported yet (`0A000`); plain `EXPLAIN` of them is.

## Differences from PostgreSQL

- `sum(bigint)` returns `bigint` (overflow is `22003`) and `avg` of integers returns `double precision`: PostgreSQL returns `numeric` for both, which CataSQL does not have yet.
- Text compares and sorts by bytes (the `C` collation).
- Not supported yet (`0A000`): subqueries, `WITH`, `UNION`/`INTERSECT`/`EXCEPT`, window functions, `NATURAL` joins, `FULL JOIN … USING`, `DISTINCT ON`, `GROUPING SETS`, `RIGHT`/`FULL` joins after a comma in `FROM`.

## Tests

`tests/logic/{joins,aggregates,order,explain,joinmethods}.slt` run on both storage engines. `joinmethods.slt` checks that hash joins and nested loops agree, for all four join kinds, against results computed independently with PostgreSQL semantics.
