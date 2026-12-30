//! The apply executor — the privileged half of the workflow (phase 2).
//!
//! Upgrades the deployment's Helm release to a newer, **signature-verified** chart
//! version with `helm upgrade --atomic --wait` (a failed upgrade auto-rolls-back the
//! manifests), and offers an explicit `helm rollback`. It shells out to the `helm`
//! binary bundled in the image, using the pod's in-cluster ServiceAccount (scoped by
//! the chart's Role).
//!
//! Safety, by construction:
//! - **Off by default.** Disabled unless `UPDATER_APPLY_ENABLED=true`, so a running
//!   updater can change nothing in the cluster until an operator opts in.
//! - **Signed only.** Refuses a target whose chart signature doesn't verify
//!   (`releases.md` §1) — the same keyless check the catalog uses.
//! - **Single-flight.** One apply at a time per process (a try-lock); concurrent
//!   requests get 409.
//! - **Atomic.** `--atomic` reverts a failed upgrade's manifests; a completed DB
//!   migration is *not* undone (that's the UI's "not auto-reversible" warning).

use std::sync::Arc;

use serde::Serialize;
use tokio::sync::Mutex;

use crate::catalog::Catalog;
use crate::error::AppError;

/// The current (or last) apply's state, polled by the UI.
#[derive(Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ApplyStatus {
    Idle,
    Running { target: String },
    Succeeded { target: String, log: String },
    Failed { target: String, error: String, log: String },
    RolledBack { log: String },
}

pub struct Executor {
    enabled: bool,
    release: String,
    namespace: String,
    /// The chart to upgrade to, e.g. `oci://ghcr.io/forkable-co/charts/suite`.
    chart_ref: String,
    /// The chart's name (last path segment), used for the signature check.
    chart_name: String,
    timeout: String,
    catalog: Arc<Catalog>,
    status: Arc<Mutex<ApplyStatus>>,
    /// Single-flight lock: held (as an owned guard) for the duration of an apply.
    lock: Arc<Mutex<()>>,
}

impl Executor {
    pub fn new(
        enabled: bool,
        release: String,
        namespace: String,
        chart_ref: String,
        timeout: String,
        catalog: Arc<Catalog>,
    ) -> Self {
        let chart_name = chart_ref.rsplit('/').next().unwrap_or(&chart_ref).to_string();
        Self {
            enabled,
            release,
            namespace,
            chart_ref,
            chart_name,
            timeout,
            catalog,
            status: Arc::new(Mutex::new(ApplyStatus::Idle)),
            lock: Arc::new(Mutex::new(())),
        }
    }

    pub async fn status(&self) -> ApplyStatus {
        self.status.lock().await.clone()
    }

    /// Start an apply to `target` (a chart version). Returns once started; the caller
    /// polls `status()`. Gated on: enabled, a valid + **signed** target, and no apply
    /// already running.
    pub async fn apply(&self, target: &str) -> Result<(), AppError> {
        if !self.enabled {
            return Err(AppError::Conflict("apply is disabled on this deployment"));
        }
        let version = semver::Version::parse(target)
            .map_err(|_| AppError::BadRequest("target must be a semver version"))?;

        // Single-flight: take the lock for the whole apply, or 409 if one is running.
        let guard = self
            .lock
            .clone()
            .try_lock_owned()
            .map_err(|_| AppError::Conflict("an apply is already in progress"))?;

        // Signature gate (releases.md §1): never apply an unverified chart.
        let signed = self
            .catalog
            .metadata(&self.chart_name, &version)
            .await?
            .map(|m| m.signed)
            .unwrap_or(false);
        if !signed {
            return Err(AppError::Conflict(
                "refusing to apply: the target chart's signature did not verify",
            ));
        }

        *self.status.lock().await = ApplyStatus::Running { target: target.to_string() };

        let (release, namespace, chart_ref, timeout, status) = (
            self.release.clone(),
            self.namespace.clone(),
            self.chart_ref.clone(),
            self.timeout.clone(),
            self.status.clone(),
        );
        let target = target.to_string();
        tokio::spawn(async move {
            // Hold the single-flight guard until the upgrade finishes.
            let _guard = guard;
            let result = helm_upgrade(&release, &namespace, &chart_ref, &version, &timeout).await;
            let next = match result {
                Ok(log) => {
                    tracing::info!(release, target, "apply succeeded");
                    ApplyStatus::Succeeded { target, log }
                }
                Err((error, log)) => {
                    tracing::warn!(release, target, "apply failed: {error}");
                    ApplyStatus::Failed { target, error, log }
                }
            };
            *status.lock().await = next;
        });
        Ok(())
    }

    /// Roll the release back to its previous revision (`helm rollback`). Reverts
    /// manifests only — a completed DB migration is not undone.
    pub async fn rollback(&self) -> Result<(), AppError> {
        if !self.enabled {
            return Err(AppError::Conflict("apply is disabled on this deployment"));
        }
        let guard = self
            .lock
            .clone()
            .try_lock_owned()
            .map_err(|_| AppError::Conflict("an apply is already in progress"))?;
        *self.status.lock().await = ApplyStatus::Running { target: "rollback".to_string() };
        let (release, namespace, status) =
            (self.release.clone(), self.namespace.clone(), self.status.clone());
        tokio::spawn(async move {
            let _guard = guard;
            let result = helm_rollback(&release, &namespace).await;
            let next = match result {
                Ok(log) => ApplyStatus::RolledBack { log },
                Err((error, log)) => ApplyStatus::Failed {
                    target: "rollback".to_string(),
                    error,
                    log,
                },
            };
            *status.lock().await = next;
        });
        Ok(())
    }
}

/// `helm upgrade --install <release> <chart_ref> --version <v> -n <ns> --reuse-values
/// --atomic --wait`. Keeps the deployment's existing values (secrets, host config);
/// `--atomic` reverts the manifests if the upgrade doesn't go healthy in time.
async fn helm_upgrade(
    release: &str,
    namespace: &str,
    chart_ref: &str,
    version: &semver::Version,
    timeout: &str,
) -> Result<String, (String, String)> {
    run_helm(&[
        "upgrade",
        "--install",
        release,
        chart_ref,
        "--version",
        &version.to_string(),
        "--namespace",
        namespace,
        "--reuse-values",
        "--atomic",
        "--wait",
        "--timeout",
        timeout,
    ])
    .await
}

async fn helm_rollback(release: &str, namespace: &str) -> Result<String, (String, String)> {
    // No revision = the previous one.
    run_helm(&["rollback", release, "--namespace", namespace, "--wait", "--timeout", "5m"]).await
}

/// Run `helm` with the given args; Ok(combined output) on success, Err((message,
/// combined output)) otherwise.
async fn run_helm(args: &[&str]) -> Result<String, (String, String)> {
    let out = tokio::process::Command::new("helm")
        .args(args)
        .output()
        .await
        .map_err(|e| (format!("helm not runnable: {e}"), String::new()))?;
    let mut log = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr);
    if !err.is_empty() {
        log.push_str(&err);
    }
    if out.status.success() {
        Ok(log)
    } else {
        Err((format!("helm exited with {}", out.status), log))
    }
}
