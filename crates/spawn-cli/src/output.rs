//! Human-readable output. `--json` prints the API document unchanged.

use serde::Serialize;
use spawn_api::{
    job::{NodeInfo, NodeList, NodeResult},
    node::{EnrollTokenCreated, Node, PendingNodes, WhoAmI},
};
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

pub(crate) fn node_list(list: &NodeList) -> String {
    if list.nodes.is_empty() {
        return "no machines yet (run a node setup file on one)".to_owned();
    }
    let width = list
        .nodes
        .iter()
        .map(|n| n.alias.len())
        .max()
        .unwrap_or(5)
        .max(5);
    let mut out = format!(
        "{:<width$}  {:<8} {:<7} {:<16} NAME\n",
        "ALIAS", "STATUS", "ONLINE", "OS/ARCH"
    );
    for node in &list.nodes {
        out.push_str(&format!(
            "{:<width$}  {:<8} {:<7} {:<16} {}\n",
            node.alias,
            node.status,
            if node.online { "yes" } else { "no" },
            format!("{}/{}", node.os, node.arch),
            node.display_name,
        ));
    }
    out.trim_end().to_owned()
}

pub(crate) fn node_info(info: &NodeInfo) -> String {
    let node = &info.node;
    let mut out = format!(
        "{} ({})\n  node id        {}\n  status         {}{}\n  online         {}\n  \
         host           {} ({}/{}, agent {})\n  fingerprint    {}\n",
        node.display_name,
        node.alias,
        node.node_id,
        node.status,
        if node.identity_flag {
            " (hardware changed: verify identity)"
        } else {
            ""
        },
        if info.online { "yes" } else { "no" },
        node.hostname,
        node.os,
        node.arch,
        node.agent_ver,
        node.fingerprint,
    );
    for (label, value) in [
        ("device type", node.device_type.as_deref()),
        ("purpose", node.purpose.as_deref()),
        ("owner", node.owner.as_deref()),
        ("role", node.role.as_deref()),
        ("site", node.site_id.as_deref()),
    ] {
        if let Some(value) = value {
            out.push_str(&format!("  {label:<14} {value}\n"));
        }
    }
    out.push_str(&format!(
        "  last seen      {}\n",
        when(node.last_seen, "never")
    ));
    if let Some(health) = &info.health {
        #[allow(
            clippy::cast_precision_loss,
            reason = "display only; memory sizes are far below 2^52"
        )]
        let gb = |bytes: u64| bytes as f64 / 1e9;
        out.push_str(&format!(
            "  health         cpu {:.0}%, memory {:.1}/{:.1} GB, up {} h\n",
            health.cpu_percent,
            gb(health.mem_used_bytes),
            gb(health.mem_total_bytes),
            health.uptime_s / 3600,
        ));
    }
    let tags: Vec<String> = node.tags.iter().map(|(k, v)| format!("{k}={v}")).collect();
    out.push_str(&format!("  tags           {}", tags.join(", ")));
    out
}

pub(crate) fn result_line(result: &NodeResult) -> String {
    #[allow(
        clippy::cast_precision_loss,
        reason = "display only; durations are far below 2^52 ms"
    )]
    let seconds = result.duration_ms.map(|ms| ms as f64 / 1000.0);
    let detail = match (result.exit_code, seconds) {
        (Some(code), Some(s)) => format!(" (exit {code}, {s:.1} s)"),
        (Some(code), None) => format!(" (exit {code})"),
        _ => String::new(),
    };
    let truncated = if result.truncated {
        "; output over 10 MB was not kept"
    } else {
        ""
    };
    format!(
        "spawn: {} on {}{detail}{truncated}",
        result.status, result.node
    )
}
