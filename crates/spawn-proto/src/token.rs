//! The one-time enrolment token carried by [`crate::NodeToServer::Enroll`].

use std::fmt;

use serde::{Deserialize, Serialize};

/// A one-time enrolment token (`se_` + 64 hex). It is a secret: `Debug`
/// never shows it (guard G3), and there is deliberately no `Display`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EnrollToken(String);

impl EnrollToken {
    /// Wraps a token.
    #[must_use]
    pub fn new(token: String) -> Self {
        Self(token)
    }

    /// The token itself, for the code that must send or verify it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for EnrollToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EnrollToken(<redacted>)")
    }
}
