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
mod installed;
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

    tracing::info!(
        "updater ready: channel '{}', registry {}/{}, realm {} (admin role '{}'), {} component(s) installed",
        cfg.channel,
        cfg.registry,
        cfg.registry_repo,
        cfg.realm,
        cfg.admin_role,
        installed.components().len(),
    );

    let app = routes::router(routes::AppState {
        verifier,
        catalog,
        installed,
        channel: cfg.channel.clone(),
    });

    let listener = tokio::net::TcpListener::bind(&cfg.bind_addr).await?;
    tracing::info!("updater-server listening on http://{}", cfg.bind_addr);
    axum::serve(listener, app).await?;
    Ok(())
}
