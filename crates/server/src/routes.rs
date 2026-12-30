//! HTTP surface. `/health` is open; `/v1/*` is gated by `require_admin` (a valid
//! Keycloak token carrying the suite admin realm role — the same gate id0 uses).
//!
//! Phase 1 is read-only: it tells the admin what could move. The apply routes
//! (`POST /v1/updates/apply`, rollback, and the SSE progress stream) land in a later
//! phase behind the executor; they are intentionally not wired here yet.

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Request, State},
    http::header::AUTHORIZATION,
    middleware::{self, Next},
    response::Response,
    routing::get,
};

use crate::{
    auth::Verifier,
    catalog::Catalog,
    diff,
    error::AppError,
    installed::Installed,
    model::Updates,
};

#[derive(Clone)]
pub struct AppState {
    pub verifier: Arc<Verifier>,
    pub catalog: Arc<Catalog>,
    pub installed: Arc<Installed>,
    pub channel: String,
}

pub fn router(state: AppState) -> Router {
    let protected = Router::new()
        .route("/v1/updates", get(get_updates))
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
async fn get_updates(State(s): State<AppState>) -> Result<Json<Updates>, AppError> {
    let updates = diff::compute(&s.installed, &s.catalog, &s.channel).await?;
    Ok(Json(updates))
}
