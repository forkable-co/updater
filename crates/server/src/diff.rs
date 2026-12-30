//! The diff — "what can move, and how far".
//!
//! Pure over the installed set and the catalog: for each running component, find the
//! newest **compatible** published version, classify the jump (patch/minor/major),
//! and decide the status chip. Compatibility is the `releases.md` §4 rule: a
//! candidate is offerable only when every contract it `requires` is satisfied by what
//! the running set `provides`. The umbrella (`suite`) is just another component here;
//! its availability becomes the recommended one-click bundle.

use std::collections::{BTreeMap, BTreeSet};

use crate::catalog::Catalog;
use crate::error::AppError;
use crate::installed::Installed;
use crate::model::{
    ChartVersion, ComponentUpdate, InstalledComponent, Status, UpdateKind, Updates,
};

/// Contracts the running set provides: key → the set of values currently present.
type Provides = BTreeMap<String, BTreeSet<String>>;

/// Build the whole read-only answer.
pub async fn compute(
    installed: &Installed,
    catalog: &Catalog,
    channel: &str,
) -> Result<Updates, AppError> {
    let live = aggregate_provides(installed.components());
    let mut components = Vec::with_capacity(installed.components().len());
    for c in installed.components() {
        let versions = catalog.versions(&c.key).await?;
        components.push(evaluate(c, &versions, &live));
    }
    enrich(&mut components, catalog, &live).await;
    let recommended_bundle = components
        .iter()
        .find(|c| c.key == "suite" && c.status == Status::Update)
        .and_then(|c| c.available.clone());
    let updates_available = components.iter().any(|c| c.status == Status::Update);
    Ok(Updates {
        channel: channel.to_string(),
        updates_available,
        recommended_bundle,
        components,
    })
}

/// Fill each card's self-describing metadata (image tag, notes, provenance, migration
/// reversibility, signature state) by reading the OCI manifest + Helm config of the
/// version it shows — the `available` one if there's an update, else the running one.
/// Best-effort: a registry hiccup on one component leaves its (version-only) card
/// rather than failing the whole diff.
async fn enrich(components: &mut [ComponentUpdate], catalog: &Catalog, live: &Provides) {
    for c in components.iter_mut() {
        let shown = c.available.as_deref().unwrap_or(&c.current);
        let Ok(ver) = semver::Version::parse(shown) else { continue };
        match catalog.metadata(&c.key, &ver).await {
            Ok(Some(meta)) => {
                if meta.app_version.is_some() {
                    c.app_version = meta.app_version;
                }
                if meta.notes.is_some() {
                    c.notes = meta.notes;
                }
                if meta.digest.is_some() {
                    c.digest = meta.digest;
                }
                if !meta.provenance.is_empty() {
                    c.provenance = meta.provenance;
                }
                c.migrations = meta.migrations;
                c.signed = meta.signed;
                // Now that the offered version's real `requires` is known, block it if
                // the running set can't satisfy it (the version-only diff couldn't see
                // this). Proper "fall back to the newest *compatible* version" needs
                // per-candidate metadata during selection — a later step.
                if c.status == Status::Update && !compatible(&meta.requires, live) {
                    c.status = Status::Blocked;
                }
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(component = %c.key, version = %ver, "metadata read failed: {e}"),
        }
    }
}

fn aggregate_provides(components: &[InstalledComponent]) -> Provides {
    let mut p: Provides = BTreeMap::new();
    for c in components {
        for (k, v) in &c.provides {
            p.entry(k.clone()).or_default().insert(v.clone());
        }
    }
    p
}

/// Every `requires` entry must be met by the live `provides`. Phase-1 matches
/// contract versions by exact string (a `token-contract: v1` requirement is met by a
/// running `token-contract: v1`). Richer semver-range contract matching is a
/// follow-up; exact match is the safe floor.
fn compatible(requires: &BTreeMap<String, String>, live: &Provides) -> bool {
    requires
        .iter()
        .all(|(k, want)| live.get(k).is_some_and(|have| have.contains(want)))
}

/// Classify the jump from `current` to `target` by the first component that grows.
fn classify(current: &semver::Version, target: &semver::Version) -> UpdateKind {
    if target <= current {
        UpdateKind::None
    } else if target.major != current.major {
        UpdateKind::Major
    } else if target.minor != current.minor {
        UpdateKind::Minor
    } else {
        UpdateKind::Patch
    }
}

/// The per-component verdict, pure so it is unit-tested without a registry.
fn evaluate(c: &InstalledComponent, versions: &[ChartVersion], live: &Provides) -> ComponentUpdate {
    // Newer-than-current, newest first.
    let mut newer: Vec<&ChartVersion> =
        versions.iter().filter(|v| v.version > c.version).collect();
    newer.sort_by(|a, b| b.version.cmp(&a.version));

    let card = |target: &ChartVersion, status: Status| ComponentUpdate {
        key: c.key.clone(),
        display_name: c.display_name.clone(),
        current: c.version.to_string(),
        available: Some(target.version.to_string()),
        app_version: target.app_version.clone(),
        digest: target.digest.clone(),
        kind: classify(&c.version, &target.version),
        status,
        notes: target.notes.clone(),
        migrations: target.migrations,
        provenance: target.provenance.clone(),
        signed: target.signed,
    };

    // Prefer the newest compatible version.
    if let Some(target) = newer.iter().find(|v| compatible(&v.requires, live)) {
        return card(target, Status::Update);
    }
    // Something newer exists but nothing newer is compatible → blocked.
    if let Some(newest) = newer.first() {
        return card(newest, Status::Blocked);
    }
    // Up to date. Surface the current build's metadata if the catalog carries it.
    let current_entry = versions.iter().find(|v| v.version == c.version);
    ComponentUpdate {
        key: c.key.clone(),
        display_name: c.display_name.clone(),
        current: c.version.to_string(),
        available: None,
        app_version: current_entry.and_then(|v| v.app_version.clone()),
        digest: current_entry.and_then(|v| v.digest.clone()),
        kind: UpdateKind::None,
        status: Status::UpToDate,
        notes: None,
        migrations: current_entry.map(|v| v.migrations).unwrap_or_default(),
        provenance: current_entry.map(|v| v.provenance.clone()).unwrap_or_default(),
        signed: current_entry.is_some_and(|v| v.signed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Migrations;

    fn v(s: &str) -> semver::Version {
        semver::Version::parse(s).unwrap()
    }

    fn cv(ver: &str, requires: &[(&str, &str)]) -> ChartVersion {
        ChartVersion {
            version: v(ver),
            app_version: Some(ver.to_string()),
            notes: Some(format!("notes for {ver}")),
            requires: requires
                .iter()
                .map(|(k, val)| (k.to_string(), val.to_string()))
                .collect(),
            provenance: vec![],
            migrations: Migrations::Reversible,
            digest: None,
            signed: true,
        }
    }

    fn installed(key: &str, ver: &str, provides: &[(&str, &str)]) -> InstalledComponent {
        InstalledComponent {
            key: key.to_string(),
            display_name: key.to_string(),
            version: v(ver),
            provides: provides
                .iter()
                .map(|(k, val)| (k.to_string(), val.to_string()))
                .collect(),
        }
    }

    #[test]
    fn classify_bumps() {
        assert_eq!(classify(&v("1.2.3"), &v("1.2.4")), UpdateKind::Patch);
        assert_eq!(classify(&v("1.2.3"), &v("1.3.0")), UpdateKind::Minor);
        assert_eq!(classify(&v("1.2.3"), &v("2.0.0")), UpdateKind::Major);
        assert_eq!(classify(&v("1.2.3"), &v("1.2.3")), UpdateKind::None);
        assert_eq!(classify(&v("1.2.3"), &v("1.2.2")), UpdateKind::None);
    }

    #[test]
    fn picks_newest_and_classifies() {
        let c = installed("word0", "0.22.1", &[]);
        let versions = vec![cv("0.22.1", &[]), cv("0.22.2", &[]), cv("0.23.0", &[])];
        let got = evaluate(&c, &versions, &Provides::new());
        assert_eq!(got.status, Status::Update);
        assert_eq!(got.available.as_deref(), Some("0.23.0"));
        assert_eq!(got.kind, UpdateKind::Minor);
        assert_eq!(got.notes.as_deref(), Some("notes for 0.23.0"));
    }

    #[test]
    fn up_to_date_when_nothing_newer() {
        let c = installed("gateway", "0.2.0", &[]);
        let versions = vec![cv("0.1.0", &[]), cv("0.2.0", &[])];
        let got = evaluate(&c, &versions, &Provides::new());
        assert_eq!(got.status, Status::UpToDate);
        assert_eq!(got.available, None);
        assert_eq!(got.kind, UpdateKind::None);
    }

    #[test]
    fn blocked_when_newest_incompatible() {
        // word0 0.23.0 requires token-contract v2, but the running id0/gateway only
        // provide v1 → the move is blocked (take the bundle instead).
        let c = installed("word0", "0.22.1", &[]);
        let versions = vec![cv("0.23.0", &[("token-contract", "v2")])];
        let mut live = Provides::new();
        live.entry("token-contract".into()).or_default().insert("v1".into());
        let got = evaluate(&c, &versions, &live);
        assert_eq!(got.status, Status::Blocked);
        assert_eq!(got.available.as_deref(), Some("0.23.0"));
    }

    #[test]
    fn prefers_newest_compatible_over_newer_incompatible() {
        // 0.24.0 needs v2 (blocked), 0.23.0 needs v1 (ok) → offer 0.23.0.
        let c = installed("word0", "0.22.1", &[]);
        let versions = vec![
            cv("0.23.0", &[("token-contract", "v1")]),
            cv("0.24.0", &[("token-contract", "v2")]),
        ];
        let mut live = Provides::new();
        live.entry("token-contract".into()).or_default().insert("v1".into());
        let got = evaluate(&c, &versions, &live);
        assert_eq!(got.status, Status::Update);
        assert_eq!(got.available.as_deref(), Some("0.23.0"));
    }

    #[test]
    fn compatible_requires_exact_contract() {
        let mut live = Provides::new();
        live.entry("token-contract".into()).or_default().insert("v1".into());
        let req: BTreeMap<String, String> =
            [("token-contract".to_string(), "v1".to_string())].into_iter().collect();
        assert!(compatible(&req, &live));
        let req2: BTreeMap<String, String> =
            [("token-contract".to_string(), "v2".to_string())].into_iter().collect();
        assert!(!compatible(&req2, &live));
    }
}
