//! The real `spawn` program against the real control service (in-process)
//! and a real agent: `ls`, `info`, `exec` with live output, `--json`, exit
//! codes; a job that carries on when `spawn exec` is ended by force (as
//! Claude's command tool does), `job wait`, `job cancel`, `exec --detach`,
//! Ctrl-C stopping the job on the node, and megabytes of non-English output
//! read back in full and in parts, as Claude reads a long job.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{
    io::{BufRead, BufReader, Read},
    net::{SocketAddr, TcpListener, UdpSocket},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use serde_json::Value;
use spawn_agent::{AgentConfig, Status};
use spawn_core::{identity::NodeIdentity, join};
use spawn_orch_relay::{EnrollToken, Relays};
use spawn_orchestrator::server::{self, ServeConfig};
use tokio::sync::{oneshot, watch};

fn free_tcp() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

fn free_udp() -> SocketAddr {
    UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

struct Env {
    vars: Vec<(String, String)>,
    settings: tempfile::TempDir,
}

/// Runs `spawn <args>`; returns (exit code, stdout, stderr).
fn spawn_cli(env: &Env, args: &[&str]) -> (i32, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_spawn"))
        .env_remove("SPAWN_TOKEN")
        .env("APPDATA", env.settings.path())
        .env("XDG_CONFIG_HOME", env.settings.path())
        .envs(env.vars.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .args(args)
        .output()
        .unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

async fn cli(env: &Env, args: &[&str]) -> (i32, String, String) {
    let env = Env {
        vars: env.vars.clone(),
        settings: tempfile::tempdir().unwrap(),
    };
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    tokio::task::spawn_blocking(move || {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        spawn_cli(&env, &refs)
    })
    .await
    .unwrap()
}

/// Starts `spawn <args>` (an `exec`) and returns it with the job id it
/// printed. The rest of its stderr is read and dropped, so it never blocks.
async fn start_exec(env: &Env, args: &[&str]) -> (std::process::Child, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_spawn"));
    command
        .env_remove("SPAWN_TOKEN")
        .env("APPDATA", env.settings.path())
        .env("XDG_CONFIG_HOME", env.settings.path())
        .envs(env.vars.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    tokio::task::spawn_blocking(move || {
        let mut child = command.spawn().unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        let job = loop {
            line.clear();
            assert!(stderr.read_line(&mut line).unwrap() > 0, "no job id");
            if let Some(job) = line
                .strip_prefix("spawn: ")
                .and_then(|rest| rest.split_whitespace().next())
                .filter(|word| word.starts_with("j_"))
            {
                break job.to_owned();
            }
        };
        std::thread::spawn(move || {
            let _ = stderr.read_to_end(&mut Vec::new());
        });
        (child, job)
    })
    .await
    .unwrap()
}

/// The job's stored state.
async fn job_status(db: &spawn_orch_kernel::Db, job: &str) -> String {
    sqlx::query_scalar("SELECT status FROM job_results WHERE job_id = ?")
        .bind(job)
        .fetch_one(db.reader())
        .await
        .unwrap()
}

fn json(text: &str) -> Value {
    serde_json::from_str(text.trim()).unwrap_or(Value::Null)
}

async fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn admin_token(data_dir: &Path) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_spawn"))
        .args(["admin", "--data-dir"])
        .arg(data_dir)
        .args([
            "--json",
            "create-token",
            "--user",
            "alex",
            "--role",
            "admin",
            "--scope",
            "node:read",
            "--scope",
            "node:enroll",
            "--scope",
            "node:approve",
            "--scope",
            "node:exec",
            "--scope",
            "job:read",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    json(&stdout)["token"]
        .as_str()
        .unwrap_or_else(|| {
            panic!(
                "spawn admin create-token gave no token ({}):\n{stdout}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            )
        })
        .to_owned()
}

#[cfg(windows)]
mod cmd {
    pub const ECHO: &str = "Write-Output 'hello from the node'";
    pub const FAIL: &str = "Write-Output 'about to fail'; exit 7";
    pub const SLEEP: &str = "Start-Sleep -Seconds 120";
    /// [`super::LINES`] lines like [`super::big_line`], then a line on stderr.
    pub const BIG: &str = "$x = 'x' * 60; 1..40000 | ForEach-Object { 'line {0:D5} h\u{e9}llo \u{2713} \u{65e5}\u{672c}\u{8a9e} \u{41f}\u{440}\u{438}\u{432}\u{435}\u{442} {1}' -f $_, $x }; [Console]::Error.WriteLine('done \u{e9}crit')";
}
#[cfg(not(windows))]
mod cmd {
    pub const ECHO: &str = "echo 'hello from the node'";
    pub const FAIL: &str = "echo 'about to fail'; exit 7";
    pub const SLEEP: &str = "sleep 120";
    pub const BIG: &str = "seq 1 40000 | awk '{ printf \"line %05d h\u{e9}llo \u{2713} \u{65e5}\u{672c}\u{8a9e} \u{41f}\u{440}\u{438}\u{432}\u{435}\u{442} %s\\n\", $1, \"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\" }'; echo 'done \u{e9}crit' >&2";
}

/// How many lines [`cmd::BIG`] prints: about 4 MB.
const LINES: usize = 40_000;

/// Line `n` (from 1) of [`cmd::BIG`].
fn big_line(n: usize) -> String {
    format!(
        "line {n:05} h\u{e9}llo \u{2713} \u{65e5}\u{672c}\u{8a9e} \u{41f}\u{440}\u{438}\u{432}\u{435}\u{442} {}",
        "x".repeat(60)
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn ls_info_and_exec_through_the_real_cli() {
    let data = tempfile::tempdir().unwrap();
    let (listen, quic) = (free_tcp(), free_udp());
    let mut config = ServeConfig::resolve(
        Some(data.path().to_path_buf()),
        Some(listen),
        Some(quic),
        vec![quic.to_string()],
        Some(Relays::Disabled),
    )
    .unwrap();
    // Not on the fixed default port, which a real Spawn Control may be using.
    config.dashboard = None;
    tokio::spawn(server::serve(config, std::future::pending()));
    let fingerprint_file = data.path().join("orchestrator.fingerprint");
    wait_for("the control service key", || fingerprint_file.exists()).await;
    let fingerprint = std::fs::read_to_string(&fingerprint_file)
        .unwrap()
        .trim()
        .to_owned();

    let token = tokio::task::spawn_blocking({
        let dir = data.path().to_path_buf();
        move || admin_token(&dir)
    })
    .await
    .unwrap();
    let env = Env {
        vars: vec![
            ("SPAWN_URL".into(), format!("https://{listen}")),
            ("SPAWN_FINGERPRINT".into(), fingerprint.clone()),
            ("SPAWN_TOKEN".into(), token),
        ],
        settings: tempfile::tempdir().unwrap(),
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while cli(&env, &["whoami"]).await.0 != 0 {
        assert!(Instant::now() < deadline, "API never answered");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // A pre-filled token, so the node is active as soon as it enrols.
    let (code, out, err) = cli(
        &env,
        &[
            "--json",
            "enroll-token",
            "--name",
            "CLI BUILD BOX",
            "--device-type",
            "server",
            "--purpose",
            "dev",
        ],
    )
    .await;
    assert_eq!(code, 0, "{err}");
    let created = json(&out);
    let enroll = created["token"].as_str().unwrap().to_owned();
    // The join information nodes get: the control key (dialled and pinned),
    // its fingerprint, the relay setting and the direct hints.
    let join = &created["join"];
    assert_eq!(join["fingerprint"].as_str(), Some(fingerprint.as_str()));
    assert_eq!(join["relay"].as_str(), Some("disabled"));
    let control_key = join::parse_key(join["key"].as_str().unwrap()).unwrap();
    let mut agent = AgentConfig::new(control_key, quic.to_string(), PathBuf::from("unused"));
    agent.relays = Relays::Disabled;
    agent.backoff_min = Duration::from_millis(50);
    agent.backoff_max = Duration::from_millis(300);
    agent.enroll_token = Some(EnrollToken::new(enroll));
    let (status, _) = watch::channel(Status::default());
    let (stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(spawn_agent::run(
        agent,
        Arc::new(NodeIdentity::generate().unwrap()),
        status,
        async {
            let _ = stopped.await;
        },
    ));

    // ls: the node is there and online.
    let deadline = Instant::now() + Duration::from_secs(20);
    let alias = loop {
        let (code, out, _) = cli(&env, &["--json", "ls", "--online"]).await;
        assert_eq!(code, 0);
        if let Some(node) = json(&out)["nodes"]
            .as_array()
            .and_then(|n| n.first())
            .cloned()
        {
            assert_eq!(node["display_name"], "CLI BUILD BOX");
            break node["alias"].as_str().unwrap().to_owned();
        }
        assert!(Instant::now() < deadline, "node never came online");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let (code, out, _) = cli(&env, &["ls"]).await;
    assert_eq!(code, 0);
    assert!(out.contains(&alias) && out.contains("yes"), "{out}");

    // info by words of the name.
    let (code, out, _) = cli(&env, &["--json", "info", "cli build"]).await;
    assert_eq!(code, 0);
    assert_eq!(json(&out)["alias"], alias.as_str());
    assert_eq!(json(&out)["online"], true);

    // exec: live output in the terminal, result on stderr.
    let (code, out, err) = cli(&env, &["exec", &alias, cmd::ECHO]).await;
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "hello from the node");
    assert!(err.contains(&format!("ok on {alias}")), "{err}");

    // exec --json: one result document; a failing command exits 1.
    let (code, out, _) = cli(&env, &["--json", "exec", &alias, cmd::FAIL]).await;
    assert_eq!(code, 1);
    let result = json(&out);
    assert_eq!(result["results"][0]["status"], "failed");
    assert_eq!(result["results"][0]["exit_code"], 7);
    assert_eq!(
        result["results"][0]["stdout_tail"].as_str().unwrap().trim(),
        "about to fail"
    );
    assert_eq!(result["summary"]["failed"], 1);

    // Unknown target: usage error (exit 2).
    let (code, out, _) = cli(&env, &["--json", "exec", "no such machine", cmd::ECHO]).await;
    assert_eq!(
        (code, json(&out)["error"]["code"].as_str()),
        (2, Some("not_found"))
    );

    let db = spawn_orch_kernel::Db::open(&data.path().join("spawn.db"))
        .await
        .unwrap();

    // Ended by force, as Claude's command tool ends a long command: the job
    // carries on, `job wait` says so, and `job cancel` stops it.
    let (mut child, job) = start_exec(&env, &["--json", "exec", &alias, cmd::SLEEP]).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    child.kill().unwrap();
    let _ = child.wait();
    let started = Instant::now();
    let (code, out, err) = cli(&env, &["--json", "job", "wait", &job, "--timeout", "3"]).await;
    assert_eq!(code, 1, "{err}");
    assert_eq!(json(&out)["results"][0]["status"], "running");
    assert!(err.contains("still running"), "{err}");
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert_eq!(job_status(&db, &job).await, "running");
    let (code, out, err) = cli(&env, &["--json", "job", "cancel", &job]).await;
    assert_eq!(
        (code, json(&out)["job_id"].as_str()),
        (0, Some(job.as_str())),
        "{err}"
    );
    let (code, out, _) = cli(&env, &["--json", "job", "wait", &job, "--timeout", "60"]).await;
    assert_eq!(code, 1);
    assert_eq!(json(&out)["results"][0]["status"], "cancelled");
    let (code, out, _) = cli(&env, &["--json", "job", "cancel", &job]).await;
    assert_eq!(
        (code, json(&out)["error"]["code"].as_str()),
        (2, Some("not_found"))
    );

    // --detach: the job id at once, then the result from `job wait`.
    let (code, out, err) = cli(&env, &["--json", "exec", "--detach", &alias, cmd::ECHO]).await;
    assert_eq!(code, 0, "{err}");
    let detached = json(&out);
    assert_eq!(detached["node"]["alias"], alias.as_str());
    let job = detached["job_id"].as_str().unwrap().to_owned();
    let (code, out, err) = cli(&env, &["--json", "job", "wait", &job]).await;
    assert_eq!(code, 0, "{err}");
    let result = &json(&out)["results"][0];
    assert_eq!(result["status"], "ok");
    assert_eq!(
        result["stdout_tail"].as_str().unwrap().trim(),
        "hello from the node"
    );
    let (code, out, _) = cli(&env, &["exec", "--detach", &alias, cmd::FAIL]).await;
    assert_eq!(code, 0);
    let (code, out, err) = cli(&env, &["job", "wait", out.trim()]).await;
    assert_eq!(code, 1, "{out}{err}");
    assert!(
        out.contains("exit 7") || out.contains("exit code 7"),
        "{out}"
    );

    // Ctrl-C stops the job on the node; the CLI ends with its result.
    #[cfg(unix)]
    {
        let (mut child, job) = start_exec(&env, &["exec", &alias, cmd::SLEEP]).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let sent = Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        let code = tokio::task::spawn_blocking(move || {
            let deadline = Instant::now() + Duration::from_secs(40);
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status.code();
                }
                assert!(Instant::now() < deadline, "spawn exec did not end");
                std::thread::sleep(Duration::from_millis(100));
            }
        })
        .await
        .unwrap();
        assert_eq!(code, Some(1));
        assert_eq!(job_status(&db, &job).await, "cancelled");
    }

    // Megabytes of non-English text, as Claude runs a long job: detached,
    // waited for, then read in full and in parts.
    let (code, out, err) = cli(
        &env,
        &[
            "--json",
            "exec",
            "--detach",
            "--timeout",
            "600",
            &alias,
            cmd::BIG,
        ],
    )
    .await;
    assert_eq!(code, 0, "{err}");
    let job = json(&out)["job_id"].as_str().unwrap().to_owned();
    let (code, out, err) = cli(&env, &["--json", "job", "wait", &job, "--timeout", "540"]).await;
    assert_eq!(code, 0, "{out}{err}");
    let result = &json(&out)["results"][0];
    assert_eq!(result["status"], "ok");
    assert_eq!(result["truncated"], false);
    let bytes = result["stdout_bytes"].as_u64().unwrap();
    assert!(bytes > 4_000_000, "only {bytes} bytes");
    assert_eq!(
        result["stdout_tail"].as_str().unwrap().lines().last(),
        Some(big_line(LINES).as_str())
    );
    let (code, out, err) = cli(&env, &["job", "output", &job]).await;
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.len() as u64, bytes);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), LINES);
    for (at, line) in lines.iter().enumerate() {
        assert_eq!(*line, big_line(at + 1), "line {}", at + 1);
    }
    let (_, out, _) = cli(&env, &["job", "output", &job, "--tail", "2"]).await;
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        [big_line(LINES - 1), big_line(LINES)]
    );
    let (_, out, _) = cli(&env, &["job", "output", &job, "--lines", "31415-31416"]).await;
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        [big_line(31_415), big_line(31_416)]
    );
    let (_, out, _) = cli(&env, &["job", "output", &job, "--grep", "line 27182 "]).await;
    assert_eq!(out.trim_end(), format!("27182:{}", big_line(27_182)));
    let (_, out, _) = cli(&env, &["job", "output", &job, "--stderr"]).await;
    assert_eq!(out.trim_end(), "done \u{e9}crit");

    // Offline: exit 5.
    let _ = stop.send(());
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let (code, out, _) = cli(&env, &["--json", "exec", &alias, cmd::ECHO]).await;
        if code == 5 {
            assert_eq!(json(&out)["error"]["code"], "node_offline");
            break;
        }
        assert!(Instant::now() < deadline, "node never went offline");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}
