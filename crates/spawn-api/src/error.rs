//! The one error shape on Spawn's external surface (AGENT.md §1.5).
//!
//! ```json
//! {"error": {"code": "not_found", "message": "...", "details": {...}, "request_id": "..."}}
//! ```
//!
//! `details` and `request_id` are omitted when absent. The mapping from
//! [`ErrorCode`] to HTTP status and CLI exit code is documented in
//! `docs/api-errors.md` and pinned by tests.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::exit::ExitCode;

/// Machine-readable error code, serialised as `snake_case`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Request failed validation at the boundary.
    ValidationFailed,
    /// A node selector matched more than one node; `details.candidates` lists them.
    AmbiguousSelector,
    /// Missing or invalid credentials.
    Unauthorized,
    /// Authenticated, but the credential lacks the required scope or role.
    Forbidden,
    /// The action is denied by the policy engine.
    PolicyDenied,
    /// The resource or route does not exist.
    NotFound,
    /// The route exists but does not accept this HTTP method.
    MethodNotAllowed,
    /// The request conflicts with the resource's current state.
    Conflict,
    /// The target node is not connected.
    NodeOffline,
    /// Rate limit exceeded; `details.retry_after_s` says when to retry.
    RateLimited,
    /// Unexpected server-side failure. Details are in the server log, not here.
    Internal,
    /// The server is not ready to serve the request.
    Unavailable,
    /// A code this client version does not know (sent by a newer server).
    /// Never emitted by the server.
    #[serde(other)]
    Unknown,
}

impl ErrorCode {
    /// Every variant, in declaration order.
    pub const ALL: [Self; 13] = [
        Self::ValidationFailed,
        Self::AmbiguousSelector,
        Self::Unauthorized,
        Self::Forbidden,
        Self::PolicyDenied,
        Self::NotFound,
        Self::MethodNotAllowed,
        Self::Conflict,
        Self::NodeOffline,
        Self::RateLimited,
        Self::Internal,
        Self::Unavailable,
        Self::Unknown,
    ];

    /// HTTP status the orchestrator responds with.
    #[must_use]
    pub const fn http_status(self) -> u16 {
        match self {
            Self::ValidationFailed | Self::AmbiguousSelector => 400,
            Self::Unauthorized => 401,
            Self::Forbidden | Self::PolicyDenied => 403,
            Self::NotFound => 404,
            Self::MethodNotAllowed => 405,
            Self::Conflict | Self::NodeOffline => 409,
            Self::RateLimited => 429,
            Self::Internal | Self::Unknown => 500,
            Self::Unavailable => 503,
        }
    }

    /// Exit code the CLI terminates with when it receives this error.
    #[must_use]
    pub const fn exit_code(self) -> ExitCode {
        match self {
            Self::ValidationFailed
            | Self::AmbiguousSelector
            | Self::NotFound
            | Self::MethodNotAllowed => ExitCode::Usage,
            Self::PolicyDenied => ExitCode::PolicyDenied,
            Self::NodeOffline => ExitCode::NodeOffline,
            Self::Unauthorized
            | Self::Forbidden
            | Self::Conflict
            | Self::RateLimited
            | Self::Internal
            | Self::Unavailable
            | Self::Unknown => ExitCode::Failed,
        }
    }
}

/// Error response envelope: `{"error": {...}}`.
///
/// Readers must tolerate unknown fields so newer servers stay compatible.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApiError {
    /// The error.
    pub error: ErrorBody,
}

/// Body of an [`ApiError`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorBody {
    /// Machine-readable code; branch on this, not on `message`.
    pub code: ErrorCode,
    /// Human-readable explanation. Never contains secrets or internal details.
    pub message: String,
    /// Optional structured context (e.g. ambiguous-selector candidates).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
    /// Correlates with the `x-request-id` header and server logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

impl ApiError {
    /// Creates an error with a code and message.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            error: ErrorBody {
                code,
                message: message.into(),
                details: None,
                request_id: None,
            },
        }
    }

    /// Attaches structured details.
    #[must_use]
    pub fn with_details(mut self, details: serde_json::Value) -> Self {
        self.error.details = Some(details);
        self
    }

    /// Attaches the request id.
    #[must_use]
    pub fn with_request_id(mut self, request_id: impl Into<String>) -> Self {
        self.error.request_id = Some(request_id.into());
        self
    }

    /// Shorthand for `self.error.code`.
    #[must_use]
    pub const fn code(&self) -> ErrorCode {
        self.error.code
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn minimal_envelope_omits_optional_fields() {
        let err = ApiError::new(ErrorCode::NotFound, "no such route");
        assert_eq!(
            serde_json::to_value(&err).unwrap(),
            json!({"error": {"code": "not_found", "message": "no such route"}})
        );
    }

    #[test]
    fn full_envelope_shape() {
        let err = ApiError::new(ErrorCode::AmbiguousSelector, "2 nodes match")
            .with_details(json!({"candidates": ["a", "b"]}))
            .with_request_id("req-1");
        assert_eq!(
            serde_json::to_value(&err).unwrap(),
            json!({"error": {
                "code": "ambiguous_selector",
                "message": "2 nodes match",
                "details": {"candidates": ["a", "b"]},
                "request_id": "req-1"
            }})
        );
    }

    #[test]
    fn every_code_round_trips_as_snake_case() {
        for code in ErrorCode::ALL {
            let text = serde_json::to_string(&code).unwrap();
            assert!(
                text.chars()
                    .all(|c| c == '"' || c == '_' || c.is_ascii_lowercase()),
                "{text}"
            );
            assert_eq!(serde_json::from_str::<ErrorCode>(&text).unwrap(), code);
        }
    }

    #[test]
    fn unknown_code_from_newer_server_is_tolerated() {
        let err: ApiError =
            serde_json::from_value(json!({"error": {"code": "some_future_code", "message": "x"}}))
                .unwrap();
        assert_eq!(err.code(), ErrorCode::Unknown);
        assert_eq!(err.code().exit_code(), ExitCode::Failed);
    }

    /// Pins the table in docs/api-errors.md. Changing a row is a contract change.
    #[test]
    fn status_and_exit_code_mapping_is_stable() {
        let table = [
            (ErrorCode::ValidationFailed, 400, ExitCode::Usage),
            (ErrorCode::AmbiguousSelector, 400, ExitCode::Usage),
            (ErrorCode::Unauthorized, 401, ExitCode::Failed),
            (ErrorCode::Forbidden, 403, ExitCode::Failed),
            (ErrorCode::PolicyDenied, 403, ExitCode::PolicyDenied),
            (ErrorCode::NotFound, 404, ExitCode::Usage),
            (ErrorCode::MethodNotAllowed, 405, ExitCode::Usage),
            (ErrorCode::Conflict, 409, ExitCode::Failed),
            (ErrorCode::NodeOffline, 409, ExitCode::NodeOffline),
            (ErrorCode::RateLimited, 429, ExitCode::Failed),
            (ErrorCode::Internal, 500, ExitCode::Failed),
            (ErrorCode::Unavailable, 503, ExitCode::Failed),
            (ErrorCode::Unknown, 500, ExitCode::Failed),
        ];
        assert_eq!(table.len(), ErrorCode::ALL.len(), "every code is pinned");
        for (code, status, exit) in table {
            assert_eq!(code.http_status(), status, "{code:?} status");
            assert_eq!(code.exit_code(), exit, "{code:?} exit code");
        }
    }
}
