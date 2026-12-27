//! Human-readable output. `--json` prints the API document unchanged.

use serde::Serialize;
use spawn_api::{
    job::{JobDetail, JobList, JobNodeStatus, JobOutput, NodeInfo, NodeList, NodeResult},
    node::{EnrollTokenCreated, Node, PendingNodes, WhoAmI},
    ticket::{Ticket, TicketDetail, TicketList},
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

fn ticket_state(ticket: &Ticket) -> String {
    match (ticket.status.as_str(), &ticket.taken_by) {
        ("open", _) => "new".to_owned(),
        ("closed", _) => "closed".to_owned(),
        (_, Some(who)) if ticket.waiting => format!("{who}, waits for an answer"),
        (_, Some(who)) => format!("{who} answered"),
        (status, None) => status.to_owned(),
    }
}

pub(crate) fn tickets(list: &TicketList, all: bool) -> String {
    if list.tickets.is_empty() {
        return if all {
            "no tickets".to_owned()
        } else {
            "no open tickets".to_owned()
        };
    }
    let lines: Vec<String> = list
        .tickets
        .iter()
        .map(|ticket| {
            format!(
                "{:>4}  {}  {}\n      {} (since {})",
                ticket.number,
                ticket.computer.as_deref().unwrap_or("a removed computer"),
                ticket_state(ticket),
                one_line(&ticket.about, 100),
                format_utc(ticket.opened_at),
            )
        })
        .collect();
    lines.join("\n")
}

pub(crate) fn ticket(detail: &TicketDetail) -> String {
    let ticket = &detail.ticket;
    let computer = ticket.computer.as_deref().unwrap_or("a removed computer");
    let mut out = format!(
        "ticket {}, {computer}: {}\n",
        ticket.number,
        ticket_state(ticket)
    );
    for message in &detail.messages {
        let who = message.from.as_deref().unwrap_or(computer);
        out.push_str(&format!("\n{who}, {}\n", format_utc(message.at)));
        for line in message.text.lines() {
            out.push_str(&format!("  {}\n", one_line(line, usize::MAX)));
        }
    }
    out.trim_end().to_owned()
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

/// A byte count for people: `512 B`, `1.2 KB`, `3.4 MB`.
pub(crate) fn size(bytes: u64) -> String {
    #[allow(
        clippy::cast_precision_loss,
        reason = "display only; output sizes are far below 2^52"
    )]
    let value = bytes as f64;
    if bytes < 1000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{:.1} KB", value / 1e3)
    } else {
        format!("{:.1} MB", value / 1e6)
    }
}

/// `ok (exit 0, 1.2 s)`, `running`, `failed (exit 3)`.
fn outcome(status: &str, exit_code: Option<i32>, duration_ms: Option<u64>) -> String {
    #[allow(
        clippy::cast_precision_loss,
        reason = "display only; durations are far below 2^52 ms"
    )]
    let seconds = duration_ms.map(|ms| ms as f64 / 1000.0);
    match (exit_code, seconds) {
        (Some(code), Some(s)) => format!("{status} (exit {code}, {s:.1} s)"),
        (Some(code), None) => format!("{status} (exit {code})"),
        _ => status.to_owned(),
    }
}

/// A command on one line, shortened to `width` characters.
fn one_line(command: &str, width: usize) -> String {
    let flat: String = command
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if flat.chars().count() > width {
        let short: String = flat.chars().take(width.saturating_sub(1)).collect();
        format!("{short}…")
    } else {
        flat
    }
}

pub(crate) fn job_list(list: &JobList) -> String {
    if list.jobs.is_empty() {
        return "no jobs yet".to_owned();
    }
    let rows: Vec<(String, String, String, String, String)> = list
        .jobs
        .iter()
        .flat_map(|job| {
            job.results.iter().map(move |run: &JobNodeStatus| {
                (
                    job.job_id.clone(),
                    format_utc(job.created_at),
                    run.node.clone(),
                    outcome(&run.status, run.exit_code, None),
                    one_line(&job.command, 60),
                )
            })
        })
        .collect();
    let width = |pick: fn(&(String, String, String, String, String)) -> &String, min: usize| {
        rows.iter()
            .map(|row| pick(row).chars().count())
            .max()
            .unwrap_or(min)
            .max(min)
    };
    let (w_job, w_node, w_status) = (
        width(|row| &row.0, 3),
        width(|row| &row.2, 7),
        width(|row| &row.3, 6),
    );
    let mut out = format!(
        "{:<w_job$}  {:<20}  {:<w_node$}  {:<w_status$}  COMMAND\n",
        "JOB", "STARTED (UTC)", "MACHINE", "STATUS"
    );
    for (job, started, node, status, command) in &rows {
        out.push_str(&format!(
            "{job:<w_job$}  {started:<20}  {node:<w_node$}  {status:<w_status$}  {command}\n"
        ));
    }
    if let Some(before) = &list.next_before {
        out.push_str(&format!("(more: spawn job ls --before {before})\n"));
    }
    out.trim_end().to_owned()
}

pub(crate) fn job_detail(job: &JobDetail) -> String {
    let mut out = String::new();
    for run in &job.results {
        let result = &run.result;
        out.push_str(&format!(
            "{} on {} ({})\n  command   {}\n  shell     {}, timeout {} s{}\n  \
             run by    {} at {}\n  result    {}\n  output    {} stdout, {} stderr{}\n",
            job.job_id,
            result.node,
            result.display_name,
            one_line(&job.command, 200),
            job.shell,
            job.timeout_s,
            job.cwd
                .as_deref()
                .map_or_else(String::new, |cwd| format!(", in {cwd}")),
            job.actor,
            format_utc(job.created_at),
            if result.status == "running" {
                format!("running since {}", format_utc(run.started_at))
            } else {
                outcome(&result.status, result.exit_code, result.duration_ms)
            },
            size(run.stdout_bytes),
            size(run.stderr_bytes),
            if result.truncated {
                "; output over 10 MB was not kept"
            } else {
                ""
            },
        ));
        for (name, tail) in [
            ("stdout", &result.stdout_tail),
            ("stderr", &result.stderr_tail),
        ] {
            if !tail.is_empty() {
                out.push_str(&format!("\nlast lines of {name}:\n{tail}\n"));
            }
        }
    }
    out.push_str(&format!(
        "\nAll of it: spawn job output {} [--stderr] [--tail N | --grep TEXT]",
        job.job_id
    ));
    out
}

/// Notes about a selection, for stderr.
pub(crate) fn output_notes(output: &JobOutput) -> Vec<String> {
    let mut notes = Vec::new();
    if output.matches == Some(0) {
        notes.push(format!("no lines of {} match", output.stream));
    }
    if output.truncated {
        notes.push("output over 10 MB was not kept".to_owned());
    }
    if !output.complete {
        notes.push(format!(
            "{} is still running on {}: add --follow to read to the end",
            output.job_id, output.node.alias
        ));
    }
    notes
}

/// The closing line after following a job.
pub(crate) fn end_line(run: &JobNodeStatus) -> String {
    format!(
        "spawn: {} on {}{}",
        outcome(&run.status, run.exit_code, run.duration_ms),
        run.node,
        if run.truncated {
            "; output over 10 MB was not kept"
        } else {
            ""
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_commands_read_well() {
        assert_eq!(size(512), "512 B");
        assert_eq!(size(1_234), "1.2 KB");
        assert_eq!(size(10_485_760), "10.5 MB");
        assert_eq!(one_line("a\nb\tc", 60), "a b c");
        assert_eq!(one_line("abcdef", 4), "abc…");
        assert_eq!(outcome("ok", Some(0), Some(1_200)), "ok (exit 0, 1.2 s)");
        assert_eq!(outcome("running", None, None), "running");
    }
}
