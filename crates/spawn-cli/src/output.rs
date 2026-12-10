//! Human-readable output. `--json` prints the API document unchanged.

use serde::Serialize;
use spawn_api::node::{EnrollTokenCreated, Node, PendingNodes, WhoAmI};
use spawn_core::time::format_utc;

/// The JSON document for `value`, paired with its human form.
pub(crate) fn render<T: Serialize>(value: &T, text: String) -> (serde_json::Value, String) {
    (
        serde_json::to_value(value).unwrap_or(serde_json::Value::Null),
        text,
    )
}

fn when(at: Option<i64>, none: &str) -> String {
    at.map_or_else(|| none.to_owned(), format_utc)
}

pub(crate) fn whoami(me: &WhoAmI) -> String {
    format!(
        "user:    {} ({})\nrole:    {}\nscopes:  {}\ntoken:   {} (expires {})",
        me.user,
        me.user_id,
        me.role,
        me.scopes.join(", "),
        me.token_id,
        when(me.expires_at, "never"),
    )
}

pub(crate) fn enroll_token(created: &EnrollTokenCreated) -> String {
    let kind = if created.prefilled {
        "pre-filled: the node is active as soon as it enrols"
    } else {
        "generic: the node waits for `spawn node approve`"
    };
    let (address, fingerprint) = created.join.as_ref().map_or_else(
        || ("HOST:4433".to_owned(), "SHA256:…".to_owned()),
        |join| {
            (
                join.addresses.first().cloned().unwrap_or_default(),
                join.fingerprint.clone(),
            )
        },
    );
    format!(
        "{}\n\n\
         One-time enrolment token ({kind}).\n\
         Expires {}. Shown once. On the machine, as administrator (root):\n  \
         spawn-agent --enroll <token> --orchestrator {address} --orchestrator-fingerprint {fingerprint}\n\
         (Easier: `spawn node-installer` makes setup files that need no typing.)",
        created.token,
        format_utc(created.expires_at),
    )
}

pub(crate) fn pending(pending: &PendingNodes) -> String {
    if pending.nodes.is_empty() {
        return "no nodes are waiting for approval".to_owned();
    }
    let mut out = String::new();
    for node in &pending.nodes {
        out.push_str(&format!(
            "{}  {}  {}/{}  agent {}\n  fingerprint {}\n  enrolled {}, last seen {}\n",
            node.node_id,
            node.hostname,
            node.os,
            node.arch,
            node.agent_ver,
            node.fingerprint,
            format_utc(node.enrolled_at),
            when(node.last_seen, "never"),
        ));
    }
    out.push_str("\nCompare each fingerprint with the one shown on the machine before approving.");
    out
}

pub(crate) fn approved(node: &Node) -> String {
    format!(
        "{} approved: {} ({})\n  {} / {}{}",
        node.node_id,
        node.display_name,
        node.alias,
        node.device_type.as_deref().unwrap_or("-"),
        node.purpose.as_deref().unwrap_or("-"),
        node.site_id
            .as_deref()
            .map_or_else(String::new, |site| format!(" at {site}")),
    )
}
