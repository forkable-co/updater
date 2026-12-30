# syntax=docker/dockerfile:1
# updater — the suite's in-cluster update service. Server-only (the UI lives in the
# gateway /admin shell), so a plain multi-stage Rust build + slim runtime.

# --- Stage 1: build the server ---------------------------------------------------
FROM rust:1-bookworm AS build
WORKDIR /src
RUN apt-get update \
 && apt-get install -y --no-install-recommends build-essential pkg-config \
 && rm -rf /var/lib/apt/lists/*
COPY . .
RUN cargo build --release -p updater-server

# --- Stage 2: runtime ------------------------------------------------------------
FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 updater
COPY --from=build /src/target/release/updater-server /usr/local/bin/updater-server
USER updater
EXPOSE 8097
# Phase 1 is read-only and holds no data. Provide at runtime: KEYCLOAK_URL,
# KEYCLOAK_REALM, and (until the live Helm-release reader lands) UPDATER_INSTALLED.
# Optional: UPDATER_ADMIN_ROLE, UPDATER_REGISTRY, UPDATER_REGISTRY_REPO,
# UPDATER_CHANNEL, UPDATER_CATALOG. A later phase that applies upgrades will add the
# `helm` binary and a namespace-scoped ServiceAccount here.
ENV BIND_ADDR=0.0.0.0:8097
ENTRYPOINT ["updater-server"]
