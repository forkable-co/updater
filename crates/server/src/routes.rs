//! HTTP surface. `/health` is open; `/v1/*` is gated by `require_admin` (a valid
//! Keycloak token carrying the suite admin realm role — the same gate id0 uses).
//!
//! `GET /v1/updates` is the read-only diff. The apply routes (`POST /v1/apply`,
//! `GET /v1/apply/status`, `POST /v1/rollback`) drive the executor; they return 409
//! unless apply is enabled on the deployment, and never act on an unverified chart.

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    http::header::AUTHORIZATION,
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
};
use serde::Deserialize;

use crate::{
    auth::Verifier,
    catalog::Catalog,
    diff,
    error::AppError,
    executor::{ApplyStatus, Executor},
    installed::Installed,
    model::Updates,
    release::ReleaseReader,
};

#[derive(Clone)]
pub struct AppState {
    pub verifier: Arc<Verifier>,
    pub catalog: Arc<Catalog>,
    /// The curated installed set (component list + contracts), from `UPDATER_INSTALLED`.
    pub installed: Arc<Installed>,
    /// When present, refreshes installed versions from the live Helm release per request.
    pub release_reader: Option<Arc<ReleaseReader>>,
    pub executor: Arc<Executor>,
    pub channel: String,
}

pub fn router(state: AppState) -> Router {
    let protected = Router::new()
        .route("/v1/updates", get(get_updates))
        .route("/v1/apply", post(post_apply))
        .route("/v1/apply/status", get(get_apply_status))
        .route("/v1/rollback", post(post_rollback))
        .layer(middleware::from_fn_with_state(state.clone(), require_admin));
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .merge(protected)
        .with_state(state)
}

async fn require_admin(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let header = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or(AppError::Unauthorized)?;
    let admin = state.verifier.authorize(header)?;
    tracing::debug!(caller = %admin.sub, "authorized admin request");
    req.extensions_mut().insert(admin);
    Ok(next.run(req).await)
}

/// What can move, right now: the per-component diff plus the recommended bundle.
///
/// Installed versions are read from the live Helm release when a reader is configured,
/// so the diff reflects what an apply actually did (the static snapshot would show a
/// just-applied bundle as still available). Any live-read failure falls back to the
/// curated snapshot, so discovery never breaks on it.
async fn get_updates(State(s): State<AppState>) -> Result<Json<Updates>, AppError> {
    let installed = resolve_installed(&s).await;
    let updates = diff::compute(&installed, &s.catalog, &s.channel).await?;
    Ok(Json(updates))
}

/// The curated set with versions refreshed from the live release, or the curated set
/// unchanged if there is no reader, the read fails, or it yields no curated component.
async fn resolve_installed(s: &AppState) -> Installed {
    let Some(reader) = &s.release_reader else {
        return (*s.installed).clone();
    };
    match reader.read().await {
        Ok(live) => {
            let merged = s.installed.with_live_versions(&live);
            if merged.components().is_empty() {
                tracing::warn!("live release read matched no curated component; using snapshot");
                (*s.installed).clone()
            } else {
                merged
            }
        }
        Err(e) => {
            tracing::warn!("live release read failed, using installed snapshot: {e}");
            (*s.installed).clone()
        }
    }
}

#[derive(Deserialize)]
struct ApplyBody {
    /// The chart version to upgrade the release to (the recommended bundle, typically).
    target: String,
}

/// Start an upgrade to `target`. 202 Accepted once started; poll `/v1/apply/status`.
/// 409 if apply is disabled, already running, or the target isn't signature-verified.
async fn post_apply(
    State(s): State<AppState>,
    Json(b): Json<ApplyBody>,
) -> Result<StatusCode, AppError> {
    s.executor.apply(&b.target).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn get_apply_status(State(s): State<AppState>) -> Json<ApplyStatus> {
    Json(s.executor.status().await)
}

/// Roll the release back to its previous revision. 202 once started.
async fn post_rollback(State(s): State<AppState>) -> Result<StatusCode, AppError> {
    s.executor.rollback().await?;
    Ok(StatusCode::ACCEPTED)
}
