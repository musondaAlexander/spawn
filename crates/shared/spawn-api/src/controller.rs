//! Controllers that joined a server (server edition).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `spawn admin controllers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ControllerList {
    /// Every controller that asked to join, removed ones last.
    pub controllers: Vec<ControllerInfo>,
}

/// One controller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ControllerInfo {
    /// Its id (`c_…`).
    pub controller_id: String,
    /// Who asked. A claim: compare the code.
    pub who: String,
    /// Its machine name. A claim as well.
    pub machine: String,
    /// `pending`, `active` or `removed`.
    pub status: String,
    /// The code its own *Server* page shows.
    pub code: String,
    /// When it first asked (Unix seconds, UTC).
    pub created_at: i64,
}

/// `spawn admin approve-controller` and `remove-controller`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ControllerChanged {
    /// Its id.
    pub controller_id: String,
    /// `active` or `removed`.
    pub status: String,
}

/// `spawn admin server-number`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ServerNumber {
    /// Twenty digits in five groups.
    pub server_number: String,
}
