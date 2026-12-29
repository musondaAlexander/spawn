//! Orchestrator scheduler module: jobs, fan-out, concurrency limits, timeouts,
//! cancellation and per-node results. S4 runs a command on one node; fan-out
//! arrives in S6. HUMAN-EYES PATH (AGENT.md §3.3): this is where commands are
//! sent to machines.
//!
//! - **Authorisation** is checked here (`node:exec`); until the policy
//!   engine (S9/S10) any command is allowed (accepted risk Q2), and every job
//!   is audited (`node.exec`) before it is sent.
//! - **Resolution** goes through the registry, which never guesses.
//! - **Output** is kept per job in `jobs/<job>/<node>.stdout|stderr` in the
//!   data folder, at most [`MAX_KEPT_BYTES`] per stream, for 30 days;
//!   results carry the last [`TAIL_LINES`] lines, and `job:read` holders
//!   read history and full output through [`history`].
//! - **Timeouts** are enforced twice: by the agent, and here, with a grace
//!   period, so a silent node cannot hold a job open.

mod files;
pub mod history;
mod output;
pub mod read;
mod screens;

pub use files::{FileDownload, FileUpload, may_move_files};
pub use screens::{ScreenView, may_see_screens};

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use serde_json::json;
use spawn_orch_audit::{Action, AuditError, Entry, append};
use spawn_orch_kernel::{Clock, Db, DomainEvent, EventBus, Migrator, Timestamp, ids};
use spawn_orch_registry::{
    Node, NodeFilter, NodeStatus, Principal, Registry, RegistryError, Scope,
};
use spawn_orch_relay::{ExecRequest, JobError, JobEvent, JobHandle, NodeId, Sessions};
use tokio::sync::{mpsc, watch};

use crate::output::StreamOutput;
pub use crate::{
    history::{
        FollowFrom, FollowUpdate, JobDetail, JobPage, JobQuery, JobRecord, NodeRun, OutputFollow,
        OutputPage, RunTails,
    },
    read::OutputSelect,
};

/// Protocol types that appear in the scheduler's interface.
pub use spawn_orch_relay::{FilesError, HealthSummary, OutputStream, Shell};

/// Default command timeout.
pub const DEFAULT_TIMEOUT_S: u32 = 300;
/// Longest allowed command timeout (one day).
pub const MAX_TIMEOUT_S: u32 = 86_400;
/// Output kept per stream of one job.
pub const MAX_KEPT_BYTES: u64 = 10 * 1024 * 1024;
/// Lines of each stream returned with a result.
pub const TAIL_LINES: usize = 50;
/// How long job output is kept.
pub const OUTPUT_RETENTION: Duration = Duration::from_secs(30 * 24 * 3600);
/// Time the scheduler waits beyond a job's own timeout before giving up.
const GRACE: Duration = Duration::from_secs(30);
const MAX_COMMAND: usize = 32 * 1024;
const MAX_ENV: usize = 64;

const NODE_EXEC: Action = Action::new("node.exec");
const JOB_CANCEL: Action = Action::new("job.cancel");

/// This module's migrations (`jobs`, `job_results`).
#[must_use]
pub fn migrator() -> Migrator {
    sqlx::migrate!("./migrations")
}

/// What a job's result says happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    /// Still running.
    Running,
    /// Exit code 0.
    Ok,
    /// Non-zero exit code, or the command could not start.
    Failed,
    /// Killed at its timeout.
    Timeout,
    /// Cancelled by a person.
    Cancelled,
    /// The node was not connected.
    Offline,
    /// The connection or the control service went away mid-job.
    Lost,
}

impl JobStatus {
    /// The stored and API name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Offline => "offline",
            Self::Lost => "lost",
        }
    }

    /// Every state.
    pub const ALL: [Self; 7] = [
        Self::Running,
        Self::Ok,
        Self::Failed,
        Self::Timeout,
        Self::Cancelled,
        Self::Offline,
        Self::Lost,
    ];

    /// The state with this stored name.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.as_str() == name)
    }
}

/// A command to run.
#[derive(Debug, Clone)]
pub struct ExecSpec {
    /// Node id, alias or name.
    pub selector: String,
    /// Command line.
    pub command: String,
    /// Shell.
    pub shell: Shell,
    /// Working directory.
    pub cwd: Option<String>,
    /// Extra environment variables (values are never stored or logged).
    pub env: Vec<(String, String)>,
    /// Timeout in seconds ([`DEFAULT_TIMEOUT_S`] if absent).
    pub timeout_s: Option<u32>,
}

/// One node's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobResult {
    /// Job id.
    pub job_id: String,
    /// Node id.
    pub node_id: String,
    /// Node alias.
    pub alias: String,
    /// Node display name.
    pub display_name: String,
    /// What happened.
    pub status: JobStatus,
    /// Exit code, when the command ran.
    pub exit_code: Option<i32>,
    /// Duration on the node.
    pub duration_ms: Option<u64>,
    /// Last lines of stdout.
    pub stdout_tail: String,
    /// Last lines of stderr.
    pub stderr_tail: String,
    /// Kept stdout, relative to the data folder.
    pub stdout_ref: Option<String>,
    /// Kept stderr, relative to the data folder.
    pub stderr_ref: Option<String>,
    /// Some output was beyond what is kept.
    pub truncated: bool,
    /// Bytes of stdout received.
    pub stdout_bytes: u64,
    /// Bytes of stderr received.
    pub stderr_bytes: u64,
}

/// Live news about a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecUpdate {
    /// A chunk of output.
    Output {
        /// stdout or stderr.
        stream: OutputStream,
        /// The bytes.
        bytes: Vec<u8>,
    },
    /// The job ended. Nothing follows.
    Finished(Box<JobResult>),
}

/// A job that was accepted and sent.
#[derive(Debug)]
pub struct StartedJob {
    /// Job id.
    pub job_id: String,
    /// The node it runs on.
    pub node: Node,
    /// Output, then the result. The job continues if this is dropped.
    pub updates: mpsc::Receiver<ExecUpdate>,
}

/// A node as listed, with its connection state.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeView {
    /// The registry's record.
    pub node: Node,
    /// Connected now.
    pub online: bool,
    /// Last contact: the live session's, else the stored one.
    pub last_seen: Option<Timestamp>,
    /// Latest health summary from a live session.
    pub health: Option<HealthSummary>,
}

/// Scheduler failures.
#[derive(Debug, thiserror::Error)]
pub enum SchedulerError {
    /// Authorisation, resolution or validation in the registry.
    #[error(transparent)]
    Registry(#[from] RegistryError),
    /// The request is malformed. The message names the field, never its value.
    #[error("{0}")]
    Validation(String),
    /// The node is not active.
    #[error("the node is {0}, not active")]
    NotActive(&'static str),
    /// The node is not connected.
    #[error("the node is offline")]
    Offline,
    /// No running job with this id.
    #[error("no such running job")]
    NoSuchJob,
    /// No job with this id.
    #[error("no such job")]
    JobNotFound,
    /// The job did not run on the machine named.
    #[error("this job did not run on that machine")]
    NotInJob,
    /// The job ran on several machines and the request named none.
    #[error("this job ran on several machines; name one")]
    ChooseNode(Vec<String>),
    /// The job printed output that is no longer (or was never) kept.
    #[error("the output of this job is no longer kept")]
    OutputGone,
    /// Reading kept output failed.
    #[error("cannot read job output")]
    Io(#[from] std::io::Error),
    /// The computer did not send, save or list a file.
    #[error(transparent)]
    Files(FilesError),
    /// Storage failed.
    #[error("storage error")]
    Store(#[source] sqlx::Error),
    /// The audit row could not be written, so nothing was sent.
    #[error("audit error")]
    Audit(#[source] AuditError),
}

impl From<FilesError> for SchedulerError {
    fn from(err: FilesError) -> Self {
        match err {
            FilesError::Offline => Self::Offline,
            other => Self::Files(other),
        }
    }
}

impl From<sqlx::Error> for SchedulerError {
    fn from(err: sqlx::Error) -> Self {
        Self::Store(err)
    }
}

impl From<AuditError> for SchedulerError {
    fn from(err: AuditError) -> Self {
        Self::Audit(err)
    }
}

fn invalid(message: impl Into<String>) -> SchedulerError {
    SchedulerError::Validation(message.into())
}

fn validate(spec: &ExecSpec) -> Result<u32, SchedulerError> {
    if spec.command.trim().is_empty() {
        return Err(invalid("command is required"));
    }
    if spec.command.len() > MAX_COMMAND || spec.command.contains('\0') {
        return Err(invalid(
            "command must be at most 32 KiB, without NUL characters",
        ));
    }
    if spec
        .cwd
        .as_deref()
        .is_some_and(|cwd| cwd.is_empty() || cwd.len() > 4096 || cwd.contains('\0'))
    {
        return Err(invalid(
            "cwd must be 1-4096 characters, without NUL characters",
        ));
    }
    if spec.env.len() > MAX_ENV {
        return Err(invalid("at most 64 environment variables are allowed"));
    }
    for (key, value) in &spec.env {
        let valid_key = !key.is_empty()
            && key.len() <= 128
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !key.starts_with(|c: char| c.is_ascii_digit());
        if !valid_key {
            return Err(invalid(
                "environment variable names must be letters, digits and '_'",
            ));
        }
        if value.len() > MAX_COMMAND || value.contains('\0') {
            return Err(invalid(
                "environment values must be at most 32 KiB, without NUL",
            ));
        }
    }
    let timeout = spec.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S);
    if !(1..=MAX_TIMEOUT_S).contains(&timeout) {
        return Err(invalid("timeout must be between 1 second and 1 day"));
    }
    Ok(timeout)
}

const fn shell_name(shell: Shell) -> &'static str {
    match shell {
        Shell::Default => "default",
        Shell::Sh => "sh",
        Shell::Bash => "bash",
        Shell::Pwsh => "pwsh",
        Shell::Cmd => "cmd",
    }
}

/// A job running now: how to cancel it, and a counter that goes up each
/// time output is kept (followers wait on it; it closes when the job's
/// result is stored).
struct Running {
    node_id: String,
    cancel: mpsc::Sender<()>,
    progress: watch::Receiver<u64>,
}

struct Inner {
    db: Db,
    clock: Arc<dyn Clock>,
    events: EventBus,
    registry: Registry,
    sessions: Arc<Sessions>,
    data_dir: PathBuf,
    running: Mutex<HashMap<String, Running>>,
}

/// The scheduler service. Cheap to clone.
#[derive(Clone)]
pub struct Scheduler {
    inner: Arc<Inner>,
}

impl Scheduler {
    /// A scheduler over a migrated store; job output goes under
    /// `data_dir/jobs`.
    #[must_use]
    pub fn new(
        db: Db,
        clock: Arc<dyn Clock>,
        events: EventBus,
        registry: Registry,
        sessions: Arc<Sessions>,
        data_dir: PathBuf,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                db,
                clock,
                events,
                registry,
                sessions,
                data_dir,
                running: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// The progress counter of a running job.
    fn progress(&self, job_id: &str) -> Option<watch::Receiver<u64>> {
        self.inner
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(job_id)
            .map(|running| running.progress.clone())
    }

    fn publish(&self, kind: &'static str, subject: &str, actor: &str) {
        self.inner.events.publish(DomainEvent {
            kind,
            subject: subject.to_owned(),
            actor: actor.to_owned(),
            at: self.inner.clock.now(),
        });
    }

    /// Marks jobs left running by a previous run of the service as lost.
    /// Call once at start, before accepting requests.
    ///
    /// # Errors
    /// [`SchedulerError::Store`].
    pub async fn recover(&self) -> Result<u64, SchedulerError> {
        let result = sqlx::query(
            "UPDATE job_results SET status = 'lost', finished_at = ? WHERE status = 'running'",
        )
        .bind(self.inner.clock.now())
        .execute(self.inner.db.writer())
        .await?;
        Ok(result.rows_affected())
    }

    /// Deletes kept output older than `age`; returns how many jobs' output
    /// was removed.
    #[must_use]
    pub fn purge_output(&self, age: Duration) -> usize {
        output::purge(&self.inner.data_dir.join("jobs"), age)
    }

    /// Nodes with their connection state.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:read`.
    pub async fn nodes(
        &self,
        by: &Principal,
        filter: &NodeFilter,
        online_only: bool,
    ) -> Result<Vec<NodeView>, SchedulerError> {
        let nodes = self.inner.registry.list_nodes(by, filter).await?;
        Ok(nodes
            .into_iter()
            .map(|node| self.view(node))
            .filter(|view| !online_only || view.online)
            .collect())
    }

    /// One node, by id, alias or name, with its connection state.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`], `NotFound` or `Ambiguous`.
    pub async fn node(&self, by: &Principal, selector: &str) -> Result<NodeView, SchedulerError> {
        let node = self.inner.registry.find_node(by, selector).await?;
        Ok(self.view(node))
    }

    fn view(&self, node: Node) -> NodeView {
        let session = self
            .inner
            .sessions
            .get_by_node(&NodeId::from(node.node_id.as_str()));
        NodeView {
            online: session.is_some(),
            last_seen: session
                .as_ref()
                .map(|s| Timestamp::from_system_time(s.last_seen))
                .or(node.last_seen),
            health: session.and_then(|s| s.health),
            node,
        }
    }

    /// Runs a command on one active, connected node.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:exec`; resolution,
    /// validation, `NotActive`, `Offline`, or storage errors. Nothing is
    /// sent unless the job and its audit row were stored.
    pub async fn exec(&self, by: &Principal, spec: ExecSpec) -> Result<StartedJob, SchedulerError> {
        if !by.has(Scope::NodeExec) {
            tracing::info!(user = %by.user_id(), "forbidden: node:exec");
            return Err(RegistryError::Forbidden(Scope::NodeExec).into());
        }
        let timeout_s = validate(&spec)?;
        let node = self.inner.registry.resolve(&spec.selector).await?;
        if node.status != NodeStatus::Active {
            return Err(SchedulerError::NotActive(node.status.as_str()));
        }
        let node_ref = NodeId::from(node.node_id.as_str());
        if self.inner.sessions.get_by_node(&node_ref).is_none() {
            return Err(SchedulerError::Offline);
        }

        let now = self.inner.clock.now();
        let mut tx = self.inner.db.writer().begin().await?;
        let mut job_id = None;
        for _ in 0..ids::ID_ATTEMPTS {
            let candidate = ids::new_id("j");
            let taken: Option<i64> = sqlx::query_scalar("SELECT 1 FROM jobs WHERE job_id = ?")
                .bind(&candidate)
                .fetch_optional(&mut *tx)
                .await?;
            if taken.is_none() {
                job_id = Some(candidate);
                break;
            }
        }
        let job_id = job_id.ok_or_else(|| invalid("could not allocate a job id"))?;
        let shell = shell_name(spec.shell);
        sqlx::query(
            "INSERT INTO jobs (job_id, actor, api_token, selector, kind, command, shell, cwd, \
             timeout_s, tier, policy_rule, created_at) \
             VALUES (?, ?, ?, ?, 'exec', ?, ?, ?, ?, 3, NULL, ?)",
        )
        .bind(&job_id)
        .bind(by.user_id())
        .bind(by.token_id())
        .bind(&spec.selector)
        .bind(&spec.command)
        .bind(shell)
        .bind(&spec.cwd)
        .bind(i64::from(timeout_s))
        .bind(now)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO job_results (job_id, node_id, status, started_at) \
             VALUES (?, ?, 'running', ?)",
        )
        .bind(&job_id)
        .bind(&node.node_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        let env_names: Vec<&str> = spec.env.iter().map(|(key, _)| key.as_str()).collect();
        append(
            &mut tx,
            now,
            &Entry {
                action: NODE_EXEC,
                actor: by.user_id(),
                subject: &job_id,
                node_id: Some(&node.node_id),
                reason: None,
                detail: json!({
                    "api_token": by.token_id(),
                    "selector": spec.selector,
                    "command": spec.command,
                    "shell": shell,
                    "cwd": spec.cwd,
                    "timeout_s": timeout_s,
                    "env": env_names,
                    "tier": 3,
                }),
            },
        )
        .await?;
        tx.commit().await?;
        self.publish("job.started", &job_id, by.user_id());
        tracing::info!(job = %job_id, node = %node.node_id, user = %by.user_id(), "job started");

        let (updates_tx, updates) = mpsc::channel(256);
        let (cancel_tx, cancel_rx) = mpsc::channel(1);
        let (progress_tx, progress_rx) = watch::channel(0_u64);
        self.inner
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                job_id.clone(),
                Running {
                    node_id: node.node_id.clone(),
                    cancel: cancel_tx,
                    progress: progress_rx,
                },
            );

        let request = ExecRequest {
            job_id: job_id.clone(),
            command: spec.command,
            shell: spec.shell,
            cwd: spec.cwd,
            env: spec.env,
            timeout_s,
        };
        let started = self.inner.sessions.start_exec(&node_ref, request).await;
        let scheduler = self.clone();
        let task_node = node.clone();
        let actor = by.user_id().to_owned();
        let task_job = job_id.clone();
        tokio::spawn(async move {
            let result = match started {
                Ok(handle) => {
                    scheduler
                        .run_job(
                            &task_job,
                            &task_node,
                            handle,
                            timeout_s,
                            cancel_rx,
                            &updates_tx,
                            &progress_tx,
                        )
                        .await
                }
                Err(err) => {
                    let status = match err {
                        JobError::Offline => JobStatus::Offline,
                        JobError::Transport(_) => JobStatus::Lost,
                    };
                    tracing::warn!(job = %task_job, %err, "job could not start");
                    finished(&task_job, &task_node, status, None, None, Kept::default())
                }
            };
            scheduler.finish(&result, &actor).await;
            // Followers read the rest once the result is stored.
            drop(progress_tx);
            let _ = updates_tx
                .send(ExecUpdate::Finished(Box::new(result)))
                .await;
        });
        Ok(StartedJob {
            job_id,
            node,
            updates,
        })
    }

    /// Follows a running job to its end, keeping and forwarding output.
    #[allow(
        clippy::too_many_arguments,
        reason = "one call site; the pieces of one job"
    )]
    async fn run_job(
        &self,
        job_id: &str,
        node: &Node,
        mut handle: JobHandle,
        timeout_s: u32,
        mut cancel: mpsc::Receiver<()>,
        updates: &mpsc::Sender<ExecUpdate>,
        progress: &watch::Sender<u64>,
    ) -> JobResult {
        let dir = self.inner.data_dir.join("jobs").join(job_id);
        let mut stdout = StreamOutput::new(dir.join(format!("{}.stdout", node.node_id)));
        let mut stderr = StreamOutput::new(dir.join(format!("{}.stderr", node.node_id)));
        let deadline =
            tokio::time::Instant::now() + Duration::from_secs(u64::from(timeout_s)) + GRACE;
        let (mut cancelled, mut timed_out) = (false, false);
        let mut forward = true;
        let ended = loop {
            tokio::select! {
                event = handle.next() => match event {
                    Some(Ok(JobEvent::Output { stream, bytes })) => {
                        match stream {
                            OutputStream::Stdout => stdout.write(&bytes).await,
                            OutputStream::Stderr => stderr.write(&bytes).await,
                        }
                        progress.send_modify(|count| *count += 1);
                        // A caller that went away does not stop the job.
                        if forward && updates.send(ExecUpdate::Output { stream, bytes }).await.is_err() {
                            forward = false;
                        }
                    }
                    Some(Ok(JobEvent::Exit { code, duration_ms })) => break Some((code, duration_ms)),
                    Some(Err(err)) => {
                        tracing::warn!(job = %job_id, %err, "job stream failed");
                        break None;
                    }
                    None => break None,
                },
                Some(()) = cancel.recv(), if !cancelled => {
                    cancelled = true;
                    handle.cancel().await;
                }
                () = tokio::time::sleep_until(deadline), if !timed_out => {
                    timed_out = true;
                    handle.cancel().await;
                }
            }
        };
        let kept = Kept::from_streams(&self.inner.data_dir, stdout, stderr).await;
        match ended {
            Some((code, duration_ms)) => {
                let killed_at_timeout =
                    code == -1 && duration_ms >= u64::from(timeout_s).saturating_mul(1000);
                let status = if cancelled {
                    JobStatus::Cancelled
                } else if timed_out || killed_at_timeout {
                    JobStatus::Timeout
                } else if code == 0 {
                    JobStatus::Ok
                } else {
                    JobStatus::Failed
                };
                finished(job_id, node, status, Some(code), Some(duration_ms), kept)
            }
            None => finished(job_id, node, JobStatus::Lost, None, None, kept),
        }
    }

    /// Stores the result and announces it. The job stays in the running
    /// list until its result is stored, so a follower never sees it gone
    /// while the stored status still says running.
    async fn finish(&self, result: &JobResult, actor: &str) {
        let stored = sqlx::query(
            "UPDATE job_results SET status = ?, exit_code = ?, duration_ms = ?, finished_at = ?, \
             stdout_bytes = ?, stderr_bytes = ?, truncated = ?, stdout_ref = ?, stderr_ref = ? \
             WHERE job_id = ? AND node_id = ?",
        )
        .bind(result.status.as_str())
        .bind(result.exit_code)
        .bind(
            result
                .duration_ms
                .map(|ms| i64::try_from(ms).unwrap_or(i64::MAX)),
        )
        .bind(self.inner.clock.now())
        .bind(i64::try_from(result.stdout_bytes).unwrap_or(i64::MAX))
        .bind(i64::try_from(result.stderr_bytes).unwrap_or(i64::MAX))
        .bind(i64::from(result.truncated))
        .bind(&result.stdout_ref)
        .bind(&result.stderr_ref)
        .bind(&result.job_id)
        .bind(&result.node_id)
        .execute(self.inner.db.writer())
        .await;
        if let Err(err) = stored {
            tracing::error!(job = %result.job_id, %err, "cannot store the job result");
        }
        self.inner
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&result.job_id);
        self.publish("job.finished", &result.job_id, actor);
        tracing::info!(
            job = %result.job_id,
            node = %result.node_id,
            status = result.status.as_str(),
            exit_code = ?result.exit_code,
            "job finished"
        );
    }

    /// Asks the node to stop a running job. Audited (`job.cancel`) before
    /// the node is asked.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:exec`, `NoSuchJob`, or
    /// storage errors (then the job is not stopped).
    pub async fn cancel(&self, by: &Principal, job_id: &str) -> Result<(), SchedulerError> {
        if !by.has(Scope::NodeExec) {
            return Err(RegistryError::Forbidden(Scope::NodeExec).into());
        }
        let (sender, node_id) = self
            .inner
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(job_id)
            .map(|running| (running.cancel.clone(), running.node_id.clone()))
            .ok_or(SchedulerError::NoSuchJob)?;
        let mut tx = self.inner.db.writer().begin().await?;
        append(
            &mut tx,
            self.inner.clock.now(),
            &Entry {
                action: JOB_CANCEL,
                actor: by.user_id(),
                subject: job_id,
                node_id: Some(&node_id),
                reason: None,
                detail: json!({ "api_token": by.token_id() }),
            },
        )
        .await?;
        tx.commit().await?;
        let _ = sender.try_send(());
        tracing::info!(job = %job_id, user = %by.user_id(), "job cancel requested");
        Ok(())
    }
}

/// What was kept of a job's output.
#[derive(Debug, Default)]
struct Kept {
    stdout_tail: String,
    stderr_tail: String,
    stdout_ref: Option<String>,
    stderr_ref: Option<String>,
    truncated: bool,
    stdout_bytes: u64,
    stderr_bytes: u64,
}

impl Kept {
    async fn from_streams(data_dir: &Path, stdout: StreamOutput, stderr: StreamOutput) -> Self {
        let stdout = stdout.close(data_dir).await;
        let stderr = stderr.close(data_dir).await;
        Self {
            truncated: stdout.truncated || stderr.truncated,
            stdout_bytes: stdout.bytes,
            stderr_bytes: stderr.bytes,
            stdout_tail: stdout.tail,
            stderr_tail: stderr.tail,
            stdout_ref: stdout.reference,
            stderr_ref: stderr.reference,
        }
    }
}

fn finished(
    job_id: &str,
    node: &Node,
    status: JobStatus,
    exit_code: Option<i32>,
    duration_ms: Option<u64>,
    kept: Kept,
) -> JobResult {
    JobResult {
        job_id: job_id.to_owned(),
        node_id: node.node_id.clone(),
        alias: node.alias.clone(),
        display_name: node.display_name.clone(),
        status,
        exit_code,
        duration_ms,
        stdout_tail: kept.stdout_tail,
        stderr_tail: kept.stderr_tail,
        stdout_ref: kept.stdout_ref,
        stderr_ref: kept.stderr_ref,
        truncated: kept.truncated,
        stdout_bytes: kept.stdout_bytes,
        stderr_bytes: kept.stderr_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(command: &str) -> ExecSpec {
        ExecSpec {
            selector: "n_1".into(),
            command: command.into(),
            shell: Shell::Default,
            cwd: None,
            env: Vec::new(),
            timeout_s: None,
        }
    }

    #[test]
    fn requests_are_validated_without_echoing_values() {
        assert_eq!(validate(&spec("echo hi")).unwrap(), DEFAULT_TIMEOUT_S);
        assert!(validate(&spec("   ")).is_err());
        assert!(validate(&spec(&"x".repeat(MAX_COMMAND + 1))).is_err());
        let mut bad = spec("echo");
        bad.timeout_s = Some(0);
        assert!(validate(&bad).is_err());
        bad.timeout_s = Some(MAX_TIMEOUT_S + 1);
        assert!(validate(&bad).is_err());
        let mut env = spec("echo");
        env.env = vec![("1BAD".into(), "secret-value".into())];
        let err = validate(&env).unwrap_err().to_string();
        assert!(
            !err.contains("secret-value") && !err.contains("1BAD"),
            "{err}"
        );
        env.env = vec![("GOOD_NAME".into(), "v".into())];
        assert!(validate(&env).is_ok());
    }
}
