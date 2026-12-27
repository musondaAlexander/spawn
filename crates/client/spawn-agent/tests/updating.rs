//! An agent that finds, checks and installs a new version, with a release
//! served on this computer. Running the setup is replaced: it only leaves a
//! mark, so nothing is installed here.
//!
//! Draft for the user's review (AGENT.md §3.3): "nothing runs that the
//! release key did not sign" is proposed as a guard.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{path::Path, sync::Arc, time::Duration};

use sha2::{Digest, Sha256};
use spawn_agent::{AgentConfig, Status, Updates, console};
use spawn_core::{
    identity::NodeIdentity,
    ipc::Address,
    net::Relays,
    update::{self, Edition, Source, Version},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::watch,
};

const PROGRAM: &[u8] = b"the new client setup";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Serves a release of `version`, signed with `key`, whose setup file is
/// `served`.
async fn release(key: &NodeIdentity, version: &str, served: &'static [u8]) -> String {
    let name = update::setup_file(Edition::Client);
    let sha256 = hex(&Sha256::digest(PROGRAM));
    let size = PROGRAM.len();
    let manifest = format!("version {version}\nfile {sha256} {size} {name}\n");
    let signature = hex(&key.sign(&[update::DOMAIN, manifest.as_bytes()].concat()).0);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 2048];
            let read = stream.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..read]).into_owned();
            let body: &[u8] = if request.contains(update::MANIFEST) {
                manifest.as_bytes()
            } else if request.contains(update::SIGNATURE) {
                signature.as_bytes()
            } else {
                served
            };
            let length = body.len();
            let head =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(body).await;
        }
    });
    url
}

/// In place of running the setup.
fn leave_a_mark(setup: &Path) -> std::io::Result<()> {
    std::fs::copy(setup, setup.with_file_name("was-run")).map(drop)
}

/// An agent of version 0.1.0 that updates from `url`; returns its channel.
fn agent(dir: &Path, url: &str, key: &NodeIdentity) -> Address {
    let mut config = AgentConfig::by_code(dir.join("node.key"));
    config.relays = Relays::Disabled;
    config.updates = Some(Updates {
        source: Source::of(url, key.public_key()),
        installed: Version(0, 1, 0),
        run: leave_a_mark,
    });
    let unique = dir.file_name().unwrap().to_string_lossy().into_owned();
    let window = if cfg!(windows) {
        Address::custom(&format!("spawn-test-update-{unique}"))
    } else {
        Address::custom(&dir.join("channel").display().to_string())
    };
    config.window = Some(window.clone());
    let (identity, _) = NodeIdentity::load_or_create(&config.key_file).unwrap();
    let (status, _) = watch::channel(Status::default());
    tokio::spawn(spawn_agent::run(
        config,
        Arc::new(identity),
        status,
        std::future::pending(),
    ));
    window
}

async fn try_to_update(window: &Address) -> Result<String, String> {
    for _ in 0..100 {
        match console::update_at(window).await {
            Err(message) if message.contains("not running") => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            done => return done,
        }
    }
    panic!("the agent never answered");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_version_is_checked_and_its_setup_runs() {
    let key = NodeIdentity::generate().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let url = release(&key, "0.2.0", PROGRAM).await;
    let window = agent(dir.path(), &url, &key);
    let done = try_to_update(&window).await.unwrap();
    assert_eq!(
        done,
        "Installing version 0.2.0. Spawn restarts in a moment."
    );
    let ran = std::fs::read(dir.path().join("update").join("was-run")).unwrap();
    assert_eq!(ran, PROGRAM);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_runs_that_was_not_released() {
    let key = NodeIdentity::generate().unwrap();
    let thief = NodeIdentity::generate().unwrap();
    let cases = [
        // Signed by somebody else.
        (release(&thief, "0.2.0", PROGRAM).await, "not a genuine"),
        // The list is genuine, the file is not (of the same length).
        (
            release(&key, "0.2.0", b"another client setup").await,
            "not a genuine",
        ),
        ("http://127.0.0.1:9".to_owned(), "cannot be reached"),
    ];
    for (url, words) in cases {
        let dir = tempfile::tempdir().unwrap();
        let window = agent(dir.path(), &url, &key);
        let refused = try_to_update(&window).await.unwrap_err();
        assert!(refused.contains(words), "{refused}");
        let left = dir.path().join("update");
        for file in ["was-run", "setup", "setup.exe"] {
            assert!(!left.join(file).exists(), "{file} after: {refused}");
        }
    }
    // An old release, genuine once, is no update.
    let dir = tempfile::tempdir().unwrap();
    let url = release(&key, "0.1.0", PROGRAM).await;
    let same = try_to_update(&agent(dir.path(), &url, &key)).await.unwrap();
    assert!(same.contains("is the newest"), "{same}");
    assert!(!dir.path().join("update").exists());
}
