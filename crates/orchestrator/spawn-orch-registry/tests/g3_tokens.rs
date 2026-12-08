//! GUARD G3 (token part, storage and logs): enrolment and API tokens never
//! appear at rest, in logs, in audit rows or in `Debug` output. Only their
//! SHA-256 hashes are stored (SPAWN.md §7; PLAN.md §7). The key-file part is
//! `crates/spawn-core/tests/g3_key_file.rs`, and the API-response part is
//! `crates/orchestrator/spawn-orch-web/tests/g3_api_responses.rs`.
//!
//! RELEASE-BLOCKING and OWNED BY THE USER (AGENT.md §3.1). Do not modify this
//! file, or loosen any rule in it, without the user's explicit sign-off.

#![allow(
    clippy::unwrap_used,
    reason = "guard test; a panic is the desired failure mode"
)]

use std::{
    io::Write,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use sha2::{Digest as _, Sha256};
use spawn_orch_kernel::{Db, EventBus, ManualClock, Timestamp};
use spawn_orch_registry::{
    Connect, Enrolment, IssueApiToken, NewEnrollToken, Prefill, Registry, Role, Scope, Secret,
};

/// Captures everything logged at any level, as text.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Logs {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

fn assert_absent(haystack: &[u8], secret: &str, place: &str) {
    assert!(
        !haystack
            .windows(secret.len())
            .any(|window| window == secret.as_bytes()),
        "GUARD G3: a token appears in {place}"
    );
}

/// Every byte the store has written: the database, WAL and shared-memory files.
fn store_bytes(dir: &Path) -> Vec<u8> {
    let mut bytes = Vec::new();
    for name in ["spawn.db", "spawn.db-wal", "spawn.db-shm"] {
        if let Ok(content) = std::fs::read(dir.join(name)) {
            bytes.extend(content);
        }
    }
    bytes
}

/// Runs the whole token lifecycle, including failures, with every log
/// captured, then checks that no token leaked anywhere.
#[tokio::test]
async fn tokens_never_reach_the_store_logs_audit_or_debug_output() {
    let logs = Logs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
    db.migrate([
        spawn_orch_audit::migrator(),
        spawn_orch_registry::migrator(),
    ])
    .await
    .unwrap();
    let clock = ManualClock::new(Timestamp(1_765_065_600));
    let registry = Registry::new(db.clone(), Arc::new(clock.clone()), EventBus::new());

    // API tokens: issue, authenticate, fail to authenticate.
    let api = registry
        .issue_api_token(IssueApiToken {
            user: "g3-admin".into(),
            role: Role::Admin,
            scopes: Some(vec![Scope::NodeRead, Scope::NodeEnroll, Scope::NodeApprove]),
            ttl: Some(Duration::from_secs(600)),
        })
        .await
        .unwrap();
    let admin = registry.authenticate(api.secret.expose()).await.unwrap();
    let wrong = format!("{}0", api.secret.expose());
    assert!(registry.authenticate(&wrong).await.is_err());
    // Well-formed tokens that fail *after* the lookup: unknown and revoked
    // (the malformed one above is refused before any lookup).
    let unknown = format!("st_{}", "ab".repeat(32));
    assert!(registry.authenticate(&unknown).await.is_err());
    let revoked = registry
        .issue_api_token(IssueApiToken {
            user: "g3-admin".into(),
            role: Role::Admin,
            scopes: None,
            ttl: None,
        })
        .await
        .unwrap();
    registry
        .revoke_api_token(&revoked.token_id, "g3 test")
        .await
        .unwrap();
    assert!(
        registry
            .authenticate(revoked.secret.expose())
            .await
            .is_err()
    );

    // Enrolment tokens: one used successfully, one reused, one expired.
    let issue = |prefilled: bool| {
        let registry = registry.clone();
        let admin = admin.clone();
        async move {
            registry
                .create_enroll_token(
                    &admin,
                    NewEnrollToken {
                        ttl: Duration::from_secs(60),
                        prefill: prefilled.then(|| Prefill {
                            display_name: "G3 LAPTOP".into(),
                            alias: None,
                            owner: None,
                            role: None,
                            site_id: None,
                            device_type: "laptop".into(),
                            purpose: "dev".into(),
                            tags: Default::default(),
                        }),
                        reason: None,
                    },
                )
                .await
                .unwrap()
        }
    };
    let used = issue(true).await;
    let expired = issue(false).await;
    let enrolment = |token: &Secret, key: u8| Enrolment {
        token: Secret::new(token.expose().to_owned()),
        public_key: [key; 32],
        hw_fp: [0xAA; 32],
        hostname: "g3-host".into(),
        os: "linux".into(),
        arch: "x86_64".into(),
        agent_ver: "0.1.0".into(),
    };
    registry.enroll(enrolment(&used.secret, 1)).await.unwrap();
    assert!(registry.enroll(enrolment(&used.secret, 2)).await.is_err());
    clock.advance(Duration::from_secs(120));
    assert!(
        registry
            .enroll(enrolment(&expired.secret, 3))
            .await
            .is_err()
    );
    let connect = Connect {
        hw_fp: [0xBB; 32],
        os: "linux".into(),
        arch: "x86_64".into(),
        agent_ver: "0.1.0".into(),
    };
    registry.admit(&[1; 32], &connect).await.unwrap();
    // The API token has expired by now as well.
    clock.advance(Duration::from_secs(600));
    assert!(registry.authenticate(api.secret.expose()).await.is_err());

    let secrets = [
        api.secret.expose().to_owned(),
        used.secret.expose().to_owned(),
        expired.secret.expose().to_owned(),
        revoked.secret.expose().to_owned(),
        unknown,
    ];

    // Only the hash is stored, and it is exactly SHA-256 of the token.
    let stored: Vec<u8> =
        sqlx::query_scalar("SELECT token_hash FROM api_tokens WHERE token_id = ?")
            .bind(&api.token_id)
            .fetch_one(db.reader())
            .await
            .unwrap();
    assert_eq!(stored, Sha256::digest(secrets[0].as_bytes()).to_vec());
    let stored: Vec<u8> =
        sqlx::query_scalar("SELECT token_hash FROM enroll_tokens WHERE token_id = ?")
            .bind(&used.token_id)
            .fetch_one(db.reader())
            .await
            .unwrap();
    assert_eq!(stored, Sha256::digest(secrets[1].as_bytes()).to_vec());

    // Nowhere at rest (every table, audit included, plus the WAL), in the
    // logs, or in Debug output of anything that carried a token.
    db.close().await;
    let at_rest = store_bytes(dir.path());
    let logged = logs.text();
    let debug = format!(
        "{api:?} {admin:?} {used:?} {expired:?} {revoked:?} {:?}",
        enrolment(&used.secret, 9)
    );
    assert!(!logged.is_empty(), "GUARD G3: log capture is not working");
    for secret in &secrets {
        assert_absent(&at_rest, secret, "the database files");
        assert_absent(logged.as_bytes(), secret, "the logs");
        assert_absent(debug.as_bytes(), secret, "Debug output");
    }
}

/// Tokens carry 256 bits of randomness, are never repeated, and have the
/// documented prefixes (so secret scanners can recognise them).
#[tokio::test]
async fn tokens_are_unique_high_entropy_and_prefixed() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
    db.migrate([
        spawn_orch_audit::migrator(),
        spawn_orch_registry::migrator(),
    ])
    .await
    .unwrap();
    let registry = Registry::new(
        db,
        Arc::new(ManualClock::new(Timestamp(1_765_065_600))),
        EventBus::new(),
    );
    let mut seen = std::collections::BTreeSet::new();
    for i in 0..20 {
        let issued = registry
            .issue_api_token(IssueApiToken {
                user: format!("g3-user-{i}"),
                role: Role::Viewer,
                scopes: None,
                ttl: None,
            })
            .await
            .unwrap();
        let token = issued.secret.expose();
        let hex = token
            .strip_prefix("st_")
            .expect("GUARD G3: API token prefix");
        assert_eq!(hex.len(), 64, "GUARD G3: API token is not 256 bits");
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(seen.insert(token.to_owned()), "GUARD G3: repeated token");
    }
}
