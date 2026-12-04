# Especificación — Convenciones

La fuente de verdad funcional es el [RFC 0001](/rfcs/0001-feature-specification.md), que contiene ejemplos SQL completos para los 94 grupos de funcionalidades (en español). Esta sección lo convierte en una **especificación técnica**:

| Página | Contenido |
|---|---|
| [Catálogo de funcionalidades](/es/specification/features.md) | Las 94 funcionalidades, con su sintaxis de entrada, el crate responsable y la versión objetivo |
| [Gramática](/es/specification/grammar.md) | EBNF de las extensiones de CataSQL |
| [Garantías](/es/specification/guarantees.md) | Atomicidad, aislamiento, entrega, determinismo |
| [Errores](/es/specification/errors.md) | Mapeo de SQLSTATE y la clase de error `CQ` de CataSQL |
| [Catálogo del sistema](/es/specification/catalog.md) | Tablas `system.*` y la emulación de `pg_catalog` |

## Convenciones

- **La compatibilidad con PostgreSQL es parcial y explícita.** El SQL estándar sigue la semántica de PostgreSQL en lo que está implementado. Todo lo que no está implementado falla con `0A000 feature_not_supported`. Nunca hace algo distinto de forma silenciosa.
- **Las extensiones de CataSQL** (topics, reglas, workflows, políticas…) son sentencias nuevas u opciones `WITH (...)`. En los ejemplos se marcan con `-- CataSQL extension`.
- **Las palabras clave** no distinguen mayúsculas de minúsculas. Los identificadores siguen las reglas de PostgreSQL (se convierten a minúsculas salvo que vayan entre comillas).
- **Las opciones** usan `WITH (key = value, …)`. Las duraciones son strings que se interpretan como intervalos (`'30 seconds'`, `'24 hours'`). Los tamaños son strings con unidades (`'64 MB'`).
- **Las sentencias destructivas** (`DROP`, `TRUNCATE`, `RESET OFFSET`, `RESTORE`) requieren privilegios explícitos y siempre se auditan.
- **Los montos de dinero** usan `DECIMAL`. Las reglas rechazan entradas `FLOAT` en columnas monetarias cuando la columna tiene el dominio `money`.
- **La gramática de las sentencias, los parámetros y los códigos de error se congelan por versión** mediante un RFC antes de implementarse.

## Niveles de compatibilidad

| Nivel | Significado | Ejemplo |
|---|---|---|
| **L1 — Wire** | Los drivers estándar de PostgreSQL se conectan, se autentican y ejecutan consultas simples y extendidas | pgjdbc, pgx, psycopg |
| **L2 — SQL núcleo** | DDL, DML, joins, agregaciones, CTE, funciones de ventana y transacciones se comportan como en PostgreSQL | corpus de sqllogictest |
| **L3 — Catálogo** | Suficiente `pg_catalog`/`information_schema` para drivers, ORM e IDE | DBeaver, Hibernate, Prisma |
| **L4 — Herramientas** | `COPY`, cancelación, `pgbench`, metacomandos de `psql` | pgbench, go-tpc |

Objetivo: L1 + L2 parcial en v0.1, L3 en v0.3, L4 en v1.0.
