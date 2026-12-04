# syntax=docker/dockerfile:1.7
#
# CataSQL server image (ADR 0012). Build from the repository root:
#   docker build -f deploy/docker/Dockerfile -t catasql .
#
# The contract mirrors the official `postgres` image: port 5432, volume
# /var/lib/catasql, CATASQL_PASSWORD[_FILE]; health check `catasql ping`.

# ---------------------------------------------------------------- builder
# Debian 12 (bookworm) matches the glibc of distroless cc-debian12. The exact
# toolchain comes from rust-toolchain.toml (rustup installs it on first use).
FROM rust:1-bookworm AS builder
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p catasql-server -p catasql-cli \
 && mkdir -p /out/bin /out/data \
 && cp target/release/catasqld target/release/catasql /out/bin/

# ---------------------------------------------------------------- runtime
FROM gcr.io/distroless/cc-debian12:nonroot

LABEL org.opencontainers.image.title="CataSQL" \
      org.opencontainers.image.description="Relational, reactive and rule-native database that speaks the PostgreSQL protocol" \
      org.opencontainers.image.source="https://github.com/fabiangftech/catasql" \
      org.opencontainers.image.licenses="Apache-2.0"

COPY --from=builder /out/bin/ /usr/local/bin/
# Distroless has no shell to mkdir/chown at run time: ship the data directory
# owned by nonroot so a fresh named volume inherits the ownership.
COPY --from=builder --chown=65532:65532 /out/data /var/lib/catasql

ENV CATASQL_DATA_DIR=/var/lib/catasql \
    CATASQL_LISTEN=0.0.0.0:5432

USER 65532:65532
VOLUME ["/var/lib/catasql"]
EXPOSE 5432
STOPSIGNAL SIGTERM
HEALTHCHECK --interval=5s --timeout=3s --start-period=5s --retries=10 \
    CMD ["/usr/local/bin/catasql", "ping"]
ENTRYPOINT ["/usr/local/bin/catasqld"]
