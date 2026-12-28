//! The scheduler end to end in-process (S4): a real agent, enrolled and
//! active, runs commands sent by the scheduler: output, exit codes, kept
//! output, audit, cancel, timeout, offline and ambiguous targets,
//! authorisation, and recovery after a restart. MVP backbone: job history,
//! reading full output back, and following a running job.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use spawn_agent::{AgentConfig, Status};
use spawn_core::identity::NodeIdentity;
use spawn_orch_assistant::{
    Answer, Answering, Assistant, Call, Decision, Message, Model, Outcome, Request, SpawnHands,
    Stop, Turn,
};
use spawn_orch_kernel::{Db, EventBus, SystemClock};
use spawn_orch_registry::{
    IssueApiToken, NewEnrollToken, NodeFilter, Prefill, Principal, Registry, RegistryError, Role,
    Scope,
};
use spawn_orch_relay::{EnrollToken, OutputStream, Relay, RelayConfig, Sessions, Shell};
use spawn_orch_scheduler::{
    ExecSpec, ExecUpdate, FollowFrom, FollowUpdate, JobQuery, JobResult, JobStatus, NodeRun,
    OutputSelect, Scheduler, SchedulerError, StartedJob,
};
use spawn_orch_tickets::Tickets;
use spawn_orchestrator::{RegistryDirectory, migrations};
use tokio::sync::{mpsc, oneshot, watch};

struct Fixture {
    dir: tempfile::TempDir,
    db: Db,
    registry: Registry,
    sessions: Arc<Sessions>,
    scheduler: Scheduler,
    admin: Principal,
    identity: NodeIdentity,
    addr: SocketAddr,
    agents: Vec<oneshot::Sender<()>>,
}

async fn principal(
    registry: &Registry,
    user: &str,
    role: Role,
    scopes: Option<Vec<Scope>>,
) -> Principal {
    let issued = registry
        .issue_api_token(IssueApiToken {
            user: user.into(),
            role,
            scopes,
            ttl: None,
        })
        .await
        .unwrap();
    registry.authenticate(issued.secret.expose()).await.unwrap()
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
    db.migrate(migrations()).await.unwrap();
    let events = EventBus::new();
    let registry = Registry::new(db.clone(), Arc::new(SystemClock), events.clone());
    let admin = principal(&registry, "alex", Role::Admin, Some(Scope::ALL.to_vec())).await;
    let identity = NodeIdentity::generate().unwrap();
    let relay = Relay::bind(
        &identity,
        RelayConfig::new(SocketAddr::from(([127, 0, 0, 1], 0))),
        Arc::new(RegistryDirectory::new(registry.clone())),
    )
    .await
    .unwrap();
    let addr = relay.local_addr().unwrap();
    let sessions = relay.sessions();
    tokio::spawn(relay.run(std::future::pending::<()>()));
    let scheduler = Scheduler::new(
        db.clone(),
        Arc::new(SystemClock),
        events,
        registry.clone(),
        Arc::clone(&sessions),
        dir.path().to_path_buf(),
    );
    Fixture {
        dir,
        db,
        registry,
        sessions,
        scheduler,
        admin,
        identity,
        addr,
        agents: Vec::new(),
    }
}

impl Fixture {
    /// Enrols and connects a real agent with a pre-filled token; returns its node id.
    async fn add_node(&mut self, name: &str) -> String {
        let token = self
            .registry
            .create_enroll_token(
                &self.admin,
                NewEnrollToken {
                    ttl: Duration::from_secs(600),
                    prefill: Some(Prefill {
                        display_name: name.into(),
                        device_type: "server".into(),
                        purpose: "dev".into(),
                        ..Prefill::default()
                    }),
                    reason: None,
                },
            )
            .await
            .unwrap();
        let mut config = AgentConfig::new(
            self.identity.public_key(),
            self.addr.to_string(),
            PathBuf::from("unused"),
        );
        config.relays = spawn_orch_relay::Relays::Disabled;
        config.backoff_min = Duration::from_millis(50);
        config.backoff_max = Duration::from_millis(200);
        config.enroll_token = Some(EnrollToken::new(token.secret.expose().to_owned()));
        let identity = Arc::new(NodeIdentity::generate().unwrap());
        let key = identity.public_key();
        let (status, _) = watch::channel(Status::default());
        let (stop, stopped) = oneshot::channel::<()>();
        tokio::spawn(spawn_agent::run(config, identity, status, async {
            let _ = stopped.await;
        }));
        self.agents.push(stop);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(session) = self.sessions.get(&key) {
                return session.node_id.0;
            }
            assert!(Instant::now() < deadline, "agent did not connect");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

fn spec(selector: &str, command: &str) -> ExecSpec {
    ExecSpec {
        selector: selector.into(),
        command: command.into(),
        shell: Shell::Default,
        cwd: None,
        env: vec![("SPAWN_E2E".into(), "secret-env-value".into())],
        timeout_s: Some(60),
    }
}

/// Collects a job: streamed stdout and the result.
async fn finish(mut job: StartedJob) -> (String, JobResult) {
    let mut stdout = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(60), job.updates.recv())
            .await
            .expect("job timed out")
            .expect("job ended without a result")
        {
            ExecUpdate::Output {
                stream: OutputStream::Stdout,
                bytes,
            } => stdout.extend(bytes),
            ExecUpdate::Output { .. } => {}
            ExecUpdate::Finished(result) => {
                return (String::from_utf8_lossy(&stdout).into_owned(), *result);
            }
        }
    }
}

#[cfg(windows)]
mod cmd {
    pub const ECHO: &str =
        "Write-Output \"ok $env:SPAWN_E2E\"; 1..60 | ForEach-Object { \"line $_\" }; exit 0";
    pub const FAIL: &str = "[Console]::Error.WriteLine('boom'); exit 3";
    pub const SLEEP: &str = "Start-Sleep -Seconds 60";
    pub const SLOW: &str =
        "Write-Output 'first'; Start-Sleep -Seconds 2; Write-Output 'second'; exit 0";
}
#[cfg(not(windows))]
mod cmd {
    pub const ECHO: &str =
        "echo \"ok $SPAWN_E2E\"; for i in $(seq 1 60); do echo \"line $i\"; done; exit 0";
    pub const FAIL: &str = "echo boom >&2; exit 3";
    pub const SLEEP: &str = "sleep 60";
    pub const SLOW: &str = "echo first; sleep 2; echo second; exit 0";
}

/// Kept text with Windows line endings made plain.
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

async fn output_reads(f: &Fixture) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM audit WHERE action = 'job.output.read'")
        .fetch_one(f.db.reader())
        .await
        .unwrap()
}

/// Follows a stream to its end; returns the text and the final state.
async fn follow_to_end(f: &Fixture, job_id: &str, from: FollowFrom) -> (String, NodeRun) {
    let mut follow = f
        .scheduler
        .follow_output(&f.admin, job_id, None, OutputStream::Stdout, from)
        .await
        .unwrap();
    let mut bytes = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(30), follow.updates.recv())
            .await
            .expect("follow timed out")
            .expect("follow ended without an end")
        {
            FollowUpdate::Output(chunk) => bytes.extend(chunk),
            FollowUpdate::End(run) => return (text(&bytes), *run),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn commands_run_stream_and_are_recorded() {
    let mut f = fixture().await;
    let node = f.add_node("BUILD BOX ONE").await;

    let job = f
        .scheduler
        .exec(&f.admin, spec("build box one", cmd::ECHO))
        .await
        .unwrap();
    let job_id = job.job_id.clone();
    let (stdout, result) = finish(job).await;
    assert!(stdout.starts_with("ok secret-env-value"), "{stdout}");
    assert_eq!(result.status, JobStatus::Ok);
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.node_id, node);
    assert!(result.stdout_tail.ends_with("line 60"));
    assert_eq!(
        result.stdout_tail.lines().count(),
        50,
        "tail is the last 50 lines"
    );
    let reference = result.stdout_ref.clone().unwrap();
    let kept = std::fs::read_to_string(f.dir.path().join(&reference)).unwrap();
    assert_eq!(
        kept.trim_end().replace("\r\n", "\n"),
        stdout.trim_end().replace("\r\n", "\n")
    );

    let (status, bytes): (String, i64) =
        sqlx::query_as("SELECT status, stdout_bytes FROM job_results WHERE job_id = ?")
            .bind(&job_id)
            .fetch_one(f.db.reader())
            .await
            .unwrap();
    assert_eq!(status, "ok");
    assert_eq!(usize::try_from(bytes).unwrap(), stdout.len());
    // Audited before it ran, with env names but never env values.
    let detail: String =
        sqlx::query_scalar("SELECT detail FROM audit WHERE action = 'node.exec' AND subject = ?")
            .bind(&job_id)
            .fetch_one(f.db.reader())
            .await
            .unwrap();
    assert!(
        detail.contains("SPAWN_E2E") && !detail.contains("secret-env-value"),
        "{detail}"
    );

    let (_, result) = finish(
        f.scheduler
            .exec(&f.admin, spec(&node, cmd::FAIL))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(result.status, JobStatus::Failed);
    assert_eq!(result.exit_code, Some(3));
    assert_eq!(result.stderr_tail.trim(), "boom");
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_and_timeout_stop_the_command() {
    let mut f = fixture().await;
    let node = f.add_node("SLEEPER").await;

    let job = f
        .scheduler
        .exec(&f.admin, spec(&node, cmd::SLEEP))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    f.scheduler.cancel(&f.admin, &job.job_id).await.unwrap();
    let started = Instant::now();
    let job_id = job.job_id.clone();
    let (_, result) = finish(job).await;
    assert_eq!(result.status, JobStatus::Cancelled);
    let (actor, node_id): (String, Option<String>) = sqlx::query_as(
        "SELECT actor, node_id FROM audit WHERE action = 'job.cancel' AND subject = ?",
    )
    .bind(&job_id)
    .fetch_one(f.db.reader())
    .await
    .expect("stopping a job is audited");
    assert_eq!(actor, f.admin.user_id());
    assert_eq!(node_id.as_deref(), Some(result.node_id.as_str()));
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(result.stderr_tail.contains("cancelled"));

    let mut short = spec(&node, cmd::SLEEP);
    short.timeout_s = Some(2);
    let (_, result) = finish(f.scheduler.exec(&f.admin, short).await.unwrap()).await;
    assert_eq!(result.status, JobStatus::Timeout);
    assert!(matches!(
        f.scheduler.cancel(&f.admin, "j_gone").await,
        Err(SchedulerError::NoSuchJob)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn targets_must_be_unambiguous_active_online_and_allowed() {
    let mut f = fixture().await;
    f.add_node("FRONT DESK ONE").await;
    f.add_node("FRONT DESK TWO").await;

    let Err(SchedulerError::Registry(RegistryError::Ambiguous(candidates))) =
        f.scheduler.exec(&f.admin, spec("front desk", "echo")).await
    else {
        panic!("expected ambiguity");
    };
    assert_eq!(candidates.len(), 2);
    assert!(matches!(
        f.scheduler.exec(&f.admin, spec("printer", "echo")).await,
        Err(SchedulerError::Registry(RegistryError::NotFound))
    ));

    let viewer = principal(&f.registry, "viewer", Role::Viewer, None).await;
    assert!(matches!(
        f.scheduler
            .exec(&viewer, spec("front desk one", "echo"))
            .await,
        Err(SchedulerError::Registry(RegistryError::Forbidden(
            Scope::NodeExec
        )))
    ));
    let technician = principal(&f.registry, "tech", Role::Technician, None).await;
    assert!(
        technician.has(Scope::NodeExec),
        "technicians run commands by default"
    );

    // Listing shows both, online.
    let nodes = f
        .scheduler
        .nodes(&technician, &NodeFilter::default(), false)
        .await
        .unwrap();
    assert_eq!(nodes.len(), 2);
    assert!(nodes.iter().all(|view| view.online));

    // A node that is not connected is offline, and nothing is recorded.
    for stop in f.agents.drain(..) {
        let _ = stop.send(());
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while !f.sessions.is_empty() {
        assert!(Instant::now() < deadline, "agents did not disconnect");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(matches!(
        f.scheduler
            .exec(&f.admin, spec("front desk one", "echo"))
            .await,
        Err(SchedulerError::Offline)
    ));
    let jobs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs")
        .fetch_one(f.db.reader())
        .await
        .unwrap();
    assert_eq!(jobs, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn jobs_left_running_are_marked_lost_on_restart() {
    let f = fixture().await;
    sqlx::query(
        "INSERT INTO jobs (job_id, actor, selector, kind, command, shell, timeout_s, tier, created_at) \
         VALUES ('j_old', 'u_1', 'x', 'exec', 'echo', 'default', 60, 3, 0)",
    )
    .execute(f.db.writer())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO job_results (job_id, node_id, status, started_at) VALUES ('j_old', 'n_1', 'running', 0)",
    )
    .execute(f.db.writer())
    .await
    .unwrap();
    assert_eq!(f.scheduler.recover().await.unwrap(), 1);
    let status: String =
        sqlx::query_scalar("SELECT status FROM job_results WHERE job_id = 'j_old'")
            .fetch_one(f.db.reader())
            .await
            .unwrap();
    assert_eq!(status, "lost");
}

#[tokio::test(flavor = "multi_thread")]
async fn history_and_full_output_are_read_back() {
    let mut f = fixture().await;
    let node = f.add_node("HISTORY BOX").await;
    let (_, ok) = finish(
        f.scheduler
            .exec(&f.admin, spec(&node, cmd::ECHO))
            .await
            .unwrap(),
    )
    .await;
    let (_, failed) = finish(
        f.scheduler
            .exec(&f.admin, spec(&node, cmd::FAIL))
            .await
            .unwrap(),
    )
    .await;

    // History, newest first, with filters and pages.
    let page = f
        .scheduler
        .jobs(&f.admin, &JobQuery::default())
        .await
        .unwrap();
    let ids: Vec<&str> = page.jobs.iter().map(|job| job.job_id.as_str()).collect();
    assert_eq!(ids, [failed.job_id.as_str(), ok.job_id.as_str()]);
    assert_eq!(page.next_before, None);
    let run = &page.jobs[1].runs[0];
    assert_eq!(
        (run.status, run.alias.as_str(), run.exit_code),
        (JobStatus::Ok, "history-box", Some(0))
    );
    assert_eq!(page.jobs[1].command, cmd::ECHO);
    let failures = f
        .scheduler
        .jobs(
            &f.admin,
            &JobQuery {
                status: Some(JobStatus::Failed),
                node: Some("history box".into()),
                ..JobQuery::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(failures.jobs.len(), 1);
    assert_eq!(failures.jobs[0].job_id, failed.job_id);
    let first = f
        .scheduler
        .jobs(
            &f.admin,
            &JobQuery {
                limit: Some(1),
                ..JobQuery::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(first.next_before.as_deref(), Some(failed.job_id.as_str()));
    let second = f
        .scheduler
        .jobs(
            &f.admin,
            &JobQuery {
                limit: Some(1),
                before: first.next_before.clone(),
                ..JobQuery::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(second.jobs[0].job_id, ok.job_id);
    assert_eq!(output_reads(&f).await, 0, "listing is not an output read");

    // One job with its last lines.
    let detail = f.scheduler.job(&f.admin, &ok.job_id).await.unwrap();
    assert!(detail.tails[0].stdout.ends_with("line 60"));
    assert_eq!(detail.tails[0].stdout.lines().count(), 50);

    // Full output and selections from it.
    let read = |select| {
        f.scheduler
            .output(&f.admin, &ok.job_id, None, OutputStream::Stdout, select)
    };
    let all = read(OutputSelect::All).await.unwrap();
    let kept = std::fs::read(f.dir.path().join(ok.stdout_ref.clone().unwrap())).unwrap();
    assert_eq!(all.selected.bytes, kept, "everything kept, byte for byte");
    assert_eq!(all.selected.total_lines, 61);
    assert_eq!(all.bytes_kept, kept.len() as u64);
    let tail = read(OutputSelect::Tail(3)).await.unwrap();
    assert_eq!(text(&tail.selected.bytes), "line 58\nline 59\nline 60\n");
    assert_eq!(tail.selected.first_line, Some(59));
    let lines = read(OutputSelect::Lines {
        from: 2,
        to: Some(3),
    })
    .await
    .unwrap();
    assert_eq!(text(&lines.selected.bytes), "line 1\nline 2\n");
    let grep = read(OutputSelect::Grep("LINE 6".into())).await.unwrap();
    assert_eq!(text(&grep.selected.bytes), "7:line 6\n61:line 60\n");
    assert_eq!(grep.selected.matches, Some(2));
    let stderr = f
        .scheduler
        .output(
            &f.admin,
            &failed.job_id,
            Some("history-box"),
            OutputStream::Stderr,
            OutputSelect::All,
        )
        .await
        .unwrap();
    assert_eq!(text(&stderr.selected.bytes).trim(), "boom");
    assert_eq!(output_reads(&f).await, 6, "one audit row per read");

    // Wrong job or machine, and forbidden callers.
    assert!(matches!(
        read_err(&f, &f.admin, "j_none", None).await,
        SchedulerError::JobNotFound
    ));
    assert!(matches!(
        read_err(&f, &f.admin, &ok.job_id, Some("other-box")).await,
        SchedulerError::NotInJob
    ));
    let viewer = principal(&f.registry, "viewer", Role::Viewer, None).await;
    let before = output_reads(&f).await;
    for job in [ok.job_id.as_str(), "j_none"] {
        assert!(matches!(
            read_err(&f, &viewer, job, None).await,
            SchedulerError::Registry(RegistryError::Forbidden(Scope::JobRead))
        ));
    }
    assert!(
        f.scheduler
            .jobs(&viewer, &JobQuery::default())
            .await
            .is_err()
    );
    assert!(f.scheduler.job(&viewer, &ok.job_id).await.is_err());
    assert_eq!(
        output_reads(&f).await,
        before,
        "forbidden reads are not audited"
    );
    let technician = principal(&f.registry, "tech", Role::Technician, None).await;
    assert!(f.scheduler.job(&technician, &ok.job_id).await.is_ok());

    // Output removed after 30 days is reported as gone, not as empty.
    std::fs::remove_dir_all(f.dir.path().join("jobs").join(&ok.job_id)).unwrap();
    assert!(matches!(
        read_err(&f, &f.admin, &ok.job_id, None).await,
        SchedulerError::OutputGone
    ));
}

async fn read_err(f: &Fixture, by: &Principal, job: &str, node: Option<&str>) -> SchedulerError {
    f.scheduler
        .output(by, job, node, OutputStream::Stdout, OutputSelect::All)
        .await
        .unwrap_err()
}

#[tokio::test(flavor = "multi_thread")]
async fn running_jobs_can_be_followed_to_the_end() {
    let mut f = fixture().await;
    let node = f.add_node("FOLLOW BOX").await;
    let job = f
        .scheduler
        .exec(&f.admin, spec(&node, cmd::SLOW))
        .await
        .unwrap();
    let job_id = job.job_id.clone();
    let runner = tokio::spawn(finish(job));
    // Join once the first line is out and the job is still running.
    let deadline = Instant::now() + Duration::from_secs(20);
    let path = f
        .dir
        .path()
        .join("jobs")
        .join(&job_id)
        .join(format!("{node}.stdout"));
    while !std::fs::read(&path).is_ok_and(|kept| !kept.is_empty()) {
        assert!(Instant::now() < deadline, "no output");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let (followed, end) = follow_to_end(&f, &job_id, FollowFrom::Start).await;
    assert_eq!(followed, "first\nsecond\n");
    assert_eq!((end.status, end.exit_code), (JobStatus::Ok, Some(0)));
    let (_, result) = runner.await.unwrap();
    assert_eq!(result.status, JobStatus::Ok);

    // A finished job is sent whole, or from its last lines, then ends.
    let (whole, _) = follow_to_end(&f, &job_id, FollowFrom::Start).await;
    assert_eq!(whole, "first\nsecond\n");
    let (last, _) = follow_to_end(&f, &job_id, FollowFrom::Tail(1)).await;
    assert_eq!(last, "second\n");
}

/// Asks for the next command each time, then is done.
struct Wants(std::sync::Mutex<Vec<(&'static str, serde_json::Value)>>);

impl Model for Wants {
    fn answer<'a>(&'a self, _: Request<'a>, _: mpsc::UnboundedSender<String>) -> Answering<'a> {
        let next = self.0.lock().unwrap().pop();
        Box::pin(async move {
            Ok(match next {
                Some((name, given)) => Answer {
                    thinking: None,
                    text: String::new(),
                    calls: vec![Call {
                        id: "c".into(),
                        name: name.into(),
                        arguments: given.to_string(),
                    }],
                },
                None => Answer {
                    text: "Done.".into(),
                    ..Answer::default()
                },
            })
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_assistant_works_through_the_scheduler_and_its_delete_waits() {
    let mut f = fixture().await;
    f.add_node("Studio PC").await;
    let tickets = Tickets::new(f.db.clone(), Arc::new(SystemClock), EventBus::new());
    let hands = SpawnHands::new(f.registry.clone(), f.scheduler.clone(), tickets);
    let assistant = Assistant::new(Arc::new(hands), f.db.clone(), Arc::new(SystemClock));
    let file = f.dir.path().join("old.txt");
    std::fs::write(&file, "x").unwrap();
    let delete = if cfg!(windows) {
        format!("Remove-Item '{}'", file.display())
    } else {
        format!("rm '{}'", file.display())
    };
    let run = |command: &str| serde_json::json!({"computer": "Studio PC", "command": command});
    let model = Wants(std::sync::Mutex::new(vec![
        ("run_command", run(cmd::SLEEP)),
        ("run_command", run(&delete)),
        ("list_tickets", serde_json::json!({})),
        (
            "computer_health",
            serde_json::json!({"computer": "studio pc"}),
        ),
        ("run_command", run("echo hello; exit 3")),
    ]));
    let (news, _) = mpsc::unbounded_channel();
    let stop = Stop::default();
    let turn = Turn {
        by: &f.admin,
        model: &model,
        model_name: "Pretend",
        stop: &stop,
        news: &news,
    };
    let mut talk = vec![];
    let outcome = assistant.say(&turn, &mut talk, "go").await.unwrap();
    let Outcome::Waits(held) = outcome else {
        panic!("the delete should wait: {outcome:?} {talk:?}");
    };
    let results: Vec<serde_json::Value> = talk
        .iter()
        .filter_map(|message| match message {
            Message::Result { text, .. } => Some(serde_json::from_str(text).unwrap()),
            _ => None,
        })
        .collect();
    assert_eq!(results[0]["status"], "failed");
    assert_eq!(results[0]["exit_code"], 3);
    assert_eq!(results[0]["last_lines"].as_str().unwrap().trim(), "hello");
    assert_eq!(results[1]["name"], "Studio PC");
    assert_eq!(results[2]["open_tickets"], serde_json::json!([]));
    assert!(file.exists(), "nothing is deleted while it waits");

    // Allowed: it is deleted. The next command is stopped while it runs.
    let started = Instant::now();
    let press = async {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let page = f.scheduler.jobs(&f.admin, &JobQuery::default()).await;
            if page.unwrap().jobs.len() == 3 {
                break stop.press();
            }
            assert!(Instant::now() < deadline, "the third command did not start");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let decided = assistant.decide(&turn, &mut talk, &held.id, Decision::Run);
    let (outcome, ()) = tokio::join!(decided, press);
    assert_eq!(outcome.unwrap(), Outcome::Stopped);
    assert!(!file.exists());
    assert!(
        started.elapsed() < Duration::from_secs(40),
        "it was stopped"
    );
    let Some(Message::Result { text, .. }) = talk.last() else {
        panic!("{talk:?}");
    };
    assert!(text.contains("cancelled"), "{text}");
}
