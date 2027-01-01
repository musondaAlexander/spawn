//! Tickets: people at computers asking for help, and the conversation with
//! them. The rules are the tickets module's; what people wrote is untrusted
//! and only ever shown as text.

use std::collections::{BTreeMap, BTreeSet};

use askama::Template;
use axum::{
    Extension,
    extract::{Path, State as Shared},
    http::StatusCode,
    response::Response,
};
use serde::Deserialize;
use spawn_api::desk;
use spawn_orch_registry::{NodeFilter, Principal, Scope, short_name};
use spawn_orch_tickets::{Status, Ticket, TicketError, Tickets};

use super::{
    Checked, Dashboard, Nothing, Signed,
    pages::{Data, Frame, Problem, all, now, page, see_other},
    view::{self, State},
};

impl From<TicketError> for Problem {
    fn from(err: TicketError) -> Self {
        match err {
            TicketError::Forbidden(_) => Self::forbidden(
                "Your account cannot work with tickets, because people write about private \
                 things in them. Ask an administrator for access.",
            ),
            TicketError::NotFound => Self::not_found("ticket"),
            TicketError::Closed => Self::invalid(
                "This ticket was closed in the meantime. If the person writes again, that is a \
                 new ticket.",
            ),
            TicketError::Text => Self::invalid("Write between 1 and 2000 characters."),
            TicketError::TooMany => {
                Self::invalid("This ticket is full. Close it: the next message starts a new one.")
            }
            TicketError::Store(_) | TicketError::Audit(_) => {
                tracing::error!(%err, "dashboard: ticket operation failed");
                Self::internal()
            }
        }
    }
}

fn service(dashboard: &Dashboard) -> Result<&Tickets, Problem> {
    dashboard
        .0
        .tickets
        .as_ref()
        .ok_or_else(|| Problem::not_found("page"))
}

fn state(ticket: &Ticket, names: &BTreeMap<String, String>) -> State {
    let taken = ticket.taken_by.as_ref().map(|user| helper(names, user));
    let (words, class) = match (ticket.status, ticket.waiting) {
        (Status::Open, _) => ("New".to_owned(), "bad"),
        (Status::InProgress, waiting) => {
            let who = taken.unwrap_or_default();
            if waiting {
                (format!("{who}, waiting for an answer"), "busy")
            } else {
                (format!("{who} answered"), "live")
            }
        }
        (Status::Closed, _) => ("Closed".to_owned(), "off"),
    };
    State { words, class }
}

fn helper(names: &BTreeMap<String, String>, user: &str) -> String {
    names
        .get(user)
        .map_or("Someone", |name| short_name(name))
        .to_owned()
}

/// The names of all computers `by` can see.
async fn computers(
    dashboard: &Dashboard,
    by: &Principal,
) -> Result<BTreeMap<String, String>, Problem> {
    let views = dashboard
        .0
        .scheduler
        .nodes(by, &NodeFilter::default(), false)
        .await?;
    Ok(views
        .iter()
        .map(|view| (view.node.node_id.clone(), view::name_of(&view.node)))
        .collect())
}

const REMOVED: &str = "A removed computer";

struct Row {
    id: String,
    number: i64,
    about: String,
    computer: String,
    when: String,
    at: i64,
    state: State,
}

#[derive(Template)]
#[template(path = "tickets.html")]
struct TicketsPage {
    frame: Frame,
    open: Vec<Row>,
    closed: Vec<Row>,
}

impl From<&Row> for desk::Ticket {
    fn from(row: &Row) -> Self {
        Self {
            id: row.id.clone(),
            number: row.number,
            about: row.about.clone(),
            computer: row.computer.clone(),
            when: row.when.clone(),
            state: (&row.state).into(),
        }
    }
}

impl Data for TicketsPage {
    type Page = desk::Tickets;
    fn data(&self) -> Self::Page {
        desk::Tickets {
            frame: (&self.frame).into(),
            open: all(&self.open),
            closed: all(&self.closed),
        }
    }
}

pub(super) async fn tickets(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
) -> Result<Response, Problem> {
    let by = &signed.principal;
    let all = service(&dashboard)?.list(by).await?;
    let computers = computers(&dashboard, by).await?;
    let names = dashboard.0.registry.user_names(by).await?;
    let now = now();
    let (closed, open): (Vec<Ticket>, Vec<Ticket>) = all
        .into_iter()
        .partition(|ticket| ticket.status == Status::Closed);
    let rows = |tickets: Vec<Ticket>| {
        tickets
            .into_iter()
            .map(|ticket| Row {
                state: state(&ticket, &names),
                computer: computers
                    .get(&ticket.node_id)
                    .map_or(REMOVED, String::as_str)
                    .to_owned(),
                when: view::ago(ticket.updated_at.0, now),
                at: ticket.updated_at.0,
                id: ticket.ticket_id,
                number: ticket.number,
                about: ticket.about,
            })
            .collect()
    };
    page(
        StatusCode::OK,
        &TicketsPage {
            frame: Frame::new("Tickets", "tickets", &signed),
            open: rows(open),
            closed: rows(closed),
        },
    )
}

struct Said {
    who: String,
    person: bool,
    text: String,
    when: String,
    at: i64,
}

#[derive(Template)]
#[template(path = "ticket.html")]
struct TicketPage {
    frame: Frame,
    id: String,
    number: i64,
    computer: String,
    /// The computer's page, unless it was removed.
    computer_id: Option<String>,
    state: State,
    said: Vec<Said>,
    is_open: bool,
    can_answer: bool,
    /// Offer to take it: nobody or somebody else has it.
    can_take: bool,
}

impl Data for TicketPage {
    type Page = desk::TicketPage;
    fn data(&self) -> Self::Page {
        desk::TicketPage {
            frame: (&self.frame).into(),
            id: self.id.clone(),
            number: self.number,
            computer: self.computer.clone(),
            computer_id: self.computer_id.clone(),
            state: (&self.state).into(),
            said: self
                .said
                .iter()
                .map(|said| desk::Said {
                    who: said.who.clone(),
                    person: said.person,
                    text: said.text.clone(),
                    when: said.when.clone(),
                })
                .collect(),
            is_open: self.is_open,
            can_answer: self.can_answer,
            can_take: self.can_take,
        }
    }
}

pub(super) async fn ticket(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
) -> Result<Response, Problem> {
    let by = &signed.principal;
    let (ticket, messages) = service(&dashboard)?.get(by, &id).await?;
    let computers = computers(&dashboard, by).await?;
    let names = dashboard.0.registry.user_names(by).await?;
    let now = now();
    let computer = computers.get(&ticket.node_id).cloned();
    let is_open = ticket.status != Status::Closed;
    let can_answer = is_open && by.has(Scope::NodeExec);
    page(
        StatusCode::OK,
        &TicketPage {
            frame: Frame::new(format!("Ticket {}", ticket.number), "tickets", &signed),
            number: ticket.number,
            computer_id: computer.as_ref().map(|_| ticket.node_id.clone()),
            state: state(&ticket, &names),
            said: messages
                .into_iter()
                .map(|message| Said {
                    who: message.user_id.as_ref().map_or_else(
                        || computer.clone().unwrap_or_else(|| REMOVED.to_owned()),
                        |user| helper(&names, user),
                    ),
                    person: message.user_id.is_none(),
                    text: message.text,
                    when: view::ago(message.at.0, now),
                    at: message.at.0,
                })
                .collect(),
            computer: computer.unwrap_or_else(|| REMOVED.to_owned()),
            is_open,
            can_answer,
            can_take: can_answer && ticket.taken_by.as_deref() != Some(by.user_id()),
            id: ticket.ticket_id,
        },
    )
}

#[derive(Deserialize)]
pub(super) struct ReplyForm {
    #[serde(default)]
    text: String,
}

pub(super) async fn reply(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(form): Checked<ReplyForm>,
) -> Result<Response, Problem> {
    service(&dashboard)?
        .reply(&signed.principal, &id, &form.text)
        .await?;
    Ok(see_other(&format!("/tickets/{id}")))
}

pub(super) async fn take(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(Nothing {}): Checked<Nothing>,
) -> Result<Response, Problem> {
    service(&dashboard)?.take(&signed.principal, &id).await?;
    Ok(see_other(&format!("/tickets/{id}")))
}

pub(super) async fn close(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(Nothing {}): Checked<Nothing>,
) -> Result<Response, Problem> {
    service(&dashboard)?.close(&signed.principal, &id).await?;
    Ok(see_other("/tickets"))
}

/// The computers whose person has an open ticket, as far as `by` may know.
pub(super) async fn asking(
    dashboard: &Dashboard,
    by: &Principal,
) -> Result<BTreeSet<String>, Problem> {
    match &dashboard.0.tickets {
        Some(tickets) if by.has(Scope::JobRead) => Ok(tickets
            .list(by)
            .await?
            .into_iter()
            .filter(|ticket| ticket.status != Status::Closed)
            .map(|ticket| ticket.node_id)
            .collect()),
        _ => Ok(BTreeSet::new()),
    }
}

/// The open ticket of a computer, for its page: its id and what it is about.
pub(super) async fn asked_by(
    dashboard: &Dashboard,
    by: &Principal,
    node_id: &str,
) -> Result<Option<(String, String)>, Problem> {
    let Some(tickets) = &dashboard.0.tickets else {
        return Ok(None);
    };
    if !by.has(Scope::JobRead) {
        return Ok(None);
    }
    Ok(tickets
        .list(by)
        .await?
        .into_iter()
        .find(|ticket| ticket.node_id == node_id && ticket.status != Status::Closed)
        .map(|ticket| (ticket.ticket_id, ticket.about)))
}
