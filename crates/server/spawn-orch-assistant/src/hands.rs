//! What the tools do on Spawn.

use std::{future::Future, pin::Pin, time::Duration};

use serde_json::{Value, json};
use spawn_orch_registry::{AuthError, NodeFilter, Principal, Registry};
use spawn_orch_scheduler::{
    ExecSpec, ExecUpdate, OutputSelect, OutputStream, Scheduler, SchedulerError, Shell,
};
use spawn_orch_tickets::Tickets;

use crate::{
    clear::{Cleared, Computer},
    work::Stop,
};

/// How long a stopped command may take to end before nobody waits for it.
const STOPPING: Duration = Duration::from_secs(10);
/// Tickets shown at once.
const TICKETS: usize = 30;

/// What a tool gives back: JSON for the model, or words on what went wrong.
/// The words are for the model and the person; they never hold secrets.
pub type Trying<'a, T = Value> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;

/// Which part of a command's output to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// The last lines.
    Last(u64),
    /// Lines with this text.
    With(String),
}

/// What the assistant can do, always with the rights of `by`.
pub trait Hands: Send + Sync {
    /// The computers `by` can reach.
    fn computers<'a>(&'a self, by: &'a Principal) -> Trying<'a, Vec<Computer>>;
    /// How a computer is doing.
    fn health<'a>(&'a self, by: &'a Principal, node_id: &'a str) -> Trying<'a>;
    /// Runs a cleared command and waits for it, at most `timeout_s` seconds.
    fn run<'a>(
        &'a self,
        by: &'a Principal,
        cleared: &'a Cleared,
        timeout_s: u32,
        stop: &'a Stop,
    ) -> Trying<'a>;
    /// Reads what a command printed.
    fn output<'a>(&'a self, by: &'a Principal, job_id: &'a str, part: Part) -> Trying<'a>;
    /// People who ask for help.
    fn tickets<'a>(&'a self, by: &'a Principal) -> Trying<'a>;
    /// One ticket, with what was written.
    fn ticket<'a>(&'a self, by: &'a Principal, number: i64) -> Trying<'a>;
}

/// [`Hands`] on this control machine's computers.
#[derive(Clone)]
pub struct SpawnHands {
    registry: Registry,
    scheduler: Scheduler,
    tickets: Tickets,
}

impl SpawnHands {
    /// Through the scheduler, which records every command, and the tickets.
    #[must_use]
    pub fn new(registry: Registry, scheduler: Scheduler, tickets: Tickets) -> Self {
        Self {
            registry,
            scheduler,
            tickets,
        }
    }

    async fn name_of(&self, by: &Principal, node_id: &str) -> String {
        self.scheduler
            .node(by, node_id)
            .await
            .map_or_else(|_| node_id.to_owned(), |view| view.node.display_name)
    }
}

/// Errors a person can do something about, in words; the rest stays in the log.
fn words(err: &SchedulerError) -> String {
    match err {
        SchedulerError::Store(_) | SchedulerError::Audit(_) | SchedulerError::Io(_) => {
            tracing::error!(%err, "the assistant's tool failed");
            "Spawn had an error; nothing more is known".into()
        }
        _ => err.to_string(),
    }
}

impl Hands for SpawnHands {
    fn computers<'a>(&'a self, by: &'a Principal) -> Trying<'a, Vec<Computer>> {
        Box::pin(async move {
            let nodes = self
                .scheduler
                .nodes(by, &NodeFilter::default(), false)
                .await
                .map_err(|err| words(&err))?;
            Ok(nodes
                .into_iter()
                .map(|view| Computer {
                    node_id: view.node.node_id,
                    name: view.node.display_name,
                    alias: view.node.alias,
                    os: view.node.os,
                    online: view.online,
                })
                .collect())
        })
    }

    fn health<'a>(&'a self, by: &'a Principal, node_id: &'a str) -> Trying<'a> {
        Box::pin(async move {
            let view = self
                .scheduler
                .node(by, node_id)
                .await
                .map_err(|err| words(&err))?;
            const GB: f64 = 1_073_741_824.0;
            let round = |bytes: u64| (bytes as f64 / GB * 10.0).round() / 10.0;
            Ok(json!({
                "name": view.node.display_name,
                "used_by": view.node.owner,
                "os": view.node.os,
                "online": view.online,
                "spawn_version": view.node.agent_ver,
                "health": view.health.map(|health| json!({
                    "hours_since_start": health.uptime_s / 3600,
                    "cpu_percent": health.cpu_percent.round(),
                    "memory_used_gb": round(health.mem_used_bytes),
                    "memory_total_gb": round(health.mem_total_bytes),
                })),
            }))
        })
    }

    fn run<'a>(
        &'a self,
        by: &'a Principal,
        cleared: &'a Cleared,
        timeout_s: u32,
        stop: &'a Stop,
    ) -> Trying<'a> {
        Box::pin(async move {
            // A turn can take long: whoever lost their access meanwhile runs
            // nothing more.
            let by = &self.registry.renew(by).await.map_err(|err| match err {
                AuthError::Invalid => "the person's access has ended".to_owned(),
                AuthError::Store(err) => {
                    tracing::error!(%err, "cannot check the person's access");
                    "Spawn had an error".to_owned()
                }
            })?;
            let spec = ExecSpec {
                selector: cleared.computer().node_id.clone(),
                command: cleared.command().to_owned(),
                // What the check read it as.
                shell: Shell::Default,
                cwd: None,
                env: Vec::new(),
                timeout_s: Some(timeout_s),
            };
            let mut job = self
                .scheduler
                .exec(by, spec)
                .await
                .map_err(|err| words(&err))?;
            let mut result = async || loop {
                match job.updates.recv().await {
                    Some(ExecUpdate::Finished(result)) => return Some(result),
                    Some(ExecUpdate::Output { .. }) => {}
                    None => return None,
                }
            };
            let done = tokio::select! {
                done = result() => done,
                () = stop.pressed() => {
                    if let Err(err) = self.scheduler.cancel(by, &job.job_id).await {
                        tracing::warn!(%err, job = %job.job_id, "cannot stop the assistant's command");
                    }
                    tokio::time::timeout(STOPPING, result()).await.ok().flatten()
                }
            };
            let Some(done) = done else {
                return Ok(json!({"job_id": job.job_id, "status": "unknown"}));
            };
            Ok(json!({
                "job_id": done.job_id,
                "status": done.status.as_str(),
                "exit_code": done.exit_code,
                "last_lines": done.stdout_tail,
                "last_error_lines": done.stderr_tail,
                "bytes_printed": done.stdout_bytes + done.stderr_bytes,
            }))
        })
    }

    fn output<'a>(&'a self, by: &'a Principal, job_id: &'a str, part: Part) -> Trying<'a> {
        Box::pin(async move {
            let select = match part {
                Part::Last(lines) => OutputSelect::Tail(lines),
                Part::With(text) => OutputSelect::Grep(text),
            };
            let read = async |stream| match self
                .scheduler
                .output(by, job_id, None, stream, select.clone())
                .await
            {
                Ok(page) => Ok(String::from_utf8_lossy(&page.selected.bytes).into_owned()),
                Err(SchedulerError::OutputGone) => Ok(String::new()),
                Err(err) => Err(words(&err)),
            };
            Ok(json!({
                "lines": read(OutputStream::Stdout).await?,
                "error_lines": read(OutputStream::Stderr).await?,
            }))
        })
    }

    fn tickets<'a>(&'a self, by: &'a Principal) -> Trying<'a> {
        Box::pin(async move {
            let tickets = self.tickets.list(by).await.map_err(|err| err.to_string())?;
            self.tickets
                .record_read(by, None)
                .await
                .map_err(|err| err.to_string())?;
            let mut out = Vec::new();
            let open = tickets.iter().filter(|ticket| ticket.closed_by.is_none());
            for ticket in open.take(TICKETS) {
                out.push(json!({
                    "number": ticket.number,
                    "computer": self.name_of(by, &ticket.node_id).await,
                    "about": ticket.about,
                    "waits_for_an_answer": ticket.waiting,
                }));
            }
            Ok(json!({ "open_tickets": out }))
        })
    }

    fn ticket<'a>(&'a self, by: &'a Principal, number: i64) -> Trying<'a> {
        Box::pin(async move {
            let (ticket, messages) = self
                .tickets
                .get(by, &number.to_string())
                .await
                .map_err(|err| err.to_string())?;
            self.tickets
                .record_read(by, Some((&ticket.ticket_id, &ticket.node_id)))
                .await
                .map_err(|err| err.to_string())?;
            let said: Vec<_> = messages
                .iter()
                .map(|message| {
                    let who = if message.user_id.is_some() {
                        "helper"
                    } else {
                        "person at the computer"
                    };
                    json!({"from": who, "text": message.text})
                })
                .collect();
            Ok(json!({
                "number": ticket.number,
                "computer": self.name_of(by, &ticket.node_id).await,
                "status": ticket.status.as_str(),
                "messages": said,
            }))
        })
    }
}
