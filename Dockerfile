# syntax=docker/dockerfile:1
# updater — the suite's in-cluster update service. Server-only (the UI lives in the
# gateway /admin shell), so a plain multi-stage Rust build + slim runtime.

# --- Stage 1: build the server ---------------------------------------------------
FROM rust:1-bookworm AS build
WORKDIR /src
RUN apt-get update \
 && apt-get install -y --no-install-recommends build-essential pkg-config curl \
 && rm -rf /var/lib/apt/lists/*
# cosign, to keyless-verify chart signatures (releases.md §1). Fetch the release
# binary (pinned) rather than an image, so no extra registry auth is needed.
ARG COSIGN_VERSION=v2.5.2
RUN curl -fsSL -o /usr/local/bin/cosign \
      "https://github.com/sigstore/cosign/releases/download/${COSIGN_VERSION}/cosign-linux-amd64" \
 && chmod +x /usr/local/bin/cosign
# helm, to apply upgrades (phase 2 executor): helm upgrade --atomic / rollback.
ARG HELM_VERSION=v3.16.4
RUN curl -fsSL "https://get.helm.sh/helm-${HELM_VERSION}-linux-amd64.tar.gz" \
      | tar -xz -C /tmp linux-amd64/helm \
 && mv /tmp/linux-amd64/helm /usr/local/bin/helm \
 && chmod +x /usr/local/bin/helm
COPY . .
RUN cargo build --release -p updater-server

# --- Stage 2: runtime ------------------------------------------------------------
FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 updater
COPY --from=build /src/target/release/updater-server /usr/local/bin/updater-server
COPY --from=build /usr/local/bin/cosign /usr/local/bin/cosign
COPY --from=build /usr/local/bin/helm /usr/local/bin/helm
USER updater
EXPOSE 8097
# Phase 1 is read-only and holds no data. Provide at runtime: KEYCLOAK_URL,
# KEYCLOAK_REALM, and (until the live Helm-release reader lands) UPDATER_INSTALLED.
# Optional: UPDATER_ADMIN_ROLE, UPDATER_REGISTRY, UPDATER_REGISTRY_REPO,
# UPDATER_CHANNEL, UPDATER_CATALOG, UPDATER_SIGN_ISSUER, UPDATER_SIGN_IDENTITY_PREFIX.
# HOME is a writable path so cosign's Sigstore/TUF cache works under a read-only
# root filesystem (the chart mounts an emptyDir at /tmp). A later phase that applies
# upgrades will add the `helm` binary + a namespace-scoped ServiceAccount here.
ENV BIND_ADDR=0.0.0.0:8097 \
    HOME=/tmp
ENTRYPOINT ["updater-server"]
