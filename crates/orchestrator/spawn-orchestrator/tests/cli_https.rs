//! The real `spawn` program against an in-process control service over HTTPS:
//! key pinning, bearer tokens, the S3 commands, `--json` output and exit
//! codes.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{net::SocketAddr, process::Command, sync::Arc};

use metrics_exporter_prometheus::PrometheusBuilder;
use serde_json::Value;
use spawn_core::identity::NodeIdentity;
use spawn_orch_kernel::{Db, EventBus, SystemClock};
use spawn_orch_registry::{Enrolment, IssueApiToken, Registry, Role, Scope, Secret};
use spawn_orch_web::{WebConfig, WebState, router};
use spawn_orchestrator::{https, migrations};

struct Server {
    _dir: tempfile::TempDir,
    url: String,
    fingerprint: String,
    registry: Registry,
}

async fn start() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
    db.migrate(migrations()).await.unwrap();
    let registry = Registry::new(db, Arc::new(SystemClock), EventBus::new());
    let metrics = PrometheusBuilder::new().build_recorder().handle();
    let (app, _upkeep) = router(
        WebState::new(metrics, Vec::new(), registry.clone()),
        &WebConfig::default(),
    )
    .unwrap();

    let identity = NodeIdentity::generate().unwrap();
    let tcp = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let addr = tcp.local_addr().unwrap();
    let tls = spawn_core::tls::https_server_config(&identity).unwrap();
    tokio::spawn(https::serve(tcp, tls, app, std::future::pending()));
    Server {
        _dir: dir,
        url: format!("https://{addr}"),
        fingerprint: identity.fingerprint().to_string(),
        registry,
    }
}

async fn token(registry: &Registry, user: &str, role: Role, scopes: Option<Vec<Scope>>) -> String {
    registry
        .issue_api_token(IssueApiToken {
            user: user.into(),
            role,
            scopes,
            ttl: None,
        })
        .await
        .unwrap()
        .secret
        .expose()
        .to_owned()
}

/// Runs `spawn --json <args>` on a blocking thread; returns (exit code, stdout JSON).
async fn spawn_cli(env: &[(&str, &str)], args: &[&str]) -> (i32, Value) {
    let env: Vec<(String, String)> = env
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    tokio::task::spawn_blocking(move || {
        // An empty settings folder, so this machine's client.conf (if Spawn
        // Control is installed here) never leaks into the test.
        let settings = tempfile::tempdir().unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_spawn"))
            .env_remove("SPAWN_URL")
            .env_remove("SPAWN_FINGERPRINT")
            .env_remove("SPAWN_TOKEN")
            .env("APPDATA", settings.path())
            .env("XDG_CONFIG_HOME", settings.path())
            .envs(env)
            .arg("--json")
            .args(&args)
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        (
            output.status.code().unwrap(),
            serde_json::from_str(stdout.trim()).unwrap_or(Value::Null),
        )
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn admin_enrols_lists_and_approves_over_pinned_https() {
    let server = start().await;
    let admin = token(
        &server.registry,
        "alex",
        Role::Admin,
        Some(Scope::ALL.to_vec()),
    )
    .await;
    let env = [
        ("SPAWN_URL", server.url.as_str()),
        ("SPAWN_FINGERPRINT", server.fingerprint.as_str()),
        ("SPAWN_TOKEN", admin.as_str()),
    ];

    let (code, me) = spawn_cli(&env, &["whoami"]).await;
    assert_eq!(code, 0, "{me}");
    assert_eq!(me["user"], "alex");
    assert_eq!(me["role"], "admin");

    let (code, created) = spawn_cli(&env, &["enroll-token", "--ttl", "1h"]).await;
    assert_eq!(code, 0, "{created}");
    assert_eq!(created["prefilled"], false);
    let enroll = created["token"].as_str().unwrap().to_owned();

    let node_id = server
        .registry
        .enroll(Enrolment {
            token: Secret::new(enroll),
            public_key: [9; 32],
            hw_fp: [0; 32],
            hostname: "build-01".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            agent_ver: "0.1.0".into(),
        })
        .await
        .unwrap()
        .node_id;

    let (code, pending) = spawn_cli(&env, &["node", "pending"]).await;
    assert_eq!(code, 0);
    assert_eq!(pending["nodes"][0]["node_id"], node_id.as_str());
    assert_eq!(pending["nodes"][0]["hostname"], "build-01");

    let (code, node) = spawn_cli(
        &env,
        &[
            "node",
            "approve",
            &node_id,
            "--name",
            "BUILD 01",
            "--device-type",
            "server",
            "--purpose",
            "dev",
            "--tag",
            "rack=a3",
            "--reason",
            "cli test",
        ],
    )
    .await;
    assert_eq!(code, 0, "{node}");
    assert_eq!(node["status"], "active");
    assert_eq!(node["alias"], "build-01");
    assert_eq!(node["tags"]["rack"], "a3");
    assert_eq!(node["tags"]["os"], "linux");

    // Approving twice is a conflict (exit 1); an unknown device type is a
    // validation error (exit 2).
    let (code, err) = spawn_cli(
        &env,
        &[
            "node",
            "approve",
            &node_id,
            "--name",
            "X",
            "--device-type",
            "server",
            "--purpose",
            "dev",
            "--reason",
            "again",
        ],
    )
    .await;
    assert_eq!((code, err["error"]["code"].as_str()), (1, Some("conflict")));
    let (code, err) = spawn_cli(
        &env,
        &[
            "enroll-token",
            "--name",
            "X",
            "--device-type",
            "toaster",
            "--purpose",
            "dev",
        ],
    )
    .await;
    assert_eq!(
        (code, err["error"]["code"].as_str()),
        (2, Some("validation_failed"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cli_refuses_a_wrong_key_and_reports_missing_settings() {
    let server = start().await;
    let tech = token(&server.registry, "tech", Role::Technician, None).await;
    let impostor = NodeIdentity::generate().unwrap().fingerprint().to_string();

    // Wrong pinned key: the TLS handshake fails before the token is sent.
    let (code, err) = spawn_cli(
        &[
            ("SPAWN_URL", server.url.as_str()),
            ("SPAWN_FINGERPRINT", impostor.as_str()),
            ("SPAWN_TOKEN", tech.as_str()),
        ],
        &["whoami"],
    )
    .await;
    assert_eq!(
        (code, err["error"]["code"].as_str()),
        (1, Some("unavailable"))
    );
    assert!(!err.to_string().contains(&tech));

    // A technician cannot approve or deny (human-only scope).
    let env = [
        ("SPAWN_URL", server.url.as_str()),
        ("SPAWN_FINGERPRINT", server.fingerprint.as_str()),
        ("SPAWN_TOKEN", tech.as_str()),
    ];
    let (code, err) = spawn_cli(&env, &["node", "deny", "n_00000000", "--reason", "x"]).await;
    assert_eq!(
        (code, err["error"]["code"].as_str()),
        (1, Some("forbidden"))
    );

    // Missing settings and plain http are usage errors.
    let (code, _) = spawn_cli(&env[..2], &["whoami"]).await;
    assert_eq!(code, 2, "missing SPAWN_TOKEN");
    let (code, _) = spawn_cli(&[env[0], env[2]], &["whoami"]).await;
    assert_eq!(code, 2, "missing SPAWN_FINGERPRINT");
    let http = server.url.replace("https://", "http://");
    let (code, _) = spawn_cli(&[("SPAWN_URL", http.as_str()), env[1], env[2]], &["whoami"]).await;
    assert_eq!(code, 2, "plain http");
    let (code, err) = spawn_cli(&env, &["node", "approve", "../whoami", "--reason", "x"]).await;
    assert_eq!(
        (code, err["error"]["code"].as_str()),
        (2, Some("validation_failed"))
    );
}
