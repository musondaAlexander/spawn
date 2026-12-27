//! A control machine that finds, checks and installs a new version, with a
//! release served on this computer. Running the setup is replaced: it only
//! leaves a mark, so nothing is installed here.
//!
//! Draft for the user's review (AGENT.md §3.3), like the agent's test.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{path::Path, time::Duration};

use sha2::{Digest, Sha256};
use spawn_core::{
    identity::NodeIdentity,
    update::{self, Edition, Source},
};
use spawn_orch_web::{UpdateStage, UpdateView, Updates};
use spawn_orchestrator::updates::ControlUpdates;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PROGRAM: &[u8] = b"the new control setup";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Serves version 99.0.0 signed with `key`, whose setup file is `served`.
async fn release(key: &NodeIdentity, served: &'static [u8]) -> String {
    let name = update::setup_file(Edition::Controller);
    let (sha256, size) = (hex(&Sha256::digest(PROGRAM)), PROGRAM.len());
    let manifest = format!("version 99.0.0\nfile {sha256} {size} {name}\n");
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

async fn until(updates: &ControlUpdates, done: impl Fn(&UpdateView) -> bool) -> UpdateView {
    for _ in 0..200 {
        let view = updates.view();
        if done(&view) {
            return view;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("it stayed {:?}", updates.view());
}

fn failed(view: &UpdateView) -> bool {
    matches!(view.stage, UpdateStage::Failed(_))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_control_setup_runs_only_if_it_was_released() {
    let key = NodeIdentity::generate().unwrap();
    for (served, runs) in [(PROGRAM, true), (b"the bad control setup", false)] {
        let dir = tempfile::tempdir().unwrap();
        let source = Source::of(&release(&key, served).await, key.public_key());
        let updates = ControlUpdates::start(source, dir.path(), leave_a_mark);
        // Nothing was found yet, so there is nothing to install.
        updates.install();
        assert_eq!(updates.view(), UpdateView::default());
        updates.look();
        let found = until(&updates, |view| view.version.is_some()).await;
        assert_eq!(found.version.as_deref(), Some("99.0.0"));
        assert!(!dir.path().join("update").exists(), "only when told to");
        updates.install();
        let mark = dir.path().join("update").join("was-run");
        if runs {
            until(&updates, |view| view.stage == UpdateStage::Installing).await;
            assert_eq!(std::fs::read(mark).unwrap(), PROGRAM);
        } else {
            until(&updates, failed).await;
            assert!(!mark.exists());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_release_of_somebody_else_is_not_offered() {
    let (key, thief) = (
        NodeIdentity::generate().unwrap(),
        NodeIdentity::generate().unwrap(),
    );
    let dir = tempfile::tempdir().unwrap();
    let source = Source::of(&release(&thief, PROGRAM).await, key.public_key());
    let updates = ControlUpdates::start(source, dir.path(), leave_a_mark);
    updates.look();
    let view = until(&updates, failed).await;
    assert_eq!(view.version, None);
    updates.install();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!dir.path().join("update").exists());
}
