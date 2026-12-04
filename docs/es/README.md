# Documentación de CataSQL

> **Almacena. Decide. Reacciona. Escala.**
>
> CataSQL es una base de datos relacional, reactiva y con reglas nativas, escrita en **Rust**. Una sola transacción puede modificar filas, evaluar reglas de negocio, publicar eventos y confirmar (ACK) eventos consumidos, y todo ello hace commit o rollback en conjunto.

> [!NOTE]
> Estado: **fase de diseño (pre-v0.1)**. Todo lo que aparece aquí es una propuesta. Nada de lo descrito está implementado todavía. La fuente de verdad funcional es el [RFC 0001](/rfcs/0001-feature-specification.md), escrito en español.

## Cómo está organizada esta documentación

| Sección | Carpeta | Qué encontrarás |
|---|---|---|
| Visión general | `overview/` | Visión, pilares, alcance, nomenclatura, glosario |
| Investigación | `research/` | Investigación del estado del arte (realizada con agentes de investigación en paralelo) y las opciones que comparó |
| Especificación | `specification/` | Convenciones del dialecto CataSQL, catálogo de funcionalidades, gramática EBNF, garantías, errores, tablas de sistema |
| Arquitectura | `architecture/` | Componentes, flujo de datos, codificación de claves, diagramas (Mermaid) |
| Protocolo | `protocol/` | Compatibilidad con el wire protocol de PostgreSQL y la extensión de streaming de CataSQL |
| Drivers | `drivers/` | JDBC y módulos cliente para TypeScript, Python, Go y Rust |
| Repositorio | `repository/` | Estructura del monorepo, rutas de carpetas y reglas de nomenclatura |
| Pruebas | `testing/` | Pirámide de pruebas, integración, conformidad, estrés y benchmarks |
| Infraestructura | `infra/` | Máquinas de prueba EC2 efímeras en AWS administradas con Terraform |
| Ciclo de vida | `lifecycle/` | Cómo se construye y prueba el proyecto: loops interno, de PR, nocturno (AWS) y de release |
| Roadmap | `roadmap/` | Versiones, hitos, criterios de salida |
| Decisiones | `decisions/` | Architecture Decision Records (ADR) |

## Rutas de lectura

```mermaid
flowchart LR
    A[Nuevo en CataSQL] --> O[overview] --> S[specification/features] --> R[roadmap]
    B[Contribuidor del motor] --> AR[architecture] --> T[architecture/transactions] --> ST[architecture/storage] --> TE[testing]
    C[Contribuidor de drivers] --> P[protocol] --> PS[protocol/streaming] --> D[drivers] --> I[testing/integration]
    D2[Tomador de decisiones] --> RS[research] --> AD[decisions]
```

## La regla de carpetas de una sola palabra

Cada carpeta del repositorio (y de esta documentación) se nombra con **una sola palabra en minúsculas**: `core`, `storage`, `events`, `java`, `typescript`, `tests`, `integration`, `stress`… Consulta [Estructura del repositorio](/es/repository/).
