//! Liveness and readiness probe responses (`/healthz`, `/readyz`).
//!
//! A failing readiness probe answers with an [`crate::ApiError`] of code
//! `unavailable` whose `details.failing` lists the failing check names.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Successful probe response, e.g. `{"status": "ok"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProbeResponse {
    /// Probe outcome.
    pub status: ProbeStatus,
}

/// Outcome of a successful probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    /// `/healthz`: the process is alive.
    Ok,
    /// `/readyz`: every readiness check passes.
    Ready,
}

impl ProbeResponse {
    /// Liveness success.
    pub const OK: Self = Self {
        status: ProbeStatus::Ok,
    };
    /// Readiness success.
    pub const READY: Self = Self {
        status: ProbeStatus::Ready,
    };
}
