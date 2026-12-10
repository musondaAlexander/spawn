//! Listing nodes and running commands on them (S4).
//!
//! `POST /api/v1/exec` answers with `application/x-ndjson`: one [`ExecEvent`]
//! per line: `started`, then `output` chunks and `keepalive`s, then one
//! `result` (the SPAWN.md §9 document). Errors found before the job starts
//! use the normal error envelope and HTTP status instead.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::node::Node;

/// Health summary of a connected node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Health {
    /// Seconds since boot.
    pub uptime_s: u64,
    /// CPU usage, 0–100.
    pub cpu_percent: f32,
    /// Used memory in bytes.
    pub mem_used_bytes: u64,
    /// Total memory in bytes.
    pub mem_total_bytes: u64,
}

/// One node in `GET /api/v1/nodes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeSummary {
    /// Node id.
    pub node_id: String,
    /// Alias.
    pub alias: String,
    /// Display name.
    pub display_name: String,
    /// `pending`, `active` or `revoked`.
    pub status: String,
    /// Connected now.
    pub online: bool,
    /// OS.
    pub os: String,
    /// Architecture.
    pub arch: String,
    /// Device type.
    pub device_type: Option<String>,
    /// Purpose.
    pub purpose: Option<String>,
    /// Site id.
    pub site_id: Option<String>,
    /// Last contact (Unix seconds).
    pub last_seen: Option<i64>,
    /// Tags, including `os` and `arch`.
    pub tags: BTreeMap<String, String>,
}

/// `GET /api/v1/nodes` response, ordered by display name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeList {
    /// The nodes.
    pub nodes: Vec<NodeSummary>,
}

/// `GET /api/v1/nodes/{id}` response: everything about one node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodeInfo {
    /// The registry's record.
    #[serde(flatten)]
    pub node: Node,
    /// Connected now.
    pub online: bool,
    /// Latest health summary, while connected.
    pub health: Option<Health>,
}

/// `POST /api/v1/exec` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecRequest {
    /// Node id, alias, or words of its name. Must match exactly one node.
    pub selector: String,
    /// Command line.
    pub command: String,
    /// `default` (sh on Unix, PowerShell on Windows), `sh`, `bash`, `pwsh`
    /// or `cmd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// Working directory on the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Extra environment variables. Values are never stored or logged.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Seconds before the command is killed (default 300, at most 86 400).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<u32>,
}

/// A node, as named in job events and results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeRef {
    /// Node id.
    pub node_id: String,
    /// Alias.
    pub alias: String,
    /// Display name.
    pub display_name: String,
}

/// One node's outcome (SPAWN.md §9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeResult {
    /// The node's alias.
    pub node: String,
    /// Node id.
    pub node_id: String,
    /// Display name.
    pub display_name: String,
    /// `ok`, `failed`, `timeout`, `cancelled`, `offline` or `lost`.
    pub status: String,
    /// Exit code, when the command ran.
    pub exit_code: Option<i32>,
    /// Duration on the node.
    pub duration_ms: Option<u64>,
    /// Last 50 lines of stdout.
    pub stdout_tail: String,
    /// Last 50 lines of stderr.
    pub stderr_tail: String,
    /// Kept stdout, relative to the control data folder (30 days).
    pub stdout_ref: Option<String>,
    /// Kept stderr, relative to the control data folder (30 days).
    pub stderr_ref: Option<String>,
    /// Output beyond 10 MB per stream was not kept.
    pub truncated: bool,
}

/// Counts over a job's results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExecSummary {
    /// Nodes targeted.
    pub total: u32,
    /// Exit code 0.
    pub ok: u32,
    /// Anything else except offline.
    pub failed: u32,
    /// Not connected.
    pub offline: u32,
}

/// The result document of a job (SPAWN.md §9); `spawn exec --json` prints it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExecResult {
    /// Job id.
    pub job_id: String,
    /// The selector as given.
    pub selector: String,
    /// One per node (one node until fan-out, S6).
    pub results: Vec<NodeResult>,
    /// Counts.
    pub summary: ExecSummary,
}

/// One line of the `POST /api/v1/exec` stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ExecEvent {
    /// The job was accepted, audited and sent.
    Started {
        /// Job id (for `POST /api/v1/jobs/{id}/cancel`).
        job_id: String,
        /// The node it runs on.
        node: NodeRef,
    },
    /// Output, as UTF-8 text (invalid bytes replaced).
    Output {
        /// `stdout` or `stderr`.
        stream: String,
        /// The text.
        data: String,
    },
    /// Sent during long silences; ignore it.
    Keepalive,
    /// The job ended. The last line.
    Result(ExecResult),
}

/// `POST /api/v1/jobs/{id}/cancel` response (202).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobCancelled {
    /// The job being stopped; its result still arrives on the exec stream.
    pub job_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_tagged_lines() {
        let line = serde_json::to_string(&ExecEvent::Output {
            stream: "stdout".into(),
            data: "hi\n".into(),
        })
        .unwrap();
        assert_eq!(
            line,
            r#"{"event":"output","stream":"stdout","data":"hi\n"}"#
        );
        assert_eq!(
            serde_json::to_string(&ExecEvent::Keepalive).unwrap(),
            r#"{"event":"keepalive"}"#
        );
        assert!(
            serde_json::from_str::<ExecRequest>(r#"{"selector":"a","command":"b","x":1}"#).is_err()
        );
    }
}
