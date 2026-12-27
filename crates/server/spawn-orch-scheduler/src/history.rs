//! Job history and kept output (MVP backbone), for holders of `job:read`.
//! HUMAN-EYES PATH: commands and output can contain passwords.
//!
//! - **Authorisation first:** `job:read` is checked before a job is looked
//!   up, so a caller without it cannot even learn whether a job exists.
//! - **Reads are audited:** every answer that contains output (a job with
//!   its last lines, a selection, a live follow) writes one
//!   `job.output.read` row. Listing jobs and their statuses does not.
//! - **No paths from requests:** a stream's file is derived from the stored
//!   job and node ids, which are checked to be plain ids.
//! - **Following:** a running job's output file grows as chunks arrive (each
//!   is flushed); followers read new bytes when the job's progress counter
//!   changes, and read the rest once the job's result is stored.

use std::{collections::HashMap, path::PathBuf, time::Duration};

use serde_json::json;
use spawn_orch_audit::{Action, Entry, append};
use spawn_orch_kernel::Timestamp;
use spawn_orch_registry::{Principal, RegistryError, Scope};
use tokio::sync::mpsc;

use crate::{
    JobStatus, MAX_KEPT_BYTES, OutputStream, Scheduler, SchedulerError, TAIL_LINES,
    output::last_lines,
    read::{self, OutputSelect, Selected},
};

const JOB_OUTPUT_READ: Action = Action::new("job.output.read");
/// Jobs returned by one history page when no limit is given.
pub const DEFAULT_PAGE: u32 = 50;
/// Most jobs returned by one history page.
pub const MAX_PAGE: u32 = 500;
/// Bytes sent per update while following.
const FOLLOW_CHUNK: u64 = 256 * 1024;
/// How often a follower checks for new output without a signal.
const FOLLOW_POLL: Duration = Duration::from_secs(1);

/// One node's part of a job, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRun {
    /// Node id.
    pub node_id: String,
    /// Alias now (the node id if the node is gone).
    pub alias: String,
    /// Display name now.
    pub display_name: String,
    /// What happened so far.
    pub status: JobStatus,
    /// Exit code, when the command ran.
    pub exit_code: Option<i32>,
    /// Duration on the node.
    pub duration_ms: Option<u64>,
    /// When it was sent.
    pub started_at: Timestamp,
    /// When it ended.
    pub finished_at: Option<Timestamp>,
    /// Bytes of stdout printed (known when finished).
    pub stdout_bytes: u64,
    /// Bytes of stderr printed (known when finished).
    pub stderr_bytes: u64,
    /// Some output was beyond what is kept.
    pub truncated: bool,
    /// Kept stdout, relative to the data folder.
    pub stdout_ref: Option<String>,
    /// Kept stderr, relative to the data folder.
    pub stderr_ref: Option<String>,
}

impl NodeRun {
    /// Bytes printed on `stream` (for a finished job; 0 while running).
    #[must_use]
    pub const fn printed(&self, stream: OutputStream) -> u64 {
        match stream {
            OutputStream::Stdout => self.stdout_bytes,
            OutputStream::Stderr => self.stderr_bytes,
        }
    }
}

/// A job as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRecord {
    /// Job id.
    pub job_id: String,
    /// User id of who ran it.
    pub actor: String,
    /// The selector as given.
    pub selector: String,
    /// Command line.
    pub command: String,
    /// Shell name.
    pub shell: String,
    /// Working directory.
    pub cwd: Option<String>,
    /// Timeout in seconds.
    pub timeout_s: u32,
    /// When it was created.
    pub created_at: Timestamp,
    /// One per node.
    pub runs: Vec<NodeRun>,
}

/// Which jobs to list, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobQuery {
    /// Only jobs on this node (id, alias or name).
    pub node: Option<String>,
    /// Only jobs with a node in this state.
    pub status: Option<JobStatus>,
    /// Only jobs older than this job id (the previous page's last).
    pub before: Option<String>,
    /// Page size ([`DEFAULT_PAGE`], at most [`MAX_PAGE`]).
    pub limit: Option<u32>,
}

/// A page of job history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobPage {
    /// Newest first.
    pub jobs: Vec<JobRecord>,
    /// Pass as `before` for the next page; `None` on the last page.
    pub next_before: Option<String>,
}

/// The last lines of a node's streams.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunTails {
    /// Last lines of stdout.
    pub stdout: String,
    /// Last lines of stderr.
    pub stderr: String,
}

/// One job with the last lines of each node's output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobDetail {
    /// The job.
    pub job: JobRecord,
    /// In the order of `job.runs`.
    pub tails: Vec<RunTails>,
}

/// A selection from one node's stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputPage {
    /// Job id.
    pub job_id: String,
    /// The node's part of the job.
    pub run: NodeRun,
    /// The stream read.
    pub stream: OutputStream,
    /// How it was selected.
    pub select: OutputSelect,
    /// Bytes kept of this stream so far.
    pub bytes_kept: u64,
    /// The selection.
    pub selected: Selected,
}

/// Where following starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowFrom {
    /// From the first byte.
    Start,
    /// From the last `n` lines kept so far.
    Tail(u64),
    /// From a byte offset.
    Offset(u64),
}

/// News while following a stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FollowUpdate {
    /// More bytes of the stream.
    Output(Vec<u8>),
    /// The job ended on this node and everything kept was sent. Last.
    End(Box<NodeRun>),
}

/// A stream being followed.
#[derive(Debug)]
pub struct OutputFollow {
    /// Job id.
    pub job_id: String,
    /// The node's part of the job when following started.
    pub run: NodeRun,
    /// The stream.
    pub stream: OutputStream,
    /// Output, then the end. Dropping it stops following (not the job).
    pub updates: mpsc::Receiver<FollowUpdate>,
}

#[derive(sqlx::FromRow)]
struct JobRow {
    job_id: String,
    actor: String,
    selector: String,
    command: String,
    shell: String,
    cwd: Option<String>,
    timeout_s: i64,
    created_at: i64,
}

#[derive(sqlx::FromRow)]
struct RunRow {
    job_id: String,
    node_id: String,
    status: String,
    exit_code: Option<i64>,
    duration_ms: Option<i64>,
    started_at: i64,
    finished_at: Option<i64>,
    stdout_bytes: i64,
    stderr_bytes: i64,
    truncated: i64,
    stdout_ref: Option<String>,
    stderr_ref: Option<String>,
}

/// Column lists, as macros so queries stay compile-time strings.
macro_rules! run_columns {
    () => {
        "job_id, node_id, status, exit_code, duration_ms, started_at, finished_at, \
         stdout_bytes, stderr_bytes, truncated, stdout_ref, stderr_ref"
    };
}
macro_rules! job_columns {
    () => {
        "job_id, actor, selector, command, shell, cwd, timeout_s, created_at"
    };
}

/// Ids become file names: only plain ids are accepted.
fn plain_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn unsigned(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}

impl Scheduler {
    fn require_job_read(by: &Principal) -> Result<(), SchedulerError> {
        if by.has(Scope::JobRead) {
            Ok(())
        } else {
            tracing::info!(user = %by.user_id(), "forbidden: job:read");
            Err(RegistryError::Forbidden(Scope::JobRead).into())
        }
    }

    /// Job history, newest first.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `job:read`; resolution errors
    /// for `query.node`; `Validation` for an unknown `before`.
    pub async fn jobs(&self, by: &Principal, query: &JobQuery) -> Result<JobPage, SchedulerError> {
        Self::require_job_read(by)?;
        let limit = query.limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE);
        let node_id = match &query.node {
            Some(selector) => Some(self.inner.registry.resolve(selector).await?.node_id),
            None => None,
        };
        // `created_at` has whole seconds; `rowid` keeps jobs started within
        // the same second in the order they were added.
        let cursor: Option<(i64, i64)> = match &query.before {
            Some(before) => Some(
                sqlx::query_as("SELECT created_at, rowid FROM jobs WHERE job_id = ?")
                    .bind(before)
                    .fetch_optional(self.inner.db.reader())
                    .await?
                    .ok_or_else(|| {
                        SchedulerError::Validation("before must be a job id from a page".into())
                    })?,
            ),
            None => None,
        };
        let rows: Vec<JobRow> = sqlx::query_as(concat!(
            "SELECT ",
            job_columns!(),
            " FROM jobs j \
             WHERE (?1 IS NULL OR EXISTS (SELECT 1 FROM job_results r \
                    WHERE r.job_id = j.job_id AND r.node_id = ?1)) \
               AND (?2 IS NULL OR EXISTS (SELECT 1 FROM job_results r \
                    WHERE r.job_id = j.job_id AND r.status = ?2)) \
               AND (?3 IS NULL OR j.created_at < ?3 OR (j.created_at = ?3 AND j.rowid < ?4)) \
             ORDER BY j.created_at DESC, j.rowid DESC LIMIT ?5"
        ))
        .bind(&node_id)
        .bind(query.status.map(JobStatus::as_str))
        .bind(cursor.map(|(at, _)| at))
        .bind(cursor.map(|(_, row)| row))
        .bind(i64::from(limit))
        .fetch_all(self.inner.db.reader())
        .await?;
        let next_before = (u32::try_from(rows.len()).ok() == Some(limit))
            .then(|| rows.last().map(|row| row.job_id.clone()))
            .flatten();
        let jobs = self.records(rows).await?;
        Ok(JobPage { jobs, next_before })
    }

    /// One job without any output (so, like the list, not audited).
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `job:read`, `JobNotFound`.
    pub async fn job_record(
        &self,
        by: &Principal,
        job_id: &str,
    ) -> Result<JobRecord, SchedulerError> {
        Self::require_job_read(by)?;
        self.record(job_id).await
    }

    /// One job with the last lines of each node's output. Audited.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `job:read`, `JobNotFound`.
    pub async fn job(&self, by: &Principal, job_id: &str) -> Result<JobDetail, SchedulerError> {
        Self::require_job_read(by)?;
        let job = self.record(job_id).await?;
        self.audit_read(by, &job.job_id, None, json!({ "selection": "tails" }))
            .await?;
        let mut tails = Vec::with_capacity(job.runs.len());
        for run in &job.runs {
            let mut tail = RunTails::default();
            for stream in [OutputStream::Stdout, OutputStream::Stderr] {
                let data = self.read_stream(&job.job_id, run, stream).await?;
                let text = last_lines(&String::from_utf8_lossy(&data), TAIL_LINES);
                match stream {
                    OutputStream::Stdout => tail.stdout = text,
                    OutputStream::Stderr => tail.stderr = text,
                }
            }
            tails.push(tail);
        }
        Ok(JobDetail { job, tails })
    }

    /// A selection from one node's stream of a job. Audited.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `job:read`; `JobNotFound`,
    /// `NotInJob`, `ChooseNode` or `OutputGone`.
    pub async fn output(
        &self,
        by: &Principal,
        job_id: &str,
        node: Option<&str>,
        stream: OutputStream,
        select: OutputSelect,
    ) -> Result<OutputPage, SchedulerError> {
        Self::require_job_read(by)?;
        let job = self.record(job_id).await?;
        let run = pick_run(&job, node)?;
        self.audit_read(
            by,
            &job.job_id,
            Some(&run.node_id),
            json!({ "stream": stream_name(stream), "selection": select.name() }),
        )
        .await?;
        let data = self.read_stream(&job.job_id, &run, stream).await?;
        let selected = read::select(&data, &select);
        Ok(OutputPage {
            job_id: job.job_id,
            bytes_kept: data.len() as u64,
            run,
            stream,
            select,
            selected,
        })
    }

    /// Follows one node's stream of a job until the job ends there. Audited.
    ///
    /// # Errors
    /// As [`Scheduler::output`].
    pub async fn follow_output(
        &self,
        by: &Principal,
        job_id: &str,
        node: Option<&str>,
        stream: OutputStream,
        from: FollowFrom,
    ) -> Result<OutputFollow, SchedulerError> {
        Self::require_job_read(by)?;
        let job = self.record(job_id).await?;
        let run = pick_run(&job, node)?;
        self.audit_read(
            by,
            &job.job_id,
            Some(&run.node_id),
            json!({ "stream": stream_name(stream), "selection": "follow" }),
        )
        .await?;
        // A finished job whose output is gone is refused now, not mid-stream.
        if run.status != JobStatus::Running {
            self.read_stream(&job.job_id, &run, stream).await?;
        }
        let path = self.stream_path(&job.job_id, &run.node_id, stream)?;
        let offset = match from {
            FollowFrom::Start => 0,
            FollowFrom::Offset(offset) => offset,
            FollowFrom::Tail(n) => {
                let path = path.clone();
                let data = tokio::task::spawn_blocking(move || read::read_all(&path))
                    .await
                    .map_err(|err| SchedulerError::Io(std::io::Error::other(err)))??;
                read::tail_start(&data, n)
            }
        };
        let (tx, updates) = mpsc::channel(16);
        let scheduler = self.clone();
        let (task_job, task_node) = (job.job_id.clone(), run.node_id.clone());
        tokio::spawn(async move {
            scheduler
                .follow_task(&task_job, &task_node, path, offset, tx)
                .await;
        });
        Ok(OutputFollow {
            job_id: job.job_id,
            run,
            stream,
            updates,
        })
    }

    async fn follow_task(
        &self,
        job_id: &str,
        node_id: &str,
        path: PathBuf,
        mut offset: u64,
        tx: mpsc::Sender<FollowUpdate>,
    ) {
        let mut progress = self.progress(job_id);
        loop {
            // Whether the job was still running *before* this read: if it
            // was not, this read saw everything and the end can be sent.
            let running = progress.as_ref().is_some_and(|rx| rx.has_changed().is_ok());
            loop {
                let (path, at) = (path.clone(), offset);
                let chunk =
                    tokio::task::spawn_blocking(move || read::read_from(&path, at, FOLLOW_CHUNK))
                        .await;
                let chunk = match chunk {
                    Ok(Ok(chunk)) => chunk,
                    Ok(Err(err)) => {
                        tracing::warn!(job = %job_id, %err, "cannot read job output");
                        return;
                    }
                    Err(_) => return,
                };
                if chunk.is_empty() {
                    break;
                }
                offset += chunk.len() as u64;
                if tx.send(FollowUpdate::Output(chunk)).await.is_err() {
                    return;
                }
            }
            if !running {
                let run = match self.record(job_id).await {
                    Ok(job) => job.runs.into_iter().find(|run| run.node_id == node_id),
                    Err(_) => None,
                };
                if let Some(run) = run {
                    let _ = tx.send(FollowUpdate::End(Box::new(run))).await;
                }
                return;
            }
            let changed = async {
                match progress.as_mut() {
                    Some(rx) => rx.changed().await.is_ok(),
                    None => false,
                }
            };
            tokio::select! {
                still = changed => if !still { progress = None; },
                () = tokio::time::sleep(FOLLOW_POLL) => {}
                () = tx.closed() => return,
            }
        }
    }

    async fn audit_read(
        &self,
        by: &Principal,
        job_id: &str,
        node_id: Option<&str>,
        mut detail: serde_json::Value,
    ) -> Result<(), SchedulerError> {
        detail["api_token"] = json!(by.token_id());
        let mut tx = self.inner.db.writer().begin().await?;
        append(
            &mut tx,
            self.inner.clock.now(),
            &Entry {
                action: JOB_OUTPUT_READ,
                actor: by.user_id(),
                subject: job_id,
                node_id,
                reason: None,
                detail,
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    fn stream_path(
        &self,
        job_id: &str,
        node_id: &str,
        stream: OutputStream,
    ) -> Result<PathBuf, SchedulerError> {
        if !plain_id(job_id) || !plain_id(node_id) {
            return Err(SchedulerError::OutputGone);
        }
        Ok(self
            .inner
            .data_dir
            .join("jobs")
            .join(job_id)
            .join(format!("{node_id}.{}", stream_name(stream))))
    }

    /// The kept bytes of a stream; `OutputGone` if a finished job printed
    /// output that is no longer (or was never) kept.
    async fn read_stream(
        &self,
        job_id: &str,
        run: &NodeRun,
        stream: OutputStream,
    ) -> Result<Vec<u8>, SchedulerError> {
        let path = self.stream_path(job_id, &run.node_id, stream)?;
        let exists = path.clone();
        let data = tokio::task::spawn_blocking(move || {
            if exists.exists() {
                read::read_all(&exists).map(Some)
            } else {
                Ok(None)
            }
        })
        .await
        .map_err(|err| SchedulerError::Io(std::io::Error::other(err)))??;
        match data {
            Some(data) => Ok(data),
            None if run.status != JobStatus::Running && run.printed(stream) > 0 => {
                Err(SchedulerError::OutputGone)
            }
            None => Ok(Vec::new()),
        }
    }

    async fn record(&self, job_id: &str) -> Result<JobRecord, SchedulerError> {
        let row: Option<JobRow> = sqlx::query_as(concat!(
            "SELECT ",
            job_columns!(),
            " FROM jobs WHERE job_id = ?"
        ))
        .bind(job_id)
        .fetch_optional(self.inner.db.reader())
        .await?;
        let row = row.ok_or(SchedulerError::JobNotFound)?;
        self.records(vec![row])
            .await?
            .pop()
            .ok_or(SchedulerError::JobNotFound)
    }

    async fn records(&self, rows: Vec<JobRow>) -> Result<Vec<JobRecord>, SchedulerError> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<&str> = rows.iter().map(|row| row.job_id.as_str()).collect();
        let runs: Vec<RunRow> = sqlx::query_as(concat!(
            "SELECT ",
            run_columns!(),
            " FROM job_results \
             WHERE job_id IN (SELECT value FROM json_each(?)) ORDER BY started_at, node_id"
        ))
        .bind(json!(ids).to_string())
        .fetch_all(self.inner.db.reader())
        .await?;
        let mut names: HashMap<String, (String, String)> = HashMap::new();
        let mut by_job: HashMap<String, Vec<NodeRun>> = HashMap::new();
        for run in runs {
            if !names.contains_key(&run.node_id) {
                let name = match self.inner.registry.resolve(&run.node_id).await {
                    Ok(node) if node.node_id == run.node_id => (node.alias, node.display_name),
                    _ => (run.node_id.clone(), String::new()),
                };
                names.insert(run.node_id.clone(), name);
            }
            let (alias, display_name) = names[&run.node_id].clone();
            by_job.entry(run.job_id.clone()).or_default().push(NodeRun {
                status: JobStatus::parse(&run.status).unwrap_or(JobStatus::Lost),
                exit_code: run.exit_code.and_then(|code| i32::try_from(code).ok()),
                duration_ms: run.duration_ms.map(unsigned),
                started_at: Timestamp(run.started_at),
                finished_at: run.finished_at.map(Timestamp),
                stdout_bytes: unsigned(run.stdout_bytes),
                stderr_bytes: unsigned(run.stderr_bytes),
                truncated: run.truncated != 0,
                stdout_ref: run.stdout_ref,
                stderr_ref: run.stderr_ref,
                node_id: run.node_id,
                alias,
                display_name,
            });
        }
        Ok(rows
            .into_iter()
            .map(|row| JobRecord {
                runs: by_job.remove(&row.job_id).unwrap_or_default(),
                job_id: row.job_id,
                actor: row.actor,
                selector: row.selector,
                command: row.command,
                shell: row.shell,
                cwd: row.cwd,
                timeout_s: u32::try_from(row.timeout_s).unwrap_or(0),
                created_at: Timestamp(row.created_at),
            })
            .collect())
    }
}

/// The node a read is about: the named one, or the only one.
fn pick_run(job: &JobRecord, node: Option<&str>) -> Result<NodeRun, SchedulerError> {
    match node {
        Some(node) => job
            .runs
            .iter()
            .find(|run| run.node_id == node || run.alias == node)
            .cloned()
            .ok_or(SchedulerError::NotInJob),
        None => match job.runs.as_slice() {
            [only] => Ok(only.clone()),
            [] => Err(SchedulerError::NotInJob),
            several => Err(SchedulerError::ChooseNode(
                several.iter().map(|run| run.alias.clone()).collect(),
            )),
        },
    }
}

/// The stream's name in paths, results and the audit log.
#[must_use]
pub const fn stream_name(stream: OutputStream) -> &'static str {
    match stream {
        OutputStream::Stdout => "stdout",
        OutputStream::Stderr => "stderr",
    }
}

/// Whether a stream reached the kept limit.
#[must_use]
pub const fn at_limit(bytes_kept: u64) -> bool {
    bytes_kept >= MAX_KEPT_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_ids_become_file_names() {
        assert!(plain_id("j_5d1e") && plain_id("n_0a-1"));
        for bad in ["", "..", "../x", "a/b", "a\\b", "j_1 ", "C:"] {
            assert!(!plain_id(bad), "{bad}");
        }
        assert!(!plain_id(&"a".repeat(65)));
    }
}
