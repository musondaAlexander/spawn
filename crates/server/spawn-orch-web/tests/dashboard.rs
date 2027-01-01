//! The dashboard's sign-in, protection against other websites, and
//! permissions, over its real router and a real store.
//!
//! Draft for the user's review (AGENT.md §3.3, PLAN.md TM.3): these are the
//! cases proposed as guard G7 additions. `POST /api/v1/dashboard-links` is
//! also proposed as a new row of the G7 route table, which is frozen.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{
    net::SocketAddr,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{HeaderMap, Method, Request, StatusCode, header},
};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use spawn_core::identity::NodeIdentity;
use spawn_orch_assistant::{Assistant, Chats, Models, SpawnHands};
use spawn_orch_kernel::{Db, EventBus, SystemClock};
use spawn_orch_registry::{
    Enrolment, IssueApiToken, NewInstallerToken, NodeStatus, Principal, Registry, Role, Scope,
    connect_code,
};
use spawn_orch_relay::{
    Admission, Caller, CodeDirectory, Denied, EnrollDenied, EnrollInfo, EnrolledNode, HelloInfo,
    NodeDirectory, PublicKeyBytes, Relay, RelayConfig, Sessions,
};
use spawn_orch_scheduler::Scheduler;
use spawn_orch_tickets::Tickets;
use spawn_orch_web::{
    Dashboard, SetupFile, SetupFiles, SetupPlatform, UpdateStage, UpdateView, Updates, WebConfig,
    WebState, dashboard_router, router,
};
use tower::ServiceExt;

const HOST: &str = "127.0.0.1:8444";
const ORIGIN: &str = "http://127.0.0.1:8444";

fn metrics_handle() -> PrometheusHandle {
    static HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();
    HANDLE
        .get_or_init(|| PrometheusBuilder::new().build_recorder().handle())
        .clone()
}

struct Setup;

impl SetupFiles for Setup {
    fn platforms(&self) -> Vec<SetupPlatform> {
        vec![SetupPlatform::Windows]
    }

    fn build(&self, platform: SetupPlatform, token: &str) -> Result<SetupFile, String> {
        assert!(token.starts_with("se_"));
        match platform {
            SetupPlatform::Windows => Ok(SetupFile {
                file_name: "Spawn Node Setup.exe".into(),
                bytes: b"setup program".to_vec(),
            }),
            SetupPlatform::Linux => Err("not in this build".into()),
        }
    }
}

/// A new version that is there to be installed; counts what was asked for.
#[derive(Default)]
struct NewVersion {
    looks: AtomicU32,
    installs: AtomicU32,
}

impl Updates for NewVersion {
    fn view(&self) -> UpdateView {
        UpdateView {
            version: Some("99.0.0".into()),
            notes: Some("https://example.test/notes".into()),
            stage: UpdateStage::Idle,
        }
    }

    fn look(&self) {
        self.looks.fetch_add(1, Ordering::SeqCst);
    }

    fn install(&self) {
        self.installs.fetch_add(1, Ordering::SeqCst);
    }
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
}

impl Answer {
    fn location(&self) -> &str {
        self.headers[header::LOCATION].to_str().unwrap()
    }
}

struct App {
    _dir: tempfile::TempDir,
    db: Db,
    registry: Registry,
    admin: Principal,
    pages: Router,
    api: Router,
    updates: Arc<NewVersion>,
}

/// A signed-in browser.
struct Browser {
    cookie: String,
    csrf: String,
}

async fn issue(
    registry: &Registry,
    user: &str,
    role: Role,
    scopes: Option<Vec<Scope>>,
) -> (String, String) {
    let issued = registry
        .issue_api_token(IssueApiToken {
            user: user.into(),
            role,
            scopes,
            ttl: None,
        })
        .await
        .unwrap();
    (issued.secret.expose().to_owned(), issued.token_id)
}

/// A dashboard that cannot call computers.
async fn app() -> App {
    app_with(None).await
}

/// One that can, but whose code directory does not answer.
async fn calling_app() -> App {
    let identity = NodeIdentity::generate().unwrap();
    let mut config = RelayConfig::new(SocketAddr::from(([127, 0, 0, 1], 0)));
    config.codes = CodeDirectory::Custom("http://127.0.0.1:9/pkarr".into());
    let relay = Relay::bind(&identity, config, Arc::new(Nobody))
        .await
        .unwrap();
    app_with(Some((relay.caller(), "ALEX-PC".into()))).await
}

/// No node ever connects in these tests.
struct Nobody;

impl NodeDirectory for Nobody {
    async fn admit(&self, _: PublicKeyBytes, _: HelloInfo) -> Result<Admission, Denied> {
        Err(Denied::NotEnrolled)
    }

    async fn enroll(&self, _: PublicKeyBytes, _: EnrollInfo) -> Result<EnrolledNode, EnrollDenied> {
        Err(EnrollDenied::Refused)
    }
}

async fn app_with(calls: Option<(Caller, String)>) -> App {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
    db.migrate([
        spawn_orch_audit::migrator(),
        spawn_orch_registry::migrator(),
        spawn_orch_scheduler::migrator(),
        spawn_orch_tickets::migrator(),
        spawn_orch_assistant::migrator(),
    ])
    .await
    .unwrap();
    let events = EventBus::new();
    let registry = Registry::new(db.clone(), Arc::new(SystemClock), events.clone());
    let (token, _) = issue(&registry, "owner", Role::Admin, Some(Scope::ALL.to_vec())).await;
    let admin = registry.authenticate(&token).await.unwrap();
    let scheduler = Scheduler::new(
        db.clone(),
        Arc::new(SystemClock),
        events.clone(),
        registry.clone(),
        Arc::new(Sessions::default()),
        dir.path().to_path_buf(),
    );
    let tickets = Tickets::new(db.clone(), Arc::new(SystemClock), events);
    let hands = SpawnHands::new(registry.clone(), scheduler.clone(), tickets.clone());
    let chats = Chats::new(
        Assistant::new(Arc::new(hands), db.clone(), Arc::new(SystemClock)),
        Models::new(db.clone(), Arc::new(SystemClock)),
        db.clone(),
        Arc::new(SystemClock),
    );
    let updates = Arc::new(NewVersion::default());
    let dashboard = Dashboard::new(
        registry.clone(),
        scheduler.clone(),
        HOST.parse().unwrap(),
        Arc::new(Setup),
        calls,
    )
    .with_tickets(tickets)
    .with_assistant(chats)
    .with_updates(updates.clone());
    let (api, _upkeep) = router(
        WebState::new(metrics_handle(), Vec::new(), registry.clone())
            .with_scheduler(scheduler)
            .with_dashboard(dashboard.clone()),
        &WebConfig::default(),
    )
    .unwrap();
    App {
        _dir: dir,
        db,
        registry,
        admin,
        pages: dashboard_router(dashboard),
        api,
        updates,
    }
}

async fn call(router: &Router, request: Request<Body>) -> Answer {
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    Answer {
        status,
        headers,
        text: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

impl App {
    /// `POST /api/v1/dashboard-links`; the token is optional.
    async fn link(&self, token: Option<&str>) -> Answer {
        let mut request = Request::post("/api/v1/dashboard-links");
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let mut request = request.body(Body::empty()).unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
        call(&self.api, request).await
    }

    async fn login_path(&self, token: &str) -> String {
        let answer = self.link(Some(token)).await;
        assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.text);
        let link: serde_json::Value = serde_json::from_str(&answer.text).unwrap();
        let url = link["url"].as_str().unwrap();
        url.strip_prefix(ORIGIN).unwrap().to_owned()
    }

    async fn browser(&self, token: &str) -> Browser {
        let path = self.login_path(token).await;
        let answer = self.open(&path, None).await;
        assert_eq!(answer.status, StatusCode::SEE_OTHER, "{}", answer.text);
        let set = answer.headers[header::SET_COOKIE].to_str().unwrap();
        let cookie = set.split(';').next().unwrap().to_owned();
        let home = self.open("/", Some(&cookie)).await;
        assert_eq!(home.status, StatusCode::OK, "{}", home.text);
        let csrf = home
            .text
            .split("name=\"csrf\" value=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap()
            .to_owned();
        Browser { cookie, csrf }
    }

    async fn open(&self, path: &str, cookie: Option<&str>) -> Answer {
        let mut request = Request::get(path).header(header::HOST, HOST);
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        call(&self.pages, request.body(Body::empty()).unwrap()).await
    }

    async fn submit(&self, browser: &Browser, path: &str, fields: &str) -> Answer {
        let body = format!("csrf={}&{fields}", browser.csrf);
        self.post(path, &browser.cookie, &body, &[(header::ORIGIN, ORIGIN)])
            .await
    }

    async fn post(
        &self,
        path: &str,
        cookie: &str,
        body: &str,
        headers: &[(header::HeaderName, &str)],
    ) -> Answer {
        let mut request = Request::post(path)
            .header(header::HOST, HOST)
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        for (name, value) in headers {
            request = request.header(name, *value);
        }
        call(
            &self.pages,
            request.body(Body::from(body.to_owned())).unwrap(),
        )
        .await
    }

    /// A computer that ran a setup file and waits for approval.
    async fn waiting(&self, key: u8, hostname: &str) -> (String, String) {
        let token = self
            .registry
            .create_installer_token(
                &self.admin,
                NewInstallerToken {
                    ttl: Duration::from_secs(600),
                    max_uses: 5,
                    reason: None,
                },
            )
            .await
            .unwrap()
            .secret;
        let enrolled = self
            .registry
            .enroll(Enrolment {
                token,
                public_key: [key; 32],
                hw_fp: [key; 32],
                hostname: hostname.into(),
                os: "windows".into(),
                arch: "x86_64".into(),
                agent_ver: "0.1.0".into(),
            })
            .await
            .unwrap();
        (enrolled.node_id, connect_code(&[key; 32]))
    }

    async fn status(&self, id: &str) -> NodeStatus {
        self.registry.node(&self.admin, id).await.unwrap().status
    }

    async fn audited(&self, action: &str) -> Vec<(String, String)> {
        sqlx::query_as("SELECT actor, subject FROM audit WHERE action = ?")
            .bind(action)
            .fetch_all(self.db.reader())
            .await
            .unwrap()
    }
}

async fn owner(app: &App) -> Browser {
    let (token, _) = issue(
        &app.registry,
        "owner",
        Role::Admin,
        Some(Scope::ALL.to_vec()),
    )
    .await;
    app.browser(&token).await
}

/// The desktop app asks for the same addresses and gets their data. It can
/// see and do exactly what the same session can in a browser.
#[tokio::test]
async fn the_app_gets_data_behind_the_same_checks() {
    use spawn_api::desk;

    let app = app().await;
    let (id, code) = app.waiting(7, "FRONT-DESK").await;
    let browser = owner(&app).await;
    let ask = async |path: &str, cookie: Option<&str>| {
        let mut request = Request::get(path)
            .header(header::HOST, HOST)
            .header(header::ACCEPT, "application/json");
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        call(&app.pages, request.body(Body::empty()).unwrap()).await
    };

    let pages = [
        "/",
        "/activity",
        "/tickets",
        "/assistant",
        "/assistant/models",
        "/add",
        "/update",
    ];
    for path in pages {
        let refused = ask(path, None).await;
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{path}");
        serde_json::from_str::<desk::Problem>(&refused.text).unwrap();
        let given = ask(path, Some(&browser.cookie)).await;
        assert_eq!(given.status, StatusCode::OK, "{path}: {}", given.text);
        assert_eq!(given.headers[header::CONTENT_TYPE], "application/json");
        assert!(given.headers.contains_key(header::CONTENT_SECURITY_POLICY));
        serde_json::from_str::<desk::Page>(&given.text).unwrap();
    }

    let home = ask("/", Some(&browser.cookie)).await;
    let home: desk::Home = serde_json::from_str(&home.text).unwrap();
    assert_eq!(home.waiting[0].code, code);
    assert!(!home.waiting[0].drawing.is_empty());
    assert_eq!(home.waiting[0].load, None, "it is not connected");
    assert_eq!(home.frame.csrf, browser.csrf);
    // A change goes through the same form, so without the value it is refused.
    let path = format!("/connect/{id}");
    let fields = "name=Front+desk&owner=&device_type=laptop&purpose=support";
    let wrong = app
        .post(&path, &browser.cookie, &format!("csrf=x&{fields}"), &[])
        .await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    let done = app.submit(&browser, &path, fields).await;
    assert_eq!(done.location(), format!("/computers/{id}"));
    let page = ask(&format!("/computers/{id}"), Some(&browser.cookie)).await;
    let page: desk::ComputerPage = serde_json::from_str(&page.text).unwrap();
    assert_eq!(page.name, "Front desk");

    // Claude's kind of key is offered no more than in a browser.
    let (token, _) = issue(&app.registry, "claude", Role::Technician, None).await;
    let claude = app.browser(&token).await;
    for path in ["/assistant/models", "/update", path.as_str()] {
        let refused = ask(path, Some(&claude.cookie)).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{path}");
    }
    let home = ask("/", Some(&claude.cookie)).await;
    let home: desk::Home = serde_json::from_str(&home.text).unwrap();
    assert!(!home.can_connect);
}

/// The support flow: the code the person reads out finds their computer,
/// one more click connects it, and it is audited as the signed-in user.
#[tokio::test]
async fn a_code_read_over_the_phone_connects_the_computer() {
    let app = app().await;
    let (id, code) = app.waiting(7, "FRONT-DESK").await;
    assert_eq!(code, "813 542 116");
    let browser = owner(&app).await;

    let home = app.open("/", Some(&browser.cookie)).await;
    assert!(home.text.contains("FRONT-DESK") && home.text.contains(&code));

    for typed in ["813+542+116", "813542116", "813-542-116"] {
        let found = app
            .submit(&browser, "/connect", &format!("code={typed}"))
            .await;
        assert_eq!(found.status, StatusCode::SEE_OTHER, "{typed}");
        assert_eq!(found.location(), format!("/connect/{id}"));
    }
    let confirm = app
        .open(&format!("/connect/{id}"), Some(&browser.cookie))
        .await;
    assert!(confirm.text.contains(&code) && confirm.text.contains("value=\"FRONT-DESK\""));
    assert_eq!(app.status(&id).await, NodeStatus::Pending, "not yet");

    let done = app
        .submit(
            &browser,
            &format!("/connect/{id}"),
            "name=Front+desk&owner=Mary&device_type=laptop&purpose=support",
        )
        .await;
    assert_eq!(done.location(), format!("/computers/{id}"));
    let node = app.registry.node(&app.admin, &id).await.unwrap();
    assert_eq!(node.status, NodeStatus::Active);
    assert_eq!(
        (node.display_name.as_str(), node.owner.as_deref()),
        ("Front desk", Some("Mary"))
    );
    assert_eq!(
        app.audited("node.approve").await,
        [(app.admin.user_id().to_owned(), id.clone())]
    );
    let page = app.open(done.location(), Some(&browser.cookie)).await;
    assert!(page.text.contains("Connecting, this takes a few seconds"));

    // The same code later opens the computer.
    let again = app.submit(&browser, "/connect", "code=813542116").await;
    assert_eq!(again.location(), format!("/computers/{id}"));

    // Removed computers cannot come back with their old code.
    let removed = app
        .submit(
            &browser,
            &format!("/computers/{id}/remove"),
            "reason=returned",
        )
        .await;
    assert_eq!(removed.location(), "/");
    assert_eq!(app.status(&id).await, NodeStatus::Revoked);
    let gone = app.submit(&browser, "/connect", "code=813542116").await;
    assert_eq!(gone.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn wrong_codes_say_what_to_do_and_keep_what_was_typed() {
    let app = app().await;
    let browser = owner(&app).await;
    for (code, status, words) in [
        ("123", StatusCode::UNPROCESSABLE_ENTITY, "9 digits"),
        ("abcdefghi", StatusCode::UNPROCESSABLE_ENTITY, "9 digits"),
        (
            "123456789",
            StatusCode::NOT_FOUND,
            "No computer has that code",
        ),
    ] {
        let answer = app
            .submit(&browser, "/connect", &format!("code={code}"))
            .await;
        assert_eq!(answer.status, status, "{code}");
        assert!(answer.text.contains(words), "{code}");
        assert!(answer.text.contains(&format!("value=\"{code}\"")));
    }
    // A missing name is explained on the form, and nothing changes.
    let (id, _) = app.waiting(9, "PC").await;
    let answer = app
        .submit(
            &browser,
            &format!("/connect/{id}"),
            "name=PC&device_type=toaster&purpose=support",
        )
        .await;
    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(app.status(&id).await, NodeStatus::Pending);
}

#[tokio::test]
async fn a_login_link_needs_a_token_and_works_once() {
    let app = app().await;
    assert_eq!(app.link(None).await.status, StatusCode::UNAUTHORIZED);
    let bogus = format!("st_{}", "0".repeat(64));
    assert_eq!(
        app.link(Some(&bogus)).await.status,
        StatusCode::UNAUTHORIZED
    );

    let (token, _) = issue(&app.registry, "mary", Role::Technician, None).await;
    let path = app.login_path(&token).await;
    let first = app.open(&path, None).await;
    assert_eq!(first.status, StatusCode::SEE_OTHER);
    let cookie = first.headers[header::SET_COOKIE].to_str().unwrap();
    for part in ["HttpOnly", "SameSite=Strict", "Path=/"] {
        assert!(cookie.contains(part), "{cookie}");
    }
    assert!(!cookie.contains(&token), "the API token never leaves");
    let second = app.open(&path, None).await;
    assert_eq!(second.status, StatusCode::UNAUTHORIZED);
    assert!(!second.headers.contains_key(header::SET_COOKIE));
    assert_eq!(app.audited("dashboard.open").await.len(), 1);
}

#[tokio::test]
async fn every_page_and_form_needs_a_session() {
    let app = app().await;
    let (id, _) = app.waiting(7, "PC").await;
    let pages = [
        "/".to_owned(),
        "/activity".into(),
        "/activity/j_1".into(),
        "/activity/j_1/output?computer=n_1".into(),
        "/activity/j_1/download?computer=n_1".into(),
        "/add".into(),
        "/tickets".into(),
        "/tickets/k_1".into(),
        "/assistant".into(),
        "/assistant/models".into(),
        "/assistant/models/m_1".into(),
        "/assistant/a_1".into(),
        format!("/connect/{id}"),
        format!("/computers/{id}"),
        "/calls/c_1".into(),
        "/no-such-page".into(),
    ];
    for path in &pages {
        for cookie in [None, Some("spawn_session=forged")] {
            let answer = app.open(path, cookie).await;
            assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{path}");
            assert!(!answer.text.contains("PC"), "{path}");
        }
    }
    for path in forms(&id) {
        let answer = app
            .post(
                &path,
                "spawn_session=forged",
                "csrf=x&reason=r",
                &[(header::ORIGIN, ORIGIN)],
            )
            .await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    assert_eq!(app.status(&id).await, NodeStatus::Pending);
}

/// Every route that changes something.
fn forms(id: &str) -> Vec<String> {
    vec![
        "/connect".into(),
        format!("/connect/{id}"),
        format!("/connect/{id}/refuse"),
        format!("/computers/{id}/run"),
        format!("/computers/{id}/remove"),
        format!("/computers/{id}/rename"),
        format!("/computers/{id}/call"),
        "/calls/c_1/cancel".into(),
        "/activity/j_1/stop".into(),
        "/add/windows".into(),
        "/tickets/k_1/reply".into(),
        "/tickets/k_1/take".into(),
        "/tickets/k_1/close".into(),
        "/assistant".into(),
        "/assistant/models".into(),
        "/assistant/models/m_1".into(),
        "/assistant/models/m_1/remove".into(),
        "/assistant/a_1/say".into(),
        "/assistant/a_1/run".into(),
        "/assistant/a_1/refuse".into(),
        "/assistant/a_1/stop".into(),
        "/assistant/a_1/delete".into(),
        "/update".into(),
        "/update/look".into(),
        "/logout".into(),
    ]
}

const FIELDS: &str = "held=0-0-n_1&model=m_1&address=http://127.0.0.1:9&text=hello&name=PC&device_type=laptop&purpose=support&reason=r&command=whoami&code=1";

/// Another website open in the same browser cannot use the dashboard, even
/// if the browser sent the cookie.
#[tokio::test]
async fn other_websites_cannot_use_the_session() {
    let app = app().await;
    let (id, _) = app.waiting(7, "PC").await;
    let browser = owner(&app).await;
    let good = format!("csrf={}&{FIELDS}", browser.csrf);
    for path in forms(&id) {
        // A missing or wrong anti-forgery value.
        for body in [FIELDS.to_owned(), format!("csrf=wrong&{FIELDS}")] {
            let answer = app
                .post(&path, &browser.cookie, &body, &[(header::ORIGIN, ORIGIN)])
                .await;
            assert_eq!(answer.status, StatusCode::FORBIDDEN, "{path} {body}");
        }
        // A foreign origin, even with the right value.
        for origin in [
            "https://evil.example",
            "null",
            "http://127.0.0.1:9999",
            "http://localhost:8444",
        ] {
            let answer = app
                .post(&path, &browser.cookie, &good, &[(header::ORIGIN, origin)])
                .await;
            assert_eq!(answer.status, StatusCode::FORBIDDEN, "{path} {origin}");
        }
        let site = header::HeaderName::from_static("sec-fetch-site");
        for value in ["cross-site", "same-site", "none"] {
            let answer = app
                .post(&path, &browser.cookie, &good, &[(site.clone(), value)])
                .await;
            assert_eq!(answer.status, StatusCode::FORBIDDEN, "{path} {value}");
        }
    }
    assert_eq!(app.status(&id).await, NodeStatus::Pending);
    let still = app.open("/", Some(&browser.cookie)).await;
    assert_eq!(still.status, StatusCode::OK, "not signed out either");

    // DNS rebinding: another name that points at this machine.
    for host in ["evil.example:8444", "evil.example", "localhost:8444"] {
        let request = Request::get("/")
            .header(header::HOST, host)
            .header(header::COOKIE, &browser.cookie)
            .body(Body::empty())
            .unwrap();
        let answer = call(&app.pages, request).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{host}");
        assert!(!answer.text.contains("PC"));
    }
}

#[tokio::test]
async fn pages_carry_the_security_headers() {
    let app = app().await;
    let browser = owner(&app).await;
    for (path, cookie) in [
        ("/", Some(browser.cookie.as_str())),
        ("/", None),
        ("/login?code=x", None),
        ("/assets/app.js", None),
    ] {
        let headers = app.open(path, cookie).await.headers;
        let policy = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(policy.contains("default-src 'none'") && !policy.contains("unsafe"));
        assert!(policy.contains("frame-ancestors 'none'"));
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    }
}

/// A session can do what its token can, and no more.
#[tokio::test]
async fn permissions_are_the_tokens() {
    let app = app().await;
    let (id, _) = app.waiting(7, "PC").await;
    let (active, _) = app.waiting(8, "ACTIVE").await;
    let admin = owner(&app).await;
    app.submit(
        &admin,
        &format!("/connect/{active}"),
        "name=ACTIVE&device_type=laptop&purpose=support",
    )
    .await;

    // A technician works with computers but cannot connect or remove them.
    let (token, _) = issue(&app.registry, "tech", Role::Technician, None).await;
    let tech = app.browser(&token).await;
    for path in [
        format!("/connect/{id}"),
        format!("/connect/{id}/refuse"),
        format!("/computers/{active}/remove"),
        format!("/computers/{active}/rename"),
        "/assistant/models".into(),
        "/assistant/models/m_1".into(),
        "/assistant/models/m_1/remove".into(),
    ] {
        let answer = app.submit(&tech, &path, FIELDS).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{path}");
    }
    let confirm = app
        .open(&format!("/connect/{id}"), Some(&tech.cookie))
        .await;
    assert_eq!(confirm.status, StatusCode::FORBIDDEN);

    // A viewer sees computers, never commands or their output.
    let (token, _) = issue(&app.registry, "viewer", Role::Viewer, None).await;
    let viewer = app.browser(&token).await;
    for path in [
        format!("/connect/{id}"),
        format!("/computers/{active}/run"),
        format!("/computers/{active}/remove"),
        format!("/computers/{active}/rename"),
        "/activity/j_1/stop".to_owned(),
        "/add/windows".into(),
        "/tickets/k_1/reply".into(),
        "/tickets/k_1/take".into(),
        "/tickets/k_1/close".into(),
        "/assistant".into(),
        "/assistant/models".into(),
        "/assistant/models/m_1".into(),
        "/assistant/models/m_1/remove".into(),
        "/assistant/a_1/say".into(),
        "/assistant/a_1/run".into(),
        "/assistant/a_1/refuse".into(),
        "/assistant/a_1/stop".into(),
        "/assistant/a_1/delete".into(),
    ] {
        let answer = app.submit(&viewer, &path, FIELDS).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{path}");
    }
    for path in [
        "/activity",
        "/activity/j_1",
        "/activity/j_1/output?computer=n_1",
        "/activity/j_1/download?computer=n_1",
        "/add",
        "/tickets",
        "/tickets/k_1",
        "/assistant",
        "/assistant/models",
        "/assistant/models/m_1",
        "/assistant/a_1",
    ] {
        let answer = app.open(path, Some(&viewer.cookie)).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{path}");
    }
    let page = app
        .open(&format!("/computers/{active}"), Some(&viewer.cookie))
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.text.contains("Run a command") && !page.text.contains("Remove this"));
    assert!(!page.text.contains("href=\"/tickets\""), "nor tickets");
    assert!(
        !page.text.contains("href=\"/assistant\""),
        "nor the assistant"
    );

    assert_eq!(app.status(&id).await, NodeStatus::Pending);
    assert_eq!(app.status(&active).await, NodeStatus::Active);
    assert!(app.audited("node.exec").await.is_empty());
    assert!(app.audited("node.revoke").await.is_empty());
}

/// Only an administrator updates the control machine, and it is audited.
#[tokio::test]
async fn an_administrator_updates_spawn() {
    let app = app().await;
    let admin = owner(&app).await;
    for (user, role) in [("tech", Role::Technician), ("viewer", Role::Viewer)] {
        let (token, _) = issue(&app.registry, user, role, None).await;
        let other = app.browser(&token).await;
        let home = app.open("/", Some(&other.cookie)).await.text;
        assert!(!home.contains("href=\"/update\""), "{role:?} is not told");
        let page = app.open("/update", Some(&other.cookie)).await;
        assert_eq!(page.status, StatusCode::FORBIDDEN);
        for path in ["/update", "/update/look"] {
            let answer = app.submit(&other, path, "").await;
            assert_eq!(answer.status, StatusCode::FORBIDDEN, "{role:?} {path}");
        }
    }
    assert_eq!(app.updates.installs.load(Ordering::SeqCst), 0);
    assert_eq!(app.updates.looks.load(Ordering::SeqCst), 0);
    assert!(app.audited("control.update").await.is_empty());

    let home = app.open("/", Some(&admin.cookie)).await.text;
    assert!(home.contains("Update to 99.0.0"), "{home}");
    let page = app.open("/update", Some(&admin.cookie)).await.text;
    assert!(page.contains("Spawn 99.0.0 is ready"), "{page}");
    app.submit(&admin, "/update/look", "").await;
    let done = app.submit(&admin, "/update", "").await;
    assert_eq!(done.location(), "/update");
    assert_eq!(app.updates.looks.load(Ordering::SeqCst), 1);
    assert_eq!(app.updates.installs.load(Ordering::SeqCst), 1);
    assert_eq!(app.audited("control.update").await.len(), 1);
}

/// A computer reached by its code brings only its own name; people give it
/// one they know.
#[tokio::test]
async fn a_computer_gets_the_name_people_know() {
    let app = app().await;
    let (id, _) = app.waiting(7, "DESKTOP-7").await;
    let admin = owner(&app).await;
    let details = "name=DESKTOP-7&device_type=laptop&purpose=support";
    app.submit(&admin, &format!("/connect/{id}"), details).await;
    let computer = format!("/computers/{id}");
    let page = app.open(&computer, Some(&admin.cookie)).await.text;
    assert!(
        page.contains("rename\" open>"),
        "a name is asked for: {page}"
    );

    let rename = format!("{computer}/rename");
    let body = "name=Grace%27s+laptop&owner=%3Cb%3EGrace";
    let saved = app.submit(&admin, &rename, body).await;
    assert_eq!(saved.location(), computer);
    let page = app.open(&computer, Some(&admin.cookie)).await.text;
    assert!(page.contains("laptop</h1>") && !page.contains("rename\" open>"));
    assert!(!page.contains("<b>Grace"), "names are escaped: {page}");
    let home = app.open("/", Some(&admin.cookie)).await.text;
    assert!(home.contains("laptop") && !home.contains("DESKTOP-7"));
    assert_eq!(app.audited("node.rename").await.len(), 1);

    // No name is no change.
    let empty = app.submit(&admin, &rename, "name=+&owner=").await;
    assert_eq!(empty.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(app.audited("node.rename").await.len(), 1);
}

#[tokio::test]
async fn a_session_ends_with_its_token_and_at_sign_out() {
    let app = app().await;
    let (token, token_id) = issue(&app.registry, "mary", Role::Technician, None).await;
    let browser = app.browser(&token).await;
    app.registry
        .revoke_api_token(&token_id, "left the company")
        .await
        .unwrap();
    let answer = app.open("/", Some(&browser.cookie)).await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);

    let browser = owner(&app).await;
    let out = app.submit(&browser, "/logout", "x=1").await;
    assert_eq!(out.status, StatusCode::OK);
    let answer = app.open("/", Some(&browser.cookie)).await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
}

/// Names come from the other computer: they are shown, never interpreted.
#[tokio::test]
async fn hostile_names_are_shown_as_text() {
    let app = app().await;
    let (id, _) = app.waiting(7, "<script>alert(1)</script>").await;
    let browser = owner(&app).await;
    for path in ["/".to_owned(), format!("/connect/{id}")] {
        let page = app.open(&path, Some(&browser.cookie)).await;
        assert!(!page.text.contains("<script>alert"), "{path}");
        assert!(page.text.contains("alert(1)"), "{path}");
    }
}

#[tokio::test]
async fn setup_files_download_with_a_token_that_needs_approval() {
    let app = app().await;
    let browser = owner(&app).await;
    let page = app.open("/add", Some(&browser.cookie)).await;
    assert!(page.text.contains("For Windows") && !page.text.contains("For Linux"));
    let file = app.submit(&browser, "/add/windows", "x=1").await;
    assert_eq!(file.status, StatusCode::OK);
    assert_eq!(file.text, "setup program");
    assert_eq!(
        file.headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"Spawn Node Setup.exe\""
    );
    let missing = app.submit(&browser, "/add/toaster", "x=1").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn running_on_an_offline_computer_is_explained() {
    let app = app().await;
    let (id, _) = app.waiting(7, "PC").await;
    let browser = owner(&app).await;
    app.submit(
        &browser,
        &format!("/connect/{id}"),
        "name=PC&device_type=laptop&purpose=support",
    )
    .await;
    let answer = app
        .submit(
            &browser,
            &format!("/computers/{id}/run"),
            "command=echo+%3Chi%3E&shell=default&limit=300",
        )
        .await;
    assert_eq!(answer.status, StatusCode::CONFLICT, "{}", answer.text);
    assert!(answer.text.contains("offline, so nothing was run"));
    assert!(
        answer.text.contains("hi") && !answer.text.contains("echo <hi>"),
        "the command is kept in the box, escaped"
    );
}

#[tokio::test]
async fn unknown_methods_do_not_reach_a_handler() {
    let app = app().await;
    let browser = owner(&app).await;
    let request = Request::builder()
        .method(Method::DELETE)
        .uri("/")
        .header(header::HOST, HOST)
        .header(header::COOKIE, &browser.cookie)
        .body(Body::empty())
        .unwrap();
    let answer = call(&app.pages, request).await;
    assert_eq!(answer.status, StatusCode::METHOD_NOT_ALLOWED);
}

/// Calling a computer is approving it in advance: it needs that permission,
/// is on record before anything is contacted, and belongs to the caller.
#[tokio::test]
async fn only_those_who_may_approve_can_call() {
    let app = calling_app().await;
    let (id, _) = app.waiting(7, "PC").await;
    let admin = owner(&app).await;
    app.submit(
        &admin,
        &format!("/connect/{id}"),
        "name=PC&device_type=laptop&purpose=support",
    )
    .await;

    // Nobody here has this code. Without the permission, that is the answer.
    for (user, role) in [("tech", Role::Technician), ("viewer", Role::Viewer)] {
        let (token, _) = issue(&app.registry, user, role, None).await;
        let browser = app.browser(&token).await;
        let answer = app.submit(&browser, "/connect", "code=000 000 001").await;
        assert_ne!(answer.status, StatusCode::SEE_OTHER, "{user}");
        let answer = app
            .submit(&browser, &format!("/computers/{id}/call"), "")
            .await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{user}");
        let page = app
            .open(&format!("/computers/{id}"), Some(&browser.cookie))
            .await;
        assert!(!page.text.contains("Ask to connect"), "{user}");
    }
    assert!(app.audited("node.ask").await.is_empty());

    let answer = app.submit(&admin, "/connect", "code=000 000 001").await;
    assert_eq!(answer.status, StatusCode::SEE_OTHER, "{}", answer.text);
    let call = answer.location().to_owned();
    assert!(call.starts_with("/calls/"), "{call}");
    assert_eq!(app.audited("node.ask").await.len(), 1);
    // The directory does not answer; the page says what to do about it.
    let page = loop {
        let page = app.open(&call, Some(&admin.cookie)).await;
        assert_eq!(page.status, StatusCode::OK);
        if page.text.contains("Try again") {
            break page;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(page.text.contains("connected to the internet"));

    // Someone else, even with every permission, does not see it.
    let (token, _) = issue(
        &app.registry,
        "other",
        Role::Admin,
        Some(Scope::ALL.to_vec()),
    )
    .await;
    let other = app.browser(&token).await;
    let answer = app.open(&call, Some(&other.cookie)).await;
    assert_eq!(answer.status, StatusCode::SEE_OTHER);

    // A code that is not one never becomes a call.
    let answer = app.submit(&admin, "/connect", "code=12345").await;
    assert_ne!(answer.status, StatusCode::SEE_OTHER);
    assert_eq!(app.audited("node.ask").await.len(), 1);

    // A computer that is offline is asked, by its page or its code.
    let answer = app
        .submit(&admin, &format!("/computers/{id}/call"), "")
        .await;
    assert!(answer.location().starts_with("/calls/"));
    assert_eq!(app.audited("node.ask").await.len(), 2);
}

/// A provider of models, until it is stopped.
fn provider(models: &'static str) -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
    let task = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
            let answer = format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{models}");
            stream.write_all(answer.as_bytes()).await.unwrap();
        }
    });
    (address, task)
}

/// Models are set up on their own page. A key is taken, never shown.
#[tokio::test]
async fn models_are_set_up_and_a_key_is_never_shown() {
    let app = app().await;
    let admin = owner(&app).await;
    let home = app.open("/assistant", Some(&admin.cookie)).await;
    assert!(
        home.text.contains("href=\"/assistant/models\""),
        "it says what is missing"
    );

    let path = "/assistant/models";
    let page = app.open(path, Some(&admin.cookie)).await;
    assert!(page.text.contains("Anthropic (Claude)"));
    for (wrong, says) in [
        ("provider=anthropic", "Paste your API key"),
        (
            "provider=other&address=http://192.168.1.5:8080&key=sk-secret-4711",
            "use https",
        ),
        (
            "provider=other&address=http://127.0.0.1:9&key=sk-secret-4711",
            "cannot be reached",
        ),
    ] {
        let answer = app.submit(&admin, path, wrong).await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(answer.text.contains(says), "{}", answer.text);
        assert!(!answer.text.contains("sk-secret"));
    }

    // The provider's list, then one of it.
    let (address, stop) = provider(r#"{"data":[{"id":"big","name":"<b>Big"},{"id":"near"}]}"#);
    let fields = format!("provider=other&address={address}&key=sk-secret-4711");
    let answer = app.submit(&admin, path, &fields).await;
    assert_eq!(answer.status, StatusCode::SEE_OTHER, "{}", answer.text);
    let choose = answer.location().to_owned();
    let home = app.open("/assistant", Some(&admin.cookie)).await;
    assert!(!home.text.contains("name=\"model\""), "none is chosen yet");
    let page = app.open(&choose, Some(&admin.cookie)).await;
    assert!(page.text.contains("value=\"near\"") && !page.text.contains("<b>Big"));
    let answer = app.submit(&admin, &choose, "model=near").await;
    let near = choose.rsplit('/').next().unwrap();
    assert_eq!(answer.location(), format!("/assistant?model={near}"));
    stop.abort();
    let listed = app.open(path, Some(&admin.cookie)).await;
    assert!(listed.text.contains("with a key"));
    let home = app.open(answer.location(), Some(&admin.cookie)).await;
    assert!(home.text.contains("near, on this computer"));
    for text in [&page.text, &listed.text, &home.text] {
        assert!(!text.contains("sk-secret"));
    }

    // A model that does not answer is explained in the conversation, and a
    // message that cannot be sent is not lost.
    let answer = app
        .submit(&admin, "/assistant", "model=m_gone&text=who is there")
        .await;
    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(answer.text.contains("who is there") && answer.text.contains("No such model"));
    let fields = format!("model={near}&text=<i>hello");
    let answer = app.submit(&admin, "/assistant", &fields).await;
    assert_eq!(answer.status, StatusCode::SEE_OTHER, "{}", answer.text);
    let chat = answer.headers[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let page = loop {
        let page = app.open(&chat, Some(&admin.cookie)).await;
        assert_eq!(page.status, StatusCode::OK, "{}", page.text);
        if !page.text.contains("data-busy") {
            break page.text;
        }
        assert!(std::time::Instant::now() < deadline, "{}", page.text);
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        page.contains("cannot be reached") && !page.contains("<i>hello"),
        "{page}"
    );
}
