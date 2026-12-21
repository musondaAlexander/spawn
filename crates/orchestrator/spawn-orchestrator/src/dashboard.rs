//! `spawn dashboard`: asks the control service for a one-time login link and
//! opens it in the browser. The link carries a short-lived secret, so it is
//! printed for the person who asked and never logged.

use spawn_api::{ApiError, ErrorCode, dashboard::DashboardLink};
use spawn_cli::Settings;
use spawn_core::{install, time};

use crate::server::CONTROL_CONF;

/// Start-menu shortcut that opens the dashboard.
pub const SHORTCUT: &str = "Spawn Dashboard";

/// Asks the control service for a login link.
///
/// # Errors
/// The server's error envelope, with a plain explanation when the service
/// has no dashboard (an older build, or turned off).
pub fn request_link(settings: &Settings) -> Result<DashboardLink, ApiError> {
    settings
        .connect()?
        .post("/dashboard-links", &serde_json::json!({}))
        .map_err(explain)
}

fn explain(err: ApiError) -> ApiError {
    // Only errors the service sent carry a request id: without one it was
    // not reached at all, and the client's own message says so.
    let answered = err.error.request_id.is_some();
    match err.code() {
        ErrorCode::NotFound if answered => ApiError::new(
            ErrorCode::NotFound,
            "the Spawn Control service on this computer is an older build without a dashboard: \
             run the newest `Spawn Control Setup` to update it",
        ),
        ErrorCode::Unavailable if answered => ApiError::new(
            ErrorCode::Unavailable,
            format!(
                "the dashboard is not running: it is turned off, or another program uses its \
                 port. Set dashboard_port in {CONTROL_CONF} to a free port and restart the \
                 Spawn service (its log says which it was)"
            ),
        ),
        _ => err,
    }
}

/// Opens the dashboard (or, without `open`, only makes the link) and returns
/// the document and the text to print.
///
/// # Errors
/// As [`request_link`]. A browser that does not open is not an error: the
/// text gives the link.
pub fn open(settings: &Settings, open: bool) -> Result<(serde_json::Value, String), ApiError> {
    let link = request_link(settings)?;
    let intro = if !open {
        "Open this link in a browser on this computer:".to_owned()
    } else {
        match install::open_url(&link.url) {
            Ok(()) => "Opening the dashboard in your browser. If it does not appear, open this \
                       link on this computer:"
                .to_owned(),
            Err(err) => {
                format!("The browser did not start ({err}). Open this link on this computer:")
            }
        }
    };
    let text = format!(
        "{intro}\n  {}\n\nThe link works once, until {}. `spawn dashboard` makes a new one.",
        link.url,
        time::format_utc(link.expires_at)
    );
    let document = serde_json::to_value(&link)
        .map_err(|err| ApiError::new(ErrorCode::Internal, err.to_string()))?;
    Ok((document, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_dashboard_is_explained_only_when_the_service_answered() {
        let answered = |code| ApiError::new(code, "x").with_request_id("r1".to_owned());
        assert!(
            explain(answered(ErrorCode::NotFound))
                .error
                .message
                .contains("older build")
        );
        assert!(
            explain(answered(ErrorCode::Unavailable))
                .error
                .message
                .contains("dashboard_port")
        );
        let unreachable = ApiError::new(ErrorCode::Unavailable, "cannot reach it");
        assert_eq!(explain(unreachable).error.message, "cannot reach it");
        assert_eq!(
            explain(answered(ErrorCode::Unauthorized)).code(),
            ErrorCode::Unauthorized
        );
    }
}
