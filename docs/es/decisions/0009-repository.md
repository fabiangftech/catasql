# ADR 0009 — Monorepo con carpetas de una sola palabra

- Estado: Aceptada
- Fecha: 2026-12-04

## Contexto
El proyecto tiene un motor en Rust, cinco o más drivers de lenguajes, varias familias de pruebas, herramientas de estrés y documentación bilingüe. Los contribuidores necesitan encontrar las cosas rápido.

## Decisión
- Un único monorepo: `crates/`, `drivers/`, `tests/`, `stress/`, `benchmarks/`, `examples/`, `deploy/`, `tools/`, `docs/`.
- **Cada nombre de carpeta es una sola palabra en inglés y en minúsculas** (`core`, `storage`, `java`, `typescript`, `integration`, `stress`…).
- Los nombres de paquetes en los registros mantienen sus propias convenciones (`catasql-core`, `@catasql/client`).
- Los drivers se versionan de forma independiente, con tags con prefijo de ruta (`drivers/go/vX.Y.Z` es obligatorio para Go).

## Consecuencias
- Algunos nombres son menos específicos (`crates/client` en lugar de `rust-client`). El contexto lo da la carpeta padre.
- Los filtros de rutas de CI se corresponden uno a uno con las carpetas (`drivers/python/**` → job de Python).
