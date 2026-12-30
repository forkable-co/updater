//! What's available — the chart registry.
//!
//! The catalog answers "which versions of chart X are published?", reading each
//! version's self-describing OCI annotations (`releases.md` §2) and verifying its
//! signature (§1). Two sources behind one enum so the diff and the API don't care
//! which is in play:
//!
//! * [`Catalog::Ghcr`] — the live registry. Lists tags, and reads each shown
//!   version's OCI manifest + Helm config blob for its image tag and `org.forkable.*`
//!   metadata (notes / requires / provenance / migrations); cosign signature
//!   verification (§1) is the remaining step, so `signed` stays false for now.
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
        verify_issuer: &str,
        verify_identity_prefix: &str,
    ) -> anyhow::Result<Self> {
        match snapshot {
            Some(json) => Ok(Catalog::Static(parse_snapshot(json)?)),
            None => Ok(Catalog::Ghcr(GhcrCatalog::new(
                registry,
                registry_repo,
                verify_issuer,
                verify_identity_prefix,
            )?)),
        }
    }

    /// Every published version of `chart`, newest-first order not guaranteed (the
    /// diff sorts). Unknown chart → empty, not an error. This lists versions cheaply
    /// (a tag list); the richer per-version metadata is read on demand via
    /// [`Catalog::metadata`] only for the version actually shown, so a diff doesn't
    /// pull a manifest for every tag.
    pub async fn versions(&self, chart: &str) -> Result<Vec<ChartVersion>, AppError> {
        match self {
            Catalog::Ghcr(g) => g.versions(chart).await,
            Catalog::Static(m) => Ok(m.get(chart).cloned().unwrap_or_default()),
        }
    }

    /// The self-describing metadata for one published version — its image tag
    /// (`appVersion`), release notes, compatibility `requires`, build provenance and
    /// migration reversibility — read from the version's OCI manifest + Helm config
    /// blob (`releases.md` §2). `None` if the version isn't found. Cosign signature
    /// verification (§1) is not done here yet, so `signed` is always false until the
    /// signing pipeline lands.
    pub async fn metadata(
        &self,
        chart: &str,
        version: &semver::Version,
    ) -> Result<Option<VersionMeta>, AppError> {
        match self {
            Catalog::Ghcr(g) => g.metadata(chart, version).await,
            Catalog::Static(m) => Ok(m
                .get(chart)
                .and_then(|vs| vs.iter().find(|v| &v.version == version))
                .map(VersionMeta::from)),
        }
    }
}

/// Enriched metadata for one version, read from its OCI manifest + Helm config.
#[derive(Debug, Clone, Default)]
pub struct VersionMeta {
    pub app_version: Option<String>,
    pub notes: Option<String>,
    pub requires: BTreeMap<String, String>,
    pub provenance: Vec<String>,
    pub migrations: Migrations,
    pub digest: Option<String>,
    pub signed: bool,
}

impl From<&ChartVersion> for VersionMeta {
    fn from(v: &ChartVersion) -> Self {
        VersionMeta {
            app_version: v.app_version.clone(),
            notes: v.notes.clone(),
            requires: v.requires.clone(),
            provenance: v.provenance.clone(),
            migrations: v.migrations,
            digest: v.digest.clone(),
            signed: v.signed,
        }
    }
}

// --- org.forkable.* annotation encoding (releases.md §2) -------------------------
// Values are strings on the chart. A contract map (`provides`/`requires`) is a
// comma-separated `key=value` list ("token-contract=v1,enter-seam=v2"); provenance is
// a comma-separated list; notes is free text; migrations is one word.
const ANN_NOTES: &str = "org.forkable.notes";
const ANN_REQUIRES: &str = "org.forkable.requires";
const ANN_PROVENANCE: &str = "org.forkable.provenance";
const ANN_MIGRATIONS: &str = "org.forkable.migrations";

fn parse_contract(v: Option<&String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(v) = v else { return out };
    for pair in v.split(',') {
        let pair = pair.trim();
        if let Some((k, val)) = pair.split_once('=') {
            let (k, val) = (k.trim(), val.trim());
            if !k.is_empty() && !val.is_empty() {
                out.insert(k.to_string(), val.to_string());
            }
        }
    }
    out
}

fn parse_list(v: Option<&String>) -> Vec<String> {
    v.map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
        .unwrap_or_default()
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
    /// The OIDC issuer a keyless signature's certificate must carry (the GitHub
    /// Actions token issuer for our release workflows).
    verify_issuer: String,
    /// The signer-identity prefix; the per-chart identity regexp is
    /// `^<prefix><chart>/` (the chart's own release workflow). Empty disables
    /// signature verification (signed stays false).
    verify_identity_prefix: String,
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

#[derive(Deserialize)]
struct OciManifest {
    config: OciDescriptor,
    #[serde(default)]
    annotations: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct OciDescriptor {
    digest: String,
}

/// The Helm chart config blob (`application/vnd.cncf.helm.config.v1+json`) — the
/// Chart.yaml metadata. `appVersion` is the image tag; `annotations` is the
/// Chart.yaml annotations map where the `org.forkable.*` keys live.
#[derive(Deserialize)]
struct HelmConfig {
    #[serde(rename = "appVersion", default)]
    app_version: Option<String>,
    #[serde(default)]
    annotations: BTreeMap<String, String>,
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
    pub fn new(
        registry: &str,
        repo: &str,
        verify_issuer: &str,
        verify_identity_prefix: &str,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder().build()?,
            registry: registry.to_string(),
            repo: repo.trim_matches('/').to_string(),
            verify_issuer: verify_issuer.to_string(),
            verify_identity_prefix: verify_identity_prefix.to_string(),
        })
    }

    /// Keyless-verify a chart version's cosign signature against the forkable-co
    /// release-workflow identity. Best-effort: an unsigned chart (or any verify
    /// failure, including cosign or network being unavailable) simply reads as
    /// unsigned. Shells out to the `cosign` binary bundled in the image.
    async fn verify_signature(&self, chart: &str, version: &semver::Version) -> bool {
        if self.verify_identity_prefix.is_empty() {
            return false;
        }
        let reference = format!("{}/{}/{chart}:{}", self.registry, self.repo, version);
        // Chart names are lowercase alnum (+ digits), so no regex escaping is needed.
        let identity = format!("^{}{chart}/", self.verify_identity_prefix);
        match tokio::process::Command::new("cosign")
            .arg("verify")
            .arg(&reference)
            .arg("--certificate-identity-regexp")
            .arg(&identity)
            .arg("--certificate-oidc-issuer")
            .arg(&self.verify_issuer)
            .output()
            .await
        {
            Ok(o) if o.status.success() => true,
            Ok(o) => {
                tracing::debug!(
                    chart,
                    version = %version,
                    "cosign verify: unsigned/unverified: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                );
                false
            }
            Err(e) => {
                tracing::warn!(chart, "cosign not runnable: {e}");
                false
            }
        }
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
        // The listing stays version-only (cheap); per-version metadata is read on
        // demand via `metadata()`. cosign publishes companion `sha256-*.sig` tags we
        // skip here (and don't yet verify — see `metadata()`).
        let mut out = Vec::new();
        for tag in tags.tags {
            let Ok(version) = semver::Version::parse(&tag) else { continue };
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

    /// Read one version's manifest + Helm config blob and project the `org.forkable.*`
    /// metadata out of it. `None` when the version (or chart) isn't present.
    async fn metadata(
        &self,
        chart: &str,
        version: &semver::Version,
    ) -> Result<Option<VersionMeta>, AppError> {
        let Some(token) = self.pull_token(chart).await? else {
            return Ok(None);
        };
        let tag = version.to_string();

        // 1. The manifest: its own digest (what a signature covers) + any OCI-level
        //    annotations + the config blob's digest.
        let murl = format!("https://{}/v2/{}/manifests/{tag}", self.registry, self.path(chart));
        let resp = self
            .http
            .get(&murl)
            .bearer_auth(&token)
            .header(reqwest::header::ACCEPT, "application/vnd.oci.image.manifest.v1+json")
            .send()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("ghcr manifest: {e}")))?;
        if is_absent(resp.status()) {
            return Ok(None);
        }
        let digest = resp
            .headers()
            .get("docker-content-digest")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let manifest: OciManifest = resp
            .error_for_status()
            .map_err(|e| AppError::Internal(anyhow::anyhow!("ghcr manifest: {e}")))?
            .json()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("ghcr manifest decode: {e}")))?;

        // 2. The Helm config blob: appVersion + the Chart.yaml annotations map.
        let burl = format!(
            "https://{}/v2/{}/blobs/{}",
            self.registry,
            self.path(chart),
            manifest.config.digest
        );
        let cfg: HelmConfig = self
            .http
            .get(&burl)
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("ghcr config blob: {e}")))?
            .error_for_status()
            .map_err(|e| AppError::Internal(anyhow::anyhow!("ghcr config blob: {e}")))?
            .json()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("ghcr config decode: {e}")))?;

        // Keyless-verify the signature (releases.md §1). Best-effort: unsigned →
        // false, never an error.
        let signed = self.verify_signature(chart, version).await;

        // Manifest OCI annotations win over the Chart.yaml ones when both are set.
        let ann = |k: &str| manifest.annotations.get(k).or_else(|| cfg.annotations.get(k));
        Ok(Some(VersionMeta {
            app_version: cfg.app_version,
            notes: ann(ANN_NOTES).cloned(),
            requires: parse_contract(ann(ANN_REQUIRES)),
            provenance: parse_list(ann(ANN_PROVENANCE)),
            migrations: ann(ANN_MIGRATIONS).map(|s| Migrations::parse(s)).unwrap_or_default(),
            digest: digest.or(Some(manifest.config.digest)),
            signed,
        }))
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
    fn parses_contract_and_list_annotations() {
        let c = parse_contract(Some(&"token-contract=v1, enter-seam=v2".to_string()));
        assert_eq!(c.get("token-contract").map(String::as_str), Some("v1"));
        assert_eq!(c.get("enter-seam").map(String::as_str), Some("v2"));
        assert!(parse_contract(None).is_empty());
        assert!(parse_contract(Some(&"garbage".to_string())).is_empty());

        let l = parse_list(Some(&"0-libs 9eb2f49, word-core v0.23".to_string()));
        assert_eq!(l, vec!["0-libs 9eb2f49", "word-core v0.23"]);
        assert!(parse_list(None).is_empty());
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
