//! GUARD G3 (token part, API surface): a token appears in exactly one API
//! response, the one that creates it. No response, error envelope, header or
//! request log ever repeats a token, including one the client sent
//! (SPAWN.md §7; PLAN.md §7). Storage and log checks for the registry are in
//! `crates/orchestrator/spawn-orch-registry/tests/g3_tokens.rs`.
//!
//! RELEASE-BLOCKING and OWNED BY THE USER (AGENT.md §3.1). Do not modify this
//! file, or loosen any rule in it, without the user's explicit sign-off.

#![allow(
    clippy::unwrap_used,
    reason = "guard test; a panic is the desired failure mode"
)]

use std::{
    io::Write,
    net::SocketAddr,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, header},
};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use serde_json::{Value, json};
use spawn_orch_kernel::{Db, EventBus, ManualClock, Timestamp};
use spawn_orch_registry::{Enrolment, IssueApiToken, Registry, Role, Scope, Secret};
use spawn_orch_web::{WebConfig, WebState, router};
use tower::ServiceExt;

fn metrics_handle() -> PrometheusHandle {
    static HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();
    HANDLE
        .get_or_init(|| {
            let recorder = PrometheusBuilder::new().build_recorder();
            let handle = recorder.handle();
            metrics::set_global_recorder(recorder).expect("recorder installed once");
            handle
        })
        .clone()
}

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

/// Everything a response exposes: status line, every header, and the body.
async fn call(app: &Router, method: Method, uri: &str, auth: &str, body: Option<String>) -> String {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, auth);
    if body.is_some() {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    let mut request = request
        .body(body.map_or_else(Body::empty, Body::from))
        .unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([192, 0, 2, 10], 40_000))));
    let response = app.clone().oneshot(request).await.unwrap();
    let mut seen = format!("{}\n", response.status());
    for (name, value) in response.headers() {
        seen.push_str(&format!(
            "{name}: {}\n",
            String::from_utf8_lossy(value.as_bytes())
        ));
    }
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    seen.push_str(&String::from_utf8_lossy(&bytes));
    seen
}

fn occurrences(haystack: &str, secret: &str) -> usize {
    haystack.matches(secret).count()
}

#[tokio::test]
async fn tokens_appear_only_in_their_creation_response() {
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
    let registry = Registry::new(
        db,
        Arc::new(ManualClock::new(Timestamp(1_765_065_600))),
        EventBus::new(),
    );
    let (app, _upkeep) = router(
        WebState::new(metrics_handle(), Vec::new(), registry.clone()),
        &WebConfig::default(),
    )
    .unwrap();
    let admin = registry
        .issue_api_token(IssueApiToken {
            user: "g3-admin".into(),
            role: Role::Admin,
            scopes: Some(vec![Scope::NodeRead, Scope::NodeEnroll, Scope::NodeApprove]),
            ttl: Some(Duration::from_secs(3600)),
        })
        .await
        .unwrap();
    let api_token = admin.secret.expose().to_owned();
    let auth = format!("Bearer {api_token}");

    // 1. The creation response carries the new enrolment token exactly once.
    let created = call(
        &app,
        Method::POST,
        "/api/v1/enroll-tokens",
        &auth,
        Some(json!({ "ttl_s": 600 }).to_string()),
    )
    .await;
    let body: Value = serde_json::from_str(created.rsplit('\n').next().unwrap()).unwrap();
    let enroll_token = body["token"].as_str().unwrap().to_owned();
    assert!(enroll_token.starts_with("se_"));
    assert_eq!(
        occurrences(&created, &enroll_token),
        1,
        "GUARD G3: the creation response must carry the token exactly once"
    );

    // Use it, so a pending node exists to list and refer to.
    let node_id = registry
        .enroll(Enrolment {
            token: Secret::new(enroll_token.clone()),
            public_key: [7; 32],
            hw_fp: [0xAA; 32],
            hostname: "g3-host".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            agent_ver: "0.1.0".into(),
        })
        .await
        .unwrap()
        .node_id;

    // 2. Nothing else ever repeats a token: normal responses, errors, and
    //    requests that smuggle a token into fields or broken JSON.
    let approve = format!("/api/v1/nodes/{node_id}/approve");
    // Each body is invalid; error messages name fields and never echo values.
    let t = enroll_token.as_str();
    let smuggled = [
        // `reason` is missing (mandatory for approve).
        json!({ "display_name": t, "device_type": "laptop", "purpose": "dev" }),
        // Unknown device type, purpose and site.
        json!({ "display_name": "X", "device_type": t, "purpose": "dev", "reason": "r" }),
        json!({ "display_name": "X", "device_type": "laptop", "purpose": t, "reason": "r" }),
        json!({ "display_name": "X", "device_type": "laptop", "purpose": "dev", "site_id": t, "reason": "r" }),
        // `os` is a reserved tag: the orchestrator sets it (SPAWN.md §5).
        json!({ "display_name": "X", "device_type": "laptop", "purpose": "dev", "reason": "r", "tags": { "os": t } }),
        // Wrong type elsewhere; the token rides along in `reason`.
        json!({ "display_name": 5, "reason": t }),
    ];
    let mut later = String::new();
    later += &call(&app, Method::GET, "/api/v1/whoami", &auth, None).await;
    later += &call(&app, Method::GET, "/api/v1/nodes/pending", &auth, None).await;
    for body in &smuggled {
        later += &call(&app, Method::POST, &approve, &auth, Some(body.to_string())).await;
    }
    later += &call(
        &app,
        Method::POST,
        &approve,
        &auth,
        Some(format!("{{\"reason\": \"{enroll_token}")),
    )
    .await;
    later += &call(
        &app,
        Method::POST,
        "/api/v1/enroll-tokens",
        &auth,
        Some(json!({ "ttl_s": t }).to_string()),
    )
    .await;
    // A wrong bearer token is never echoed either.
    let wrong = format!("st_{}", "ab".repeat(32));
    later += &call(
        &app,
        Method::GET,
        "/api/v1/whoami",
        &format!("Bearer {wrong}"),
        None,
    )
    .await;
    let unknown_enroll = format!("Bearer {enroll_token}");
    later += &call(&app, Method::GET, "/api/v1/whoami", &unknown_enroll, None).await;

    for secret in [&enroll_token, &api_token, &wrong] {
        assert_eq!(
            occurrences(&later, secret),
            0,
            "GUARD G3: a token was repeated in a later response"
        );
    }

    // 3. Request logs never carry the Authorization header or token values.
    let logged = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(!logged.is_empty(), "GUARD G3: log capture is not working");
    for secret in [&enroll_token, &api_token, &wrong] {
        assert_eq!(
            occurrences(&logged, secret),
            0,
            "GUARD G3: a token was logged"
        );
    }
}
