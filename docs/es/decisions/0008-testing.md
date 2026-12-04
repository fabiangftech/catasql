# ADR 0008 — Pruebas de simulación determinista desde v0.1

- Estado: Aceptada
- Fecha: 2026-12-04

## Contexto
El valor de CataSQL está en sus garantías ante fallas. FoundationDB y TigerBeetle muestran que la simulación determinista encuentra bugs que las pruebas comunes no pueden encontrar, pero solo cuando el código se diseña para ello desde el inicio.

## Decisión
- Una abstracción `Env` en `crates/core` (Clock, Disk, Transport, RNG con semilla), inyectada en todas partes. Las llamadas directas a `Instant::now`, `thread_rng` y `tokio::fs` se prohíben mediante `disallowed-methods` de clippy.
- Un harness de simulación en `tests/simulation` (madsim o turmoil, más un disco simulado que pierde datos no sincronizados e inyecta escrituras parciales y errores de fsync).
- Una pirámide de pruebas como la descrita en [Testing](/es/testing/); Hermitage, sqllogictest, pruebas de caída y Jepsen como puertas de release.

## Consecuencias
- Un pequeño costo inicial en v0.1 (traits, sin tiempo global).
- Toda falla es reproducible a partir de una semilla.
