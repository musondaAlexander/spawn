//! Spawn HTTPS API contract shared by `spawn-cli` and `spawn-orch-web`.
//!
//! This crate is the single serialization path outward (AGENT.md §1.2): every
//! JSON shape that leaves the orchestrator or the CLI is defined here, and its
//! JSON Schema is published under `docs/json-schemas/`.

pub mod controller;
pub mod dashboard;
pub mod desk;
pub mod error;
pub mod exit;
pub mod job;
pub mod node;
pub mod probe;
pub mod ticket;

pub use error::{ApiError, ErrorBody, ErrorCode};
pub use exit::ExitCode;
pub use probe::{ProbeResponse, ProbeStatus};

/// JSON Schemas for every public type, as `(file name, schema)` pairs.
///
/// A test keeps `docs/json-schemas/` in sync with this list.
#[must_use]
pub fn json_schemas() -> Vec<(&'static str, schemars::Schema)> {
    vec![
        ("error.schema.json", schemars::schema_for!(ApiError)),
        ("probe.schema.json", schemars::schema_for!(ProbeResponse)),
        ("whoami.schema.json", schemars::schema_for!(node::WhoAmI)),
        (
            "create-enroll-token.schema.json",
            schemars::schema_for!(node::CreateEnrollToken),
        ),
        (
            "enroll-token-created.schema.json",
            schemars::schema_for!(node::EnrollTokenCreated),
        ),
        (
            "pending-nodes.schema.json",
            schemars::schema_for!(node::PendingNodes),
        ),
        (
            "approve-node.schema.json",
            schemars::schema_for!(node::ApproveNode),
        ),
        (
            "deny-node.schema.json",
            schemars::schema_for!(node::DenyNode),
        ),
        ("node.schema.json", schemars::schema_for!(node::Node)),
        (
            "node-status-changed.schema.json",
            schemars::schema_for!(node::NodeStatusChanged),
        ),
        (
            "api-token-issued.schema.json",
            schemars::schema_for!(node::ApiTokenIssued),
        ),
        (
            "api-token-revoked.schema.json",
            schemars::schema_for!(node::ApiTokenRevoked),
        ),
        (
            "site-added.schema.json",
            schemars::schema_for!(node::SiteAdded),
        ),
        ("ticket.schema.json", schemars::schema_for!(ticket::Ticket)),
        (
            "ticket-detail.schema.json",
            schemars::schema_for!(ticket::TicketDetail),
        ),
        (
            "ticket-list.schema.json",
            schemars::schema_for!(ticket::TicketList),
        ),
        (
            "ticket-reply.schema.json",
            schemars::schema_for!(ticket::TicketReply),
        ),
        (
            "controller-changed.schema.json",
            schemars::schema_for!(controller::ControllerChanged),
        ),
        (
            "controller-list.schema.json",
            schemars::schema_for!(controller::ControllerList),
        ),
        (
            "server-number.schema.json",
            schemars::schema_for!(controller::ServerNumber),
        ),
        (
            "node-list.schema.json",
            schemars::schema_for!(job::NodeList),
        ),
        (
            "node-info.schema.json",
            schemars::schema_for!(job::NodeInfo),
        ),
        (
            "exec-request.schema.json",
            schemars::schema_for!(job::ExecRequest),
        ),
        (
            "exec-event.schema.json",
            schemars::schema_for!(job::ExecEvent),
        ),
        (
            "exec-result.schema.json",
            schemars::schema_for!(job::ExecResult),
        ),
        (
            "job-cancelled.schema.json",
            schemars::schema_for!(job::JobCancelled),
        ),
        (
            "exec-detached.schema.json",
            schemars::schema_for!(job::ExecDetached),
        ),
        ("job-list.schema.json", schemars::schema_for!(job::JobList)),
        (
            "job-detail.schema.json",
            schemars::schema_for!(job::JobDetail),
        ),
        (
            "job-output.schema.json",
            schemars::schema_for!(job::JobOutput),
        ),
        (
            "job-output-event.schema.json",
            schemars::schema_for!(job::OutputEvent),
        ),
        (
            "dashboard-link.schema.json",
            schemars::schema_for!(dashboard::DashboardLink),
        ),
        ("desk-page.schema.json", schemars::schema_for!(desk::Page)),
    ]
}
