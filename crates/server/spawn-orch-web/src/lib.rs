//! Orchestrator web module: HTTPS API, probe and metrics endpoints, and the
//! local dashboard. Handlers stay thin and delegate to module services.
//!
//! Every error leaving this router uses the `spawn-api` envelope, including
//! unknown routes, wrong methods, rate limiting and handler panics.

mod api;
mod calls;
mod dashboard;
mod error;
mod history;
mod jobs;
mod probes;
mod telemetry;
mod tickets;

use std::{sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    middleware,
    routing::{get, post},
};
use metrics_exporter_prometheus::PrometheusHandle;
use spawn_api::{ApiError, ErrorCode};
use spawn_orch_registry::Registry;
use spawn_orch_scheduler::Scheduler;
use tower::ServiceBuilder;
use tower_governor::{GovernorError, GovernorLayer, governor::GovernorConfigBuilder};
use tower_http::{
    catch_panic::CatchPanicLayer,
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
};

pub use dashboard::{
    Dashboard, SetupFile, SetupFiles, SetupPlatform, UpdateStage, UpdateView, Updates,
    dashboard_router,
};
pub use error::WebError;
pub use probes::ReadinessCheck;

/// Router configuration.
#[derive(Debug, Clone)]
pub struct WebConfig {
    /// Per-client-IP rate limit on `/api/v1`: one request replenished every `api_replenish`.
    pub api_replenish: Duration,
    /// Per-client-IP burst allowance on `/api/v1`.
    pub api_burst: u32,
}

impl Default for WebConfig {
    /// 10 requests/second sustained with a burst of 50 per client IP.
    fn default() -> Self {
        Self {
            api_replenish: Duration::from_millis(100),
            api_burst: 50,
        }
    }
}

/// Errors building the router.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// Rate limit period or burst was zero.
    #[error("invalid rate limit: period and burst must both be non-zero")]
    InvalidRateLimit,
}

/// Shared state for handlers.
#[derive(Clone)]
pub struct WebState {
    metrics: PrometheusHandle,
    readiness: Arc<[Arc<dyn ReadinessCheck>]>,
    registry: Registry,
    join: Option<spawn_api::node::JoinInfo>,
    scheduler: Option<Scheduler>,
    dashboard: Option<Dashboard>,
    tickets: Option<spawn_orch_tickets::Tickets>,
}

impl WebState {
    /// Creates state from the Prometheus handle, the readiness checks to run,
    /// and the registry that authenticates and authorises API calls.
    #[must_use]
    pub fn new(
        metrics: PrometheusHandle,
        readiness: Vec<Arc<dyn ReadinessCheck>>,
        registry: Registry,
    ) -> Self {
        Self {
            metrics,
            readiness: readiness.into(),
            registry,
            join: None,
            scheduler: None,
            dashboard: None,
            tickets: None,
        }
    }

    /// Adds the tickets of people asking for help. Without it those routes
    /// answer `unavailable`.
    #[must_use]
    pub fn with_tickets(mut self, tickets: spawn_orch_tickets::Tickets) -> Self {
        self.tickets = Some(tickets);
        self
    }

    /// Adds the scheduler: listing nodes and running commands (S4). Without
    /// it those routes answer `unavailable`.
    #[must_use]
    pub fn with_scheduler(mut self, scheduler: Scheduler) -> Self {
        self.scheduler = Some(scheduler);
        self
    }

    /// Adds the dashboard, so callers can ask for a login link. Without it
    /// that route answers `unavailable`.
    #[must_use]
    pub fn with_dashboard(mut self, dashboard: Dashboard) -> Self {
        self.dashboard = Some(dashboard);
        self
    }

    /// Adds how nodes reach this orchestrator, returned with new enrolment
    /// tokens so setup files and agent commands can be built from them.
    #[must_use]
    pub fn with_join(mut self, join: spawn_api::node::JoinInfo) -> Self {
        self.join = Some(join);
        self
    }
}

/// Periodic housekeeping the server must run (e.g. every few seconds) so that
/// histogram buckets and per-IP rate-limit state do not grow without bound.
pub struct Upkeep {
    tasks: Vec<Box<dyn Fn() + Send + Sync>>,
}

impl Upkeep {
    /// Runs all housekeeping tasks once.
    pub fn run(&self) {
        for task in &self.tasks {
            task();
        }
    }
}

/// Builds the router.
///
/// The router expects `ConnectInfo<SocketAddr>` (serve it with
/// `into_make_service_with_connect_info::<SocketAddr>()`); requests without it
/// are rejected from `/api/v1` with an `internal` error.
///
/// # Errors
/// Returns [`BuildError::InvalidRateLimit`] when the rate limit is zero.
pub fn router(state: WebState, config: &WebConfig) -> Result<(Router, Upkeep), BuildError> {
    let governor = Arc::new(
        GovernorConfigBuilder::default()
            .period(config.api_replenish)
            .burst_size(config.api_burst)
            .finish()
            .ok_or(BuildError::InvalidRateLimit)?,
    );

    let upkeep = Upkeep {
        tasks: vec![
            Box::new({
                let governor = Arc::clone(&governor);
                move || governor.limiter().retain_recent()
            }),
            Box::new({
                let metrics = state.metrics.clone();
                move || metrics.run_upkeep()
            }),
        ],
    };

    // Versioned API surface. Layers run outermost-last: authentication
    // comes first, before routing and before the rate limit, so every
    // request (even to an unknown route) without a valid token gets 401.
    let api_v1 = Router::new()
        .route("/whoami", get(api::whoami))
        .route("/nodes", get(jobs::list_nodes))
        .route("/nodes/pending", get(api::pending_nodes))
        .route("/nodes/{id}", get(jobs::node_info))
        .route("/exec", post(jobs::exec))
        .route("/jobs", get(history::list_jobs))
        .route("/jobs/{id}", get(history::job_detail))
        .route("/jobs/{id}/output", get(history::job_output))
        .route("/jobs/{id}/cancel", post(jobs::cancel_job))
        .route("/tickets", get(tickets::list))
        .route("/tickets/{ticket}", get(tickets::show))
        .route("/tickets/{ticket}/reply", post(tickets::reply))
        .route("/tickets/{ticket}/close", post(tickets::close))
        .route("/dashboard-links", post(dashboard::create_link))
        .route("/enroll-tokens", post(api::create_enroll_token))
        .route("/nodes/{id}/approve", post(api::approve_node))
        .route("/nodes/{id}/deny", post(api::deny_node))
        .fallback(error::not_found)
        .method_not_allowed_fallback(error::method_not_allowed)
        .layer(GovernorLayer::<_, _, Body>::new(governor).error_handler(rate_limit_error))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            api::authenticate,
        ));

    let router = Router::new()
        .route("/healthz", get(probes::healthz))
        .route("/readyz", get(probes::readyz))
        .route("/metrics", get(probes::metrics))
        .nest("/api/v1", api_v1)
        .fallback(error::not_found)
        .method_not_allowed_fallback(error::method_not_allowed)
        .layer(
            ServiceBuilder::new()
                .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
                .layer(PropagateRequestIdLayer::x_request_id())
                .layer(telemetry::trace_layer())
                .layer(middleware::from_fn(telemetry::record_http_metrics))
                .layer(middleware::from_fn(error::attach_request_id))
                .layer(CatchPanicLayer::custom(error::panic_response)),
        )
        .with_state(state);

    Ok((router, upkeep))
}

fn rate_limit_error(err: GovernorError) -> axum::response::Response {
    match err {
        GovernorError::TooManyRequests { wait_time, headers } => {
            let mut response = WebError::from(
                ApiError::new(ErrorCode::RateLimited, "rate limit exceeded")
                    .with_details(serde_json::json!({ "retry_after_s": wait_time })),
            )
            .into_response_with_retry_after(wait_time);
            if let Some(headers) = headers {
                response.headers_mut().extend(headers);
            }
            response
        }
        GovernorError::UnableToExtractKey => {
            tracing::error!("rate limiter could not determine the client address");
            WebError::internal().into_response_owned()
        }
        GovernorError::Other { code, msg, .. } => {
            tracing::error!(%code, msg = msg.as_deref().unwrap_or(""), "rate limiter error");
            WebError::internal().into_response_owned()
        }
    }
}
