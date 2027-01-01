//! Pages of the server edition. HUMAN-EYES PATH: who may work through a
//! server, and joining one.
//!
//! - On a **controller**, *Server* joins a server by its number and opens
//!   that server's dashboard, which comes through the
//!   [`Uplink`](spawn_orch_relay::Uplink).
//! - On a **server**, *Controllers* shows its number and decides which
//!   controllers may work through it.
//!
//! Both need `node:approve`: they are for the person, never for Claude.

use askama::Template;
use axum::{
    Extension,
    extract::{Path, State as Shared},
    http::StatusCode,
    response::{Html, IntoResponse, Response},
};
use serde::Deserialize;
use spawn_api::desk;
use spawn_orch_registry::{Controller, ControllerStatus, Decider, Scope, ServerAction};
use spawn_orch_relay::{FindError, Uplink, UplinkError, UplinkStage};

use super::{
    Checked, Dashboard, Nothing, Signed,
    pages::{Data, Frame, Problem, ReasonForm, all, now, page, see_other},
    view,
};

fn for_people(signed: &Signed) -> Result<(), Problem> {
    if signed.principal.has(Scope::NodeApprove) {
        Ok(())
    } else {
        Err(Problem::forbidden(
            "Only an administrator can do this. Ask them, or open the dashboard with their key.",
        ))
    }
}

// ------------------------------------------------------------ a controller

#[derive(Template)]
#[template(path = "server.html")]
struct ServerPage {
    frame: Frame,
    /// Joined (or joining): the server's name or number, and how it stands.
    joined: Option<Joined>,
    number: String,
    error: Option<String>,
}

struct Joined {
    heading: String,
    number: String,
    code: String,
    state: view::State,
    detail: &'static str,
    can_open: bool,
}

impl Data for ServerPage {
    type Page = desk::Server;
    fn data(&self) -> Self::Page {
        desk::Server {
            frame: (&self.frame).into(),
            joined: self.joined.as_ref().map(|joined| desk::Joined {
                heading: joined.heading.clone(),
                number: joined.number.clone(),
                code: joined.code.clone(),
                state: (&joined.state).into(),
                detail: joined.detail.to_owned(),
                can_open: joined.can_open,
            }),
            number: self.number.clone(),
            error: self.error.clone(),
        }
    }
}

fn uplink(dashboard: &Dashboard) -> Result<&Uplink, Problem> {
    dashboard
        .0
        .uplink
        .as_ref()
        .map(|(uplink, _)| uplink)
        .ok_or_else(|| Problem::not_found("page"))
}

fn not_found_words(why: FindError) -> &'static str {
    match why {
        FindError::NotACode => NOT_A_NUMBER,
        FindError::Unknown => {
            "No server has that number. Check the digits, and that the server is switched on \
             and has internet access."
        }
        FindError::Unreachable => {
            "The directory that finds servers does not answer. Check this computer's internet \
             connection and try again."
        }
        FindError::Off => "Finding servers is turned off here (code_directory in control.conf).",
    }
}

const NOT_A_NUMBER: &str = "A server's number has 20 digits. Copy it again from the server.";

fn server_page(
    dashboard: &Dashboard,
    signed: &Signed,
    status: StatusCode,
    typed: String,
    error: Option<&str>,
) -> Result<Response, Problem> {
    let now = uplink(dashboard)?.view();
    let (words, class, detail) = match &now.stage {
        UplinkStage::None | UplinkStage::NotFound(_) => ("", "off", ""),
        UplinkStage::Looking => (
            "Looking for the server",
            "busy",
            "This takes a few seconds.",
        ),
        UplinkStage::Connecting => (
            "Not connected, trying again",
            "busy",
            "The server may be switched off or without internet access.",
        ),
        UplinkStage::Waiting => (
            "Waiting for approval",
            "busy",
            "Someone has to approve this controller on the server, under Controllers. It shows \
             the code below, so they can check that it is you.",
        ),
        UplinkStage::Approved => (
            "Connected",
            "live",
            "Computers, commands and history on the server are shared with everyone who works \
             through it.",
        ),
        UplinkStage::Refused => (
            "The server refused this controller",
            "bad",
            "It was turned away or removed there. Someone on the server can approve it again, \
             under Controllers. Then leave and join again.",
        ),
    };
    let missing = match &now.stage {
        UplinkStage::NotFound(why) => Some(not_found_words(*why)),
        _ => None,
    };
    let joined = !matches!(now.stage, UplinkStage::None | UplinkStage::NotFound(_));
    page(
        status,
        &ServerPage {
            frame: Frame::new("Server", "join", signed),
            joined: joined.then(|| Joined {
                heading: if now.server.is_empty() {
                    "Your server".to_owned()
                } else {
                    now.server.clone()
                },
                number: now.number.clone(),
                code: dashboard.0.own_code.clone(),
                state: view::State {
                    words: words.to_owned(),
                    class,
                },
                detail,
                can_open: now.stage == UplinkStage::Approved
                    && dashboard.0.uplink_address().is_some(),
            }),
            number: if typed.is_empty() { now.number } else { typed },
            error: error.or(missing).map(str::to_owned),
        },
    )
}

pub(super) async fn server(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
) -> Result<Response, Problem> {
    for_people(&signed)?;
    server_page(&dashboard, &signed, StatusCode::OK, String::new(), None)
}

#[derive(Deserialize)]
pub(super) struct JoinForm {
    #[serde(default)]
    number: String,
}

pub(super) async fn join(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Checked(form): Checked<JoinForm>,
) -> Result<Response, Problem> {
    for_people(&signed)?;
    let uplink = uplink(&dashboard)?;
    let Some(digits) = spawn_orch_relay::server_digits(&form.number) else {
        return server_page(
            &dashboard,
            &signed,
            StatusCode::UNPROCESSABLE_ENTITY,
            form.number,
            Some(NOT_A_NUMBER),
        );
    };
    let by = &signed.principal;
    dashboard
        .0
        .registry
        .record_server(by, ServerAction::Join, &digits)
        .await?;
    let grouped: Vec<&str> = [0, 4, 8, 12, 16]
        .into_iter()
        .filter_map(|at| digits.get(at..at + 4))
        .collect();
    uplink
        .join(&grouped.join(" "), by.user())
        .map_err(|err| failed(&err))?;
    Ok(see_other("/server"))
}

fn failed(err: &UplinkError) -> Problem {
    match err {
        UplinkError::NotANumber => Problem::invalid(NOT_A_NUMBER),
        UplinkError::NotConnected => Problem::invalid(
            "The server is not connected right now. Go back, wait until it says Connected, and \
             try again.",
        ),
        UplinkError::Store => Problem::internal(),
    }
}

pub(super) async fn leave(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Checked(Nothing {}): Checked<Nothing>,
) -> Result<Response, Problem> {
    for_people(&signed)?;
    let uplink = uplink(&dashboard)?;
    let number: String = uplink.view().number.split(' ').collect();
    if !number.is_empty() {
        dashboard
            .0
            .registry
            .record_server(&signed.principal, ServerAction::Leave, &number)
            .await?;
    }
    uplink.leave().map_err(|err| failed(&err))?;
    Ok(see_other("/server"))
}

/// Signs this browser in to the server's dashboard and goes there.
pub(super) async fn open(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Checked(Nothing {}): Checked<Nothing>,
) -> Result<Response, Problem> {
    for_people(&signed)?;
    let uplink = uplink(&dashboard)?;
    let address = dashboard
        .0
        .uplink_address()
        .ok_or_else(|| failed(&UplinkError::NotConnected))?;
    let number: String = uplink.view().number.split(' ').collect();
    dashboard
        .0
        .registry
        .record_server(&signed.principal, ServerAction::Open, &number)
        .await?;
    let code = uplink.sign_in().await.map_err(|err| failed(&err))?;
    // Plain hex, as our own server makes it: nothing else goes into a link.
    if code.expose().is_empty() || !code.expose().bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Problem::internal());
    }
    Ok(see_other(&format!(
        "http://{address}/login?code={}",
        code.expose()
    )))
}

/// What a browser gets that signed in from another address: it goes on by
/// itself. A redirect would not do, because browsers withhold a `Strict`
/// cookie for the whole chain of redirects that started elsewhere.
pub(super) fn go_on() -> Response {
    Html(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
         <meta http-equiv=\"refresh\" content=\"0;url=/\"><title>Spawn</title>\
         <p><a href=\"/\">Continue to the server</a></p></html>",
    )
    .into_response()
}

// ---------------------------------------------------------------- a server

#[derive(Template)]
#[template(path = "controllers.html")]
struct ControllersPage {
    frame: Frame,
    number: String,
    waiting: Vec<Row>,
    approved: Vec<Row>,
    removed: Vec<Row>,
}

struct Row {
    id: String,
    who: String,
    machine: String,
    code: String,
    since: String,
}

impl From<&Row> for desk::Controller {
    fn from(row: &Row) -> Self {
        Self {
            id: row.id.clone(),
            who: row.who.clone(),
            machine: row.machine.clone(),
            code: row.code.clone(),
            since: row.since.clone(),
        }
    }
}

impl Data for ControllersPage {
    type Page = desk::Controllers;
    fn data(&self) -> Self::Page {
        desk::Controllers {
            frame: (&self.frame).into(),
            number: self.number.clone(),
            waiting: all(&self.waiting),
            approved: all(&self.approved),
            removed: all(&self.removed),
        }
    }
}

pub(super) async fn controllers(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
) -> Result<Response, Problem> {
    for_people(&signed)?;
    let number = number(&dashboard)?;
    let all = dashboard
        .0
        .registry
        .controllers(Decider::User(&signed.principal))
        .await?;
    let now = now();
    let with = |status: ControllerStatus| {
        all.iter()
            .filter(|one| one.status == status)
            .map(|one: &Controller| Row {
                id: one.controller_id.clone(),
                who: one.who.clone(),
                machine: one.machine.clone(),
                code: one.code.clone(),
                since: view::ago(one.created_at.0, now),
            })
            .collect()
    };
    page(
        StatusCode::OK,
        &ControllersPage {
            frame: Frame::new("Controllers", "controllers", &signed),
            number,
            waiting: with(ControllerStatus::Pending),
            approved: with(ControllerStatus::Active),
            removed: with(ControllerStatus::Removed),
        },
    )
}

fn number(dashboard: &Dashboard) -> Result<String, Problem> {
    dashboard
        .0
        .server
        .as_ref()
        .map(|(number, _)| number.clone())
        .ok_or_else(|| Problem::not_found("page"))
}

pub(super) async fn approve(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(Nothing {}): Checked<Nothing>,
) -> Result<Response, Problem> {
    number(&dashboard)?;
    dashboard
        .0
        .registry
        .approve_controller(
            Decider::User(&signed.principal),
            &id,
            "approved on the Controllers page",
        )
        .await?;
    Ok(see_other("/controllers"))
}

pub(super) async fn remove(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(form): Checked<ReasonForm>,
) -> Result<Response, Problem> {
    number(&dashboard)?;
    dashboard
        .0
        .registry
        .remove_controller(Decider::User(&signed.principal), &id, &form.reason)
        .await?;
    Ok(see_other("/controllers"))
}
