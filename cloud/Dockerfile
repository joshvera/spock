# syntax=docker/dockerfile:1.7
# Multi-stage Linux (linux/amd64) container image for Cloudflare Containers.
# Builds both `spock` (model checker / prover / DST harness) and `spock-dst-wasm`
# (universal deterministic WASI Preview 1 sandbox host) plus the lightweight HTTP runner.

FROM rust:bookworm AS builder-base

RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates cmake \
 && rm -rf /var/lib/apt/lists/*

# Optional local proxy/corporate root CA for build-time crates.io downloads (never copied to runtime).
COPY cloud/.docker-build-ca.cr[t] /usr/local/share/ca-certificates/
RUN if [ -f /usr/local/share/ca-certificates/.docker-build-ca.crt ]; then \
      mv /usr/local/share/ca-certificates/.docker-build-ca.crt /usr/local/share/ca-certificates/extra-build-ca.crt && \
      update-ca-certificates; \
    fi

WORKDIR /src

FROM builder-base AS builder-cli

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN --mount=type=cache,id=spock-cargo-registry,sharing=shared,target=/usr/local/cargo/registry \
    --mount=type=cache,id=spock-cargo-git,sharing=shared,target=/usr/local/cargo/git \
    --mount=type=cache,id=spock-cli-target,target=/src/target \
    cargo build --release --locked -p spock-cli --bin spock \
 && cp target/release/spock /usr/local/bin/spock \
 && strip /usr/local/bin/spock

FROM builder-base AS builder-dst

COPY dst/spock-dst-wasm ./dst/spock-dst-wasm

RUN --mount=type=cache,id=spock-cargo-registry,sharing=shared,target=/usr/local/cargo/registry \
    --mount=type=cache,id=spock-cargo-git,sharing=shared,target=/usr/local/cargo/git \
    --mount=type=cache,id=spock-dst-target,target=/src/dst/spock-dst-wasm/target \
    cargo build --release --locked --manifest-path dst/spock-dst-wasm/Cargo.toml \
 && cp dst/spock-dst-wasm/target/release/spock-dst-wasm /usr/local/bin/spock-dst-wasm \
 && strip /usr/local/bin/spock-dst-wasm

FROM node:22-bookworm-slim AS runtime

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates \
      python3 \
      tini \
 && rm -rf /var/lib/apt/lists/*

RUN useradd --system --uid 10001 --create-home spock \
 && mkdir -p /opt/spock-runner /var/cache/spock-artifacts /var/cache/spock-snapshots /tmp/spock-jobs \
 && chown root:root /opt/spock-runner \
 && chmod 0755 /opt/spock-runner \
 && chown -R spock:spock /var/cache/spock-artifacts /var/cache/spock-snapshots /tmp/spock-jobs

COPY --from=builder-cli /usr/local/bin/spock /usr/local/bin/spock
COPY --from=builder-dst /usr/local/bin/spock-dst-wasm /usr/local/bin/spock-dst-wasm
COPY --chmod=0644 cloud/runner/server.mjs /opt/spock-runner/server.mjs

USER spock
WORKDIR /tmp/spock-jobs

ENV PORT=8080 \
    SPOCK_BIN=/usr/local/bin/spock \
    SPOCK_DST_WASM_BIN=/usr/local/bin/spock-dst-wasm \
    SPOCK_ARTIFACT_DIR=/var/cache/spock-artifacts \
    SPOCK_SNAPSHOT_DIR=/var/cache/spock-snapshots \
    SPOCK_WORK_DIR=/tmp/spock-jobs

EXPOSE 8080

HEALTHCHECK --interval=10s --timeout=2s --start-period=5s --retries=3 \
  CMD node -e "fetch('http://127.0.0.1:8080/health').then(r => process.exit(r.ok ? 0 : 1)).catch(() => process.exit(1))"

ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["node", "/opt/spock-runner/server.mjs"]
