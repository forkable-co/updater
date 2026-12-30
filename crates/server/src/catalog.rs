//! What's available — the chart registry.
//!
//! The catalog answers "which versions of chart X are published?", reading each
//! version's self-describing OCI annotations (`releases.md` §2) and verifying its
//! signature (§1). Two sources behind one enum so the diff and the API don't care
//! which is in play:
//!
//! * [`Catalog::Ghcr`] — the live registry. Lists tags today; reading annotations +
//!   cosign-verifying each digest is the next step (see the TODO below).
//! * [`Catalog::Static`] — a JSON snapshot from `UPDATER_CATALOG`, for local dev and
//!   tests, so the whole read path is exercisable with no registry.

use std::collections::{BTreeMap, HashMap};

use serde::Deserialize;

use crate::error::AppError;
use crate::model::{ChartVersion, Migrations};

pub enum Catalog {
    Ghcr(GhcrCatalog),
    Static(HashMap<String, Vec<ChartVersion>>),
}

impl Catalog {
    /// Build from config: the JSON snapshot when `UPDATER_CATALOG` is set, else the
    /// live ghcr registry.
    pub fn from_config(
        registry: &str,
        registry_repo: &str,
        snapshot: Option<&str>,
    ) -> anyhow::Result<Self> {
        match snapshot {
            Some(json) => Ok(Catalog::Static(parse_snapshot(json)?)),
            None => Ok(Catalog::Ghcr(GhcrCatalog::new(registry, registry_repo)?)),
        }
    }

    /// Every published version of `chart`, newest-first order not guaranteed (the
    /// diff sorts). Unknown chart → empty, not an error.
    pub async fn versions(&self, chart: &str) -> Result<Vec<ChartVersion>, AppError> {
        match self {
            Catalog::Ghcr(g) => g.versions(chart).await,
            Catalog::Static(m) => Ok(m.get(chart).cloned().unwrap_or_default()),
        }
    }
}

// --- static snapshot -------------------------------------------------------------

#[derive(Deserialize)]
struct SnapVersion {
    version: String,
    #[serde(default)]
    app_version: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    requires: BTreeMap<String, String>,
    #[serde(default)]
    provenance: Vec<String>,
    #[serde(default)]
    migrations: Option<String>,
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    signed: bool,
}

fn parse_snapshot(json: &str) -> anyhow::Result<HashMap<String, Vec<ChartVersion>>> {
    let raw: HashMap<String, Vec<SnapVersion>> = serde_json::from_str(json)
        .map_err(|e| anyhow::anyhow!("UPDATER_CATALOG is not valid JSON: {e}"))?;
    let mut out = HashMap::new();
    for (chart, versions) in raw {
        let mut cvs = Vec::with_capacity(versions.len());
        for v in versions {
            cvs.push(ChartVersion {
                version: semver::Version::parse(&v.version)
                    .map_err(|e| anyhow::anyhow!("bad version {:?} for {chart}: {e}", v.version))?,
                app_version: v.app_version,
                notes: v.notes,
                requires: v.requires,
                provenance: v.provenance,
                migrations: v.migrations.as_deref().map(Migrations::parse).unwrap_or_default(),
                digest: v.digest,
                signed: v.signed,
            });
        }
        out.insert(chart, cvs);
    }
    Ok(out)
}

// --- live ghcr registry ----------------------------------------------------------

pub struct GhcrCatalog {
    http: reqwest::Client,
    registry: String,
    repo: String,
}

#[derive(Deserialize)]
struct TokenResp {
    token: String,
}

#[derive(Deserialize)]
struct TagsResp {
    #[serde(default)]
    tags: Vec<String>,
}

/// ghcr answers 401/403/404 for a repository that is absent or not publicly
/// readable; all three mean "nothing to offer here" for our read-only catalog.
fn is_absent(status: reqwest::StatusCode) -> bool {
    matches!(
        status,
        reqwest::StatusCode::UNAUTHORIZED
            | reqwest::StatusCode::FORBIDDEN
            | reqwest::StatusCode::NOT_FOUND
    )
}

impl GhcrCatalog {
    pub fn new(registry: &str, repo: &str) -> anyhow::Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder().build()?,
            registry: registry.to_string(),
            repo: repo.trim_matches('/').to_string(),
        })
    }

    fn path(&self, chart: &str) -> String {
        format!("{}/{chart}", self.repo)
    }

    /// Anonymous pull token for a public repository (ghcr requires a token even for
    /// public reads). Returns `None` when the repository is not accessible — an
    /// unpublished or private chart makes ghcr's token endpoint answer 401/403/404
    /// (it does not distinguish the cases), which must read as "no versions" rather
    /// than fail the whole diff. A component with no published chart (e.g. the `suite`
    /// umbrella before its first release) is then simply reported up to date.
    async fn pull_token(&self, chart: &str) -> Result<Option<String>, AppError> {
        let url = format!(
            "https://{}/token?service={}&scope=repository:{}:pull",
            self.registry,
            self.registry,
            self.path(chart)
        );
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("ghcr token: {e}")))?;
        if is_absent(resp.status()) {
            tracing::warn!(chart, status = %resp.status(), "chart not accessible in registry; treating as no versions");
            return Ok(None);
        }
        let resp: TokenResp = resp
            .error_for_status()
            .map_err(|e| AppError::Internal(anyhow::anyhow!("ghcr token: {e}")))?
            .json()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("ghcr token decode: {e}")))?;
        Ok(Some(resp.token))
    }

    async fn versions(&self, chart: &str) -> Result<Vec<ChartVersion>, AppError> {
        let Some(token) = self.pull_token(chart).await? else {
            return Ok(Vec::new());
        };
        let url = format!("https://{}/v2/{}/tags/list", self.registry, self.path(chart));
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("ghcr tags: {e}")))?;
        // An unknown/inaccessible chart is "no versions", not a hard failure.
        if is_absent(resp.status()) {
            return Ok(Vec::new());
        }
        let tags: TagsResp = resp
            .error_for_status()
            .map_err(|e| AppError::Internal(anyhow::anyhow!("ghcr tags: {e}")))?
            .json()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("ghcr tags decode: {e}")))?;

        // Keep the tags that are plain chart versions; cosign publishes companion
        // `sha256-*.sig` tags we skip here.
        let mut out = Vec::new();
        for tag in tags.tags {
            let Ok(version) = semver::Version::parse(&tag) else { continue };
            // TODO(catalog): pull each tag's OCI manifest to read the
            // `org.forkable.*` annotations (notes / provides / requires / provenance
            // / migrations) and cosign-verify its digest against the forkable-co key
            // before marking `signed`. Until then a version is listed but carries no
            // contract metadata and is NOT signature-verified — which is why the
            // apply path (a later phase) must re-check `signed` before acting.
            out.push(ChartVersion {
                version,
                app_version: None,
                notes: None,
                requires: BTreeMap::new(),
                provenance: Vec::new(),
                migrations: Migrations::default(),
                digest: None,
                signed: false,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::StatusCode;

    #[test]
    fn absent_statuses_mean_no_versions() {
        for s in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN, StatusCode::NOT_FOUND] {
            assert!(is_absent(s), "{s} should read as absent");
        }
        for s in [StatusCode::OK, StatusCode::BAD_GATEWAY, StatusCode::TOO_MANY_REQUESTS] {
            assert!(!is_absent(s), "{s} should not read as absent");
        }
    }

    #[test]
    fn static_snapshot_parses_versions_and_defaults() {
        let m = parse_snapshot(
            r#"{"word0":[{"version":"0.22.0"},{"version":"0.23.0","migrations":"reversible","signed":true}]}"#,
        )
        .unwrap();
        let vs = &m["word0"];
        assert_eq!(vs.len(), 2);
        assert_eq!(vs[1].version, semver::Version::parse("0.23.0").unwrap());
        assert_eq!(vs[1].migrations, Migrations::Reversible);
        assert!(vs[1].signed);
        // Absent metadata takes the cautious default and unsigned.
        assert_eq!(vs[0].migrations, Migrations::Irreversible);
        assert!(!vs[0].signed);
    }
}
