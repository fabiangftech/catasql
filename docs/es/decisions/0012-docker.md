# ADR 0012 — Imágenes Docker como canal de distribución de primera clase

- Estado: Aceptada
- Fecha: 2026-12-04

## Contexto
La mayoría de la gente prueba una base de datos con `docker run` antes que nada, y los pipelines de CI, los tests con Testcontainers y Kubernetes consumen imágenes OCI. CataSQL habla el protocolo de PostgreSQL, así que una imagen que funcione como la imagen `postgres` (puerto, volumen, variable de contraseña) hace la adopción casi gratis.

## Decisión
- Cada release publica una **imagen OCI multi-arquitectura** (`linux/amd64`, `linux/arm64`) en **GHCR**: `ghcr.io/fabiangftech/catasql`. Docker Hub (`catasql/catasql`) se agrega cuando el nombre de la organización esté asegurado.
- El `Dockerfile` vive en **`deploy/docker/`**. Es un build multi-etapa: una etapa de compilación de Rust y luego un runtime **distroless** (`gcr.io/distroless/cc-debian12:nonroot`).
- La imagen contiene `catasqld` y el CLI `catasql`, corre como usuario **no root**, guarda los datos en el volumen **`/var/lib/catasql`** y escucha en el **5432**.
- La configuración llega por variables de entorno que imitan a la imagen `postgres` (`CATASQL_PASSWORD`, `CATASQL_PASSWORD_FILE`, …).
- Tags: `X.Y.Z`, `X.Y`, `latest` (solo releases estables), `edge` (main, nightly), `sha-<short>`.
- Cadena de suministro: atestaciones de SBOM y procedencia, firmas **cosign** sin claves vía OIDC de GitHub, y un escaneo de vulnerabilidades que bloquea los hallazgos críticos.

## Alternativas consideradas
| Opción | Por qué no |
|---|---|
| Solo binarios (tarballs, Homebrew) | Se siguen publicando, pero no alcanza: CI, Testcontainers y Kubernetes esperan una imagen |
| Runtime Alpine (musl) | El allocator y el resolver DNS de musl se comportan distinto; distroless con glibc es igual de pequeño |
| Runtime Debian slim | Más superficie de ataque (shell, gestor de paquetes) sin beneficio en ejecución |
| Solo Docker Hub | Límites de descargas anónimas; GHCR viene con los permisos del repositorio y OIDC |

## Consecuencias
- La imagen es un artefacto del release. El ciclo de release la construye, firma, escanea y prueba igual que a los binarios.
- Las pruebas de durabilidad (kill -9, LazyFS, Jepsen) siguen corriendo en EC2 ([ADR 0011](/es/decisions/0011-infra.md)). Los contenedores no son representativos para fsync ni para fallas de red.
- Distroless no tiene shell, así que los health checks usan `catasql ping` en vez de `pg_isready` desde un shell.
