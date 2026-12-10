//! Identity, enrolment-token and node shapes for `/api/v1` (S3).
//!
//! Times are Unix seconds (UTC). Request types refuse unknown fields;
//! clients must tolerate unknown fields in responses.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `GET /api/v1/whoami`: the caller behind the bearer token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WhoAmI {
    /// User id (the audit actor).
    pub user_id: String,
    /// User name.
    pub user: String,
    /// Current role: `admin`, `technician` or `viewer`.
    pub role: String,
    /// Effective scopes: the token's scopes that the role still allows.
    pub scopes: Vec<String>,
    /// The token used for this request.
    pub token_id: String,
    /// When the token expires, if it does.
    pub expires_at: Option<i64>,
}

/// `POST /api/v1/enroll-tokens` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateEnrollToken {
    /// Lifetime in seconds, 60 to 2 592 000 (30 days). Default 86 400 (24 h).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_s: Option<u64>,
    /// Node details for a pre-filled token: the node is active as soon as it
    /// enrols, so this also needs the `node:approve` scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefill: Option<NodeDetails>,
    /// Optional note for the audit log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// How many nodes the token may enrol (default 1). Above 1 it is an
    /// installer token for node setup files: never pre-filled, so every
    /// node it enrols waits for approval. At most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<u32>,
}

/// How nodes reach this orchestrator, for setup files and agent commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinInfo {
    /// The control machine's public key (64 hex characters): what nodes
    /// dial and pin.
    pub key: String,
    /// Relay setting for nodes: absent for the public default, `disabled`,
    /// or a relay URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
    /// Direct address hints (`host:port`), in order of preference.
    pub addresses: Vec<String>,
    /// The control key's fingerprint (`SHA256:<hex>`), for people to compare.
    pub fingerprint: String,
}

/// How a node is named and classified (pre-filled tokens and approval).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NodeDetails {
    /// Display name, e.g. `JAMES LAWLESS FRONT DESK LAPTOP`.
    #[serde(default)]
    pub display_name: String,
    /// Alias (`a-z`, `0-9`, `-`); derived from the display name if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Owner (person).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Role, e.g. `Front Desk`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Site id from the managed list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_id: Option<String>,
    /// Device type from the managed list (e.g. `laptop`, `server`).
    #[serde(default)]
    pub device_type: String,
    /// Purpose from the managed list (e.g. `support`, `dev`).
    #[serde(default)]
    pub purpose: String,
    /// Free `key=value` tags. `os` and `arch` are reserved.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, String>,
}

/// `POST /api/v1/enroll-tokens` response (201). The only response that ever
/// carries the token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnrollTokenCreated {
    /// Token id (for audit).
    pub token_id: String,
    /// The one-time token for `spawn-agent --enroll`. Shown once.
    pub token: String,
    /// Expiry.
    pub expires_at: i64,
    /// Whether the node will be active as soon as it enrols.
    pub prefilled: bool,
    /// How many nodes it may enrol.
    pub max_uses: u32,
    /// How nodes reach this orchestrator, when the server knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<JoinInfo>,
}

/// A node waiting for approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PendingNode {
    /// Node id.
    pub node_id: String,
    /// Host name the agent reported.
    pub hostname: String,
    /// Key fingerprint `SHA256:<hex>`: compare with what the agent printed.
    pub fingerprint: String,
    /// OS.
    pub os: String,
    /// Architecture.
    pub arch: String,
    /// Agent version.
    pub agent_ver: String,
    /// When it enrolled.
    pub enrolled_at: i64,
    /// Last connection attempt.
    pub last_seen: Option<i64>,
}

/// `GET /api/v1/nodes/pending` response, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PendingNodes {
    /// The pending nodes.
    pub nodes: Vec<PendingNode>,
}

/// `POST /api/v1/nodes/{id}/approve` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApproveNode {
    /// Display name.
    #[serde(default)]
    pub display_name: String,
    /// Alias; derived from the display name if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Owner (person).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Site id from the managed list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_id: Option<String>,
    /// Device type from the managed list.
    #[serde(default)]
    pub device_type: String,
    /// Purpose from the managed list.
    #[serde(default)]
    pub purpose: String,
    /// Free tags; replace any set earlier (`os` and `arch` are kept).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, String>,
    /// Why (mandatory, audited).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `POST /api/v1/nodes/{id}/deny` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DenyNode {
    /// Why (mandatory, audited).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A node (response of approve).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Node {
    /// Node id.
    pub node_id: String,
    /// Display name.
    pub display_name: String,
    /// Alias.
    pub alias: String,
    /// Owner.
    pub owner: Option<String>,
    /// Role.
    pub role: Option<String>,
    /// Site id.
    pub site_id: Option<String>,
    /// Device type.
    pub device_type: Option<String>,
    /// Purpose.
    pub purpose: Option<String>,
    /// Host name.
    pub hostname: String,
    /// OS.
    pub os: String,
    /// Architecture.
    pub arch: String,
    /// Agent version.
    pub agent_ver: String,
    /// `pending`, `active` or `revoked`.
    pub status: String,
    /// Key fingerprint.
    pub fingerprint: String,
    /// The hardware fingerprint changed since enrolment: verify identity.
    pub identity_flag: bool,
    /// Enrolment time.
    pub created_at: i64,
    /// Approval time.
    pub approved_at: Option<i64>,
    /// Last heartbeat.
    pub last_seen: Option<i64>,
    /// Tags, including `os` and `arch`.
    pub tags: BTreeMap<String, String>,
}

/// Response of a lifecycle change without a node body (deny).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeStatusChanged {
    /// Node id.
    pub node_id: String,
    /// The new status.
    pub status: String,
}

/// `spawn-orchestrator admin create-token --json`. The only output that
/// ever carries the token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ApiTokenIssued {
    /// Token id (for revocation and audit).
    pub token_id: String,
    /// The bearer token (`st_…`). Shown once.
    pub token: String,
    /// User id.
    pub user_id: String,
    /// User name.
    pub user: String,
    /// The user's role.
    pub role: String,
    /// Scopes granted.
    pub scopes: Vec<String>,
    /// Expiry; `null` means never.
    pub expires_at: Option<i64>,
}

/// `spawn-orchestrator admin revoke-token --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ApiTokenRevoked {
    /// The revoked token's id.
    pub token_id: String,
}

/// `spawn-orchestrator admin add-site --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SiteAdded {
    /// Site id.
    pub site_id: String,
    /// Site name.
    pub name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_refuse_unknown_fields() {
        let body: ApproveNode = serde_json::from_str(
            r#"{"display_name":"A","device_type":"laptop","purpose":"dev","reason":"r"}"#,
        )
        .unwrap();
        assert_eq!(body.display_name, "A");
        assert_eq!(body.reason.as_deref(), Some("r"));
        assert!(serde_json::from_str::<ApproveNode>(r#"{"reason":"r","bogus":1}"#).is_err());
        assert!(serde_json::from_str::<CreateEnrollToken>(r#"{"ttl":5}"#).is_err());
    }
}
