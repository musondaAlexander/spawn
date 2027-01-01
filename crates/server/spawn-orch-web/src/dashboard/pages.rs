//! The dashboard's pages. Handlers stay thin: read the form, call the
//! registry or the scheduler as the signed-in user, show the result in
//! plain words. HUMAN-EYES PATH: connecting, removing and running commands.

use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use askama::Template;
use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{Path, Query, State as Shared},
    http::{HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use serde::Deserialize;
use spawn_api::desk;
use spawn_orch_registry::{
    Approval, Choice, NewInstallerToken, Node, NodeFilter, NodeStatus, RegistryError, Scope,
    Vocabulary,
};
use spawn_orch_scheduler::{
    ExecSpec, FollowFrom, FollowUpdate, JobQuery, JobStatus, NodeRun, NodeView, OutputSelect,
    OutputStream, SchedulerError, Shell, history::stream_name,
};
use tokio::sync::mpsc;

use super::{
    AS_DATA, Checked, Dashboard, Nothing, SetupPlatform, Signed,
    view::{self, Computer, Entry, State},
};
use crate::{
    calls::{Calls, Stage, Why},
    jobs::{Lines, Utf8Carry},
};

/// Setup files made here work this long, on this many computers.
const SETUP_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
const SETUP_USES: u32 = 100;
/// Commands shown on a computer's page.
const RECENT: u32 = 8;
/// Lines of output a page starts with; the rest is one click away.
const FIRST_LINES: u64 = 2000;

pub(super) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_secs()).ok())
        .unwrap_or(0)
}

pub(super) fn see_other(to: &str) -> Response {
    let mut response = StatusCode::SEE_OTHER.into_response();
    if let Ok(to) = HeaderValue::from_str(to) {
        response.headers_mut().insert(header::LOCATION, to);
    }
    response
}

// ------------------------------------------------------------------ errors

/// A page that says what went wrong and what to do next.
#[derive(Debug)]
pub(super) struct Problem {
    status: StatusCode,
    title: &'static str,
    message: String,
    /// Offer the way back (there is a session to go back to).
    back: bool,
}

#[derive(Template)]
#[template(path = "problem.html")]
struct ProblemPage<'a> {
    title: &'a str,
    message: &'a str,
    back: bool,
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        if as_data() {
            let data = desk::Problem {
                title: self.title.to_owned(),
                message: self.message,
            };
            return (self.status, Json(data)).into_response();
        }
        let page = ProblemPage {
            title: self.title,
            message: &self.message,
            back: self.back,
        };
        let html = page.render().unwrap_or_else(|_| self.title.to_owned());
        (self.status, Html(html)).into_response()
    }
}

impl Problem {
    pub(super) fn new(status: StatusCode, title: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            title,
            message: message.into(),
            back: true,
        }
    }

    fn without_back(mut self) -> Self {
        self.back = false;
        self
    }

    pub(super) fn signed_out() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "Open the dashboard again",
            "You are signed out. Open Spawn Dashboard from the Start menu, or run \
             `spawn dashboard` in a terminal.",
        )
        .without_back()
    }

    pub(super) fn closed() -> Self {
        Self::new(
            StatusCode::OK,
            "Signed out",
            "To come back, open Spawn Dashboard from the Start menu, or run `spawn dashboard` \
             in a terminal.",
        )
        .without_back()
    }

    pub(super) fn link_used() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "This link no longer works",
            "Each link opens the dashboard once, within a minute. For a new one, open Spawn \
             Dashboard from the Start menu, or run `spawn dashboard` in a terminal.",
        )
        .without_back()
    }

    pub(super) fn stale_form() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "This page is out of date",
            "Nothing was changed. Go back to your computers and try again from there.",
        )
    }

    pub(super) fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong in Spawn Control",
            "The details are in its log. Try again. If it keeps happening, restart the \
             Spawn service.",
        )
    }

    pub(super) fn invalid(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "That did not work",
            message,
        )
    }

    pub(super) fn forbidden(message: &str) -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "You do not have access to this",
            message,
        )
    }

    pub(super) fn not_found(what: &'static str) -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "Not found",
            format!("There is no such {what}."),
        )
    }
}

fn forbidden_words(scope: Scope) -> &'static str {
    match scope {
        Scope::NodeRead => "Your account cannot see computers.",
        Scope::NodeEnroll => "Your account cannot make setup files.",
        Scope::NodeApprove => {
            "Your account cannot connect new computers. Ask an administrator to do it."
        }
        Scope::NodeRevoke => "Your account cannot remove computers. Ask an administrator to do it.",
        Scope::NodeExec => "Your account cannot run commands. Ask an administrator for access.",
        Scope::JobRead => {
            "Your account cannot see commands and their output, which can contain passwords."
        }
    }
}

impl From<RegistryError> for Problem {
    fn from(err: RegistryError) -> Self {
        match err {
            RegistryError::Forbidden(scope) => Self::new(
                StatusCode::FORBIDDEN,
                "You do not have access to this",
                forbidden_words(scope),
            ),
            RegistryError::NotFound => Self::not_found("computer or controller"),
            RegistryError::Validation(message) | RegistryError::Conflict(message) => {
                Self::invalid(sentence(&message))
            }
            RegistryError::InvalidTransition(_) => Self::new(
                StatusCode::CONFLICT,
                "This was already done",
                "Someone connected, refused or removed this computer in the meantime.",
            ),
            RegistryError::Ambiguous(_) => {
                Self::invalid("Several computers match. Choose one from the list.")
            }
            RegistryError::Store(_) | RegistryError::Audit(_) => {
                tracing::error!(%err, "dashboard: registry operation failed");
                Self::internal()
            }
        }
    }
}

impl From<SchedulerError> for Problem {
    fn from(err: SchedulerError) -> Self {
        match err {
            SchedulerError::Registry(err) => err.into(),
            SchedulerError::Validation(message) => Self::invalid(sentence(&message)),
            SchedulerError::NotActive(_) => {
                Self::invalid("This computer was removed, or is still waiting to be connected.")
            }
            SchedulerError::Offline => Self::new(
                StatusCode::CONFLICT,
                "The computer is offline",
                "The computer is offline, so nothing was run. Check that it is on and has \
                 internet access, then try again.",
            ),
            SchedulerError::Files(err) => Self::new(
                StatusCode::CONFLICT,
                "That did not work",
                super::files::words(err),
            ),
            SchedulerError::NoSuchJob => Self::new(
                StatusCode::CONFLICT,
                "Already finished",
                "The command ended before it could be stopped.",
            ),
            SchedulerError::JobNotFound | SchedulerError::NotInJob => Self::not_found("command"),
            SchedulerError::ChooseNode(_) => {
                Self::invalid("This command ran on several computers. Choose one.")
            }
            SchedulerError::OutputGone => Self::new(
                StatusCode::GONE,
                "This output is no longer kept",
                "Output is deleted after 30 days.",
            ),
            SchedulerError::Store(_) | SchedulerError::Audit(_) | SchedulerError::Io(_) => {
                tracing::error!(%err, "dashboard: scheduler operation failed");
                Self::internal()
            }
        }
    }
}

/// A service message as a sentence: capital letter, full stop.
fn sentence(message: &str) -> String {
    let mut chars = message.chars();
    let mut out: String = chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default();
    if !out.ends_with('.') {
        out.push('.');
    }
    out
}

pub(super) async fn missing() -> Problem {
    Problem::new(
        StatusCode::NOT_FOUND,
        "Page not found",
        "Start again from your computers.",
    )
}

/// The desktop app asked for this.
fn as_data() -> bool {
    AS_DATA.try_with(|asked| *asked).unwrap_or(false)
}

/// A page that is also there as data, for the desktop app.
pub(super) trait Data {
    /// What the app gets.
    type Page: serde::Serialize;
    fn data(&self) -> Self::Page;
}

/// Each item as what the desktop app gets.
pub(super) fn all<'a, T, U: From<&'a T>>(items: &'a [T]) -> Vec<U> {
    items.iter().map(U::from).collect()
}

/// Answers with a page: as HTML, or as its data.
pub(super) fn page(
    status: StatusCode,
    template: &(impl Template + Data),
) -> Result<Response, Problem> {
    if as_data() {
        return Ok((status, Json(template.data())).into_response());
    }
    match template.render() {
        Ok(html) => Ok((status, Html(html)).into_response()),
        Err(err) => {
            tracing::error!(%err, "cannot render a dashboard page");
            Err(Problem::internal())
        }
    }
}

/// What every signed-in page shows around its content.
pub(super) struct Frame {
    pub(super) title: String,
    pub(super) section: &'static str,
    pub(super) user: String,
    pub(super) csrf: String,
    /// The server's name, on a server's pages.
    pub(super) place: Option<String>,
    /// Offer the pages of the server edition.
    pub(super) can_join: bool,
    pub(super) controllers: bool,
    /// Tickets that are not closed; `None` hides the page.
    pub(super) tickets: Option<i64>,
    /// Offer the assistant.
    pub(super) assistant: bool,
    /// A new version of Spawn, for whoever may install it.
    pub(super) update: Option<String>,
}

impl Frame {
    pub(super) fn new(title: impl Into<String>, section: &'static str, signed: &Signed) -> Self {
        let person = signed.principal.has(Scope::NodeApprove);
        Self {
            title: title.into(),
            section,
            user: signed.principal.user().to_owned(),
            csrf: signed.csrf.clone(),
            place: signed.place.clone(),
            can_join: person && signed.can_join,
            controllers: person && signed.place.is_some(),
            tickets: signed.tickets,
            assistant: signed.assistant,
            update: signed.update.clone().filter(|_| person),
        }
    }
}

impl From<&Frame> for desk::Frame {
    fn from(frame: &Frame) -> Self {
        Self {
            title: frame.title.clone(),
            user: frame.user.clone(),
            csrf: frame.csrf.clone(),
            place: frame.place.clone(),
            can_join: frame.can_join,
            controllers: frame.controllers,
            tickets: frame.tickets,
            assistant: frame.assistant,
            update: frame.update.clone(),
        }
    }
}

// --------------------------------------------------------------- computers

#[derive(Template)]
#[template(path = "home.html")]
struct Home {
    frame: Frame,
    code: String,
    error: Option<String>,
    can_connect: bool,
    waiting: Vec<Computer>,
    computers: Vec<Computer>,
    online: usize,
}

impl Data for Home {
    type Page = desk::Home;
    fn data(&self) -> Self::Page {
        desk::Home {
            frame: (&self.frame).into(),
            error: self.error.clone(),
            can_connect: self.can_connect,
            waiting: all(&self.waiting),
            computers: all(&self.computers),
        }
    }
}

async fn home_page(
    dashboard: &Dashboard,
    signed: &Signed,
    status: StatusCode,
    code: String,
    error: Option<String>,
) -> Result<Response, Problem> {
    let now = now();
    let views = dashboard
        .0
        .scheduler
        .nodes(&signed.principal, &NodeFilter::default(), false)
        .await?;
    let (waiting, mut computers): (Vec<&NodeView>, Vec<&NodeView>) = views
        .iter()
        .partition(|view| view.node.status == NodeStatus::Pending);
    let asking = super::tickets::asking(dashboard, &signed.principal).await?;
    let drawings = dashboard.0.registry.drawings(&signed.principal).await?;
    // Connected ones first; each group stays in name order.
    computers.sort_by_key(|view| !view.online);
    let list = |views: Vec<&NodeView>| -> Vec<Computer> {
        views
            .into_iter()
            .map(|view| Computer {
                drawing: view
                    .node
                    .device_type
                    .as_ref()
                    .and_then(|kind| drawings.get(kind).cloned())
                    .unwrap_or_else(|| "screen".to_owned()),
                ..Computer::new(view, now)
            })
            .collect()
    };
    page(
        status,
        &Home {
            frame: Frame::new("Computers", "computers", signed),
            code,
            error,
            can_connect: signed.principal.has(Scope::NodeApprove),
            waiting: list(waiting),
            online: computers.iter().filter(|view| view.online).count(),
            computers: list(computers)
                .into_iter()
                .map(|computer: Computer| Computer {
                    asks: asking.contains(&computer.id),
                    ..computer
                })
                .collect(),
        },
    )
}

pub(super) async fn home(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
) -> Result<Response, Problem> {
    home_page(&dashboard, &signed, StatusCode::OK, String::new(), None).await
}

#[derive(Deserialize)]
pub(super) struct FindForm {
    #[serde(default)]
    code: String,
}

/// The code the person read out: find their computer. One that waits here
/// is a click away; any other is called, and its user accepts or declines.
pub(super) async fn find(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Checked(form): Checked<FindForm>,
) -> Result<Response, Problem> {
    let by = &signed.principal;
    let found = dashboard.0.registry.node_by_code(by, &form.code).await;
    let calls = dashboard
        .0
        .calls
        .as_ref()
        .filter(|_| by.has(Scope::NodeApprove));
    let (status, error) = match found {
        Ok(node) => match node.status {
            NodeStatus::Pending => return Ok(see_other(&format!("/connect/{}", node.node_id))),
            NodeStatus::Active => {
                let online = dashboard.0.scheduler.node(by, &node.node_id).await?.online;
                if let Some(calls) = calls.filter(|_| !online) {
                    let id = calls.start(by, &form.code, Some(&node)).await?;
                    return Ok(see_other(&format!("/calls/{id}")));
                }
                return Ok(see_other(&format!("/computers/{}", node.node_id)));
            }
            NodeStatus::Revoked => (StatusCode::CONFLICT, REMOVED),
        },
        Err(RegistryError::NotFound) if calls.is_some_and(Calls::finds_any_computer) => {
            let Some(calls) = calls else {
                return Err(Problem::internal());
            };
            let id = calls.start(by, &form.code, None).await?;
            return Ok(see_other(&format!("/calls/{id}")));
        }
        Err(RegistryError::Validation(_)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "A code has 9 digits. Ask them to read it again.",
        ),
        Err(RegistryError::NotFound) => (
            StatusCode::NOT_FOUND,
            "No computer has that code. Check the digits with them. If they have only just \
             run the setup file, wait a few seconds and try again.",
        ),
        Err(err) => return Err(err.into()),
    };
    home_page(
        &dashboard,
        &signed,
        status,
        form.code,
        Some(error.to_owned()),
    )
    .await
}

/// A code whose computer was removed or refused here (guard G5: that key
/// stays out for good).
const REMOVED: &str = "You removed or refused that computer earlier, so this code cannot be used \
     again. Ask them to open Spawn, choose \"Get a new code\", and read you the new one.";

#[derive(Template)]
#[template(path = "call.html")]
struct CallPage {
    frame: Frame,
    id: String,
    code: String,
    heading: &'static str,
    detail: &'static str,
    number: String,
    ringing: bool,
    finished: bool,
}

impl Data for CallPage {
    type Page = desk::Call;
    fn data(&self) -> Self::Page {
        desk::Call {
            frame: (&self.frame).into(),
            id: self.id.clone(),
            code: self.code.clone(),
            heading: self.heading.to_owned(),
            detail: self.detail.to_owned(),
            number: self.number.clone(),
            ringing: self.ringing,
            finished: self.finished,
        }
    }
}

fn why_words(why: Why) -> (&'static str, &'static str) {
    match why {
        Why::UnknownCode => (
            "No computer has this code",
            "Check the digits with them. If they are right, ask them to check that their \
             computer is connected to the internet, then try again.",
        ),
        Why::NoDirectory => (
            "The code could not be looked up",
            "Check that this computer is connected to the internet, then try again.",
        ),
        Why::Unreachable => (
            "That computer is not answering",
            "Ask them to check that it is switched on and connected to the internet, then try \
             again.",
        ),
        Why::Declined => (
            "They declined",
            "Nothing was changed on their computer. If they pressed the wrong button, ask again.",
        ),
        Why::NoAnswer => (
            "Nobody answered",
            "The question was on their screen, but nobody accepted. Try again when they are at \
             the computer.",
        ),
        Why::NobodyThere => (
            "Nobody can answer at that computer",
            "Ask them to sign in to it and open Spawn from the Start menu, then try again.",
        ),
        Why::Busy => (
            "That computer is busy",
            "It is showing another request, or had too many in a short time. Wait a few minutes, \
             then try again.",
        ),
        Why::Removed => ("This computer was removed", REMOVED),
        Why::Lost => (
            "The connection was lost",
            "The computer went offline during the call. Try again.",
        ),
        Why::Internal => (
            "Something went wrong in Spawn Control",
            "The details are in its log. Try again.",
        ),
    }
}

/// A call while it runs and when it failed; once accepted, the computer.
pub(super) async fn call(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
) -> Result<Response, Problem> {
    let Some(calls) = &dashboard.0.calls else {
        return Ok(see_other("/"));
    };
    // Unknown after a restart, or hung up: start again from the code.
    let Some(call) = calls.get(&signed.principal, &id) else {
        return Ok(see_other("/"));
    };
    let (heading, detail) = match &call.stage {
        Stage::Connected { node_id } => return Ok(see_other(&format!("/computers/{node_id}"))),
        Stage::Looking => ("Looking for their computer", "This takes a few seconds."),
        Stage::Calling => ("Calling their computer", "This takes a few seconds."),
        Stage::Ringing => (
            "Ask them to press Accept",
            "Your request is on their screen now.",
        ),
        Stage::Failed(why) => why_words(*why),
    };
    page(
        StatusCode::OK,
        &CallPage {
            frame: Frame::new("Connect a computer", "computers", &signed),
            id,
            code: call.code,
            heading,
            detail,
            number: calls.number().to_owned(),
            ringing: call.stage == Stage::Ringing,
            finished: call.stage.finished(),
        },
    )
}

/// Hangs up; the question leaves their screen.
pub(super) async fn hang_up(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(Nothing {}): Checked<Nothing>,
) -> Response {
    if let Some(calls) = &dashboard.0.calls {
        calls.cancel(&signed.principal, &id);
    }
    see_other("/")
}

/// Asks at a computer that has access turned off, or moved elsewhere.
pub(super) async fn call_again(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(Nothing {}): Checked<Nothing>,
) -> Result<Response, Problem> {
    let node = dashboard.0.registry.node(&signed.principal, &id).await?;
    let Some(calls) = &dashboard.0.calls else {
        return Ok(see_other(&format!("/computers/{}", node.node_id)));
    };
    let call = calls
        .start(&signed.principal, &node.connect_code, Some(&node))
        .await?;
    Ok(see_other(&format!("/calls/{call}")))
}

#[derive(Template)]
#[template(path = "connect.html")]
struct Confirm {
    frame: Frame,
    id: String,
    code: String,
    hostname: String,
    system: String,
    since: String,
    fingerprint: String,
    name: String,
    owner: String,
    device_types: Vec<Choice>,
    purposes: Vec<Choice>,
    device_type: String,
    purpose: String,
    error: Option<String>,
}

fn choices(list: &[Choice]) -> Vec<desk::Choice> {
    list.iter()
        .map(|one| desk::Choice {
            value: one.value.clone(),
            label: one.label.clone(),
        })
        .collect()
}

impl Data for Confirm {
    type Page = desk::Confirm;
    fn data(&self) -> Self::Page {
        desk::Confirm {
            frame: (&self.frame).into(),
            id: self.id.clone(),
            code: self.code.clone(),
            hostname: self.hostname.clone(),
            system: self.system.clone(),
            since: self.since.clone(),
            fingerprint: self.fingerprint.clone(),
            name: self.name.clone(),
            device_types: choices(&self.device_types),
            purposes: choices(&self.purposes),
            error: self.error.clone(),
        }
    }
}

#[derive(Default, Deserialize)]
pub(super) struct ConnectForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    owner: String,
    #[serde(default)]
    device_type: String,
    #[serde(default)]
    purpose: String,
}

fn confirm_page(
    signed: &Signed,
    node: Node,
    lists: Vocabulary,
    form: ConnectForm,
    error: Option<String>,
) -> Result<Response, Problem> {
    let status = if error.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    page(
        status,
        &Confirm {
            frame: Frame::new("Connect a computer", "computers", signed),
            id: node.node_id,
            code: node.connect_code,
            system: view::system(&node.os),
            since: view::ago(node.created_at.0, now()),
            fingerprint: node.fingerprint,
            name: if form.name.is_empty() {
                node.hostname.clone()
            } else {
                form.name
            },
            hostname: node.hostname,
            owner: form.owner,
            device_types: lists.device_types,
            purposes: lists.purposes,
            device_type: form.device_type,
            purpose: form.purpose,
            error,
        },
    )
}

pub(super) async fn confirm(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
) -> Result<Response, Problem> {
    if !signed.principal.has(Scope::NodeApprove) {
        return Err(RegistryError::Forbidden(Scope::NodeApprove).into());
    }
    let registry = &dashboard.0.registry;
    let node = registry.node(&signed.principal, &id).await?;
    if node.status != NodeStatus::Pending {
        return Ok(see_other(&format!("/computers/{}", node.node_id)));
    }
    let lists = registry.vocabulary(&signed.principal).await?;
    confirm_page(&signed, node, lists, ConnectForm::default(), None)
}

/// Approves the computer: it connects by itself within seconds.
pub(super) async fn connect(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(form): Checked<ConnectForm>,
) -> Result<Response, Problem> {
    let registry = &dashboard.0.registry;
    let owner = form.owner.trim();
    let approved = registry
        .approve(
            &signed.principal,
            &id,
            Approval {
                display_name: form.name.clone(),
                alias: None,
                owner: (!owner.is_empty()).then(|| owner.to_owned()),
                role: None,
                site_id: None,
                device_type: form.device_type.clone(),
                purpose: form.purpose.clone(),
                tags: BTreeMap::new(),
                reason: "connected from the dashboard".to_owned(),
            },
        )
        .await;
    match approved {
        Ok(node) => Ok(see_other(&format!("/computers/{}", node.node_id))),
        Err(RegistryError::Validation(message)) => {
            let node = registry.node(&signed.principal, &id).await?;
            let lists = registry.vocabulary(&signed.principal).await?;
            confirm_page(&signed, node, lists, form, Some(sentence(&message)))
        }
        Err(err) => Err(err.into()),
    }
}

#[derive(Deserialize)]
pub(super) struct ReasonForm {
    #[serde(default)]
    pub(super) reason: String,
}

/// Turns a waiting computer away for good.
pub(super) async fn refuse(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(form): Checked<ReasonForm>,
) -> Result<Response, Problem> {
    dashboard
        .0
        .registry
        .deny(&signed.principal, &id, &form.reason)
        .await?;
    Ok(see_other("/"))
}

struct ShellChoice {
    value: &'static str,
    label: &'static str,
}

const WINDOWS_SHELLS: [ShellChoice; 2] = [
    ShellChoice {
        value: "default",
        label: "PowerShell",
    },
    ShellChoice {
        value: "cmd",
        label: "Command Prompt",
    },
];
const UNIX_SHELLS: [ShellChoice; 2] = [
    ShellChoice {
        value: "default",
        label: "sh",
    },
    ShellChoice {
        value: "bash",
        label: "bash",
    },
];

fn shell(name: &str) -> Shell {
    match name {
        "cmd" => Shell::Cmd,
        "bash" => Shell::Bash,
        _ => Shell::Default,
    }
}

/// Time limits offered for a command, in seconds.
const LIMITS: [(u32, &str); 3] = [(300, "5 minutes"), (3600, "1 hour"), (86_400, "1 day")];

struct Vitals {
    cpu: String,
    memory: String,
    uptime: String,
}

#[derive(Template)]
#[template(path = "computer.html")]
struct ComputerPage {
    frame: Frame,
    id: String,
    name: String,
    state: State,
    identity_flag: bool,
    vitals: Option<Vitals>,
    can_run: bool,
    can_see: bool,
    can_move: bool,
    can_call: bool,
    can_remove: bool,
    can_rename: bool,
    /// The person there asks for help: the ticket, and what it is about.
    asks: Option<(String, String)>,
    /// Its Spawn is older than this one: the command that updates it, or
    /// `Some(None)` if it is too old for that.
    old_spawn: Option<Option<&'static str>>,
    agent_ver: String,
    owner: String,
    hostname: String,
    /// Still called what the computer calls itself: offer a name at once.
    unnamed: bool,
    error: Option<String>,
    command: String,
    shells: &'static [ShellChoice],
    limits: &'static [(u32, &'static str)],
    recent: Option<Vec<Entry>>,
    facts: Vec<(&'static str, String)>,
}

impl Data for ComputerPage {
    type Page = desk::ComputerPage;
    fn data(&self) -> Self::Page {
        desk::ComputerPage {
            frame: (&self.frame).into(),
            id: self.id.clone(),
            name: self.name.clone(),
            state: (&self.state).into(),
            identity_flag: self.identity_flag,
            vitals: self.vitals.as_ref().map(|vitals| desk::Vitals {
                cpu: vitals.cpu.clone(),
                memory: vitals.memory.clone(),
                uptime: vitals.uptime.clone(),
            }),
            can_run: self.can_run,
            can_see: self.can_see,
            can_move: self.can_move,
            can_call: self.can_call,
            can_remove: self.can_remove,
            can_rename: self.can_rename,
            asks: self.asks.as_ref().map(|(ticket, about)| desk::Asks {
                ticket: ticket.clone(),
                about: about.clone(),
            }),
            old_spawn: self.old_spawn.map(|command| desk::OldSpawn {
                command: command.map(str::to_owned),
            }),
            agent_ver: self.agent_ver.clone(),
            owner: self.owner.clone(),
            error: self.error.clone(),
            shells: self
                .shells
                .iter()
                .map(|shell| desk::Choice {
                    value: shell.value.to_owned(),
                    label: shell.label.to_owned(),
                })
                .collect(),
            recent: self.recent.as_deref().map(all),
            facts: self
                .facts
                .iter()
                .map(|(name, value)| desk::Fact {
                    name: (*name).to_owned(),
                    value: value.clone(),
                })
                .collect(),
        }
    }
}

fn facts(node: &Node, now: i64) -> Vec<(&'static str, String)> {
    let mut facts = vec![
        ("Computer name", node.hostname.clone()),
        (
            "System",
            format!("{} ({})", view::system(&node.os), node.arch),
        ),
    ];
    if let Some(owner) = &node.owner {
        facts.push(("Used by", owner.clone()));
    }
    if let Some(at) = node.approved_at {
        facts.push(("Added", view::ago(at.0, now)));
    }
    facts.extend([
        ("Code", node.connect_code.clone()),
        ("Name for the spawn command", node.alias.clone()),
        ("Agent version", node.agent_ver.clone()),
        ("Key fingerprint", node.fingerprint.clone()),
    ]);
    facts
}

async fn computer_page(
    dashboard: &Dashboard,
    signed: &Signed,
    id: &str,
    command: String,
    error: Option<Problem>,
) -> Result<Response, Problem> {
    let by = &signed.principal;
    let now = now();
    let view = dashboard.0.scheduler.node(by, id).await?;
    let node = &view.node;
    if node.status == NodeStatus::Pending {
        return Ok(see_other(&format!("/connect/{}", node.node_id)));
    }
    let recent = if by.has(Scope::JobRead) {
        let query = JobQuery {
            node: Some(node.node_id.clone()),
            limit: Some(RECENT),
            ..JobQuery::default()
        };
        Some(entries(dashboard, signed, &query).await?.0)
    } else {
        None
    };
    let active = node.status == NodeStatus::Active;
    let status = error.as_ref().map_or(StatusCode::OK, |error| error.status);
    page(
        status,
        &ComputerPage {
            frame: Frame::new(view::name_of(node), "computers", signed),
            id: node.node_id.clone(),
            name: view::name_of(node),
            state: view::connection(&view, now),
            identity_flag: node.identity_flag,
            vitals: view.health.map(|health| Vitals {
                cpu: format!("{:.0}%", health.cpu_percent),
                memory: format!(
                    "{} of {}",
                    view::size(health.mem_used_bytes),
                    view::size(health.mem_total_bytes)
                ),
                uptime: view::length(i64::try_from(health.uptime_s).unwrap_or(i64::MAX)),
            }),
            can_run: active && by.has(Scope::NodeExec),
            can_see: active
                && view.online
                && node.os == "windows"
                && spawn_orch_scheduler::may_see_screens(by),
            can_move: active && view.online && spawn_orch_scheduler::may_move_files(by),
            can_call: active
                && !view.online
                && dashboard.0.calls.is_some()
                && by.has(Scope::NodeApprove),
            can_remove: active && by.has(Scope::NodeRevoke),
            can_rename: active && by.has(Scope::NodeApprove),
            asks: super::tickets::asked_by(dashboard, by, &node.node_id).await?,
            old_spawn: super::updates::agent(node)
                .filter(|_| active && view.online && by.has(Scope::NodeExec))
                .map(|agent| match agent {
                    super::updates::Agent::CanUpdate(command) => Some(command),
                    super::updates::Agent::ByHand => None,
                }),
            agent_ver: node.agent_ver.clone(),
            owner: node.owner.clone().unwrap_or_default(),
            hostname: node.hostname.clone(),
            unnamed: node.display_name == node.hostname,
            error: error.map(|error| error.message),
            command,
            shells: if node.os == "windows" {
                &WINDOWS_SHELLS
            } else {
                &UNIX_SHELLS
            },
            limits: &LIMITS,
            recent,
            facts: facts(node, now),
        },
    )
}

pub(super) async fn computer(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
) -> Result<Response, Problem> {
    computer_page(&dashboard, &signed, &id, String::new(), None).await
}

#[derive(Deserialize)]
pub(super) struct RunForm {
    #[serde(default)]
    command: String,
    #[serde(default)]
    shell: String,
    limit: Option<u32>,
}

/// Runs a command on the computer. The same scheduler call as the API, so
/// the same permission, audit row and (later) policy apply.
pub(super) async fn run(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(form): Checked<RunForm>,
) -> Result<Response, Problem> {
    // The exact computer of the page, never a name that could match another.
    let node = dashboard.0.registry.node(&signed.principal, &id).await?;
    let started = dashboard
        .0
        .scheduler
        .exec(
            &signed.principal,
            ExecSpec {
                selector: node.node_id,
                // Browsers send line breaks as CR LF.
                command: form.command.replace("\r\n", "\n"),
                shell: shell(&form.shell),
                cwd: None,
                env: Vec::new(),
                timeout_s: form.limit,
            },
        )
        .await;
    match started {
        Ok(job) if signed.principal.has(Scope::JobRead) => {
            Ok(see_other(&format!("/activity/{}", job.job_id)))
        }
        Ok(job) => Ok(see_other(&format!("/computers/{}", job.node.node_id))),
        Err(err) => {
            let problem = Problem::from(err);
            if problem.status == StatusCode::FORBIDDEN {
                return Err(problem);
            }
            computer_page(&dashboard, &signed, &id, form.command, Some(problem)).await
        }
    }
}

#[derive(Deserialize)]
pub(super) struct NameForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    owner: String,
}

/// Gives a computer the name people here know it by.
pub(super) async fn rename(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(form): Checked<NameForm>,
) -> Result<Response, Problem> {
    let node = dashboard
        .0
        .registry
        .rename(
            &signed.principal,
            &id,
            &form.name,
            Some(&form.owner),
            "renamed on its page in the dashboard",
        )
        .await?;
    Ok(see_other(&format!("/computers/{}", node.node_id)))
}

/// Removes a computer: it is disconnected at once and cannot come back
/// with the same key.
pub(super) async fn remove(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(form): Checked<ReasonForm>,
) -> Result<Response, Problem> {
    dashboard
        .0
        .registry
        .revoke(&signed.principal, &id, &form.reason)
        .await?;
    Ok(see_other("/"))
}

// ---------------------------------------------------------------- activity

async fn entries(
    dashboard: &Dashboard,
    signed: &Signed,
    query: &JobQuery,
) -> Result<(Vec<Entry>, Option<String>), Problem> {
    let now = now();
    let page = dashboard.0.scheduler.jobs(&signed.principal, query).await?;
    let names = dashboard.0.registry.user_names(&signed.principal).await?;
    let jobs = page
        .jobs
        .iter()
        .map(|job| Entry::new(job, who(&names, &job.actor), now))
        .collect();
    Ok((jobs, page.next_before))
}

fn who(names: &BTreeMap<String, String>, actor: &str) -> String {
    names.get(actor).map_or(actor, String::as_str).to_owned()
}

#[derive(Template)]
#[template(path = "activity.html")]
struct Activity {
    frame: Frame,
    jobs: Vec<Entry>,
    older: Option<String>,
    first_page: bool,
}

impl Data for Activity {
    type Page = desk::Activity;
    fn data(&self) -> Self::Page {
        desk::Activity {
            frame: (&self.frame).into(),
            jobs: all(&self.jobs),
            older: self.older.clone(),
        }
    }
}

#[derive(Deserialize)]
pub(super) struct ActivityQuery {
    before: Option<String>,
}

pub(super) async fn activity(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Query(query): Query<ActivityQuery>,
) -> Result<Response, Problem> {
    let first_page = query.before.is_none();
    let query = JobQuery {
        before: query.before,
        ..JobQuery::default()
    };
    let (jobs, older) = entries(&dashboard, &signed, &query).await?;
    page(
        StatusCode::OK,
        &Activity {
            frame: Frame::new("Activity", "activity", &signed),
            jobs,
            older,
            first_page,
        },
    )
}

struct StreamView {
    name: &'static str,
    label: &'static str,
    empty: bool,
}

/// One computer's part of a command.
struct Part {
    id: String,
    name: String,
    state: State,
    running: bool,
    took: Option<String>,
    truncated: bool,
    streams: Vec<StreamView>,
}

impl Part {
    fn new(run: NodeRun) -> Self {
        let running = run.status == JobStatus::Running;
        let stream = |stream, label| StreamView {
            name: stream_name(stream),
            label,
            empty: !running && run.printed(stream) == 0,
        };
        Self {
            state: view::outcome(&run),
            running,
            took: run.duration_ms.map(view::duration),
            truncated: run.truncated,
            streams: vec![
                stream(OutputStream::Stdout, "Output"),
                stream(OutputStream::Stderr, "Errors"),
            ],
            id: run.node_id,
            name: run.display_name,
        }
    }
}

#[derive(Template)]
#[template(path = "job.html")]
struct JobPage {
    frame: Frame,
    id: String,
    command: String,
    who: String,
    when: String,
    at: i64,
    can_run: bool,
    can_stop: bool,
    parts: Vec<Part>,
}

impl Data for JobPage {
    type Page = desk::JobPage;
    fn data(&self) -> Self::Page {
        desk::JobPage {
            frame: (&self.frame).into(),
            id: self.id.clone(),
            command: self.command.clone(),
            who: self.who.clone(),
            when: self.when.clone(),
            can_stop: self.can_stop,
            parts: self
                .parts
                .iter()
                .map(|part| desk::JobPart {
                    id: part.id.clone(),
                    name: part.name.clone(),
                    state: (&part.state).into(),
                    running: part.running,
                    took: part.took.clone(),
                    truncated: part.truncated,
                })
                .collect(),
        }
    }
}

pub(super) async fn job(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
) -> Result<Response, Problem> {
    let by = &signed.principal;
    let job = dashboard.0.scheduler.job_record(by, &id).await?;
    let names = dashboard.0.registry.user_names(by).await?;
    let parts: Vec<Part> = job.runs.into_iter().map(Part::new).collect();
    page(
        StatusCode::OK,
        &JobPage {
            frame: Frame::new("Command", "activity", &signed),
            id: job.job_id,
            command: job.command,
            who: who(&names, &job.actor),
            when: view::ago(job.created_at.0, now()),
            at: job.created_at.0,
            can_run: by.has(Scope::NodeExec),
            can_stop: by.has(Scope::NodeExec) && parts.iter().any(|part| part.running),
            parts,
        },
    )
}

#[derive(Deserialize)]
pub(super) struct OutputQuery {
    computer: String,
    #[serde(default)]
    stream: String,
    /// Everything, not only the last lines.
    #[serde(default)]
    all: bool,
}

fn stream_of(name: &str) -> OutputStream {
    if name == "stderr" {
        OutputStream::Stderr
    } else {
        OutputStream::Stdout
    }
}

/// Output as plain text, sent as it is printed until the command ends. One
/// audit row per view, however long it is followed.
pub(super) async fn output(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Query(query): Query<OutputQuery>,
) -> Result<Response, Problem> {
    let from = if query.all {
        FollowFrom::Start
    } else {
        FollowFrom::Tail(FIRST_LINES)
    };
    let mut follow = dashboard
        .0
        .scheduler
        .follow_output(
            &signed.principal,
            &id,
            Some(&query.computer),
            stream_of(&query.stream),
            from,
        )
        .await?;
    let (tx, rx) = mpsc::channel::<Bytes>(16);
    tokio::spawn(async move {
        let mut carry = Utf8Carry::default();
        loop {
            let update = tokio::select! {
                update = follow.updates.recv() => update,
                () = tx.closed() => return,
            };
            let Some(FollowUpdate::Output(bytes)) = update else {
                return;
            };
            let text = carry.push(&bytes);
            if !text.is_empty() && tx.send(Bytes::from(text)).await.is_err() {
                return;
            }
        }
    });
    Ok((
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        Body::from_stream(Lines(rx)),
    )
        .into_response())
}

/// The whole kept output as a file.
pub(super) async fn download(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Query(query): Query<OutputQuery>,
) -> Result<Response, Problem> {
    let page = dashboard
        .0
        .scheduler
        .output(
            &signed.principal,
            &id,
            Some(&query.computer),
            stream_of(&query.stream),
            OutputSelect::All,
        )
        .await?;
    let name = format!(
        "{}-{}-{}.txt",
        page.run.alias,
        page.job_id,
        stream_name(page.stream)
    );
    Ok(attachment(&name, page.selected.bytes))
}

fn attachment(name: &str, bytes: Vec<u8>) -> Response {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    (
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{safe}\""),
            ),
        ],
        bytes,
    )
        .into_response()
}

#[derive(Deserialize)]
pub(super) struct Empty {}

pub(super) async fn stop(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(Empty {}): Checked<Empty>,
) -> Result<Response, Problem> {
    match dashboard.0.scheduler.cancel(&signed.principal, &id).await {
        // Already over: the page shows how it ended.
        Ok(()) | Err(SchedulerError::NoSuchJob) => Ok(see_other(&format!("/activity/{id}"))),
        Err(err) => Err(err.into()),
    }
}

// ---------------------------------------------------------- add a computer

#[derive(Template)]
#[template(path = "add.html")]
struct Add {
    frame: Frame,
    windows: bool,
    linux: bool,
}

impl Data for Add {
    type Page = desk::Add;
    fn data(&self) -> Self::Page {
        desk::Add {
            frame: (&self.frame).into(),
            windows: self.windows,
            linux: self.linux,
        }
    }
}

pub(super) async fn add(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
) -> Result<Response, Problem> {
    if !signed.principal.has(Scope::NodeEnroll) {
        return Err(RegistryError::Forbidden(Scope::NodeEnroll).into());
    }
    let setup = Arc::clone(&dashboard.0.setup);
    let platforms = tokio::task::spawn_blocking(move || setup.platforms())
        .await
        .map_err(|_| Problem::internal())?;
    page(
        StatusCode::OK,
        &Add {
            frame: Frame::new("Add a computer", "add", &signed),
            windows: platforms.contains(&SetupPlatform::Windows),
            linux: platforms.contains(&SetupPlatform::Linux),
        },
    )
}

/// Makes a setup file with a fresh installer token (audited): computers it
/// enrols always wait to be connected by a person.
pub(super) async fn setup_file(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(platform): Path<String>,
    Checked(Empty {}): Checked<Empty>,
) -> Result<Response, Problem> {
    let platform = match platform.as_str() {
        "windows" => SetupPlatform::Windows,
        "linux" => SetupPlatform::Linux,
        _ => return Err(Problem::not_found("setup file")),
    };
    let issued = dashboard
        .0
        .registry
        .create_installer_token(
            &signed.principal,
            NewInstallerToken {
                ttl: SETUP_TTL,
                max_uses: SETUP_USES,
                reason: Some("setup file downloaded from the dashboard".to_owned()),
            },
        )
        .await?;
    let setup = Arc::clone(&dashboard.0.setup);
    let built = tokio::task::spawn_blocking(move || setup.build(platform, issued.secret.expose()))
        .await
        .map_err(|_| Problem::internal())?;
    match built {
        Ok(file) => Ok(attachment(&file.file_name, file.bytes)),
        Err(err) => {
            tracing::error!(%err, "cannot make a setup file");
            Err(Problem::internal())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_messages_become_sentences() {
        assert_eq!(sentence("command is required"), "Command is required.");
        assert_eq!(sentence("Done."), "Done.");
    }

    #[test]
    fn file_names_cannot_break_the_header() {
        let response = attachment("a\"; x=\r\nb.exe", Vec::new());
        assert_eq!(
            response.headers()[header::CONTENT_DISPOSITION],
            "attachment; filename=\"a__ x___b.exe\""
        );
    }
}
