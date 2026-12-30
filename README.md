# updater

The 0 suite's in-cluster **update service** — so a non-technical admin can see when a
component (or the whole suite) has a newer version and apply it from the UI, like
TrueNAS's Installed-Applications page.

A deployment is **one Helm release of the [`suite`](https://github.com/forkable-co/suite)
umbrella**; each component (Keycloak, [id0](https://github.com/forkable-co/id0), the
[gateway](https://github.com/forkable-co/gateway), each enabled app, and the umbrella
itself) is a chart in `oci://ghcr.io/forkable-co/charts` pinned by version. updater
discovers newer **signed, compatible** charts and (in a later phase) applies them via
`helm` — all surfaced in the gateway `/admin` shell.

Part of [forkable-co](https://github.com/forkable-co). Design:
[0-contrib `docs/app-upgrade-workflow.md`](https://github.com/forkable-co/0-contrib/blob/main/docs/app-upgrade-workflow.md).
The chart-metadata contract it reads:
[0-contrib `standards/releases.md`](https://github.com/forkable-co/0-contrib/blob/main/standards/releases.md).

## Status

Discovery (phase 1) is complete: `GET /v1/updates` reports what could move, with real
versions, digests, compatibility, migration safety, provenance and verified signatures.

The **apply executor** (phase 2) can `helm upgrade --atomic` / `helm rollback` the
deployment's release — but it is **off by default** (`apply.enabled=false`), so a
running updater changes nothing in the cluster until an operator opts in, and it
refuses any target whose chart signature doesn't verify.

## Stack

Rust backend (`crates/server`: Axum). `reqwest` reads the OCI registry and the realm
JWKS; `jsonwebtoken` validates the caller's Keycloak token; `semver` classifies a jump
and evaluates the compatibility matrix; `zero-http` from 0-libs supplies the shared
error contract. **No database** — the state lives in the live Helm release and the
registry.

## How it works

- **catalog** (`src/catalog.rs`) — what's available. Lists a chart's versions from the
  registry, reads the shown version's OCI manifest + Helm config blob for its image tag
  and `org.forkable.*` metadata (notes / requires / provenance / migrations), and
  **keyless-cosign-verifies** its signature against the forkable-co release-workflow
  identity to set `signed` (best-effort — an unsigned chart simply reads unsigned). Tune
  with `UPDATER_SIGN_ISSUER` / `UPDATER_SIGN_IDENTITY_PREFIX` (empty prefix disables it).
  A `Static` JSON source (`UPDATER_CATALOG`) stands in for the registry in dev/tests.
- **installed** (`src/installed.rs`) — what's running. A JSON snapshot
  (`UPDATER_INSTALLED`) today; reading the live Helm-release Secret via the Kubernetes
  API is the next step.
- **diff** (`src/diff.rs`) — pure, unit-tested: the newest **compatible** version wins,
  the jump is classified patch/minor/major, and a candidate is offerable only when
  every contract it `requires` is satisfied by what the running set `provides`
  (`releases.md` §4). The umbrella (`suite`) is just another component; its
  availability becomes the recommended one-click **bundle**.

## Endpoints

Every `/v1` route requires a caller token from the realm carrying the admin role
(`UPDATER_ADMIN_ROLE`, default `suite-admin` — the same gate id0 uses). `/health` is
open.

| Method | Path | Purpose |
|--------|------|---------|
| GET | `/health` | liveness |
| GET | `/v1/updates` | the per-component diff + the recommended bundle |
| POST | `/v1/apply` | `{target}` — upgrade the release to a chart version (202; 409 if disabled/running/unsigned) |
| GET | `/v1/apply/status` | the current/last apply's state + helm log |
| POST | `/v1/rollback` | roll the release back to its previous revision |

## Configuration (environment)

| Var | Required | Meaning |
|-----|----------|---------|
| `KEYCLOAK_URL` | yes | realm base URL, to validate caller tokens (no trailing slash) |
| `KEYCLOAK_REALM` | yes | the realm whose tokens gate the admin endpoints |
| `UPDATER_ADMIN_ROLE` | no (`suite-admin`) | realm role a caller must hold |
| `UPDATER_REGISTRY` | no (`ghcr.io`) | the OCI registry the catalog reads |
| `UPDATER_REGISTRY_REPO` | no (`forkable-co/charts`) | the chart repository prefix |
| `UPDATER_CHANNEL` | no (`stable`) | the release channel to follow |
| `UPDATER_INSTALLED` | yes (for now) | JSON snapshot of the running components |
| `UPDATER_CATALOG` | no | JSON catalog; when set, used instead of the live registry |
| `UPDATER_SIGN_ISSUER` | no (GitHub Actions OIDC) | OIDC issuer a keyless signature must carry |
| `UPDATER_SIGN_IDENTITY_PREFIX` | no (`https://github.com/forkable-co/`) | signer-identity prefix; empty disables verification |
| `UPDATER_APPLY_ENABLED` | no (`false`) | turn the apply executor on |
| `UPDATER_RELEASE` | with apply | the Helm release to upgrade |
| `UPDATER_APPLY_CHART` | no (`oci://ghcr.io/forkable-co/charts/suite`) | the chart to upgrade to |
| `UPDATER_APPLY_TIMEOUT` | no (`10m`) | `helm upgrade --timeout` |
| `POD_NAMESPACE` | in-cluster | the release's namespace (downward API) |
| `BIND_ADDR` | no (`127.0.0.1:8097`) | listen address |

## Run it locally

```sh
cp .env.example .env    # the example wires a static catalog + installed snapshot
cargo run -p updater-server
# needs a Keycloak with the realm at KEYCLOAK_URL (for JWKS); mint a suite-admin
# token and call: curl -H "authorization: Bearer $TOKEN" localhost:8097/v1/updates
```

## Deploy

Via the `suite` umbrella (the `updater` subchart is always-on when the admin plane is
enabled), or on its own with the Helm chart in [`charts/updater`](charts/updater) — see
[`RELEASING.md`](RELEASING.md). The umbrella points `keycloak.url` at the bundled
Keycloak, sets the gateway's `UPDATER_URL` at this service, and supplies the installed
snapshot (`installed`) from the components it deploys.

## Commands

- `cargo clippy --all-targets -- -D warnings` · `cargo test -p updater-server` ·
  `cargo build -p updater-server` · `helm lint charts/updater --set keycloak.url=http://kc:8080`

MPL-2.0.
