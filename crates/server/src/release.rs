//! The live Helm release — what is *actually* running, read on demand.
//!
//! The installed snapshot (`UPDATER_INSTALLED`) is a static env list: it does not
//! move when the executor upgrades the release, because `helm upgrade --reuse-values`
//! carries the old value forward. So after a one-click apply the cards would keep
//! showing the just-applied update as "available".
//!
//! This reader asks the cluster instead. Using the `helm` binary already bundled for
//! the executor (so no extra Kubernetes client, and the same release-Secret read path
//! helm itself uses), it learns:
//!   * the umbrella's own version — `helm get metadata <release> -o json`;
//!   * every rendered subchart's version — the standard `helm.sh/chart: <name>-<ver>`
//!     label on the release manifest (`helm get manifest <release>`).
//!
//! It is best-effort: any failure (no RBAC on a read-only deployment, release not
//! found, helm missing) returns an error and the caller falls back to the static
//! snapshot, so discovery never breaks on it.

use crate::model::InstalledComponent;

/// Reads the live Helm release named `release` in `namespace` via bundled `helm`.
pub struct ReleaseReader {
    release: String,
    namespace: String,
}

#[derive(serde::Deserialize)]
struct Metadata {
    /// The umbrella chart name (e.g. `suite`).
    chart: String,
    /// The umbrella chart version (e.g. `0.3.0`).
    version: String,
}

impl ReleaseReader {
    pub fn new(release: String, namespace: String) -> Self {
        Self { release, namespace }
    }

    /// `(chart-key, version)` for the umbrella plus every rendered subchart, newest
    /// state of the live release. The umbrella comes first; subcharts are de-duped
    /// and skip the umbrella's own key.
    pub async fn read(&self) -> anyhow::Result<Vec<(String, semver::Version)>> {
        let meta_json = self
            .helm(&["get", "metadata", &self.release, "-n", &self.namespace, "-o", "json"])
            .await?;
        let md: Metadata = serde_json::from_str(&meta_json)
            .map_err(|e| anyhow::anyhow!("helm get metadata: bad JSON: {e}"))?;
        let umbrella_version = semver::Version::parse(&md.version).map_err(|e| {
            anyhow::anyhow!("helm get metadata: bad umbrella version {:?}: {e}", md.version)
        })?;

        let manifest = self
            .helm(&["get", "manifest", &self.release, "-n", &self.namespace])
            .await?;

        let mut out: Vec<(String, semver::Version)> = Vec::new();
        out.push((md.chart.clone(), umbrella_version));
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        seen.insert(md.chart.clone());
        for (name, ver) in parse_chart_labels(&manifest) {
            if seen.insert(name.clone()) {
                out.push((name, ver));
            }
        }
        Ok(out)
    }

    async fn helm(&self, args: &[&str]) -> anyhow::Result<String> {
        let out = tokio::process::Command::new("helm")
            .args(args)
            // helm wants a writable home for its cache/config under a read-only rootfs.
            .env("HOME", "/tmp")
            .output()
            .await
            .map_err(|e| anyhow::anyhow!("running helm {args:?}: {e}"))?;
        if !out.status.success() {
            anyhow::bail!(
                "helm {args:?} exited with {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// Every distinct `helm.sh/chart: <name>-<version>` label in a rendered manifest.
fn parse_chart_labels(manifest: &str) -> Vec<(String, semver::Version)> {
    let mut out = Vec::new();
    for line in manifest.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("helm.sh/chart:") {
            let val = rest.trim().trim_matches(|c| c == '"' || c == '\'');
            if let Some(pair) = split_chart_label(val) {
                out.push(pair);
            }
        }
    }
    out
}

/// Split a `helm.sh/chart` label value `name-X.Y.Z` into `(name, version)`. The name
/// itself may contain hyphens, so take the first `-` whose suffix parses as semver
/// (chart versions are plain `X.Y.Z`, so the leftmost valid split is the right one).
fn split_chart_label(val: &str) -> Option<(String, semver::Version)> {
    for (i, c) in val.char_indices() {
        if c == '-'
            && let Ok(v) = semver::Version::parse(&val[i + 1..])
        {
            return Some((val[..i].to_string(), v));
        }
    }
    None
}

impl crate::installed::Installed {
    /// A copy of this (curated) installed set with each component's version replaced
    /// by the live version from the release. Components absent from the live set are
    /// dropped (e.g. a subchart disabled in this deployment); live charts not in the
    /// curated set are ignored (e.g. the bundled Keycloak). Display names and the
    /// `provides` contracts are kept from the curated set — only versions refresh.
    pub fn with_live_versions(&self, live: &[(String, semver::Version)]) -> crate::installed::Installed {
        let map: std::collections::BTreeMap<&str, &semver::Version> =
            live.iter().map(|(k, v)| (k.as_str(), v)).collect();
        let components: Vec<InstalledComponent> = self
            .components()
            .iter()
            .filter_map(|c| {
                map.get(c.key.as_str()).map(|v| InstalledComponent {
                    version: (*v).clone(),
                    ..c.clone()
                })
            })
            .collect();
        crate::installed::Installed::from_components(components)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_simple_and_hyphenated_names() {
        assert_eq!(
            split_chart_label("gateway-0.5.3"),
            Some(("gateway".to_string(), semver::Version::new(0, 5, 3)))
        );
        assert_eq!(
            split_chart_label("keycloakx-7.4.1"),
            Some(("keycloakx".to_string(), semver::Version::new(7, 4, 1)))
        );
        // A name that itself contains a hyphen: the first split that yields a valid
        // semver suffix wins.
        assert_eq!(
            split_chart_label("my-app-1.2.3"),
            Some(("my-app".to_string(), semver::Version::new(1, 2, 3)))
        );
        assert_eq!(split_chart_label("not-a-version"), None);
    }

    #[test]
    fn parses_distinct_labels_from_manifest() {
        let manifest = "\
apiVersion: v1
kind: Service
metadata:
  labels:
    helm.sh/chart: gateway-0.5.3
    app: gateway
---
apiVersion: apps/v1
kind: Deployment
metadata:
  labels:
    helm.sh/chart: \"gateway-0.5.3\"
---
metadata:
  labels:
    helm.sh/chart: id0-0.3.2
";
        let got = parse_chart_labels(manifest);
        assert!(got.contains(&("gateway".to_string(), semver::Version::new(0, 5, 3))));
        assert!(got.contains(&("id0".to_string(), semver::Version::new(0, 3, 2))));
    }

    #[test]
    fn with_live_versions_refreshes_drops_and_keeps_contracts() {
        use crate::installed::Installed;
        // Curated snapshot: suite+gateway with a contract, plus a disabled type0.
        let snapshot = r#"[
            {"key":"suite","display_name":"Suite","version":"0.2.0"},
            {"key":"gateway","display_name":"Gateway","version":"0.5.3","provides":{"token-contract":"v1"}},
            {"key":"type0","display_name":"type0","version":"0.1.5"}
        ]"#;
        let curated = Installed::from_config(Some(snapshot)).unwrap();
        let live = vec![
            ("suite".to_string(), semver::Version::new(0, 3, 0)),
            ("gateway".to_string(), semver::Version::new(0, 5, 3)),
            // type0 not running; keycloakx present but not curated.
            ("keycloakx".to_string(), semver::Version::new(7, 4, 1)),
        ];
        let merged = curated.with_live_versions(&live);
        let by: std::collections::BTreeMap<_, _> =
            merged.components().iter().map(|c| (c.key.as_str(), c)).collect();
        // suite version refreshed to the live umbrella version.
        assert_eq!(by["suite"].version, semver::Version::new(0, 3, 0));
        // gateway keeps its provides contract from the curated set.
        assert_eq!(by["gateway"].provides.get("token-contract").map(String::as_str), Some("v1"));
        // type0 dropped (not running); keycloakx ignored (not curated).
        assert!(!by.contains_key("type0"));
        assert!(!by.contains_key("keycloakx"));
        assert_eq!(merged.components().len(), 2);
    }
}
