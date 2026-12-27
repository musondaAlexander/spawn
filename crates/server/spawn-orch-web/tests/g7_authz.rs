//! GUARD G7 (S3 part): authorization on the HTTPS API (AGENT.md §3.2;
//! SPAWN.md §7; PLAN.md §7, C7). The S10 part adds step-up for approve, deny,
//! kill, revoke and rename.
//!
//! RELEASE-BLOCKING and OWNED BY THE USER (AGENT.md §3.1). Do not modify this
//! file, or loosen any rule in it, without the user's explicit sign-off.
//!
//! - Every `/api/v1` request needs a valid, unexpired, unrevoked token,
//!   including requests to routes that do not exist (authenticate, then route).
//! - Every route's forbidden cases get 403 `forbidden` and change nothing.
//! - Human-only scopes (`node:approve`, `node:revoke`) are never granted by
//!   default, so the technician/Claude credential can never approve or deny.
//! - A token's scopes are capped by its user's *current* role.
//! - S4: listing nodes needs `node:read`; running and cancelling commands
//!   need `node:exec`, which is in admins' and technicians' defaults but
//!   never viewers'. A forbidden exec creates no job and no audit row.
//! - MVP backbone: job history, one job and its output need `job:read`,
//!   which is in admins' and technicians' defaults but never viewers'
//!   (commands and output can contain passwords). A forbidden read writes
//!   no audit row, and authorisation is checked before the job is looked up.
//! - Tickets: reading them needs `job:read` (people write about private
//!   things), answering and closing `node:exec`; checked before the ticket
//!   is looked up. (Rows added with the user's sign-off, 2026-12-27.)

#![allow(
    clippy::unwrap_used,
    reason = "guard test; a panic is the desired failure mode"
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
    http::{Method, Request, StatusCode, header},
};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use serde_json::{Value, json};
use spawn_orch_kernel::{Db, EventBus, ManualClock, Timestamp};
use spawn_orch_registry::{
    Enrolment, IssueApiToken, NewEnrollToken, Registry, Role, Scope, Secret,
};
use spawn_orch_relay::Sessions;
use spawn_orch_scheduler::Scheduler;
use spawn_orch_tickets::Tickets;
use spawn_orch_web::{WebConfig, WebState, router};
use tower::ServiceExt;

const HUMAN_ONLY: [Scope; 2] = [Scope::NodeApprove, Scope::NodeRevoke];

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

/// A caller and the scopes this guard expects it to hold. The expectations
/// are written out here on purpose: changing role defaults must fail G7.
struct Caller {
    name: &'static str,
    token: String,
    scopes: &'static [Scope],
}

struct Api {
    _dir: tempfile::TempDir,
    db: Db,
    registry: Registry,
    app: Router,
    callers: Vec<Caller>,
    expired: String,
    revoked: String,
    next_key: u8,
}

impl Api {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
        db.migrate([
            spawn_orch_audit::migrator(),
            spawn_orch_registry::migrator(),
            spawn_orch_scheduler::migrator(),
            spawn_orch_tickets::migrator(),
        ])
        .await
        .unwrap();
        let clock = ManualClock::new(Timestamp(1_765_065_600));
        let events = EventBus::new();
        let registry = Registry::new(db.clone(), Arc::new(clock.clone()), events.clone());
        // No node is ever connected here: an allowed exec gets past
        // authorisation and is then refused for the node's state.
        let scheduler = Scheduler::new(
            db.clone(),
            Arc::new(clock.clone()),
            events.clone(),
            registry.clone(),
            Arc::new(Sessions::default()),
            dir.path().to_path_buf(),
        );
        // G7 checks authorisation, not rate limits: the route table sends
        // more requests from one address than the default burst (50).
        let (app, _upkeep) = router(
            WebState::new(metrics_handle(), Vec::new(), registry.clone())
                .with_scheduler(scheduler)
                .with_tickets(Tickets::new(db.clone(), Arc::new(clock.clone()), events)),
            &WebConfig {
                api_replenish: Duration::from_millis(1),
                api_burst: 10_000,
            },
        )
        .unwrap();

        let issue = |user: &'static str, role, scopes, ttl| {
            let registry = registry.clone();
            async move {
                let issued = registry
                    .issue_api_token(IssueApiToken {
                        user: user.into(),
                        role,
                        scopes,
                        ttl,
                    })
                    .await
                    .unwrap();
                (issued.token_id, issued.secret.expose().to_owned())
            }
        };
        let all = vec![
            Scope::NodeRead,
            Scope::NodeEnroll,
            Scope::NodeApprove,
            Scope::NodeRevoke,
            Scope::NodeExec,
            Scope::JobRead,
        ];
        let callers = vec![
            Caller {
                name: "viewer (default scopes)",
                token: issue("viewer", Role::Viewer, None, None).await.1,
                scopes: &[Scope::NodeRead],
            },
            Caller {
                name: "technician (default scopes)",
                token: issue("technician", Role::Technician, None, None).await.1,
                scopes: &[
                    Scope::NodeRead,
                    Scope::NodeEnroll,
                    Scope::NodeExec,
                    Scope::JobRead,
                ],
            },
            Caller {
                name: "technician (node:exec only)",
                token: issue(
                    "technician-exec",
                    Role::Technician,
                    Some(vec![Scope::NodeExec]),
                    None,
                )
                .await
                .1,
                scopes: &[Scope::NodeExec],
            },
            Caller {
                name: "admin (default scopes)",
                token: issue("admin", Role::Admin, None, None).await.1,
                scopes: &[
                    Scope::NodeRead,
                    Scope::NodeEnroll,
                    Scope::NodeExec,
                    Scope::JobRead,
                ],
            },
            Caller {
                name: "admin (all scopes)",
                token: issue("admin", Role::Admin, Some(all.clone()), None).await.1,
                scopes: &[
                    Scope::NodeRead,
                    Scope::NodeEnroll,
                    Scope::NodeApprove,
                    Scope::NodeRevoke,
                    Scope::NodeExec,
                    Scope::JobRead,
                ],
            },
        ];
        let expired = issue(
            "admin",
            Role::Admin,
            Some(all.clone()),
            Some(Duration::from_secs(60)),
        )
        .await
        .1;
        let (revoked_id, revoked) = issue("admin", Role::Admin, Some(all), None).await;
        registry
            .revoke_api_token(&revoked_id, "g7 test")
            .await
            .unwrap();
        clock.advance(Duration::from_secs(120));

        Self {
            _dir: dir,
            db,
            registry,
            app,
            callers,
            expired,
            revoked,
            next_key: 1,
        }
    }

    fn caller(&self, name: &str) -> &Caller {
        self.callers.iter().find(|c| c.name == name).unwrap()
    }

    /// A fresh pending node, enrolled through the registry with a generic token.
    async fn pending_node(&mut self) -> String {
        self.next_key += 1;
        let admin = self
            .registry
            .authenticate(&self.caller("admin (all scopes)").token)
            .await
            .unwrap();
        let token = self
            .registry
            .create_enroll_token(
                &admin,
                NewEnrollToken {
                    ttl: Duration::from_secs(3600),
                    prefill: None,
                    reason: None,
                },
            )
            .await
            .unwrap();
        self.registry
            .enroll(Enrolment {
                token: Secret::new(token.secret.expose().to_owned()),
                public_key: [self.next_key; 32],
                hw_fp: [0xAA; 32],
                hostname: format!("g7-host-{}", self.next_key),
                os: "linux".into(),
                arch: "x86_64".into(),
                agent_ver: "0.1.0".into(),
            })
            .await
            .unwrap()
            .node_id
    }

    async fn send(
        &self,
        method: &Method,
        uri: &str,
        authorization: Option<&str>,
        body: &Value,
    ) -> (StatusCode, Value, Option<String>) {
        let mut request = Request::builder().method(method.clone()).uri(uri);
        if let Some(value) = authorization {
            request = request.header(header::AUTHORIZATION, value);
        }
        let mut request = if body.is_null() {
            request.body(Body::empty()).unwrap()
        } else {
            request
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([192, 0, 2, 10], 40_000))));
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let challenge = response
            .headers()
            .get(header::WWW_AUTHENTICATE)
            .map(|v| v.to_str().unwrap().to_owned());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            challenge,
        )
    }

    /// Counts of everything a forbidden request could have changed.
    async fn state(&self) -> (i64, i64, i64, i64) {
        let count = |sql: &'static str| async move {
            sqlx::query_scalar::<_, i64>(sql)
                .fetch_one(self.db.reader())
                .await
                .unwrap()
        };
        (
            count("SELECT COUNT(*) FROM audit").await,
            count("SELECT COUNT(*) FROM enroll_tokens").await,
            count("SELECT COUNT(*) FROM nodes WHERE status = 'pending'").await,
            count("SELECT COUNT(*) FROM jobs").await,
        )
    }
}

/// Every route of the API (S3, S4, MVP backbone) with a valid body and the scopes it
/// needs. A new route must be added here (and to the router) in the same
/// change.
fn routes(node: &str) -> Vec<(Method, String, Value, &'static [Scope])> {
    let approval = json!({
        "display_name": "G7 APPROVED",
        "device_type": "laptop",
        "purpose": "dev",
        "reason": "g7 test",
    });
    let prefill = json!({
        "ttl_s": 3600,
        "prefill": { "display_name": "G7 LAPTOP", "device_type": "laptop", "purpose": "dev" },
    });
    vec![
        (Method::GET, "/api/v1/whoami".into(), Value::Null, &[]),
        (
            Method::GET,
            "/api/v1/nodes/pending".into(),
            Value::Null,
            &[Scope::NodeRead],
        ),
        (
            Method::POST,
            "/api/v1/enroll-tokens".into(),
            json!({ "ttl_s": 3600 }),
            &[Scope::NodeEnroll],
        ),
        (
            Method::POST,
            "/api/v1/enroll-tokens".into(),
            prefill,
            &[Scope::NodeEnroll, Scope::NodeApprove],
        ),
        (
            Method::POST,
            format!("/api/v1/nodes/{node}/approve"),
            approval,
            &[Scope::NodeApprove],
        ),
        (
            Method::POST,
            format!("/api/v1/nodes/{node}/deny"),
            json!({ "reason": "g7 test" }),
            &[Scope::NodeApprove],
        ),
        (
            Method::GET,
            "/api/v1/nodes".into(),
            Value::Null,
            &[Scope::NodeRead],
        ),
        (
            Method::GET,
            format!("/api/v1/nodes/{node}"),
            Value::Null,
            &[Scope::NodeRead],
        ),
        (
            Method::POST,
            "/api/v1/exec".into(),
            json!({ "selector": node, "command": "echo g7" }),
            &[Scope::NodeExec],
        ),
        (
            Method::POST,
            "/api/v1/jobs/j_g7none/cancel".into(),
            Value::Null,
            &[Scope::NodeExec],
        ),
        (
            Method::GET,
            "/api/v1/jobs".into(),
            Value::Null,
            &[Scope::JobRead],
        ),
        (
            Method::GET,
            "/api/v1/jobs/j_g7none".into(),
            Value::Null,
            &[Scope::JobRead],
        ),
        (
            Method::GET,
            format!("/api/v1/jobs/j_g7none/output?node={node}"),
            Value::Null,
            &[Scope::JobRead],
        ),
        (
            Method::GET,
            "/api/v1/tickets".into(),
            Value::Null,
            &[Scope::JobRead],
        ),
        (
            Method::GET,
            "/api/v1/tickets/k_g7none".into(),
            Value::Null,
            &[Scope::JobRead],
        ),
        (
            Method::POST,
            "/api/v1/tickets/k_g7none/reply".into(),
            json!({ "text": "g7 test" }),
            &[Scope::NodeExec],
        ),
        (
            Method::POST,
            "/api/v1/tickets/k_g7none/close".into(),
            Value::Null,
            &[Scope::NodeExec],
        ),
    ]
}

/// What an *allowed* caller gets where success is impossible in this
/// in-process setup: the request passed authorisation and was refused
/// after it. `None` means it must succeed.
fn allowed_outcome(method: &Method, uri: &str) -> Option<(StatusCode, &'static str)> {
    match (method.as_str(), uri) {
        // The target node is pending, not active.
        ("POST", "/api/v1/exec") => Some((StatusCode::CONFLICT, "conflict")),
        // No such running job.
        ("POST", "/api/v1/jobs/j_g7none/cancel") => Some((StatusCode::NOT_FOUND, "not_found")),
        // No such job: only a caller allowed to read jobs learns that.
        ("GET", "/api/v1/jobs/j_g7none") => Some((StatusCode::NOT_FOUND, "not_found")),
        ("GET", uri) if uri.starts_with("/api/v1/jobs/j_g7none/output?") => {
            Some((StatusCode::NOT_FOUND, "not_found"))
        }
        // No such ticket: only a caller allowed to work with them learns that.
        (_, uri) if uri.starts_with("/api/v1/tickets/k_g7none") => {
            Some((StatusCode::NOT_FOUND, "not_found"))
        }
        _ => None,
    }
}

#[tokio::test]
async fn every_api_request_needs_a_valid_token() {
    let mut api = Api::new().await;
    let node = api.pending_node().await;
    let valid = api.caller("admin (all scopes)").token.clone();
    let bad: Vec<Option<String>> = vec![
        None,
        Some(String::new()),
        Some(format!("Basic {valid}")),
        Some("Bearer".into()),
        Some("Bearer ".into()),
        Some(format!("Bearer {}", "st_".to_owned() + &"0".repeat(64))),
        Some(format!("Bearer {valid}x")),
        Some(format!("bearer  {valid} trailing")),
        Some(format!("Bearer {}", api.expired)),
        Some(format!("Bearer {}", api.revoked)),
    ];
    let mut targets = routes(&node);
    targets.push((
        Method::GET,
        "/api/v1/no-such-route".into(),
        Value::Null,
        &[],
    ));
    targets.push((Method::DELETE, "/api/v1/whoami".into(), Value::Null, &[]));

    let before = api.state().await;
    for (method, uri, body, _) in &targets {
        for authorization in &bad {
            let (status, envelope, challenge) =
                api.send(method, uri, authorization.as_deref(), body).await;
            assert_eq!(
                (status, envelope["error"]["code"].as_str()),
                (StatusCode::UNAUTHORIZED, Some("unauthorized")),
                "GUARD G7: {method} {uri} with {authorization:?}"
            );
            assert!(
                challenge.is_some_and(|c| c.starts_with("Bearer")),
                "GUARD G7: 401 without a Bearer challenge"
            );
        }
    }
    assert_eq!(
        api.state().await,
        before,
        "GUARD G7: a 401 request changed state"
    );
}

#[tokio::test]
async fn forbidden_cases_are_denied_and_change_nothing() {
    let mut api = Api::new().await;
    let mut checked_allowed = 0;
    let mut checked_forbidden = 0;
    for index in 0..routes("x").len() {
        for caller in 0..api.callers.len() {
            let node = api.pending_node().await;
            let (method, uri, body, needs) = routes(&node).swap_remove(index);
            let Caller {
                name,
                token,
                scopes,
            } = &api.callers[caller];
            let allowed = needs.iter().all(|scope| scopes.contains(scope));
            let before = api.state().await;
            let (status, envelope, _) = api
                .send(&method, &uri, Some(&format!("Bearer {token}")), &body)
                .await;
            if allowed {
                match allowed_outcome(&method, &uri) {
                    None => assert!(
                        status.is_success(),
                        "GUARD G7: {name} must be allowed {method} {uri}: {status} {envelope}"
                    ),
                    Some(expected) => assert_eq!(
                        (status, envelope["error"]["code"].as_str()),
                        (expected.0, Some(expected.1)),
                        "GUARD G7: {name} must get past authorisation on {method} {uri}"
                    ),
                }
                checked_allowed += 1;
            } else {
                assert_eq!(
                    (status, envelope["error"]["code"].as_str()),
                    (StatusCode::FORBIDDEN, Some("forbidden")),
                    "GUARD G7: {name} must be forbidden {method} {uri}"
                );
                assert_eq!(
                    api.state().await,
                    before,
                    "GUARD G7: forbidden {method} {uri} by {name} changed state"
                );
                checked_forbidden += 1;
            }
        }
    }
    // Guards against a vacuous pass if the tables above ever empty out.
    assert!(checked_allowed >= 8 && checked_forbidden >= 8);
}

#[tokio::test]
async fn human_only_scopes_are_never_granted_by_default() {
    let api = Api::new().await;
    for role in [Role::Viewer, Role::Technician, Role::Admin] {
        let issued = api
            .registry
            .issue_api_token(IssueApiToken {
                user: format!("default-{role:?}"),
                role,
                scopes: None,
                ttl: None,
            })
            .await
            .unwrap();
        for scope in HUMAN_ONLY {
            assert!(
                !issued.scopes.contains(&scope),
                "GUARD G7: {role:?} default token holds {scope:?}"
            );
        }
    }
    for role in [Role::Viewer, Role::Technician] {
        for scope in HUMAN_ONLY {
            let result = api
                .registry
                .issue_api_token(IssueApiToken {
                    user: format!("escalate-{role:?}"),
                    role,
                    scopes: Some(vec![Scope::NodeRead, scope]),
                    ttl: None,
                })
                .await;
            assert!(
                result.is_err(),
                "GUARD G7: a {role:?} token was issued {scope:?}"
            );
        }
    }
}

#[tokio::test]
async fn token_scopes_are_capped_by_the_users_current_role() {
    let mut api = Api::new().await;
    let node = api.pending_node().await;
    let token = api.caller("admin (all scopes)").token.clone();
    sqlx::query("UPDATE users SET role = 'technician' WHERE name = 'admin'")
        .execute(api.db.writer())
        .await
        .unwrap();
    let (method, uri, body, _) = routes(&node).swap_remove(4);
    assert!(uri.ends_with("/approve"));
    let before = api.state().await;
    let (status, _, _) = api
        .send(&method, &uri, Some(&format!("Bearer {token}")), &body)
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "GUARD G7: a demoted admin's token still approves"
    );
    assert_eq!(api.state().await, before);
}
