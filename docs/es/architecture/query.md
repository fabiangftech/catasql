# Procesamiento de consultas

Cómo un `SELECT` pasa de texto SQL a filas (v0.1 paso 7). Código: `crates/planner` (binding, planificación, `EXPLAIN`) y `crates/executor` (ejecución).

```mermaid
flowchart LR
    SQL[Texto SQL] --> P[parser<br/>sqlparser, dialecto PostgreSQL]
    P --> B[binder<br/>nombres, tipos, agregaciones]
    B --> T[árbol de operadores<br/>scans · joins · agregación · orden · límite]
    T --> X[ejecutor<br/>lee a través de la transacción]
    T --> E[EXPLAIN]
```

## Binding

- **Nombres.** Cada tabla del `FROM` ocupa un rango fijo de posiciones en la fila combinada, en el orden del `FROM`. Los nombres sin calificar deben ser únicos (si no, `42702`). Las columnas de `USING` se fusionan: `*` las lista una sola vez, primero.
- **Tipos.** Las expresiones escalares se tipan como en PostgreSQL: los literales sin tipo y los parámetros `$n` toman el tipo del contexto, el overflow de enteros es `22003` y la lógica es de tres valores.
- **Agrupación.** Antes del binding, las llamadas a funciones de agregación y las expresiones de `GROUP BY` en la lista del select, en `HAVING` y en `ORDER BY` se reemplazan por referencias a la salida de la agregación. Cualquier otra referencia a columna falla entonces con `42803`, como en PostgreSQL. `GROUP BY` acepta posiciones y nombres de salida.
- **`ORDER BY`** acepta posiciones y nombres de salida, y expresiones arbitrarias; una expresión que no está en la lista del select se calcula como columna oculta (no se permite con `DISTINCT`, `42P10`).

## El árbol de operadores

| Nodo | Qué hace |
|---|---|
| Scan | Lee una tabla: búsqueda por clave primaria, búsqueda por índice en las columnas iniciales fijadas por `col = constante`, o scan completo. Aplica las condiciones que se le empujaron. |
| Hash join | Joins por igualdad: carga el lado derecho en una tabla hash según sus claves y la consulta con cada fila izquierda. Inner, left, right y full. Las claves NULL nunca coinciden. |
| Nested loop | Joins sin una igualdad utilizable (por ejemplo `a.x < b.y`) y cross joins. Los mismos cuatro tipos. |
| Aggregate | `count`, `sum`, `avg`, `min`, `max`, `bool_and`/`bool_or`/`every`, con `DISTINCT` y `FILTER (WHERE …)`. Sin `GROUP BY` siempre devuelve una fila. |
| Filter, Project, Distinct, Sort, Limit | Lo que indica su nombre. El orden es estable; los NULL van al final en orden ascendente y al principio en descendente, salvo que `NULLS FIRST/LAST` diga otra cosa. |

El árbol de joins es **left-deep en el orden del `FROM`**: todavía no se reordenan los joins. Poner primero la tabla más selectiva queda a cargo de la consulta.

### Dónde corren las condiciones

Una condición del `WHERE` corre lo antes posible, pero nunca debajo de un outer join que pueda extender con NULL una tabla que lee:

| La condición lee | Se coloca |
|---|---|
| una tabla que ningún outer join extiende con NULL | en el scan de esa tabla, donde puede elegir un índice |
| varias tablas, la última unida con un inner join | en ese join; las igualdades entre ambos lados se vuelven claves hash |
| una tabla extendida con NULL por su propio `LEFT`/`FULL` join | en un filtro justo después de ese join |
| una tabla que un `RIGHT`/`FULL` join posterior puede extender con NULL | en un filtro arriba de todo |

Las condiciones del `ON` se quedan en su join, salvo las que leen solo la tabla nueva de un inner join o `LEFT` join, que van a su scan. Un `false` constante vacía el primer scan.

## Ejecución

Cada nodo materializa sus filas. Es simple y alcanza para v0.1. La ejecución en streaming (y llevar a disco los sorts, hashes y agregaciones grandes) llega con los benchmarks del paso 9 y después.

Todas las lecturas pasan por la transacción, así que una transacción SERIALIZABLE las registra automáticamente ([Transacciones](/es/architecture/transactions.md)).

### Sentencias preparadas y caché de planes

Una sentencia preparada se enlaza una sola vez en un *plan genérico*: cada `$n` queda como una expresión de parámetro que se evalúa con los valores de cada ejecución, y una búsqueda por clave primaria o por índice sobre `col = $n` toma la clave del parámetro al ejecutar (una clave NULL no encuentra nada). Bind y Execute solo completan los valores, como hace PostgreSQL desde su sexta ejecución.

La clave del caché es la **versión del catálogo**: el timestamp de commit de la última transacción que escribió el keyspace del catálogo (tablas, índices, roles, privilegios). Cualquier DDL, `GRANT` o cambio de roles invalida todos los planes guardados. Una transacción que cambió el catálogo, o cuyo snapshot es anterior al último cambio del catálogo, no usa el caché. La sesión guarda los privilegios de `current_user` con la misma versión; la verificación de privilegios igual corre en cada ejecución.

Las sentencias que necesitan el valor de un parámetro al planificar (`LIMIT $1`) y `EXPLAIN` (que muestra los valores) se planifican en cada ejecución.

## EXPLAIN

`EXPLAIN` imprime el árbol con el formato de texto de PostgreSQL, sin costos (todavía no hay modelo de costos). `EXPLAIN ANALYZE` ejecuta la consulta y agrega `(actual rows=N loops=1)` a cada nodo, y `Rows Removed by Filter` donde un filtro se muestra en su nodo. Se aceptan las opciones entre paréntesis (`ANALYZE`, `COSTS`, `VERBOSE`, `BUFFERS`, `TIMING`, `SUMMARY`, `SETTINGS`); solo `ANALYZE` cambia la salida.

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

`EXPLAIN ANALYZE` de `INSERT`/`UPDATE`/`DELETE` todavía no está soportado (`0A000`); el `EXPLAIN` simple de esas sentencias sí.

## Diferencias con PostgreSQL

- `sum(bigint)` devuelve `bigint` (el overflow es `22003`) y `avg` de enteros devuelve `double precision`: PostgreSQL devuelve `numeric` en ambos casos, y CataSQL todavía no tiene ese tipo.
- El texto se compara y ordena por bytes (la collation `C`).
- Todavía no soportado (`0A000`): subconsultas, `WITH`, `UNION`/`INTERSECT`/`EXCEPT`, funciones de ventana, joins `NATURAL`, `FULL JOIN … USING`, `DISTINCT ON`, `GROUPING SETS`, y joins `RIGHT`/`FULL` después de una coma en el `FROM`.

## Tests

`tests/logic/{joins,aggregates,order,explain,joinmethods}.slt` corren sobre ambos motores de almacenamiento. `joinmethods.slt` verifica que los hash joins y los nested loops coincidan, para los cuatro tipos de join, contra resultados calculados de forma independiente con la semántica de PostgreSQL.
