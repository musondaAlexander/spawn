//! `/healthz` (liveness), `/readyz` (readiness) and `/metrics` (Prometheus).

use axum::{
    Json,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use spawn_api::{ApiError, ErrorCode, ProbeResponse};

use crate::{WebError, WebState};

/// A readiness condition reported by another module (e.g. "database reachable",
/// "QUIC listener bound").
///
/// `status` must be cheap and non-blocking: report cached state that the owning
/// module updates in the background; never do I/O inside the probe.
pub trait ReadinessCheck: Send + Sync + 'static {
    /// Stable, non-sensitive name exposed in the failing-checks list.
    fn name(&self) -> &'static str;
    /// `Err(reason)` when not ready. The reason is logged, never returned to clients.
    ///
    /// # Errors
    /// Returns the reason the check is failing.
    fn status(&self) -> Result<(), String>;
}

pub(crate) async fn healthz() -> Json<ProbeResponse> {
    Json(ProbeResponse::OK)
}

pub(crate) async fn readyz(State(state): State<WebState>) -> Response {
    let failing: Vec<&'static str> = state
        .readiness
        .iter()
        .filter_map(|check| match check.status() {
            Ok(()) => None,
            Err(reason) => {
                tracing::warn!(check = check.name(), %reason, "readiness check failing");
                Some(check.name())
            }
        })
        .collect();

    if failing.is_empty() {
        Json(ProbeResponse::READY).into_response()
    } else {
        WebError(
            ApiError::new(ErrorCode::Unavailable, "not ready")
                .with_details(serde_json::json!({ "failing": failing })),
        )
        .into_response()
    }
}

pub(crate) async fn metrics(State(state): State<WebState>) -> Response {
    (
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        state.metrics.render(),
    )
        .into_response()
}
