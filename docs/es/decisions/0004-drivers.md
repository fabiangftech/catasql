# ADR 0004 — Wrappers de drivers sobre drivers estándar de PostgreSQL (sin núcleo FFI)

- Estado: Aceptada
- Fecha: 2026-12-04

## Contexto
CataSQL necesita módulos "tipo JDBC" para Java, TypeScript, Python, Go y Rust (.NET más adelante). Las opciones eran: reutilizar y envolver los drivers estándar, escribir drivers nativos por lenguaje o construir un único núcleo en Rust expuesto mediante FFI.

## Decisión
- Cada lenguaje tiene un **wrapper delgado** que delega en un driver probado:

  | Lenguaje | Carpeta | Delega en |
  |---|---|---|
  | Java | `drivers/java` | pgjdbc |
  | TypeScript | `drivers/typescript` | node-postgres |
  | Python | `drivers/python` | psycopg 3 |
  | Go | `drivers/go` | pgx v5 |
  | Rust | `crates/client` | tokio-postgres |

- Cada wrapper agrega las APIs de CataSQL (publish, subscribe, ack, evaluate, signal, errores tipados) y la extensión de streaming.
- El comportamiento se mantiene idéntico entre lenguajes mediante **una especificación de protocolo más un corpus de conformidad compartido** (`tests/conformance`). El cliente Rust es la implementación de referencia.
- Si pgjdbc se incluye shaded en el JAR de Java o se declara como dependencia se decide antes del primer release, según los conflictos con aplicaciones que también usan pgjdbc.

## Alternativas consideradas
| Opción | Por qué no |
|---|---|
| Driver nativo por lenguaje (JDBC Type-4 desde cero, etc.) | ~15–30k líneas cada uno; sin ganancia de ecosistema |
| Núcleo Rust + FFI (JNI/FFM, napi-rs, PyO3, cgo) | Binarios nativos por SO/arquitectura. Rompe `CGO_ENABLED=0` en Go. Los usuarios de JDBC esperan Java puro (GraalVM, Java 17). Panics a través de FFI. |
| Forks de drivers (estilo YugabyteDB) | Alto mantenimiento. Reservado para casos en que envolver sea imposible. |

## Consecuencias
- Los primeros clientes utilizables existen desde v0.1 (drivers estándar), y los wrappers agregan valor de forma incremental.
- El código de streaming se porta 4 veces. Esto se mitiga con el corpus de conformidad y el conjunto reducido de frames.
- Reconsiderar un núcleo FFI solo si la lógica del lado del cliente crece de forma significativa (p. ej., enrutamiento del lado del cliente en la fase de clúster).
