# Repositorio — Convenciones

## Nomenclatura

| Elemento | Convención | Ejemplo |
|---|---|---|
| Carpetas | Una palabra en minúsculas | `crates/transaction`, `drivers/python` |
| Crates de Rust | `catasql-<folder>` | `catasql-events` |
| Módulos / archivos de Rust | `snake_case` | `key_codec.rs` |
| Binarios | `catasqld` (servidor), `catasql` (CLI) | |
| Paquetes Java | `io.catasql.<area>` | `io.catasql.jdbc` |
| npm | `@catasql/<name>` | `@catasql/client` |
| Python | `catasql` | `import catasql` |
| Go | paquete `catasql` | `catasql.Connect(ctx, dsn)` |
| Esquema de sistema SQL | `system.<snake_case>` | `system.consumer_lag` |
| Códigos de error | SQLSTATE de 5 caracteres; clase específica de CataSQL `CQ` | `CQ001` |

## Ramas y commits

- Trunk-based sobre `main`, con ramas de corta duración `feature/<topic>`, `fix/<topic>` y `docs/<topic>`.
- Conventional commits: `feat(events): add NACK with retry_after`, `fix(storage): …`, `docs: …`. El scope es el **nombre de la carpeta** (`core`, `rules`, `java`, `typescript`…).
- Todo PR que cambia el comportamiento actualiza la página correspondiente en `docs/en` **y** en `docs/es`.

## Versionado

| Artefacto | Esquema | Tag |
|---|---|---|
| Servidor + crates | SemVer, publicados juntos | `v0.1.0` |
| Driver Java | SemVer, independiente | `java/v0.1.0` |
| Driver TypeScript | SemVer, independiente | `typescript/v0.1.0` |
| Driver Python | SemVer, independiente | `python/v0.1.0` |
| Driver Go | SemVer, **tag con prefijo de ruta requerido por Go** | `drivers/go/v0.1.0` |
| Extensión de streaming del wire | Versión entera del protocolo negociada al inicio | `catasql.protocol_version=1` |

En [Drivers](/es/drivers/) se publica una **matriz de compatibilidad** (versión del servidor × versión del driver).

## Reglas de código Rust

- `#![forbid(unsafe_code)]` por defecto. `unsafe` se permite solo en los módulos listados en las excepciones de `deny.toml`, y cada bloque necesita un comentario `// SAFETY:` y cobertura con Miri.
- Nada de `std::time::Instant::now()`, `rand::thread_rng()` ni `tokio::fs` directos. Usa `Env` (`crates/core/src/env/`). Esto se impone con `disallowed-methods` de clippy.
- Nada de iterar un `HashMap` cuando el orden afecta los resultados. Usa `BTreeMap` o `IndexMap`.
- Errores: `thiserror` en librerías, `anyhow` solo en binarios y tests. Todo error visible para el usuario se mapea a un SQLSTATE.
- Formato: valores por defecto de `rustfmt`. Lints: `clippy -D warnings`.
- Los elementos públicos llevan rustdoc; los módulos complejos enlazan a la página de documentación correspondiente.

## Reglas de documentación

- Bilingüe: `docs/en/<area>/<page>.md` y `docs/es/<area>/<page>.md` mantienen **los mismos nombres de archivo y la misma estructura de encabezados**.
- Los diagramas se escriben en **Mermaid** (sin imágenes binarias, salvo que una captura de pantalla sea inevitable).
- Las decisiones de arquitectura se registran en un ADR en `docs/<lang>/decisions/`.
- Los ejemplos SQL que usan extensiones de CataSQL se marcan con `-- CataSQL extension`.
