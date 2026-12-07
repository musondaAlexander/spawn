//! Router behaviour: probes, metrics, and the error envelope on every error path.

#![allow(
    clippy::unwrap_used,
    reason = "test helpers; a panic is the desired failure mode"
)]

use std::{
    net::SocketAddr,
    sync::{Arc, OnceLock},
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{HeaderMap, Method, Request, StatusCode},
};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use serde_json::{Value, json};
use spawn_orch_web::{BuildError, ReadinessCheck, WebConfig, WebState, router};
use tower::ServiceExt;

/// The metrics recorder is process-global; install it once for all tests.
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

fn app_with(config: &WebConfig, checks: Vec<Arc<dyn ReadinessCheck>>) -> Router {
    let (router, _upkeep) = router(WebState::new(metrics_handle(), checks), config).unwrap();
    router
}

fn app() -> Router {
    app_with(&WebConfig::default(), Vec::new())
}

async fn send(app: &Router, method: Method, uri: &str) -> (StatusCode, HeaderMap, Value, String) {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([192, 0, 2, 10], 40_000))));
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let json = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, headers, json, text)
}

fn request_id(headers: &HeaderMap) -> String {
    headers
        .get("x-request-id")
        .expect("x-request-id header")
        .to_str()
        .unwrap()
        .to_owned()
}

struct FailingCheck;

impl ReadinessCheck for FailingCheck {
    fn name(&self) -> &'static str {
        "database"
    }
    fn status(&self) -> Result<(), String> {
        Err("cannot open /var/lib/spawn/secret.db: password rejected".to_owned())
    }
}

#[tokio::test]
async fn healthz_is_ok_and_carries_a_request_id() {
    let (status, headers, body, _) = send(&app(), Method::GET, "/healthz").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"status": "ok"}));
    assert!(!request_id(&headers).is_empty());
}

#[tokio::test]
async fn readyz_is_ready_when_all_checks_pass() {
    let (status, _, body, _) = send(&app(), Method::GET, "/readyz").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"status": "ready"}));
}

#[tokio::test]
async fn readyz_lists_failing_check_names_but_never_reasons() {
    let app = app_with(&WebConfig::default(), vec![Arc::new(FailingCheck)]);
    let (status, headers, body, text) = send(&app, Method::GET, "/readyz").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"]["code"], "unavailable");
    assert_eq!(body["error"]["details"]["failing"], json!(["database"]));
    assert_eq!(body["error"]["request_id"], request_id(&headers));
    assert!(!text.contains("password"), "reason leaked: {text}");
    assert!(!text.contains("secret.db"), "reason leaked: {text}");
}

#[tokio::test]
async fn unknown_route_returns_not_found_envelope_with_request_id() {
    let (status, headers, body, _) = send(&app(), Method::GET, "/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"error": {
            "code": "not_found",
            "message": "no such route",
            "request_id": request_id(&headers)
        }})
    );
}

#[tokio::test]
async fn wrong_method_returns_method_not_allowed_envelope() {
    let (status, _, body, _) = send(&app(), Method::POST, "/healthz").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body["error"]["code"], "method_not_allowed");
}

#[tokio::test]
async fn api_rate_limit_returns_rate_limited_envelope() {
    let config = WebConfig {
        api_replenish: Duration::from_secs(60),
        api_burst: 2,
    };
    let app = app_with(&config, Vec::new());
    for _ in 0..2 {
        let (status, _, _, _) = send(&app, Method::GET, "/api/v1/anything").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let (status, headers, body, _) = send(&app, Method::GET, "/api/v1/anything").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["error"]["code"], "rate_limited");
    assert!(body["error"]["details"]["retry_after_s"].is_u64());
    assert_eq!(body["error"]["request_id"], request_id(&headers));
    assert!(headers.contains_key("retry-after"));
}

#[tokio::test]
async fn probes_are_not_rate_limited() {
    let config = WebConfig {
        api_replenish: Duration::from_secs(60),
        api_burst: 1,
    };
    let app = app_with(&config, Vec::new());
    for _ in 0..5 {
        let (status, _, _, _) = send(&app, Method::GET, "/healthz").await;
        assert_eq!(status, StatusCode::OK);
    }
}

#[tokio::test]
async fn metrics_expose_http_counters_by_route_template() {
    let app = app();
    send(&app, Method::GET, "/healthz").await;
    let (status, headers, _, text) = send(&app, Method::GET, "/metrics").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/plain")
    );
    assert!(text.contains("spawn_http_requests_total"), "{text}");
    assert!(text.contains(r#"route="/healthz""#), "{text}");
}

#[test]
fn zero_rate_limit_is_rejected() {
    let config = WebConfig {
        api_replenish: Duration::from_secs(1),
        api_burst: 0,
    };
    let result = router(WebState::new(metrics_handle(), Vec::new()), &config);
    assert!(matches!(result, Err(BuildError::InvalidRateLimit)));
}
