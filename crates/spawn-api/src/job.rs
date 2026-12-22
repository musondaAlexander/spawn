//! Listing nodes and running commands on them (S4); job history and full
//! output (MVP backbone).
//!
//! `POST /api/v1/exec` answers with `application/x-ndjson`: one [`ExecEvent`]
//! per line: `started`, then `output` chunks and `keepalive`s, then one
//! `result` (the SPAWN.md §9 document). Errors found before the job starts
//! use the normal error envelope and HTTP status instead.
//!
//! `GET /api/v1/jobs/{id}/output?follow=true` answers the same way with one
//! [`OutputEvent`] per line: `output` chunks and `keepalive`s, then `end`.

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
    /// `ok`, `failed`, `timeout`, `cancelled`, `offline` or `lost`; in job
    /// history also `running`.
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

/// `spawn exec --detach` output: the job started and carries on without
/// the CLI. Follow it with `spawn job wait` or `spawn job output --follow`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExecDetached {
    /// Job id.
    pub job_id: String,
    /// The node it runs on.
    pub node: NodeRef,
}

/// `POST /api/v1/jobs/{id}/cancel` response (202).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobCancelled {
    /// The job being stopped; its result still arrives on the exec stream.
    pub job_id: String,
}

/// One node's part of a job, in job history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobNodeStatus {
    /// The node's alias (its id if the node is gone).
    pub node: String,
    /// Node id.
    pub node_id: String,
    /// Display name.
    pub display_name: String,
    /// `running`, `ok`, `failed`, `timeout`, `cancelled`, `offline` or `lost`.
    pub status: String,
    /// Exit code, when the command ran.
    pub exit_code: Option<i32>,
    /// Duration on the node.
    pub duration_ms: Option<u64>,
    /// When it was sent (Unix seconds).
    pub started_at: i64,
    /// When it ended (Unix seconds).
    pub finished_at: Option<i64>,
    /// Output beyond 10 MB per stream was not kept.
    pub truncated: bool,
}

/// One job in `GET /api/v1/jobs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobSummary {
    /// Job id.
    pub job_id: String,
    /// User id of who ran it.
    pub actor: String,
    /// The selector as given.
    pub selector: String,
    /// Command line.
    pub command: String,
    /// Shell.
    pub shell: String,
    /// When it was created (Unix seconds).
    pub created_at: i64,
    /// One per node.
    pub results: Vec<JobNodeStatus>,
}

/// `GET /api/v1/jobs` response: job history, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobList {
    /// The jobs.
    pub jobs: Vec<JobSummary>,
    /// Pass as `before` for the next page; absent on the last page.
    pub next_before: Option<String>,
}

/// One node's part of a job, with the last lines of its output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobNodeDetail {
    /// The result, as `spawn exec` gives it.
    #[serde(flatten)]
    pub result: NodeResult,
    /// When it was sent (Unix seconds).
    pub started_at: i64,
    /// When it ended (Unix seconds).
    pub finished_at: Option<i64>,
    /// Bytes of stdout printed (known when finished).
    pub stdout_bytes: u64,
    /// Bytes of stderr printed (known when finished).
    pub stderr_bytes: u64,
}

/// `GET /api/v1/jobs/{id}` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobDetail {
    /// Job id.
    pub job_id: String,
    /// User id of who ran it.
    pub actor: String,
    /// The selector as given.
    pub selector: String,
    /// Command line.
    pub command: String,
    /// Shell.
    pub shell: String,
    /// Working directory.
    pub cwd: Option<String>,
    /// Seconds before the command is killed.
    pub timeout_s: u32,
    /// When it was created (Unix seconds).
    pub created_at: i64,
    /// One per node.
    pub results: Vec<JobNodeDetail>,
}

/// `GET /api/v1/jobs/{id}/output` response: a selection from one node's
/// output stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobOutput {
    /// Job id.
    pub job_id: String,
    /// The node.
    pub node: NodeRef,
    /// `stdout` or `stderr`.
    pub stream: String,
    /// The job's state on the node (`running` while it runs).
    pub status: String,
    /// The job has ended on the node: nothing more will be printed.
    pub complete: bool,
    /// Bytes printed on the stream (while running: kept so far).
    pub bytes_printed: u64,
    /// Bytes kept (at most 10 MB).
    pub bytes_kept: u64,
    /// Output beyond 10 MB was not kept.
    pub truncated: bool,
    /// Lines kept on the stream.
    pub total_lines: u64,
    /// `all`, `tail`, `lines`, `grep` or `offset`.
    pub selection: String,
    /// Number of the first line in `text` (line selections).
    pub first_line: Option<u64>,
    /// Number of the last line in `text` (line selections).
    pub last_line: Option<u64>,
    /// Matching lines (`grep`).
    pub matches: Option<u64>,
    /// Byte offset to continue from with `offset=` (not for `grep`).
    pub next_offset: Option<u64>,
    /// The selected output as UTF-8 text (invalid bytes replaced). For
    /// `grep`, one `<line number>:<line>` per matching line.
    pub text: String,
}

/// One line of `GET /api/v1/jobs/{id}/output?follow=true`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum OutputEvent {
    /// More output, as UTF-8 text (invalid bytes replaced).
    Output {
        /// The text.
        data: String,
    },
    /// Sent during long silences; ignore it.
    Keepalive,
    /// The job ended on the node and all kept output was sent. The last line.
    End(JobNodeStatus),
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
