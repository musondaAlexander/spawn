//! The local dashboard: the whole support flow in a browser, on the control
//! machine only. HUMAN-EYES PATH (AGENT.md §3.3): sign-in, sessions and
//! anti-forgery checks.
//!
//! - **Signing in:** `POST /api/v1/dashboard-links` (any valid API token)
//!   gives a one-time link; opening it starts a session with that token's
//!   permissions. There is no password, and nothing listens beyond this
//!   machine (the orchestrator binds it to 127.0.0.1).
//! - **Permissions** are the registry's and the scheduler's: pages call the
//!   same services as the API with the session's [`Principal`], which is
//!   checked again on every request. There is no second set of rules.
//! - **Other websites** open in the same browser cannot use it: the cookie
//!   is `SameSite=Strict` and `HttpOnly`, the `Host` header must be ours (DNS
//!   rebinding), a foreign `Origin` is refused, every form carries the
//!   session's anti-forgery value ([`Checked`]), and pages cannot be framed.
//! - **Hostile names and output:** templates escape everything, output is
//!   added as text, and the content security policy allows no inline script.

mod assistant;
mod files;
mod pages;
mod prose;
mod screen;
mod server;
mod sessions;
mod tickets;
mod updates;
mod view;

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex, PoisonError},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    Extension, Form, Json, Router,
    body::Body,
    extract::{FromRequest, FromRequestParts, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use spawn_api::{ApiError, ErrorCode, dashboard::DashboardLink};
use spawn_orch_assistant::Chats;
use spawn_orch_registry::{AuthError, Principal, Registry};
use spawn_orch_relay::{Caller, Uplink};
use spawn_orch_scheduler::Scheduler;
use spawn_orch_tickets::Tickets;
use tower::ServiceBuilder;
use tower_http::{
    catch_panic::CatchPanicLayer,
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
};

use crate::{WebError, WebState, calls::Calls, telemetry};
use pages::Problem;
use sessions::Store;
pub use updates::{UpdateStage, UpdateView, Updates};

const COOKIE: &str = "spawn_session";
tokio::task_local! {
    /// The desktop app asked: pages answer with their data
    /// ([`spawn_api::desk`]) instead of HTML.
    static AS_DATA: bool;
}

/// Lets handlers know that the desktop app asked. What a request may do does
/// not depend on it.
async fn as_data(request: Request, next: Next) -> Response {
    let asked = request.headers().get(header::ACCEPT);
    let asked = asked.is_some_and(|kinds| kinds == "application/json");
    AS_DATA.scope(asked, next.run(request)).await
}

/// Sent by a page that refreshes itself: such requests do not count as use.
const REFRESH: &str = "x-spawn-refresh";
/// The largest form: a 32 KiB command, percent-encoded.
const MAX_FORM: usize = 128 * 1024;

const SECURITY_HEADERS: [(header::HeaderName, &str); 7] = [
    (
        header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; font-src 'self'; \
         connect-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
    ),
    (header::X_FRAME_OPTIONS, "DENY"),
    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    // Not `no-referrer`: with that, browsers send `Origin: null` on our own
    // forms, which could not be told apart from a foreign page.
    (header::REFERRER_POLICY, "same-origin"),
    (header::CACHE_CONTROL, "no-store"),
    (
        header::HeaderName::from_static("cross-origin-opener-policy"),
        "same-origin",
    ),
    (
        header::HeaderName::from_static("cross-origin-resource-policy"),
        "same-origin",
    ),
];

/// A kind of computer a setup file can be made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupPlatform {
    /// Windows, 64-bit.
    Windows,
    /// Linux, 64-bit.
    Linux,
}

/// A setup file ready to download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupFile {
    /// Suggested file name.
    pub file_name: String,
    /// The program, with this control machine's join code.
    pub bytes: Vec<u8>,
}

/// Makes setup files; the orchestrator implements it from the agent
/// programs it carries.
pub trait SetupFiles: Send + Sync {
    /// What this build can make; empty for development builds.
    fn platforms(&self) -> Vec<SetupPlatform>;

    /// Makes a setup file that enrols with `token`. Reads files, so it is
    /// called off the async threads.
    ///
    /// # Errors
    /// A message for the server log.
    fn build(&self, platform: SetupPlatform, token: &str) -> Result<SetupFile, String>;
}

struct Inner {
    registry: Registry,
    scheduler: Scheduler,
    address: SocketAddr,
    setup: Arc<dyn SetupFiles>,
    calls: Option<Calls>,
    store: Mutex<Store>,
    /// This machine's own connect code, for a server to compare.
    own_code: String,
    tickets: Option<Tickets>,
    chats: Option<Chats>,
    updates: Option<Arc<dyn Updates>>,
    /// A controller's link to a server, and where that server's dashboard
    /// opens on this computer.
    uplink: Option<(Uplink, Option<SocketAddr>)>,
    /// Server edition: this server's number and name.
    server: Option<(String, String)>,
    /// Served to approved controllers through their links, not to a browser
    /// on this computer.
    tunnelled: bool,
}

impl Inner {
    fn uplink_address(&self) -> Option<SocketAddr> {
        self.uplink.as_ref().and_then(|(_, address)| *address)
    }
}

/// The dashboard service, shared by its own router and the API route that
/// makes login links. Cheap to clone.
#[derive(Clone)]
pub struct Dashboard(Arc<Inner>);

impl Dashboard {
    /// A dashboard served at `address` (the loopback listener's own address,
    /// since login links and the `Host` check use it). `calls` asks people
    /// at other computers for access, with this machine's name; without it
    /// only computers that enrolled here can be connected.
    #[must_use]
    pub fn new(
        registry: Registry,
        scheduler: Scheduler,
        address: SocketAddr,
        setup: Arc<dyn SetupFiles>,
        calls: Option<(Caller, String)>,
    ) -> Self {
        let own_code = calls
            .as_ref()
            .map(|(caller, _)| caller.number().to_owned())
            .unwrap_or_default();
        let calls = calls.map(|(caller, machine)| Calls::new(registry.clone(), caller, machine));
        Self(Arc::new(Inner {
            registry,
            scheduler,
            address,
            setup,
            calls,
            store: Mutex::new(Store::default()),
            own_code,
            tickets: None,
            chats: None,
            updates: None,
            uplink: None,
            server: None,
            tunnelled: false,
        }))
    }

    /// Changes a dashboard that is still being put together.
    fn set(mut self, change: impl FnOnce(&mut Inner)) -> Self {
        match Arc::get_mut(&mut self.0) {
            Some(inner) => change(inner),
            None => tracing::error!("a dashboard in use cannot be changed"),
        }
        self
    }

    /// Adds the pages for people asking for help.
    #[must_use]
    pub fn with_tickets(self, tickets: Tickets) -> Self {
        self.set(|inner| inner.tickets = Some(tickets))
    }

    /// Adds the assistant, for those who may run commands.
    #[must_use]
    pub fn with_assistant(self, chats: Chats) -> Self {
        self.set(|inner| inner.chats = Some(chats))
    }

    /// Lets an administrator update this control machine.
    #[must_use]
    pub fn with_updates(self, updates: Arc<dyn Updates>) -> Self {
        self.set(|inner| inner.updates = Some(updates))
    }

    /// Lets this controller join a server. `address` is where that server's
    /// dashboard opens on this computer.
    #[must_use]
    pub fn with_uplink(self, uplink: Uplink, address: Option<SocketAddr>) -> Self {
        self.set(|inner| inner.uplink = Some((uplink, address)))
    }

    /// Makes this the dashboard of a server.
    #[must_use]
    pub fn of_server(self, number: String, name: String) -> Self {
        self.set(|inner| inner.server = Some((number, name)))
    }

    /// Makes this the dashboard that approved controllers open through their
    /// links ([`Dashboard::sign_in_code`]). Each reaches it at an address of
    /// its own computer, which has to be a loopback one.
    #[must_use]
    pub fn tunnelled(self) -> Self {
        self.set(|inner| inner.tunnelled = true)
    }

    /// A one-time code for `/login`, for a controller that proved who it is.
    #[must_use]
    pub fn sign_in_code(&self, principal: Principal) -> Option<String> {
        self.store(|store| store.issue_link(principal, Instant::now()))
    }

    fn origin(&self) -> String {
        format!("http://{}", self.0.address)
    }

    fn store<T>(&self, work: impl FnOnce(&mut Store) -> T) -> T {
        work(&mut self.0.store.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Whether somebody is still signed in and allowed, for what goes on
    /// after its request was checked. `active` keeps the session from idling
    /// out.
    async fn still(
        &self,
        signed: &Signed,
        session: &str,
        active: bool,
        allowed: fn(&Principal) -> bool,
    ) -> bool {
        let open = self.store(|store| store.session(session, active, Instant::now()));
        if open.is_none() {
            return false;
        }
        let renewed = self.0.registry.renew(&signed.principal).await;
        renewed.is_ok_and(|principal| allowed(&principal))
    }

    fn link(&self, principal: Principal) -> Option<DashboardLink> {
        let code = self.store(|store| store.issue_link(principal, Instant::now()))?;
        let expires = SystemTime::now() + sessions::LINK_TTL;
        let expires_at = expires
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|since| i64::try_from(since.as_secs()).ok())?;
        Some(DashboardLink {
            url: format!("{}/login?code={code}", self.origin()),
            expires_at,
        })
    }
}

/// `POST /api/v1/dashboard-links`: a one-time login link for the caller.
/// The session gets exactly the caller's permissions, so no scope is needed.
pub(crate) async fn create_link(
    State(state): State<WebState>,
    Extension(principal): Extension<Principal>,
) -> Result<(StatusCode, Json<DashboardLink>), WebError> {
    let dashboard = state.dashboard.as_ref().ok_or_else(|| {
        WebError(ApiError::new(
            ErrorCode::Unavailable,
            "the dashboard is turned off or could not start on this control machine",
        ))
    })?;
    let link = dashboard.link(principal).ok_or_else(WebError::internal)?;
    Ok((StatusCode::CREATED, Json(link)))
}

/// The signed-in user of this request.
#[derive(Clone)]
struct Signed {
    principal: Principal,
    csrf: String,
    /// The server's name, on a server.
    place: Option<String>,
    /// This controller can join a server.
    can_join: bool,
    /// Tickets that are not closed, for those who may read them.
    tickets: Option<i64>,
    /// May work with the assistant.
    assistant: bool,
    /// A new version of Spawn that can be installed here.
    update: Option<String>,
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value)
}

/// Refuses requests that did not come from our own pages or a person's own
/// navigation, and adds the security headers to every answer.
async fn guard(State(dashboard): State<Dashboard>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    // Through a link, the browser is on the controller and names an address
    // there. Only loopback addresses count, never a name: a name is what DNS
    // rebinding needs.
    let named = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok()?.parse::<SocketAddr>().ok())
        .filter(|_| dashboard.0.tunnelled);
    let own_host = match named {
        Some(address) if address.ip().is_loopback() => address.to_string(),
        _ => dashboard.0.address.to_string(),
    };
    let text = |name: header::HeaderName| {
        headers
            .get(name)
            .map(|value| value.to_str().unwrap_or("?").to_owned())
    };
    let host_ok = text(header::HOST).is_some_and(|host| host == own_host);
    let origin_ok =
        text(header::ORIGIN).is_none_or(|origin| origin == format!("http://{own_host}"));
    let changes = request.method() != Method::GET && request.method() != Method::HEAD;
    let site_ok = !changes
        || headers
            .get("sec-fetch-site")
            .is_none_or(|site| site == "same-origin");
    let mut response = if host_ok && origin_ok && site_ok {
        next.run(request).await
    } else {
        tracing::warn!(
            host_ok,
            origin_ok,
            site_ok,
            "dashboard request refused: not from the dashboard"
        );
        (
            StatusCode::FORBIDDEN,
            "This request did not come from the Spawn dashboard.",
        )
            .into_response()
    };
    for (name, value) in SECURITY_HEADERS {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    // *Open the server* is a form that ends at the server's dashboard.
    if let Some(address) = dashboard.0.uplink_address() {
        let policy = SECURITY_HEADERS[0].1.replace(
            "form-action 'self'",
            &format!("form-action 'self' http://{address}"),
        );
        if let Ok(policy) = HeaderValue::from_str(&policy) {
            response
                .headers_mut()
                .insert(header::CONTENT_SECURITY_POLICY, policy);
        }
    }
    response
}

/// Finds the session, checks its token is still good, and passes the user on.
async fn signed_in(
    State(dashboard): State<Dashboard>,
    mut request: Request,
    next: Next,
) -> Response {
    let active = !request.headers().contains_key(REFRESH);
    let session = cookie(request.headers())
        .map(str::to_owned)
        .and_then(|cookie| {
            dashboard
                .store(|store| store.session(&cookie, active, Instant::now()))
                .map(|session| (cookie, session))
        });
    let Some((cookie, session)) = session else {
        return Problem::signed_out().into_response();
    };
    match dashboard.0.registry.renew(&session.principal).await {
        Ok(principal) => {
            let tickets = match &dashboard.0.tickets {
                Some(tickets) => tickets.open_count(&principal).await.unwrap_or_else(|err| {
                    tracing::error!(%err, "cannot count the tickets");
                    None
                }),
                None => None,
            };
            request.extensions_mut().insert(Signed {
                assistant: dashboard.0.chats.is_some() && Chats::allows(&principal),
                principal,
                csrf: session.csrf,
                place: dashboard.0.server.as_ref().map(|(_, name)| name.clone()),
                can_join: dashboard.0.uplink.is_some(),
                tickets,
                update: dashboard
                    .0
                    .updates
                    .as_ref()
                    .and_then(|updates| updates.view().version),
            });
            next.run(request).await
        }
        Err(AuthError::Invalid) => {
            dashboard.store(|store| store.end(&cookie));
            Problem::signed_out().into_response()
        }
        Err(AuthError::Store(err)) => {
            tracing::error!(%err, "cannot check a dashboard session");
            Problem::internal().into_response()
        }
    }
}

#[derive(Deserialize)]
struct Token {
    csrf: String,
}

/// A submitted form whose anti-forgery value matches the session. Every
/// handler that changes something takes one, so none can skip the check.
struct Checked<T>(T);

impl<T, S> FromRequest<S> for Checked<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = Problem;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let (mut parts, body) = request.into_parts();
        let Extension(signed) = Extension::<Signed>::from_request_parts(&mut parts, state)
            .await
            .map_err(|_| Problem::signed_out())?;
        let bytes = axum::body::to_bytes(body, MAX_FORM)
            .await
            .map_err(|_| Problem::invalid("That is too long to send."))?;
        let again = |parts| Request::from_parts(parts, Body::from(bytes.clone()));
        let token = Form::<Token>::from_request(again(parts.clone()), state)
            .await
            .map_err(|_| Problem::stale_form())?;
        if sessions::hash(&token.0.csrf) != sessions::hash(&signed.csrf) {
            tracing::warn!(user = %signed.principal.user_id(), "form refused: wrong anti-forgery value");
            return Err(Problem::stale_form());
        }
        let Form(form) = Form::<T>::from_request(again(parts), state)
            .await
            .map_err(|_| Problem::invalid("Some details are missing. Go back and try again."))?;
        Ok(Self(form))
    }
}

#[derive(Deserialize)]
struct Login {
    #[serde(default)]
    code: String,
}

fn session_cookie(value: &str, max_age: u64) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{COOKIE}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}"
    ))
    .unwrap_or(HeaderValue::from_static(""))
}

/// `GET /login?code=…`: uses up a one-time link and starts a session.
async fn login(
    State(dashboard): State<Dashboard>,
    Query(login): Query<Login>,
) -> Result<Response, Problem> {
    let principal = dashboard
        .store(|store| store.redeem(&login.code, Instant::now()))
        .ok_or_else(Problem::link_used)?;
    let principal = match dashboard.0.registry.renew(&principal).await {
        Ok(principal) => principal,
        Err(AuthError::Invalid) => return Err(Problem::signed_out()),
        Err(AuthError::Store(err)) => {
            tracing::error!(%err, "cannot check a login link");
            return Err(Problem::internal());
        }
    };
    dashboard
        .0
        .registry
        .record_dashboard_opened(&principal)
        .await?;
    let cookie = dashboard
        .store(|store| store.start(principal, Instant::now()))
        .ok_or_else(Problem::internal)?;
    let mut response = if dashboard.0.tunnelled {
        server::go_on()
    } else {
        pages::see_other("/")
    };
    response.headers_mut().insert(
        header::SET_COOKIE,
        session_cookie(&cookie, sessions::LIFETIME.as_secs()),
    );
    Ok(response)
}

#[derive(Deserialize)]
struct Nothing {}

async fn logout(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    Checked(Nothing {}): Checked<Nothing>,
) -> Response {
    if let Some(cookie) = cookie(&headers) {
        dashboard.store(|store| store.end(cookie));
    }
    let mut response = Problem::closed().into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, session_cookie("", 0));
    response
}

async fn style() -> Response {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../../assets/app.css"),
    )
        .into_response()
}

async fn screen_script() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../../assets/screen.js"),
    )
        .into_response()
}

async fn files_script() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../../assets/files.js"),
    )
        .into_response()
}

async fn icon() -> Response {
    (
        [(header::CONTENT_TYPE, "image/svg+xml")],
        include_str!("../../assets/icon.svg"),
    )
        .into_response()
}

async fn font() -> Response {
    (
        [(header::CONTENT_TYPE, "font/woff2")],
        include_bytes!("../../assets/geist.woff2").as_slice(),
    )
        .into_response()
}

async fn code_font() -> Response {
    (
        [(header::CONTENT_TYPE, "font/woff2")],
        include_bytes!("../../assets/geist-mono.woff2").as_slice(),
    )
        .into_response()
}

async fn script() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../../assets/app.js"),
    )
        .into_response()
}

fn panicked(_panic: Box<dyn std::any::Any + Send + 'static>) -> Response {
    tracing::error!("dashboard handler panicked");
    Problem::internal().into_response()
}

/// The dashboard's own router, for a loopback plain-HTTP listener.
pub fn dashboard_router(dashboard: Dashboard) -> Router {
    let signed = Router::new()
        .route("/", get(pages::home))
        .route("/connect", post(pages::find))
        .route("/connect/{id}", get(pages::confirm).post(pages::connect))
        .route("/connect/{id}/refuse", post(pages::refuse))
        .route("/calls/{id}", get(pages::call))
        .route("/calls/{id}/cancel", post(pages::hang_up))
        .route("/computers/{id}", get(pages::computer))
        .route("/computers/{id}/call", post(pages::call_again))
        .route("/computers/{id}/run", post(pages::run))
        .route("/computers/{id}/remove", post(pages::remove))
        .route("/computers/{id}/rename", post(pages::rename))
        .route("/computers/{id}/files", get(files::files))
        .route("/computers/{id}/files/send", post(files::send))
        .route("/computers/{id}/files/fetch", get(files::fetch))
        .route("/computers/{id}/screen", get(screen::screen))
        .route("/computers/{id}/screen/live", get(screen::live))
        .route("/activity", get(pages::activity))
        .route("/activity/{id}", get(pages::job))
        .route("/activity/{id}/output", get(pages::output))
        .route("/activity/{id}/download", get(pages::download))
        .route("/activity/{id}/stop", post(pages::stop))
        .route("/add", get(pages::add))
        .route("/add/{platform}", post(pages::setup_file))
        .route("/tickets", get(tickets::tickets))
        .route("/tickets/{id}", get(tickets::ticket))
        .route("/tickets/{id}/reply", post(tickets::reply))
        .route("/tickets/{id}/take", post(tickets::take))
        .route("/tickets/{id}/close", post(tickets::close))
        .route("/assistant", get(assistant::home).post(assistant::start))
        .route(
            "/assistant/models",
            get(assistant::models).post(assistant::add_model),
        )
        .route(
            "/assistant/models/{id}",
            get(assistant::offers).post(assistant::choose),
        )
        .route(
            "/assistant/models/{id}/remove",
            post(assistant::remove_model),
        )
        .route("/assistant/{id}", get(assistant::chat))
        .route("/assistant/{id}/say", post(assistant::say))
        .route("/assistant/{id}/run", post(assistant::run))
        .route("/assistant/{id}/refuse", post(assistant::refuse))
        .route("/assistant/{id}/stop", post(assistant::stop))
        .route("/assistant/{id}/delete", post(assistant::delete))
        .route("/server", get(server::server))
        .route("/server/join", post(server::join))
        .route("/server/leave", post(server::leave))
        .route("/server/open", post(server::open))
        .route("/controllers", get(server::controllers))
        .route("/controllers/{id}/approve", post(server::approve))
        .route("/controllers/{id}/remove", post(server::remove))
        .route("/update", get(updates::update).post(updates::install))
        .route("/update/look", post(updates::look))
        .route("/logout", post(logout))
        .fallback(pages::missing)
        .layer(middleware::from_fn_with_state(dashboard.clone(), signed_in));

    Router::new()
        .route("/login", get(login))
        .route("/assets/app.css", get(style))
        .route("/assets/app.js", get(script))
        .route("/assets/screen.js", get(screen_script))
        .route("/assets/files.js", get(files_script))
        .route("/assets/icon.svg", get(icon))
        .route("/assets/geist.woff2", get(font))
        .route("/assets/geist-mono.woff2", get(code_font))
        .merge(signed)
        .layer(
            ServiceBuilder::new()
                .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
                .layer(PropagateRequestIdLayer::x_request_id())
                .layer(telemetry::trace_layer())
                .layer(middleware::from_fn(telemetry::record_http_metrics))
                .layer(middleware::from_fn_with_state(dashboard.clone(), guard))
                .layer(middleware::from_fn(as_data))
                .layer(CatchPanicLayer::custom(panicked)),
        )
        .with_state(dashboard)
}
