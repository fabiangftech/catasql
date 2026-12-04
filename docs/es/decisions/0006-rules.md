# ADR 0006 — IR de reglas compilado; tablas de decisión primero; Rete solo cuando se justifique

- Estado: Aceptada
- Fecha: 2026-12-04

## Contexto
Las reglas deben ser tipadas, deterministas, versionadas, explicables y rápidas (meta: >100k evaluaciones simples por segundo por nodo). La mayoría de las reglas de negocio son tablas de decisión sin estado.

## Decisión
- Compilar las reglas a un IR tipado (un DAG de tablas de decisión y expresiones), **direccionado por hash de contenido e inmutable** por versión.
- Un **índice de candidatos** al estilo de una alpha network (hash de igualdad, intervalos de rango, lista residual, filtro de columnas modificadas).
- Vocabulario de hit policies alineado con DMN (`FIRST_MATCH`, `PRIORITY`, `COLLECT`, …).
- Semántica de expresiones basada en los principios de CEL (no Turing-completa, con verificación de tipos). Se evaluará reutilizar el crate `cel`.
- Beta networks al estilo de Rete/Phreak solo para correlaciones entre hechos (después de v0.4, si se necesita).
- Sin I/O, aleatoriedad ni hora de reloj dentro de las reglas.

## Alternativas consideradas
| Opción | Por qué no |
|---|---|
| Embeber GoRules ZEN | Un modelo JSON separado (JDM); no comparte el sistema de tipos de SQL ni el contexto transaccional. Se mantiene como referencia de diseño. |
| Interpretar el texto SQL por fila | Demasiado lento; no es explicable |
| Rete completo desde el primer día | El costo en memoria y complejidad no se justifica para tablas de decisión |

## Consecuencias
- `EXPLAIN RULESET` y la simulación reutilizan el evaluador en modo traza.
- Las verificaciones estrictas de determinismo pueden rechazar algunas funciones dentro de las reglas (`CQ030`).
