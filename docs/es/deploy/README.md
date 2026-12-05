# Despliegue — Imágenes Docker

CataSQL se distribuye como una imagen OCI multi-arquitectura, pensada para sentirse como la imagen oficial `postgres`. Decisión: [ADR 0012](/es/decisions/0012-docker.md).

> **Estado:** la imagen se construye desde `deploy/docker/Dockerfile` (v0.1 paso 4c), y CI corre `deploy/docker/smoke.sh` en cada cambio a `crates/` o `deploy/docker/`. El smoke test cubre:
>
> - el health check;
> - SQL vía `psql`;
> - una contraseña incorrecta, rechazada;
> - una detención con SIGTERM y exit code 0;
> - los datos sobreviviendo a un reinicio sobre el mismo volumen.
>
> Todavía no se publica ninguna imagen. La publicación empieza con el primer tag, `v0.1.0`; las imágenes `edge` llegan cuando exista el ciclo nocturno.
>
> Estas partes del contrato de abajo aún no están implementadas: el puerto `9464` (métricas), `CATASQL_LOG` y TLS (`CATASQL_TLS_*`). Para construir en local: `docker build -f deploy/docker/Dockerfile -t catasql .` desde la raíz del repositorio.

## Inicio rápido

```bash
docker run -d --name catasql \
  -p 5432:5432 \
  -e CATASQL_PASSWORD=change-me \
  -v catasql-data:/var/lib/catasql \
  ghcr.io/fabiangftech/catasql:0.1

psql "postgresql://catasql:change-me@localhost:5432/catasql" -c "SELECT version()"
```

Cualquier driver estándar de PostgreSQL se conecta igual ([Drivers](/es/drivers/)).

## Contrato de la imagen

| Elemento | Valor |
|---|---|
| Registro | `ghcr.io/fabiangftech/catasql` (Docker Hub `catasql/catasql` más adelante) |
| Plataformas | `linux/amd64`, `linux/arm64` |
| Base | `gcr.io/distroless/cc-debian12:nonroot` (glibc, sin shell, sin gestor de paquetes) |
| Usuario | `nonroot` (uid/gid 65532) |
| Binarios | `/usr/local/bin/catasqld` (entrypoint), `/usr/local/bin/catasql` (CLI) |
| Volumen de datos | `/var/lib/catasql` |
| Puertos | `5432` (protocolo PostgreSQL), `9464` (métricas Prometheus) |
| Señal de parada | `SIGTERM`: deja de aceptar conexiones, termina los commits en curso, hace fsync y sale. Usa un período de gracia de al menos 30 s |
| Health check | `catasql ping` (código de salida 0 cuando el servidor acepta conexiones) |

### Variables de entorno

| Variable | Por defecto | Significado |
|---|---|---|
| `CATASQL_PASSWORD` | — (obligatoria) | Contraseña del superusuario inicial; se aplica solo en el primer arranque |
| `CATASQL_PASSWORD_FILE` | — | Lee la contraseña desde un archivo (secrets de Docker/Kubernetes); tiene prioridad sobre `CATASQL_PASSWORD` |
| `CATASQL_USER` | `catasql` | Nombre del superusuario inicial |
| `CATASQL_DB` | `catasql` | Nombre de la base de datos por defecto |
| `CATASQL_LISTEN` | `0.0.0.0:5432` | Dirección de escucha |
| `CATASQL_DATA_DIR` | `/var/lib/catasql` | Directorio de datos |
| `CATASQL_CACHE_MB` | `256` | Caché de bloques del almacenamiento en MiB, como `shared_buffers` de PostgreSQL; un 25% de la memoria es un buen punto de partida |
| `CATASQL_LOG` | `info` | Filtro de logs (sintaxis de `tracing`) |
| `CATASQL_TLS_CERT_FILE` / `CATASQL_TLS_KEY_FILE` | — | Activan TLS |

El servidor se niega a arrancar sin contraseña, como `postgres`, salvo que se defina explícitamente `CATASQL_AUTH=trust` (solo para desarrollo local). En modo trust el superusuario inicial se crea sin contraseña, y los clientes igual deben conectarse como un rol existente con `LOGIN`.

### Tags

| Tag | ¿Se mueve? | Origen |
|---|---|---|
| `0.1.0` | Nunca | Tag de release `v0.1.0` |
| `0.1` | En cada `0.1.x` | Último parche de la versión menor |
| `latest` | En cada release estable | Nunca apunta a pre-releases |
| `edge` | Cada noche | `main`, cuando el ciclo nocturno está en verde |
| `sha-<short>` | Nunca | Cualquier build publicado |

En producción, fija `X.Y.Z` (o el digest).

## Docker Compose

```yaml
services:
  catasql:
    image: ghcr.io/fabiangftech/catasql:0.1
    ports: ["5432:5432"]
    environment:
      CATASQL_PASSWORD_FILE: /run/secrets/catasql_password
    secrets: [catasql_password]
    volumes: [catasql-data:/var/lib/catasql]
    stop_grace_period: 30s
    healthcheck:
      test: ["CMD", "/usr/local/bin/catasql", "ping"]
      interval: 5s
      timeout: 3s
      retries: 10

volumes:
  catasql-data:

secrets:
  catasql_password:
    file: ./catasql_password.txt
```

## Pipeline de build y publicación

```mermaid
flowchart LR
    SRC[deploy/docker/Dockerfile] --> B[etapa builder<br/>toolchain de Rust según rust-toolchain.toml]
    B --> R[etapa runtime<br/>distroless cc nonroot]
    R --> PR{pull request?}
    PR -->|sí| SMOKE[build solo amd64<br/>smoke test con psql<br/>sin push]
    PR -->|no, tag o nightly| MULTI[buildx amd64 + arm64]
    MULTI --> SCAN[escaneo de vulnerabilidades<br/>los críticos bloquean]
    SCAN --> SIGN[SBOM + procedencia<br/>cosign sin claves vía OIDC]
    SIGN --> GHCR[(ghcr.io/fabiangftech/catasql)]
```

- Los **pull requests** que tocan `deploy/docker/`, `crates/server` o `crates/protocol` construyen la imagen y corren un smoke test: arrancan el contenedor, esperan a `catasql ping` y ejecutan `CREATE TABLE`, `INSERT` y `SELECT` con `psql`.
- Los **tags y builds nocturnos** publican imágenes multi-arquitectura. `arm64` se compila en runners arm64 nativos, no bajo QEMU, para que los tiempos de build sean razonables.
- Los builds usan el mismo toolchain fijado que todo lo demás (`rust-toolchain.toml`).

## Notas de durabilidad

- Guarda los datos en un **volumen con nombre** o en una ruta del host sobre un sistema de archivos real. El fsync es lo que hace durable un commit, y algunos sistemas de archivos de red y FUSE no lo respetan.
- En Docker Desktop (macOS, Windows), los bind mounts pasan por una capa de virtualización. Ahí usa volúmenes con nombre.
- Las pruebas de caídas y durabilidad se hacen en EC2, no en contenedores ([Infraestructura](/es/infra/)).
