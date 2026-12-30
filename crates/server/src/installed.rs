//! What's running — the installed state.
//!
//! This is the *curated* set: which components the deployment surfaces, their display
//! names, and the contracts each running build `provides` (so a candidate's `requires`
//! can be checked). It is supplied as a JSON snapshot (`UPDATER_INSTALLED`) that the
//! umbrella keeps in step with its pins.
//!
//! Versions in the snapshot go stale after a self-apply (`helm upgrade --reuse-values`
//! freezes the env), so [`crate::release::ReleaseReader`] refreshes each component's
//! version from the live Helm release at request time ([`Installed::with_live_versions`]),
//! falling back to this snapshot when the live read is unavailable.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::model::InstalledComponent;

#[derive(Clone)]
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
    /// Build the curated set from the `UPDATER_INSTALLED` snapshot. When absent, this
    /// is a configuration error rather than an empty set — a deployment with nothing
    /// installed is not a real state, and silently returning "all up to date" would
    /// hide a misconfiguration. Versions here are refreshed from the live release by
    /// [`Installed::with_live_versions`] when a reader is available.
    pub fn from_config(snapshot: Option<&str>) -> anyhow::Result<Self> {
        let json = snapshot.ok_or_else(|| {
            anyhow::anyhow!(
                "UPDATER_INSTALLED must be set (the curated component set; the live reader only refreshes versions)"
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

    /// Build directly from resolved components (used by the live release reader to
    /// produce a version-refreshed copy of the curated set).
    pub fn from_components(components: Vec<InstalledComponent>) -> Self {
        Self { components }
    }

    pub fn components(&self) -> &[InstalledComponent] {
        &self.components
    }
}
