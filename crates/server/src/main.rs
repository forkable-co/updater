//! updater — the suite's in-cluster update service.
//!
//! A deployment is one Helm release of the `suite` umbrella; each component
//! (Keycloak, id0, the gateway, each enabled app, and the umbrella itself) is a
//! chart in the registry pinned by version. The updater discovers newer **signed,
//! compatible** charts and (in a later phase) applies them via helm — all driven by
//! a non-technical admin in the gateway `/admin` shell, TrueNAS-style. See 0-contrib
//! `docs/app-upgrade-workflow.md` and `standards/releases.md`.
//!
//! This phase is **read-only**: `GET /v1/updates` reports what could move. The
//! privileged executor (helm upgrade/rollback) is deliberately not built yet.
#![forbid(unsafe_code)]

mod auth;
mod catalog;
mod config;
mod diff;
mod error;
mod executor;
mod installed;
mod release;
mod model;
mod routes;

use std::sync::Arc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cfg = config::Config::from_env()?;
    let issuer = cfg.realm_issuer();

    let verifier = Arc::new(auth::Verifier::fetch(&issuer, cfg.admin_role.clone()).await?);
    let catalog = Arc::new(catalog::Catalog::from_config(
        &cfg.registry,
        &cfg.registry_repo,
        cfg.catalog_snapshot.as_deref(),
        &cfg.verify_issuer,
        &cfg.verify_identity_prefix,
    )?);
    let installed = Arc::new(installed::Installed::from_config(cfg.installed_snapshot.as_deref())?);
    // Refresh installed versions from the live Helm release when we know which release
    // we are (set with apply; that deployment also has the RBAC helm needs to read it).
    // A read-only deployment keeps the static snapshot.
    let release_reader = (!cfg.apply_release.is_empty()).then(|| {
        Arc::new(release::ReleaseReader::new(
            cfg.apply_release.clone(),
            cfg.apply_namespace.clone(),
        ))
    });
    let executor = Arc::new(executor::Executor::new(
        cfg.apply_enabled,
        cfg.apply_release.clone(),
        cfg.apply_namespace.clone(),
        cfg.apply_chart.clone(),
        cfg.apply_timeout.clone(),
        catalog.clone(),
    ));

    tracing::info!(
        "updater ready: channel '{}', registry {}/{}, realm {} (admin role '{}'), {} component(s) installed; apply {}",
        cfg.channel,
        cfg.registry,
        cfg.registry_repo,
        cfg.realm,
        cfg.admin_role,
        installed.components().len(),
        if cfg.apply_enabled { format!("ENABLED (release '{}' ns '{}')", cfg.apply_release, cfg.apply_namespace) } else { "disabled".to_string() },
    );
    tracing::info!(
        "installed versions: {}",
        if release_reader.is_some() { "live from the Helm release (snapshot is the fallback)" } else { "static snapshot (no release configured)" },
    );

    let app = routes::router(routes::AppState {
        verifier,
        catalog,
        installed,
        release_reader,
        executor,
        channel: cfg.channel.clone(),
    });

    let listener = tokio::net::TcpListener::bind(&cfg.bind_addr).await?;
    tracing::info!("updater-server listening on http://{}", cfg.bind_addr);
    axum::serve(listener, app).await?;
    Ok(())
}
