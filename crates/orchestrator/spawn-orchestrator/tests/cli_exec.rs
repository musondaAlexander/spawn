//! The real `spawn` program against the real control service (in-process)
//! and a real agent: `ls`, `info`, `exec` with live output, `--json`, exit
//! codes, and Ctrl-C (a dropped connection) cancelling the job on the node.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{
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
}
#[cfg(not(windows))]
mod cmd {
    pub const ECHO: &str = "echo 'hello from the node'";
    pub const FAIL: &str = "echo 'about to fail'; exit 7";
    pub const SLEEP: &str = "sleep 120";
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

    // Ctrl-C: the CLI dies, the job is cancelled on the node.
    let mut child = Command::new(env!("CARGO_BIN_EXE_spawn"))
        .env_remove("SPAWN_TOKEN")
        .env("APPDATA", env.settings.path())
        .env("XDG_CONFIG_HOME", env.settings.path())
        .envs(env.vars.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .args(["exec", &alias, cmd::SLEEP])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    child.kill().unwrap();
    let _ = child.wait();
    let db = spawn_orch_kernel::Db::open(&data.path().join("spawn.db"))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let status: Option<String> = sqlx::query_scalar(
            "SELECT r.status FROM job_results r JOIN jobs j ON j.job_id = r.job_id \
             WHERE j.command LIKE '%Sleep%' OR j.command LIKE '%sleep%'",
        )
        .fetch_optional(db.reader())
        .await
        .unwrap();
        if status.as_deref() == Some("cancelled") {
            break;
        }
        assert!(Instant::now() < deadline, "job not cancelled: {status:?}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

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
