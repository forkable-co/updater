//! Process configuration, entirely from the environment (12-factor; Docker-friendly).

/// Server configuration for the update service.
pub struct Config {
    /// Address to bind the HTTP server to.
    pub bind_addr: String,
    /// Keycloak base URL, e.g. `http://acme-keycloakx-http` (no trailing slash). Used
    /// only to validate the caller's token against the realm JWKS — the updater does
    /// not administer Keycloak.
    pub keycloak_url: String,
    /// The realm whose tokens gate the admin endpoints, e.g. `forkable`.
    pub realm: String,
    /// The realm role a caller's token must carry (shared with id0: one admin plane).
    pub admin_role: String,

    /// The OCI registry host the catalog reads, e.g. `ghcr.io`.
    pub registry: String,
    /// The repository prefix under which the suite's charts live, e.g.
    /// `forkable-co/charts` — a chart `word0` is then `ghcr.io/forkable-co/charts/word0`.
    pub registry_repo: String,
    /// The release channel this deployment follows (`stable`/`edge`).
    pub channel: String,

    /// The OIDC issuer a keyless cosign signature must carry (GitHub Actions).
    pub verify_issuer: String,
    /// Signer-identity prefix for keyless verification; the per-chart identity is
    /// `^<prefix><chart>/`. Empty string turns verification off (signed stays false).
    pub verify_identity_prefix: String,

    /// Apply (phase 2) — off unless explicitly enabled, so a running updater can
    /// change nothing in the cluster by default.
    pub apply_enabled: bool,
    /// The Helm release this deployment is (the umbrella release to upgrade).
    pub apply_release: String,
    /// The namespace that release lives in (from the downward API in-cluster).
    pub apply_namespace: String,
    /// The chart to upgrade to, e.g. `oci://ghcr.io/forkable-co/charts/suite`.
    pub apply_chart: String,
    /// `helm upgrade --timeout` value.
    pub apply_timeout: String,

    /// Phase-1 dev seam: a JSON snapshot of the running components, until the live
    /// Helm-release reader lands. See `installed.rs`.
    pub installed_snapshot: Option<String>,
    /// Phase-1 dev seam: a JSON catalog, used instead of the live registry when set.
    /// See `catalog.rs`.
    pub catalog_snapshot: Option<String>,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let req = |k: &str| -> anyhow::Result<String> {
            std::env::var(k).map_err(|_| anyhow::anyhow!("{k} must be set"))
        };
        let keycloak_url = req("KEYCLOAK_URL")?.trim_end_matches('/').to_string();
        Ok(Self {
            bind_addr: std::env::var("BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:8097".to_string()),
            keycloak_url,
            realm: req("KEYCLOAK_REALM")?,
            admin_role: std::env::var("UPDATER_ADMIN_ROLE")
                .unwrap_or_else(|_| "suite-admin".to_string()),
            registry: std::env::var("UPDATER_REGISTRY").unwrap_or_else(|_| "ghcr.io".to_string()),
            registry_repo: std::env::var("UPDATER_REGISTRY_REPO")
                .unwrap_or_else(|_| "forkable-co/charts".to_string()),
            channel: std::env::var("UPDATER_CHANNEL").unwrap_or_else(|_| "stable".to_string()),
            verify_issuer: std::env::var("UPDATER_SIGN_ISSUER")
                .unwrap_or_else(|_| "https://token.actions.githubusercontent.com".to_string()),
            verify_identity_prefix: std::env::var("UPDATER_SIGN_IDENTITY_PREFIX")
                .unwrap_or_else(|_| "https://github.com/forkable-co/".to_string()),
            apply_enabled: std::env::var("UPDATER_APPLY_ENABLED")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false),
            apply_release: std::env::var("UPDATER_RELEASE").unwrap_or_default(),
            apply_namespace: std::env::var("POD_NAMESPACE")
                .or_else(|_| std::env::var("UPDATER_NAMESPACE"))
                .unwrap_or_else(|_| "default".to_string()),
            apply_chart: std::env::var("UPDATER_APPLY_CHART")
                .unwrap_or_else(|_| "oci://ghcr.io/forkable-co/charts/suite".to_string()),
            apply_timeout: std::env::var("UPDATER_APPLY_TIMEOUT").unwrap_or_else(|_| "10m".to_string()),
            installed_snapshot: std::env::var("UPDATER_INSTALLED").ok(),
            catalog_snapshot: std::env::var("UPDATER_CATALOG").ok(),
        })
    }

    /// The OIDC issuer of this realm — the `iss` a caller token must carry, and the
    /// base for the JWKS endpoint.
    pub fn realm_issuer(&self) -> String {
        format!("{}/realms/{}", self.keycloak_url, self.realm)
    }
}
