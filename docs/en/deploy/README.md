# Deploy — Docker images

CataSQL ships as a multi-arch OCI image, designed to feel like the official `postgres` image. Decision: [ADR 0012](/en/decisions/0012-docker.md).

> **Status:** the image builds from `deploy/docker/Dockerfile` (v0.1 step 4c), and CI runs `deploy/docker/smoke.sh` on every change to `crates/` or `deploy/docker/`. The smoke test covers:
>
> - the health check;
> - SQL through `psql`;
> - a wrong password, refused;
> - a SIGTERM stop with exit code 0;
> - data surviving a restart on the same volume.
>
> No image is published yet. Publishing starts with the first tag, `v0.1.0`; `edge` images follow once the nightly loop exists.
>
> These parts of the contract below are not implemented yet: port `9464` (metrics), `CATASQL_LOG`, and TLS (`CATASQL_TLS_*`). Build locally with `docker build -f deploy/docker/Dockerfile -t catasql .` from the repository root.

## Quick start

```bash
docker run -d --name catasql \
  -p 5432:5432 \
  -e CATASQL_PASSWORD=change-me \
  -v catasql-data:/var/lib/catasql \
  ghcr.io/fabiangftech/catasql:0.1

psql "postgresql://catasql:change-me@localhost:5432/catasql" -c "SELECT version()"
```

Any stock PostgreSQL driver connects the same way ([Drivers](/en/drivers/)).

## Image contract

| Item | Value |
|---|---|
| Registry | `ghcr.io/fabiangftech/catasql` (Docker Hub `catasql/catasql` later) |
| Platforms | `linux/amd64`, `linux/arm64` |
| Base | `gcr.io/distroless/cc-debian12:nonroot` (glibc, no shell, no package manager) |
| User | `nonroot` (uid/gid 65532) |
| Binaries | `/usr/local/bin/catasqld` (entrypoint), `/usr/local/bin/catasql` (CLI) |
| Data volume | `/var/lib/catasql` |
| Ports | `5432` (PostgreSQL protocol), `9464` (Prometheus metrics) |
| Stop signal | `SIGTERM`: stop accepting, finish in-flight commits, fsync, exit. Use a grace period of at least 30 s |
| Health check | `catasql ping` (exit code 0 when the server accepts connections) |

### Environment variables

| Variable | Default | Meaning |
|---|---|---|
| `CATASQL_PASSWORD` | — (required) | Password of the bootstrap superuser, applied only on first start |
| `CATASQL_PASSWORD_FILE` | — | Read the password from a file (Docker/Kubernetes secrets); wins over `CATASQL_PASSWORD` |
| `CATASQL_USER` | `catasql` | Name of the bootstrap superuser |
| `CATASQL_DB` | `catasql` | Name of the default database |
| `CATASQL_LISTEN` | `0.0.0.0:5432` | Listen address |
| `CATASQL_DATA_DIR` | `/var/lib/catasql` | Data directory |
| `CATASQL_CACHE_MB` | `256` | Storage block cache in MiB, like PostgreSQL's `shared_buffers`; about 25% of memory is a good start |
| `CATASQL_LOG` | `info` | Log filter (`tracing` syntax) |
| `CATASQL_TLS_CERT_FILE` / `CATASQL_TLS_KEY_FILE` | — | Enable TLS |

The server refuses to start without a password, as `postgres` does, unless `CATASQL_AUTH=trust` is set explicitly (local development only). In trust mode the bootstrap superuser is created without a password, and clients must still connect as an existing role with `LOGIN`.

### Tags

| Tag | Moves? | Source |
|---|---|---|
| `0.1.0` | Never | Release tag `v0.1.0` |
| `0.1` | On each `0.1.x` | Latest patch of the minor version |
| `latest` | On each stable release | Never points to pre-releases |
| `edge` | Nightly | `main` after the nightly loop is green |
| `sha-<short>` | Never | Any published build |

Pin `X.Y.Z` (or the digest) in production.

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

## Build and publish pipeline

```mermaid
flowchart LR
    SRC[deploy/docker/Dockerfile] --> B[builder stage<br/>Rust toolchain from rust-toolchain.toml]
    B --> R[runtime stage<br/>distroless cc nonroot]
    R --> PR{pull request?}
    PR -->|yes| SMOKE[build amd64 only<br/>smoke test with psql<br/>no push]
    PR -->|no, tag or nightly| MULTI[buildx amd64 + arm64]
    MULTI --> SCAN[vulnerability scan<br/>critical findings block]
    SCAN --> SIGN[SBOM + provenance<br/>cosign keyless via OIDC]
    SIGN --> GHCR[(ghcr.io/fabiangftech/catasql)]
```

- **Pull requests** that touch `deploy/docker/`, `crates/server` or `crates/protocol` build the image and run a smoke test: start the container, wait for `catasql ping`, then run `CREATE TABLE`, `INSERT` and `SELECT` through `psql`.
- **Tags and nightly builds** publish multi-arch images. `arm64` is built on native arm64 runners, not under QEMU, so build times stay reasonable.
- Builds use the same pinned toolchain as everything else (`rust-toolchain.toml`).

## Durability notes

- Keep data in a **named volume** or a host path on a real filesystem. fsync is what makes a commit durable, and some network and FUSE filesystems do not honour it.
- On Docker Desktop (macOS, Windows), bind mounts go through a virtualisation layer. Use named volumes there.
- Crash and durability testing is done on EC2, not in containers ([Infrastructure](/en/infra/)).
