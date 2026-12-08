//! `spawn-orchestrator admin …` through the real binary: bootstrap a token,
//! use it, revoke it, add a site; JSON output and exit codes.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{path::Path, process::Command, sync::Arc};

use serde_json::Value;
use spawn_orch_kernel::{Db, EventBus, SystemClock};
use spawn_orch_registry::Registry;
use spawn_orchestrator::migrations;

fn admin(data_dir: &Path, args: &[&str]) -> (i32, Value, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_spawn-orchestrator"))
        .arg("--data-dir")
        .arg(data_dir)
        .arg("admin")
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let json = serde_json::from_str(stdout.trim()).unwrap_or(Value::Null);
    (
        output.status.code().unwrap(),
        json,
        String::from_utf8(output.stderr).unwrap(),
    )
}

async fn registry(data_dir: &Path) -> Registry {
    let db = Db::open(&data_dir.join("spawn.db")).await.unwrap();
    db.migrate(migrations()).await.unwrap();
    Registry::new(db, Arc::new(SystemClock), EventBus::new())
}

#[tokio::test(flavor = "multi_thread")]
async fn bootstrap_use_and_revoke_a_token() {
    let dir = tempfile::tempdir().unwrap();
    let (code, issued, stderr) = admin(
        dir.path(),
        &[
            "create-token",
            "--user",
            "alex",
            "--role",
            "admin",
            "--scope",
            "node:read",
            "--scope",
            "node:approve",
            "--ttl",
            "1d",
        ],
    );
    assert_eq!(code, 0, "{stderr}");
    let token = issued["token"].as_str().unwrap();
    assert!(token.starts_with("st_"));
    assert_eq!(issued["role"], "admin");
    assert_eq!(
        issued["scopes"],
        serde_json::json!(["node:read", "node:approve"])
    );
    assert!(issued["expires_at"].is_i64());

    let registry = registry(dir.path()).await;
    let principal = registry.authenticate(token).await.unwrap();
    assert_eq!(principal.user(), "alex");

    let token_id = issued["token_id"].as_str().unwrap();
    let (code, revoked, _) = admin(dir.path(), &["revoke-token", token_id, "--reason", "test"]);
    assert_eq!(code, 0);
    assert_eq!(revoked["token_id"], token_id);
    assert!(registry.authenticate(token).await.is_err());

    // Revoking twice conflicts; a reason is mandatory.
    let (code, err, _) = admin(dir.path(), &["revoke-token", token_id, "--reason", "again"]);
    assert_eq!((code, err["error"]["code"].as_str()), (1, Some("conflict")));
    let (code, _, _) = admin(dir.path(), &["revoke-token", token_id]);
    assert_eq!(code, 2, "clap refuses a missing --reason");
}

#[tokio::test(flavor = "multi_thread")]
async fn tokens_never_exceed_the_role_and_default_to_safe_scopes() {
    let dir = tempfile::tempdir().unwrap();
    let (code, err, _) = admin(
        dir.path(),
        &[
            "create-token",
            "--user",
            "tech",
            "--role",
            "technician",
            "--scope",
            "node:approve",
        ],
    );
    assert_eq!(
        (code, err["error"]["code"].as_str()),
        (2, Some("validation_failed"))
    );

    let (code, issued, _) = admin(
        dir.path(),
        &[
            "create-token",
            "--user",
            "tech",
            "--role",
            "technician",
            "--ttl",
            "never",
        ],
    );
    assert_eq!(code, 0);
    assert_eq!(
        issued["scopes"],
        serde_json::json!(["node:read", "node:enroll"])
    );
    assert!(issued["expires_at"].is_null());

    let (code, _, stderr) = admin(
        dir.path(),
        &["create-token", "--user", "x", "--role", "boss"],
    );
    assert_eq!(code, 2, "{stderr}");
    let (code, _, _) = admin(
        dir.path(),
        &[
            "create-token",
            "--user",
            "x",
            "--role",
            "viewer",
            "--ttl",
            "5",
        ],
    );
    assert_eq!(code, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn sites_are_added_once() {
    let dir = tempfile::tempdir().unwrap();
    let (code, site, _) = admin(dir.path(), &["add-site", "lusaka-hq", "Lusaka HQ"]);
    assert_eq!(code, 0);
    assert_eq!(site["site_id"], "lusaka-hq");
    let (code, err, _) = admin(dir.path(), &["add-site", "lusaka-hq", "Other"]);
    assert_eq!((code, err["error"]["code"].as_str()), (1, Some("conflict")));
}
