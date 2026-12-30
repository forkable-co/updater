//! What's running — the installed state.
//!
//! The source of truth is the live Helm release in this namespace: its pinned
//! subchart versions and the contracts each running build provides. Reading that
//! from the release Secret (`sh.helm.release.v1.<name>.vN`, gzip+base64 JSON) via
//! the Kubernetes API is the next step — see the TODO. For now the installed set is
//! supplied as a JSON snapshot (`UPDATER_INSTALLED`) so the whole read path is
//! exercisable in local dev and tests.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::model::InstalledComponent;

pub struct Installed {
    components: Vec<InstalledComponent>,
}

#[derive(Deserialize)]
struct SnapComponent {
    key: String,
    #[serde(default)]
    display_name: Option<String>,
    version: String,
    #[serde(default)]
    provides: BTreeMap<String, String>,
}

impl Installed {
    /// Build from config. Today: the `UPDATER_INSTALLED` snapshot. When absent, this
    /// is a configuration error rather than an empty set — a deployment with nothing
    /// installed is not a real state, and silently returning "all up to date" would
    /// hide a misconfiguration.
    pub fn from_config(snapshot: Option<&str>) -> anyhow::Result<Self> {
        // TODO(installed): when `UPDATER_INSTALLED` is unset, read the live Helm
        // release Secret via the Kubernetes API (namespace-scoped ServiceAccount),
        // decode its gzipped JSON, and derive the components + versions from the
        // rendered subchart pins. That makes the snapshot a dev-only override.
        let json = snapshot.ok_or_else(|| {
            anyhow::anyhow!(
                "UPDATER_INSTALLED must be set (the live Helm-release reader is not built yet)"
            )
        })?;
        let raw: Vec<SnapComponent> = serde_json::from_str(json)
            .map_err(|e| anyhow::anyhow!("UPDATER_INSTALLED is not valid JSON: {e}"))?;
        let mut components = Vec::with_capacity(raw.len());
        for c in raw {
            let version = semver::Version::parse(&c.version)
                .map_err(|e| anyhow::anyhow!("bad version {:?} for {}: {e}", c.version, c.key))?;
            let display_name = c.display_name.unwrap_or_else(|| c.key.clone());
            components.push(InstalledComponent {
                key: c.key,
                display_name,
                version,
                provides: c.provides,
            });
        }
        Ok(Self { components })
    }

    pub fn components(&self) -> &[InstalledComponent] {
        &self.components
    }
}
