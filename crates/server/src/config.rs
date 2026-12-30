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
