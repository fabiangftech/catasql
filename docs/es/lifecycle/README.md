# Ciclo de vida — Ciclo de construcción y pruebas

CataSQL se construye en **slices verticales**. Cada funcionalidad recorre todo el camino, desde la especificación hasta las pruebas, antes de empezar la siguiente. Luego cada cambio pasa por cuatro loops anidados, y cada loop es más lento, más caro y más exhaustivo que el anterior.

```mermaid
flowchart LR
    subgraph L1[1 Loop interno: local, minutos]
      E[editar] --> C[cargo check + clippy] --> U[pruebas unitarias + de propiedades] --> S[slt del área tocada]
      S --> E
    end
    subgraph L2[2 Loop de PR: GitHub Actions, menos de 30 min]
      P1[L0 estático] --> P2[L1-L5 unitarias, lógicas, integración, aislamiento] --> P3[DST 100 semillas] --> P4[conformidad de drivers] --> P5[diff de micro-benchmarks]
    end
    subgraph L3[3 Loop nocturno: EC2 efímeras en AWS, horas]
      N1[terraform up] --> N2[caídas, fuzz, SQLancer, DST largo, macro bench] --> N3[resultados a S3] --> N4[terraform down]
    end
    subgraph L4[4 Loop de release: semanal y pre-release, 1-2 días]
      R1[clúster Jepsen] --> R2[soak de 24 h] --> R3[reporte completo de benchmarks] --> R4[criterios de salida]
    end
    L1 -->|push| L2 -->|merge a main| L3 -->|racha en verde| L4 -->|tag| REL[(release vX.Y)]
```

## 1. Loop interno (local)

Objetivo: feedback en segundos o minutos.

```bash
cargo check -p catasql-<crate>
cargo clippy -p catasql-<crate> -- -D warnings
cargo nextest run -p catasql-<crate>                     # pruebas unitarias + de propiedades de un crate
cargo nextest run -p catasql-<crate> <test_name>          # una sola prueba
cargo run -p catasql-tests --bin slt -- tests/logic/<area>/   # sqllogictest de un área
cargo run -p catasql-server -- --config dev.toml          # catasqld local en :5432
psql "postgresql://dev@localhost:5432/dev"                # probar con un cliente estándar
```

- Escribe el caso `.slt` **antes** o junto con el código. Es la especificación ejecutable.
- Si cambia el comportamiento, actualiza `docs/en` y `docs/es` en la misma rama.

## 2. Loop de PR (CI)

Se dispara con cada push a un PR. Es un **gate de merge**: todo debe estar en verde.

| Etapa | Contenido | Filtro de rutas |
|---|---|---|
| Estático | fmt, clippy, cargo-deny, cargo-audit, `terraform fmt/validate` | siempre / `infra/**` |
| Pruebas | nextest (Linux + macOS), doctests, slt, Hermitage, integración | `crates/**`, `tests/**` |
| Simulación | 100 semillas de DST, loom/shuttle | `crates/**` |
| Drivers | Corpus de conformidad por cada driver modificado, contra la imagen del PR | `drivers/<lang>/**`, `crates/protocol/**` |
| Rendimiento | diff de criterion/divan contra `main` (regresión >10% → revisión) | `crates/**` |
| Docs | Render de Mermaid, chequeo de enlaces, espejo en/es | `docs/**` |

## 3. Loop nocturno (AWS, efímero)

Se dispara todas las noches sobre `main` (y a pedido para una rama con la etiqueta `run-aws`). Usa los stacks de [`infra/`](/es/infra/):

```mermaid
sequenceDiagram
    autonumber
    participant GH as GitHub Actions (cron)
    participant AWS as infra/ (Terraform)
    participant EC2 as EC2 efímera
    participant REP as Reportes e issues
    GH->>GH: compilar binarios release del HEAD de main
    GH->>AWS: make all STACK=stress, fuzz, bench (en paralelo)
    AWS->>EC2: crear máquinas (etiquetadas, con expiración)
    EC2->>EC2: loops kill -9, LazyFS, errores de fsync, cargo-fuzz, SQLancer, barridos DST, TPC-C, YCSB, OMB
    EC2-->>GH: resultados (S3)
    GH->>AWS: terraform destroy (siempre)
    GH->>REP: commit de benchmarks/reports/SHA.json, abrir issues con semillas y reproductores
```

**Reglas:**

- Una falla nocturna abre un issue con la **semilla / reproductor**. Arreglarla tiene prioridad sobre las funcionalidades nuevas.
- Una regresión de benchmark sobre el umbral acordado bloquea el siguiente release hasta que se explique.

## 4. Loop de release

Corre semanalmente y antes de cada tag. Es el gate de cada versión del roadmap.

1. **Jepsen + Elle** en el stack `jepsen` (5 nodos + control), con kills, pausas, desfase de reloj y particiones (desde v0.5).
2. **Soak de 24 h** en el stack `soak`: OLTP mixto, publish/consume, reglas y workflows, vigilando memoria, lag y compactación.
3. **Reporte completo de benchmarks** (TPC-C, YCSB, OMB, evaluación de reglas) con el hardware, el build y los percentiles.
4. Verificar los **criterios de salida** de la versión objetivo en el [Roadmap](/es/roadmap/).
5. Tag `vX.Y.Z` (servidor); los tags de los drivers siguen cuando su conformidad está en verde.
6. Publicar los binarios del release y la [imagen Docker](/es/deploy/) multi-arquitectura firmada (`X.Y.Z`, `X.Y`, `latest`).

## Ciclo de vida de una funcionalidad (slice vertical)

```mermaid
stateDiagram-v2
    [*] --> Spec: existe la sección en el RFC
    Spec --> Design: ADR si cambia la arquitectura
    Design --> Tests: casos slt + integración escritos
    Tests --> Code: implementar en crates
    Code --> PR: loop interno en verde
    PR --> Main: loop de PR en verde + revisión
    Main --> Hardened: N nightlies consecutivos en verde en AWS
    Hardened --> Released: loop de release + criterios de salida
    Released --> [*]
    PR --> Code: CI en rojo
    Main --> Code: regresión nocturna / issue
```

## Orden de construcción de v0.1

Cada paso se puede mostrar funcionando por sí solo antes de empezar el siguiente:

| Paso | Slice | Se demuestra con |
|---|---|---|
| 1 | `core::Env` + `KvEngine` en memoria + codec de claves | Pruebas de propiedades, esqueleto de DST |
| 2 | Backend fjall + secuenciador de commits + lecturas MVCC | Pruebas de caídas (kill -9) en el stack `stress` de AWS |
| 3 | Catálogo + `CREATE TABLE` + `INSERT`/`SELECT` por PK (embebido) | slt |
| 4 | Servidor pgwire, SCRAM, consultas simples y extendidas | psql, pgjdbc/pgx/psycopg estándar (conformidad `stock/`) |
| 5 | Índices secundarios, `UPDATE`/`DELETE`, restricciones | slt, Hermitage |
| 6 | Niveles de aislamiento + validación OCC | Matriz Hermitage, DST |
| 7 | Joins, agregaciones, `EXPLAIN` | Corpus slt |
| 8 | Roles + `GRANT` | Integración |
| 9 | Línea base pgbench + go-tpc en el stack `bench` de AWS | Primer reporte de benchmarks |

Cuando pasan los criterios de salida de v0.1, v0.2 (motor de eventos) empieza con el mismo loop.
