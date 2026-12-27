//! The `spawn` commands that talk to the control service over HTTPS
//! (SPAWN.md §4.4). A library: the control program `spawn` includes these
//! commands, and a client-only build for technicians' workstations can
//! reuse them later (server edition).
//!
//! Contract: results go to stdout (JSON with `--json`, one document per
//! command, see docs/json-schemas), diagnostics to stderr, and the process
//! exits with a [`spawn_api::ExitCode`].
//!
//! Settings, first match wins: `--url` / `--fingerprint` flags, the
//! `SPAWN_URL` / `SPAWN_FINGERPRINT` / `SPAWN_TOKEN` environment, then the
//! user's `client.conf`, written by the Spawn Control installer. The token is
//! never accepted as a flag, so it stays out of shell history and the
//! process list.

mod client;
mod output;

use std::{
    collections::BTreeMap,
    io::{BufRead, Write},
    process::ExitCode,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use clap::{Args, Subcommand};
use spawn_api::{
    ApiError, ErrorCode,
    job::{
        ExecDetached, ExecEvent, ExecRequest, ExecResult, JobCancelled, JobDetail, JobList,
        JobOutput, NodeInfo, NodeList, OutputEvent,
    },
    node::{
        ApproveNode, CreateEnrollToken, DenyNode, EnrollTokenCreated, Node, NodeDetails,
        NodeStatusChanged, PendingNodes, WhoAmI,
    },
    ticket::{Ticket, TicketDetail, TicketList, TicketReply},
};
use spawn_core::{conf::Conf, identity::Fingerprint, paths};

pub use crate::client::Api;

/// Default API address when nothing else is configured.
pub const DEFAULT_URL: &str = "https://127.0.0.1:8443";

/// Connection flags shared by every client command.
#[derive(Debug, Clone, Default, Args)]
pub struct ClientArgs {
    /// Control service API address [default: from client.conf, else https://127.0.0.1:8443].
    #[arg(long, env = "SPAWN_URL", global = true)]
    pub url: Option<String>,

    /// Control service key fingerprint to pin (`SHA256:<hex>`) [default: from client.conf].
    #[arg(long, env = "SPAWN_FINGERPRINT", global = true, hide_env_values = true)]
    pub fingerprint: Option<String>,
}

/// Commands that talk to the control service.
#[derive(Debug, Subcommand)]
pub enum ClientCommand {
    /// List machines, with whether they are connected now.
    Ls {
        /// Only machines connected now.
        #[arg(long)]
        online: bool,
        /// Only machines with this tag, as key=value (repeatable; all must match).
        #[arg(long = "tag", value_parser = parse_tag)]
        tags: Vec<(String, String)>,
        /// Include revoked machines.
        #[arg(long)]
        all: bool,
    },
    /// Show everything about one machine (id, alias, or words of its name).
    Info {
        /// Node id, alias or name.
        node: String,
    },
    /// Run a command on one machine and stream its output.
    ///
    /// Example: spawn exec build-01 cargo test --workspace
    /// Ctrl-C stops the command on the machine. If this program is ended any
    /// other way, the command carries on: `spawn job wait <job>` gives its
    /// result. Exit code: 0 if it exited 0, 1 if it failed, timed out or was
    /// cancelled, 5 if the machine is offline.
    Exec {
        /// Node id, alias or name (must match exactly one machine).
        node: String,
        /// Shell: default (sh on Linux, PowerShell on Windows), sh, bash, pwsh or cmd.
        #[arg(long)]
        shell: Option<String>,
        /// Seconds before the command is killed.
        #[arg(long, default_value_t = 300)]
        timeout: u32,
        /// Working directory on the machine.
        #[arg(long)]
        cwd: Option<String>,
        /// Environment variable as KEY=VALUE (repeatable).
        #[arg(long = "env", value_parser = parse_tag)]
        env: Vec<(String, String)>,
        /// Start it and return at once with its job id; then
        /// `spawn job wait <job>` or `spawn job output <job> --follow`.
        #[arg(long)]
        detach: bool,
        /// The command line (quote it, or put it after the options).
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Show the user, role and scopes behind your token.
    Whoami,
    /// Create a one-time enrolment token for `spawn-agent --enroll`.
    ///
    /// Generic by default: the node enrols as pending and must be approved.
    /// With --name, --device-type and --purpose the token is pre-filled and
    /// the node is active at once (needs the node:approve scope). Most people
    /// never need this: `spawn node-installer` makes setup files instead.
    EnrollToken {
        /// Lifetime, e.g. 24h, 30m or 7d.
        #[arg(long, default_value = "24h")]
        ttl: String,
        /// Note for the audit log.
        #[arg(long)]
        reason: Option<String>,
        #[command(flatten)]
        details: DetailArgs,
    },
    /// Nodes.
    #[command(subcommand)]
    Node(NodeCommand),
    /// Past and running jobs, and their full output.
    #[command(subcommand)]
    Job(JobCommand),
    /// Tickets: people at their computers asking for help.
    #[command(subcommand)]
    Ticket(TicketCommand),
}

/// Ticket commands. Reading needs the job:read scope, answering and closing
/// node:exec. A ticket is called by its number.
#[derive(Debug, Subcommand)]
pub enum TicketCommand {
    /// List tickets: those waiting for an answer first, closed ones last.
    Ls {
        /// Also the last closed ones.
        #[arg(long)]
        all: bool,
    },
    /// Show one ticket with everything that was written.
    Show {
        /// Its number.
        ticket: String,
    },
    /// Answer: the person reads it in the Spawn window on their computer.
    Reply {
        /// Its number.
        ticket: String,
        /// What to say (quote it).
        #[arg(required = true, trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// Close a ticket that is solved. What the person writes next is a new
    /// ticket.
    Close {
        /// Its number.
        ticket: String,
    },
}

/// Job commands (need the job:read scope).
#[derive(Debug, Subcommand)]
pub enum JobCommand {
    /// List jobs, newest first.
    Ls {
        /// Only jobs on this machine (id, alias or name).
        #[arg(long)]
        node: Option<String>,
        /// Only jobs in this state: running, ok, failed, timeout, cancelled, offline or lost.
        #[arg(long)]
        status: Option<String>,
        /// How many (1-500).
        #[arg(long, default_value_t = 20)]
        limit: u32,
        /// Older than this job (the `more:` line of the previous page).
        #[arg(long)]
        before: Option<String>,
    },
    /// Show one job: command, result and the last lines of its output.
    Show {
        /// Job id (`j_…`).
        job: String,
    },
    /// Wait for a job to end, then show its result. Never stops the job.
    ///
    /// Exit code: 0 if it succeeded; 1 if it failed, timed out, was
    /// cancelled or lost, or is still running when the wait ends (the result
    /// then says `running`: wait again); 5 if the machine was offline.
    Wait {
        /// Job id (`j_…`).
        job: String,
        /// Seconds to wait at most (under Claude Code's 10-minute limit by
        /// default). The job carries on after.
        #[arg(long, default_value_t = 540)]
        timeout: u64,
    },
    /// Stop a running job on its machine.
    Cancel {
        /// Job id (`j_…`).
        job: String,
    },
    /// Print a job's full output, or part of it.
    ///
    /// Examples:
    ///   spawn job output j_5d1e                  everything kept (up to 10 MB)
    ///   spawn job output j_5d1e --tail 100       the last 100 lines
    ///   spawn job output j_5d1e --grep error     numbered lines containing "error"
    ///   spawn job output j_5d1e --follow         live, until the job ends
    #[command(verbatim_doc_comment)]
    Output {
        /// Job id (`j_…`).
        job: String,
        /// The machine, if the job ran on several.
        #[arg(long)]
        node: Option<String>,
        /// Read stderr instead of stdout.
        #[arg(long)]
        stderr: bool,
        /// Only the last N lines.
        #[arg(long, conflicts_with_all = ["lines", "grep"])]
        tail: Option<u64>,
        /// Only these lines: A-B, A- or A (from 1).
        #[arg(long, conflicts_with_all = ["grep", "follow"])]
        lines: Option<String>,
        /// Only lines containing this text (any case), as `<line>:<text>`.
        #[arg(long, conflicts_with = "follow")]
        grep: Option<String>,
        /// Keep printing until the job ends (with --json: wait, then print the document).
        #[arg(long)]
        follow: bool,
    },
}

/// Node commands.
#[derive(Debug, Subcommand)]
pub enum NodeCommand {
    /// List nodes waiting for approval.
    Pending,
    /// Approve a pending node: name it and make it active (admin only).
    ///
    /// Compare the fingerprint in `spawn node pending` with the one the node
    /// setup showed on the machine before approving.
    Approve {
        /// Node id (`n_…`).
        node_id: String,
        #[command(flatten)]
        details: DetailArgs,
        /// Why (mandatory, audited).
        #[arg(long)]
        reason: String,
    },
    /// Turn a pending node away for good (admin only).
    Deny {
        /// Node id (`n_…`).
        node_id: String,
        /// Why (mandatory, audited).
        #[arg(long)]
        reason: String,
    },
}

/// How a node is named and classified.
#[derive(Debug, Args)]
pub struct DetailArgs {
    /// Display name, e.g. "JAMES LAWLESS FRONT DESK LAPTOP".
    #[arg(long)]
    name: Option<String>,
    /// Device type from the managed list.
    #[arg(long)]
    device_type: Option<String>,
    /// Purpose from the managed list.
    #[arg(long)]
    purpose: Option<String>,
    /// Alias; derived from the name if absent.
    #[arg(long)]
    alias: Option<String>,
    /// Owner (person).
    #[arg(long)]
    owner: Option<String>,
    /// Role, e.g. "Front Desk".
    #[arg(long)]
    role: Option<String>,
    /// Site id.
    #[arg(long)]
    site: Option<String>,
    /// Tag as key=value (repeatable).
    #[arg(long = "tag", value_parser = parse_tag)]
    tags: Vec<(String, String)>,
}

impl DetailArgs {
    fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.device_type.is_none()
            && self.purpose.is_none()
            && self.alias.is_none()
            && self.owner.is_none()
            && self.role.is_none()
            && self.site.is_none()
            && self.tags.is_empty()
    }

    fn into_details(self) -> NodeDetails {
        NodeDetails {
            display_name: self.name.unwrap_or_default(),
            alias: self.alias,
            owner: self.owner,
            role: self.role,
            site_id: self.site,
            device_type: self.device_type.unwrap_or_default(),
            purpose: self.purpose.unwrap_or_default(),
            tags: self.tags.into_iter().collect::<BTreeMap<_, _>>(),
        }
    }
}

fn parse_tag(text: &str) -> Result<(String, String), String> {
    text.split_once('=')
        .filter(|(key, _)| !key.is_empty())
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .ok_or_else(|| "expected key=value".to_owned())
}

fn usage(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::ValidationFailed, message.into())
}

/// Resolved connection settings.
#[derive(Clone, PartialEq, Eq)]
pub struct Settings {
    /// API address.
    pub url: String,
    /// Pinned key.
    pub fingerprint: Fingerprint,
    /// Bearer token.
    pub token: String,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("url", &self.url)
            .field("fingerprint", &self.fingerprint)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl Settings {
    /// Resolves flags, environment and `client.conf` (`claude.conf` when
    /// Claude Code runs this, see [`settings_file`]).
    ///
    /// # Errors
    /// A usage error naming what is missing.
    pub fn resolve(args: &ClientArgs) -> Result<Self, ApiError> {
        let file = settings_file(&paths::client_config_dir(), run_by_claude_code());
        let conf = Conf::load(&file)
            .map_err(|err| usage(err.to_string()))?
            .unwrap_or_default();
        let not_set_up = "this computer is not set up to control Spawn: install Spawn Control \
                          here, or set SPAWN_URL, SPAWN_FINGERPRINT and SPAWN_TOKEN";
        let url = args
            .url
            .clone()
            .or_else(|| conf.get("url").map(str::to_owned))
            .unwrap_or_else(|| DEFAULT_URL.to_owned());
        if !url.starts_with("https://") {
            return Err(usage("the control service URL must start with https://"));
        }
        let fingerprint = args
            .fingerprint
            .clone()
            .or_else(|| conf.get("fingerprint").map(str::to_owned))
            .ok_or_else(|| usage(not_set_up))?
            .parse()
            .map_err(|_| usage("invalid fingerprint (expected SHA256:<64 hex>)"))?;
        let token = std::env::var("SPAWN_TOKEN")
            .ok()
            .map(|token| token.trim().to_owned())
            .filter(|token| !token.is_empty())
            .or_else(|| conf.get("token").map(str::to_owned))
            .ok_or_else(|| usage(not_set_up))?;
        Ok(Self {
            url,
            fingerprint,
            token,
        })
    }

    /// A client for these settings.
    ///
    /// # Errors
    /// If the TLS client cannot be built.
    pub fn connect(&self) -> Result<Api, ApiError> {
        Api::new(&self.url, self.fingerprint, self.token.clone())
    }
}

/// Whether Claude Code started this program: it marks every command it
/// runs with `CLAUDECODE=1`.
fn run_by_claude_code() -> bool {
    std::env::var("CLAUDECODE").is_ok_and(|value| !value.is_empty() && value != "0")
}

/// The settings file to read. Setup gives Claude Code its own, with a token
/// that can look and run commands but never approve or remove machines, so
/// Claude uses that one and the audit log names it. Without it (a control
/// installed before Claude had its own), the person's own file.
fn settings_file(dir: &std::path::Path, claude: bool) -> std::path::PathBuf {
    let own = dir.join(paths::CLAUDE_CONF);
    if claude && own.exists() {
        own
    } else {
        dir.join("client.conf")
    }
}

/// Creates an installer token for node setup files.
///
/// # Errors
/// The server's error envelope.
pub fn create_installer_token(
    api: &Api,
    ttl: Duration,
    max_uses: u32,
) -> Result<EnrollTokenCreated, ApiError> {
    api.post(
        "/enroll-tokens",
        &CreateEnrollToken {
            ttl_s: Some(ttl.as_secs()),
            prefill: None,
            reason: Some("node setup file".into()),
            max_uses: Some(max_uses),
        },
    )
}

/// Percent-encodes a path segment or query value.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Runs a client command, prints its result and returns the exit code.
/// `exec` streams; everything else prints one document.
#[must_use]
pub fn execute(args: &ClientArgs, command: ClientCommand, json: bool) -> ExitCode {
    match command {
        ClientCommand::Exec {
            node,
            shell,
            timeout,
            cwd,
            env,
            detach,
            command,
        } => {
            let request = ExecRequest {
                selector: node,
                command: command.join(" "),
                shell,
                cwd,
                env: env.into_iter().collect(),
                timeout_s: Some(timeout),
            };
            match exec(args, &request, detach, json) {
                Ok(code) => code,
                Err(err) => {
                    report(&err, json);
                    err.code().exit_code().into()
                }
            }
        }
        ClientCommand::Job(JobCommand::Wait { job, timeout }) => {
            match job_wait(args, &job, Duration::from_secs(timeout), json) {
                Ok(code) => code,
                Err(err) => {
                    report(&err, json);
                    err.code().exit_code().into()
                }
            }
        }
        ClientCommand::Job(JobCommand::Output {
            job,
            node,
            stderr,
            tail,
            lines,
            grep,
            follow,
        }) => {
            let read = OutputRead {
                job,
                node,
                stderr,
                tail,
                lines,
                grep,
            };
            match job_output(args, &read, follow, json) {
                Ok(code) => code,
                Err(err) => {
                    report(&err, json);
                    err.code().exit_code().into()
                }
            }
        }
        other => finish(run(args, other), json),
    }
}

/// What `spawn job output` reads.
struct OutputRead {
    job: String,
    node: Option<String>,
    stderr: bool,
    tail: Option<u64>,
    lines: Option<String>,
    grep: Option<String>,
}

impl OutputRead {
    fn path(&self, follow: bool) -> Result<String, ApiError> {
        let mut query = Vec::new();
        if let Some(node) = &self.node {
            query.push(format!("node={}", encode(node)));
        }
        if self.stderr {
            query.push("stream=stderr".to_owned());
        }
        if let Some(n) = self.tail {
            query.push(format!("tail={n}"));
        }
        if let Some(lines) = &self.lines {
            query.push(format!("lines={}", encode(lines)));
        }
        if let Some(text) = &self.grep {
            query.push(format!("grep={}", encode(text)));
        }
        if follow {
            query.push("follow=true".to_owned());
        }
        let mut path = format!("/jobs/{}/output", job_segment(&self.job)?);
        if !query.is_empty() {
            path.push('?');
            path.push_str(&query.join("&"));
        }
        Ok(path)
    }
}

/// Prints a selection: the text itself on stdout, notes on stderr.
fn print_output(output: &JobOutput, json: bool) {
    if json {
        println!(
            "{}",
            serde_json::to_string(output).unwrap_or_else(|_| "{}".to_owned())
        );
        return;
    }
    print!("{}", output.text);
    let _ = std::io::stdout().flush();
    for note in output::output_notes(output) {
        eprintln!("spawn: {note}");
    }
}

/// `spawn job output`: one selection, or a live follow to the job's end.
fn job_output(
    args: &ClientArgs,
    read: &OutputRead,
    follow: bool,
    json: bool,
) -> Result<ExitCode, ApiError> {
    let api = Settings::resolve(args)?.connect()?;
    if !follow {
        let output: JobOutput = api.get(&read.path(false)?)?;
        print_output(&output, json);
        return Ok(ExitCode::SUCCESS);
    }
    // Jobs run for at most a day.
    let lines = api.get_lines(&read.path(true)?, Duration::from_secs(25 * 3600))?;
    let lost = |why: &str| {
        ApiError::new(
            ErrorCode::Unavailable,
            format!("the output stream ended {why}"),
        )
    };
    for line in lines.lines() {
        let line = line.map_err(|err| lost(&format!("early: {err}")))?;
        let Ok(event) = serde_json::from_str::<OutputEvent>(&line) else {
            continue;
        };
        match event {
            OutputEvent::Output { data } => {
                if !json {
                    print!("{data}");
                    let _ = std::io::stdout().flush();
                }
            }
            OutputEvent::Keepalive => {}
            OutputEvent::End(run) => {
                if json {
                    let output: JobOutput = api.get(&read.path(false)?)?;
                    print_output(&output, true);
                } else {
                    eprintln!("{}", output::end_line(&run));
                }
                return Ok(ExitCode::SUCCESS);
            }
        }
    }
    Err(lost("before the job did"))
}

/// `spawn job wait`: asks for the job until it ends or `limit` passes.
fn job_wait(
    args: &ClientArgs,
    job: &str,
    limit: Duration,
    json: bool,
) -> Result<ExitCode, ApiError> {
    let api = Settings::resolve(args)?.connect()?;
    let path = format!("/jobs/{}", job_segment(job)?);
    let deadline = Instant::now() + limit;
    let mut pause = Duration::from_millis(250);
    let detail = loop {
        let waited_enough = Instant::now() >= deadline;
        match api.get::<JobDetail>(&path) {
            Ok(detail) if waited_enough || !still_running(&detail) => break detail,
            Ok(_) => {}
            // A control service restarting is no reason to stop waiting.
            Err(err) if err.code() == ErrorCode::Unavailable && !waited_enough => {}
            Err(err) => return Err(err),
        }
        std::thread::sleep(pause.min(deadline.saturating_duration_since(Instant::now())));
        pause = (pause * 2).min(Duration::from_secs(2));
    };
    if json {
        println!(
            "{}",
            serde_json::to_string(&detail).unwrap_or_else(|_| "{}".to_owned())
        );
    } else {
        print!("{}", output::job_detail(&detail));
        let _ = std::io::stdout().flush();
    }
    if still_running(&detail) {
        eprintln!(
            "spawn: {} is still running after {} s and carries on; wait again with \
             `spawn job wait {}`",
            detail.job_id,
            limit.as_secs(),
            detail.job_id
        );
    }
    Ok(job_exit(&detail))
}

fn still_running(job: &JobDetail) -> bool {
    job.results.iter().any(|run| run.result.status == "running")
}

/// The exit code for a job, as `spawn exec` would have ended.
fn job_exit(job: &JobDetail) -> ExitCode {
    let statuses = || job.results.iter().map(|run| run.result.status.as_str());
    let code = if job.results.is_empty() {
        spawn_api::ExitCode::Failed
    } else if statuses().all(|status| status == "offline") {
        spawn_api::ExitCode::NodeOffline
    } else if statuses().all(|status| status == "ok") {
        spawn_api::ExitCode::Ok
    } else {
        spawn_api::ExitCode::Failed
    };
    code.into()
}

fn cancel_job(api: &client::Api, job: &str) -> Result<JobCancelled, ApiError> {
    api.post(
        &format!("/jobs/{}/cancel", job_segment(job)?),
        &serde_json::json!({}),
    )
}

/// Ctrl-C while `spawn exec` follows a job. The first press asks the
/// control machine to stop the job and keeps printing until its result
/// arrives; the second leaves at once.
#[derive(Default)]
struct Interrupt {
    state: Mutex<Interrupted>,
    presses: AtomicU32,
}

#[derive(Default)]
struct Interrupted {
    /// The job, once the control machine named it.
    job: Option<String>,
    /// Ctrl-C came before that.
    early: bool,
}

impl Interrupt {
    fn pressed(&self, api: &client::Api) {
        if self.presses.fetch_add(1, Ordering::SeqCst) > 0 {
            eprintln!("spawn: stopped waiting");
            std::process::exit(spawn_api::ExitCode::Failed.code().into());
        }
        let job = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.early = state.job.is_none();
            state.job.clone()
        };
        match job {
            Some(job) => stop_job(api, &job),
            None => eprintln!(
                "spawn: stopping the command as soon as it starts (Ctrl-C again to stop waiting)"
            ),
        }
    }

    fn started(&self, api: &client::Api, job: &str) {
        let early = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.job = Some(job.to_owned());
            state.early
        };
        if early {
            stop_job(api, job);
        }
    }
}

fn stop_job(api: &client::Api, job: &str) {
    eprintln!("spawn: stopping {job} on the machine (Ctrl-C again to stop waiting)");
    match cancel_job(api, job) {
        // Already over: its result is on its way.
        Ok(_) => {}
        Err(err) if err.code() == ErrorCode::NotFound => {}
        Err(err) => eprintln!("spawn: could not stop {job}: {}", err.error.message),
    }
}

/// Streams a job: live output (unless `json`), then the result. With
/// `detach`, returns as soon as the job has started.
fn exec(
    args: &ClientArgs,
    request: &ExecRequest,
    detach: bool,
    json: bool,
) -> Result<ExitCode, ApiError> {
    let api = Settings::resolve(args)?.connect()?;
    let budget = Duration::from_secs(u64::from(request.timeout_s.unwrap_or(300)) + 120);
    let interrupt = Arc::new(Interrupt::default());
    if !detach {
        let (api, interrupt) = (api.clone(), Arc::clone(&interrupt));
        // Without it, Ctrl-C would end this program and the job would
        // carry on, which is right only when nobody pressed Ctrl-C.
        if let Err(err) = ctrlc::set_handler(move || interrupt.pressed(&api)) {
            eprintln!("spawn: Ctrl-C will not stop the command on the machine ({err})");
        }
    }
    let lines = api.post_lines("/exec", request, budget)?;
    let lost = |why: &str| {
        ApiError::new(
            ErrorCode::Unavailable,
            format!("the job stream ended {why}"),
        )
    };
    for line in lines.lines() {
        let line = line.map_err(|err| lost(&format!("early: {err}")))?;
        let Ok(event) = serde_json::from_str::<ExecEvent>(&line) else {
            continue;
        };
        match event {
            ExecEvent::Started { job_id, node } => {
                if detach {
                    return Ok(detached(&ExecDetached { job_id, node }, json));
                }
                // Also with --json: if this program is ended, the job
                // carries on, and this is how to find it.
                eprintln!("spawn: {job_id} on {} ({})", node.alias, node.display_name);
                interrupt.started(&api, &job_id);
            }
            ExecEvent::Output { stream, data } => {
                if json {
                    continue;
                }
                if stream == "stderr" {
                    eprint!("{data}");
                } else {
                    print!("{data}");
                    let _ = std::io::stdout().flush();
                }
            }
            ExecEvent::Keepalive => {}
            ExecEvent::Result(result) => return Ok(report_result(&result, json)),
        }
    }
    Err(lost("without a result"))
}

fn detached(started: &ExecDetached, json: bool) -> ExitCode {
    if json {
        println!(
            "{}",
            serde_json::to_string(started).unwrap_or_else(|_| "{}".to_owned())
        );
    } else {
        println!("{}", started.job_id);
        eprintln!(
            "spawn: started on {} ({}); it carries on without this window. \
             Its result: `spawn job wait {}`",
            started.node.alias, started.node.display_name, started.job_id
        );
    }
    ExitCode::SUCCESS
}

fn report_result(result: &ExecResult, json: bool) -> ExitCode {
    if json {
        println!(
            "{}",
            serde_json::to_string(result).unwrap_or_else(|_| "{}".to_owned())
        );
    } else {
        for node in &result.results {
            eprintln!("{}", output::result_line(node));
        }
    }
    let code = if result.summary.offline > 0 && result.summary.ok == 0 && result.summary.failed == 0
    {
        spawn_api::ExitCode::NodeOffline
    } else if result.summary.failed > 0 || result.summary.offline > 0 {
        spawn_api::ExitCode::Failed
    } else {
        spawn_api::ExitCode::Ok
    };
    code.into()
}

/// Runs a client command; returns the JSON document and the human text.
///
/// # Errors
/// An envelope: usage errors locally, or the server's.
pub fn run(
    args: &ClientArgs,
    command: ClientCommand,
) -> Result<(serde_json::Value, String), ApiError> {
    let api = Settings::resolve(args)?.connect()?;
    match command {
        ClientCommand::Ls { online, tags, all } => {
            let mut query = vec![];
            if online {
                query.push("online=true".to_owned());
            }
            if all {
                query.push("all=true".to_owned());
            }
            if !tags.is_empty() {
                let joined: Vec<String> = tags.iter().map(|(k, v)| format!("{k}={v}")).collect();
                query.push(format!("tags={}", encode(&joined.join(","))));
            }
            let path = if query.is_empty() {
                "/nodes".to_owned()
            } else {
                format!("/nodes?{}", query.join("&"))
            };
            let list: NodeList = api.get(&path)?;
            Ok(output::render(&list, output::node_list(&list)))
        }
        ClientCommand::Info { node } => {
            let info: NodeInfo = api.get(&format!("/nodes/{}", encode(node.trim())))?;
            Ok(output::render(&info, output::node_info(&info)))
        }
        ClientCommand::Exec { .. } => Err(usage("exec streams; use spawn_cli::execute")),
        ClientCommand::Job(JobCommand::Ls {
            node,
            status,
            limit,
            before,
        }) => {
            let mut query = vec![format!("limit={limit}")];
            if let Some(node) = node {
                query.push(format!("node={}", encode(node.trim())));
            }
            if let Some(status) = status {
                query.push(format!("status={}", encode(status.trim())));
            }
            if let Some(before) = before {
                query.push(format!("before={}", job_segment(&before)?));
            }
            let list: JobList = api.get(&format!("/jobs?{}", query.join("&")))?;
            Ok(output::render(&list, output::job_list(&list)))
        }
        ClientCommand::Ticket(TicketCommand::Ls { all }) => {
            let mut list: TicketList = api.get("/tickets")?;
            if !all {
                list.tickets.retain(|ticket| ticket.status != "closed");
            }
            let text = output::tickets(&list, all);
            Ok(output::render(&list, text))
        }
        ClientCommand::Ticket(TicketCommand::Show { ticket }) => {
            let detail: TicketDetail = api.get(&format!("/tickets/{}", encode(&ticket)))?;
            Ok(output::render(&detail, output::ticket(&detail)))
        }
        ClientCommand::Ticket(TicketCommand::Reply { ticket, text }) => {
            let path = format!("/tickets/{}/reply", encode(&ticket));
            let text = text.join(" ");
            let changed: Ticket = api.post(&path, &TicketReply { text })?;
            let text = format!("answered ticket {}", changed.number);
            Ok(output::render(&changed, text))
        }
        ClientCommand::Ticket(TicketCommand::Close { ticket }) => {
            let path = format!("/tickets/{}/close", encode(&ticket));
            let changed: Ticket = api.post(&path, &serde_json::json!({}))?;
            let text = format!("closed ticket {}", changed.number);
            Ok(output::render(&changed, text))
        }
        ClientCommand::Job(JobCommand::Show { job }) => {
            let detail: JobDetail = api.get(&format!("/jobs/{}", job_segment(&job)?))?;
            Ok(output::render(&detail, output::job_detail(&detail)))
        }
        ClientCommand::Job(JobCommand::Cancel { job }) => {
            let cancelled = cancel_job(&api, &job)?;
            let text = format!(
                "Asked {0} to stop. Its result: `spawn job wait {0}`",
                cancelled.job_id
            );
            Ok(output::render(&cancelled, text))
        }
        ClientCommand::Job(JobCommand::Wait { .. }) => {
            Err(usage("job wait waits; use spawn_cli::execute"))
        }
        ClientCommand::Job(JobCommand::Output { .. }) => {
            Err(usage("job output streams; use spawn_cli::execute"))
        }
        ClientCommand::Whoami => {
            let me: WhoAmI = api.get("/whoami")?;
            Ok(output::render(&me, output::whoami(&me)))
        }
        ClientCommand::EnrollToken {
            ttl,
            reason,
            details,
        } => {
            let ttl =
                spawn_core::time::parse_duration(&ttl).map_err(|err| usage(err.to_string()))?;
            let prefill = (!details.is_empty()).then(|| details.into_details());
            let body = CreateEnrollToken {
                ttl_s: Some(ttl.as_secs()),
                prefill,
                reason,
                max_uses: None,
            };
            let created: EnrollTokenCreated = api.post("/enroll-tokens", &body)?;
            Ok(output::render(&created, output::enroll_token(&created)))
        }
        ClientCommand::Node(NodeCommand::Pending) => {
            let pending: PendingNodes = api.get("/nodes/pending")?;
            Ok(output::render(&pending, output::pending(&pending)))
        }
        ClientCommand::Node(NodeCommand::Approve {
            node_id,
            details,
            reason,
        }) => {
            let details = details.into_details();
            let body = ApproveNode {
                display_name: details.display_name,
                alias: details.alias,
                owner: details.owner,
                role: details.role,
                site_id: details.site_id,
                device_type: details.device_type,
                purpose: details.purpose,
                tags: details.tags,
                reason: Some(reason),
            };
            let path = format!("/nodes/{}/approve", path_segment(&node_id)?);
            let node: Node = api.post(&path, &body)?;
            Ok(output::render(&node, output::approved(&node)))
        }
        ClientCommand::Node(NodeCommand::Deny { node_id, reason }) => {
            let body = DenyNode {
                reason: Some(reason),
            };
            let path = format!("/nodes/{}/deny", path_segment(&node_id)?);
            let changed: NodeStatusChanged = api.post(&path, &body)?;
            let text = format!("{} is now {}", changed.node_id, changed.status);
            Ok(output::render(&changed, text))
        }
    }
}

/// Job ids are `j_` plus hex; anything else could alter the URL.
fn job_segment(job_id: &str) -> Result<&str, ApiError> {
    let job_id = job_id.trim();
    if !job_id.is_empty()
        && job_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Ok(job_id)
    } else {
        Err(usage("invalid job id"))
    }
}

/// Node ids are `n_` plus hex; anything else could alter the URL.
fn path_segment(node_id: &str) -> Result<&str, ApiError> {
    if !node_id.is_empty()
        && node_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Ok(node_id)
    } else {
        Err(usage("invalid node id"))
    }
}

/// Prints a command's result and returns the exit code.
#[must_use]
pub fn finish(result: Result<(serde_json::Value, String), ApiError>, json: bool) -> ExitCode {
    match result {
        Ok((document, text)) => {
            if json {
                println!("{document}");
            } else {
                println!("{text}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            report(&err, json);
            err.code().exit_code().into()
        }
    }
}

/// Prints an error: the envelope on stdout with `--json`, a line on stderr otherwise.
pub fn report(err: &ApiError, json: bool) {
    if json {
        match serde_json::to_string(err) {
            Ok(text) => println!("{text}"),
            Err(ser) => eprintln!(
                "spawn: {} (and failed to encode JSON: {ser})",
                err.error.message
            ),
        }
    } else {
        eprintln!("spawn: {}", err.error.message);
        for line in candidate_lines(err) {
            eprintln!("{line}");
        }
    }
}

/// For an ambiguous name: one line per machine it could mean (SPAWN §4.4).
fn candidate_lines(err: &ApiError) -> Vec<String> {
    let candidates = err
        .error
        .details
        .as_ref()
        .and_then(|details| details.get("candidates"))
        .and_then(serde_json::Value::as_array);
    candidates
        .into_iter()
        .flatten()
        .map(|candidate| {
            let field = |name: &str| {
                candidate
                    .get(name)
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("-")
            };
            format!(
                "  {:<24} {:<8} {} ({})",
                field("alias"),
                field("status"),
                field("display_name"),
                field("node_id")
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_code_uses_its_own_settings_when_setup_made_them() {
        let dir = tempfile::tempdir().unwrap();
        let (person, claude) = (
            dir.path().join("client.conf"),
            dir.path().join("claude.conf"),
        );
        std::fs::write(&person, "token = mine\n").unwrap();
        // Before setup gave Claude its own: the person's file.
        assert_eq!(settings_file(dir.path(), true), person);
        std::fs::write(&claude, "token = claude's\n").unwrap();
        assert_eq!(settings_file(dir.path(), true), claude);
        assert_eq!(settings_file(dir.path(), false), person);
    }

    #[test]
    fn ambiguous_names_list_their_candidates() {
        let err = ApiError::new(ErrorCode::AmbiguousSelector, "several nodes match").with_details(
            serde_json::json!({ "candidates": [
                { "node_id": "n_1", "alias": "front-desk-1", "display_name": "FRONT DESK ONE", "status": "active" },
                { "node_id": "n_2", "alias": "front-desk-2", "display_name": "FRONT DESK TWO", "status": "active" },
            ]}),
        );
        let lines = candidate_lines(&err);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("front-desk-1") && lines[0].contains("FRONT DESK ONE (n_1)"));
        assert!(candidate_lines(&ApiError::new(ErrorCode::NotFound, "no")).is_empty());
    }

    #[test]
    fn path_values_are_percent_encoded() {
        assert_eq!(encode("james front desk"), "james%20front%20desk");
        assert_eq!(encode("n_1a-2.b~"), "n_1a-2.b~");
        assert_eq!(encode("a/b?c"), "a%2Fb%3Fc");
    }
}
