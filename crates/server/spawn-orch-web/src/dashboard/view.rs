//! Words and numbers as people outside IT read them.

use spawn_api::desk;
use spawn_orch_registry::{Node, NodeStatus};
use spawn_orch_scheduler::{HealthSummary, JobRecord, JobStatus, NodeRun, NodeView};

/// How long a newly approved computer is expected to take to connect.
const CONNECTING_S: i64 = 120;

fn count(n: i64, unit: &str) -> String {
    if n == 1 {
        format!("1 {unit}")
    } else {
        format!("{n} {unit}s")
    }
}

/// A length of time in its largest unit: `3 days`.
pub(super) fn length(seconds: i64) -> String {
    match seconds.max(0) {
        s @ 0..60 => count(s, "second"),
        s @ 60..3600 => count(s / 60, "minute"),
        s @ 3600..86_400 => count(s / 3600, "hour"),
        s => count(s / 86_400, "day"),
    }
}

/// `5 minutes ago`.
pub(super) fn ago(at: i64, now: i64) -> String {
    match now - at {
        ..10 => "just now".to_owned(),
        s => format!("{} ago", length(s)),
    }
}

/// `2.1 seconds`, `4 minutes`.
pub(super) fn duration(ms: u64) -> String {
    if ms < 100 {
        "under 0.1 seconds".to_owned()
    } else if ms < 10_000 {
        format!("{}.{} seconds", ms / 1000, ms % 1000 / 100)
    } else {
        length(i64::try_from(ms / 1000).unwrap_or(i64::MAX))
    }
}

/// Bytes as `5.2 GB`.
pub(super) fn size(bytes: u64) -> String {
    const UNITS: [(&str, u64); 3] = [("GB", 1 << 30), ("MB", 1 << 20), ("KB", 1 << 10)];
    for (unit, scale) in UNITS {
        if bytes >= scale {
            return format!("{}.{} {unit}", bytes / scale, bytes % scale * 10 / scale);
        }
    }
    count(i64::try_from(bytes).unwrap_or(i64::MAX), "byte")
}

/// The operating system's name.
pub(super) fn system(os: &str) -> String {
    match os {
        "windows" => "Windows".to_owned(),
        "linux" => "Linux".to_owned(),
        "macos" => "Mac".to_owned(),
        other => other.to_owned(),
    }
}

/// A state with its words and the class that colours it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct State {
    pub words: String,
    pub class: &'static str,
}

impl From<&State> for desk::State {
    fn from(state: &State) -> Self {
        Self {
            words: state.words.clone(),
            class: state.class.to_owned(),
        }
    }
}

fn state(words: impl Into<String>, class: &'static str) -> State {
    State {
        words: words.into(),
        class,
    }
}

/// A computer's connection.
pub(super) fn connection(view: &NodeView, now: i64) -> State {
    let approved = view.node.approved_at.map(|at| at.0);
    let seen = view.last_seen.map(|at| at.0);
    match view.node.status {
        NodeStatus::Pending => state("Waiting for you to connect it", "busy"),
        NodeStatus::Revoked => state("Removed", "off"),
        NodeStatus::Active if view.online => state("Connected", "live"),
        NodeStatus::Active if first_connection_due(approved, seen, now) => {
            state("Connecting, this takes a few seconds", "busy")
        }
        NodeStatus::Active => state(
            view.last_seen.map_or_else(
                || "Offline".to_owned(),
                |at| format!("Offline, last seen {}", ago(at.0, now)),
            ),
            "off",
        ),
    }
}

/// Just approved and not connected since: it asks again within seconds.
fn first_connection_due(approved: Option<i64>, seen: Option<i64>, now: i64) -> bool {
    approved.is_some_and(|at| now - at < CONNECTING_S && seen.is_none_or(|seen| seen < at))
}

/// What became of a command on a computer.
pub(super) fn outcome(run: &NodeRun) -> State {
    ended(run.status, run.exit_code)
}

/// How a command stands, or ended.
pub(super) fn ended(status: JobStatus, exit_code: Option<i32>) -> State {
    match status {
        JobStatus::Running => state("Running", "busy"),
        JobStatus::Ok => state("Finished", "live"),
        JobStatus::Failed => state(
            exit_code.map_or_else(
                || "Could not start".to_owned(),
                |code| format!("Finished with an error (code {code})"),
            ),
            "bad",
        ),
        JobStatus::Timeout => state("Stopped, it ran past its time limit", "bad"),
        JobStatus::Cancelled => state("Stopped by a person", "off"),
        JobStatus::Offline => state("Not run, the computer was offline", "bad"),
        JobStatus::Lost => state("Connection lost before it finished", "bad"),
    }
}

/// A computer in a list.
pub(super) struct Computer {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub state: State,
    pub code: String,
    pub since: String,
    /// The person there has an open ticket.
    pub asks: bool,
    /// How its kind is drawn in the app.
    pub drawing: String,
    pub health: Option<HealthSummary>,
}

impl Computer {
    pub fn new(view: &NodeView, now: i64) -> Self {
        let node = &view.node;
        Self {
            id: node.node_id.clone(),
            name: name_of(node),
            detail: match &node.owner {
                Some(owner) => format!("{}, used by {owner}", system(&node.os)),
                None => system(&node.os),
            },
            state: connection(view, now),
            code: node.connect_code.clone(),
            since: ago(node.created_at.0, now),
            asks: false,
            drawing: String::new(),
            health: view.health,
        }
    }
}

impl From<&Computer> for desk::Computer {
    fn from(computer: &Computer) -> Self {
        Self {
            id: computer.id.clone(),
            name: computer.name.clone(),
            detail: computer.detail.clone(),
            state: (&computer.state).into(),
            code: computer.code.clone(),
            since: computer.since.clone(),
            asks: computer.asks,
            drawing: computer.drawing.clone(),
            load: computer.health.map(|health| desk::Load {
                cpu_percent: percent(f64::from(health.cpu_percent)),
                memory_percent: percent(
                    health.mem_used_bytes as f64 * 100. / health.mem_total_bytes.max(1) as f64,
                ),
                uptime_s: health.uptime_s,
            }),
        }
    }
}

/// A whole number from 0 to 100, whatever a computer reports.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped first; what is no number becomes 0"
)]
fn percent(value: f64) -> u8 {
    value.clamp(0., 100.).round() as u8
}

/// What to call a computer: the name it was given, else its own.
pub(super) fn name_of(node: &Node) -> String {
    if node.status == NodeStatus::Pending || node.display_name.is_empty() {
        node.hostname.clone()
    } else {
        node.display_name.clone()
    }
}

/// A command in a list.
pub(super) struct Entry {
    pub id: String,
    pub command: String,
    pub computers: String,
    pub who: String,
    pub when: String,
    pub at: i64,
    pub state: State,
}

impl Entry {
    pub fn new(job: &JobRecord, who: String, now: i64) -> Self {
        let first = job.runs.first();
        Self {
            id: job.job_id.clone(),
            command: job.command.clone(),
            computers: job
                .runs
                .iter()
                .map(|run| run.display_name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            who,
            when: ago(job.created_at.0, now),
            at: job.created_at.0,
            state: first.map_or_else(|| state("Not sent", "off"), outcome),
        }
    }
}

impl From<&Entry> for desk::Job {
    fn from(job: &Entry) -> Self {
        Self {
            id: job.id.clone(),
            command: job.command.clone(),
            computers: job.computers.clone(),
            who: job.who.clone(),
            when: job.when.clone(),
            state: (&job.state).into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_computer_that_never_connected_is_connecting() {
        assert!(first_connection_due(Some(1000), None, 1002));
        assert!(first_connection_due(Some(1000), Some(990), 1002));
        assert!(!first_connection_due(Some(1000), Some(1003), 1010));
        assert!(!first_connection_due(Some(1000), None, 1000 + CONNECTING_S));
        assert!(!first_connection_due(None, None, 1000));
    }

    #[test]
    fn times_and_sizes_read_naturally() {
        assert_eq!(ago(100, 105), "just now");
        assert_eq!(ago(200, 100), "just now", "a clock a little ahead");
        assert_eq!(ago(0, 60), "1 minute ago");
        assert_eq!(ago(0, 7300), "2 hours ago");
        assert_eq!(length(3 * 86_400 + 5), "3 days");
        assert_eq!(duration(40), "under 0.1 seconds");
        assert_eq!(duration(2140), "2.1 seconds");
        assert_eq!(duration(240_000), "4 minutes");
        assert_eq!(size(1), "1 byte");
        assert_eq!(size(5 * (1 << 30) + (1 << 28)), "5.2 GB");
        assert_eq!(system("windows"), "Windows");
    }
}
