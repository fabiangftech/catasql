# ADR 0012 — Docker images as a first-class distribution channel

- Status: Accepted
- Date: 2026-12-04

## Context
Most people try a database with `docker run` before anything else, and CI pipelines, Testcontainers-based tests and Kubernetes all consume OCI images. CataSQL speaks the PostgreSQL protocol, so an image that works like the `postgres` image (port, volume, password variable) makes adoption almost free.

## Decision
- Every release publishes a **multi-arch OCI image** (`linux/amd64`, `linux/arm64`) to **GHCR**: `ghcr.io/fabiangftech/catasql`. Docker Hub (`catasql/catasql`) is added once the organisation name is secured.
- The `Dockerfile` lives in **`deploy/docker/`**. It is a multi-stage build: a Rust builder stage, then a **distroless** runtime (`gcr.io/distroless/cc-debian12:nonroot`).
- The image contains `catasqld` and the `catasql` CLI, runs as a **non-root** user, stores data in the volume **`/var/lib/catasql`** and listens on **5432**.
- Configuration comes from environment variables that mirror the `postgres` image (`CATASQL_PASSWORD`, `CATASQL_PASSWORD_FILE`, …).
- Tags: `X.Y.Z`, `X.Y`, `latest` (stable releases only), `edge` (main, nightly), `sha-<short>`.
- Supply chain: SBOM and provenance attestations, keyless **cosign** signatures through GitHub OIDC, and a vulnerability scan that blocks critical findings.

## Alternatives considered
| Option | Why not |
|---|---|
| Binaries only (tarballs, Homebrew) | Still shipped, but not enough: CI, Testcontainers and Kubernetes expect an image |
| Alpine (musl) runtime | musl's allocator and DNS resolver behave differently; glibc distroless is just as small |
| Debian slim runtime | Larger attack surface (shell, package manager) for no runtime benefit |
| Docker Hub only | Rate limits for anonymous pulls; GHCR comes with the repository permissions and OIDC |

## Consequences
- The image is a release artifact. The release loop builds, signs, scans and smoke-tests it like the binaries.
- Durability tests (kill -9, LazyFS, Jepsen) still run on EC2 ([ADR 0011](/en/decisions/0011-infra.md)). Containers are not representative for fsync and network faults.
- Distroless has no shell, so health checks use `catasql ping` instead of `pg_isready` from a shell.
