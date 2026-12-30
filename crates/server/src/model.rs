//! The shapes the read-only API returns, and the vocabulary the diff speaks.
//!
//! A deployment is one Helm release of the `suite` umbrella; each component
//! (Keycloak, id0, the gateway, each enabled app, and the umbrella itself) is a
//! chart in the registry pinned by version. "Update available" = a newer, signed,
//! compatible chart than the one running. See 0-contrib
//! `docs/app-upgrade-workflow.md` and `standards/releases.md`.

use std::collections::BTreeMap;

use serde::Serialize;

/// Whether a completed upgrade can be honestly rolled back. A `helm rollback`
/// reverts manifests but never a completed DB migration — so the UI only offers
/// one-click rollback for `None`/`Reversible`. Mirrors `org.forkable.migrations`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Migrations {
    None,
    Reversible,
    // Absent/unknown metadata is treated as the cautious case.
    #[default]
    Irreversible,
}

impl Migrations {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" => Migrations::None,
            "reversible" => Migrations::Reversible,
            _ => Migrations::Irreversible,
        }
    }
}

/// How far an available version moves from the installed one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateKind {
    None,
    Patch,
    Minor,
    Major,
}

/// The per-component verdict the UI renders as a status chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Running the newest the channel offers.
    UpToDate,
    /// A newer compatible version exists.
    Update,
    /// A newer version exists but its `requires` is not satisfied by the rest of
    /// the running set — not offerable until the others move (usually: take the
    /// bundle). See `releases.md` §4.
    Blocked,
}

/// One component's update state — a card in the UI.
#[derive(Debug, Clone, Serialize)]
pub struct ComponentUpdate {
    /// Chart name, e.g. `word0`, `gateway`, `suite`.
    pub key: String,
    /// Human label for the card.
    pub display_name: String,
    /// The installed chart version.
    pub current: String,
    /// The newest compatible channel version, when newer than `current`.
    pub available: Option<String>,
    /// The image tag that version deploys (chart `appVersion`), when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    /// The content digest the signature covers, when known — shown for provenance.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    pub kind: UpdateKind,
    pub status: Status,
    /// Non-technical release notes for `available` (from `org.forkable.notes`).
    pub notes: Option<String>,
    /// Whether applying `available` is honestly reversible.
    pub migrations: Migrations,
    /// Substrate the available build was built against (`org.forkable.provenance`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub provenance: Vec<String>,
    /// Whether `available` carries a verified signature. A `false` here must never
    /// be offered for apply (`releases.md` §1); surfaced so the UI can warn.
    pub signed: bool,
}

/// The whole read-only answer behind `GET /v1/updates`.
#[derive(Debug, Clone, Serialize)]
pub struct Updates {
    /// The channel this deployment is subscribed to (`stable`/`edge`).
    pub channel: String,
    /// True when any component has `status == Update`.
    pub updates_available: bool,
    /// The recommended one-click move, when a newer umbrella bundle exists: the
    /// `suite` component's available version. The bundle is the default path
    /// (`releases.md` §4); the per-component cards are below it.
    pub recommended_bundle: Option<String>,
    /// One entry per installed component, umbrella included.
    pub components: Vec<ComponentUpdate>,
}

/// A published chart version as the catalog sees it, after reading the chart's OCI
/// annotations (`releases.md` §2). The build-time provenance and the compatibility
/// contract both live here.
#[derive(Debug, Clone)]
pub struct ChartVersion {
    pub version: semver::Version,
    pub app_version: Option<String>,
    pub notes: Option<String>,
    /// Contracts this artifact needs the rest of the set to satisfy.
    pub requires: BTreeMap<String, String>,
    pub provenance: Vec<String>,
    pub migrations: Migrations,
    /// The content digest the signature covers, when known.
    pub digest: Option<String>,
    /// Whether a signature over `digest` verified against the forkable-co key.
    pub signed: bool,
}

/// A component as it is actually running in the cluster (the installed state).
#[derive(Debug, Clone)]
pub struct InstalledComponent {
    pub key: String,
    pub display_name: String,
    pub version: semver::Version,
    /// The contracts the running build provides, so a candidate's `requires` can be
    /// checked against the live set.
    pub provides: BTreeMap<String, String>,
}
