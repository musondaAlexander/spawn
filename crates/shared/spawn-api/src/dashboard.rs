//! Opening the local dashboard.
//!
//! The dashboard is a web page served on the control machine only
//! (127.0.0.1). A person opens it with a login link made by
//! `POST /api/v1/dashboard-links`; the page then has the permissions of the
//! token that made the link.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `POST /api/v1/dashboard-links` response (201); `spawn dashboard --json`
/// prints it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DashboardLink {
    /// Opens the dashboard, already signed in. Works once, on the control
    /// machine only. Treat it like a password until it is used or expires.
    pub url: String,
    /// When the unused link stops working (Unix seconds).
    pub expires_at: i64,
}
