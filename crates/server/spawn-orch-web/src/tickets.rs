//! `/api/v1/tickets`: people asking for help. Reading needs `job:read`,
//! answering and closing `node:exec`; the tickets module checks that before
//! it looks anything up, and records every answer that carries what people
//! wrote (`ticket.read`).
//!
//! `{ticket}` is a ticket's number or its id.

use std::collections::BTreeMap;

use axum::{
    Extension, Json,
    extract::{Path, State, rejection::PathRejection},
};
use spawn_api::{
    ApiError, ErrorCode,
    ticket::{Ticket as ApiTicket, TicketDetail, TicketList, TicketMessage, TicketReply},
};
use spawn_orch_registry::{NodeFilter, Principal, RegistryError, short_name};
use spawn_orch_tickets::{Ticket, TicketError, Tickets};

use crate::{WebError, WebState, api::ApiJson, jobs::scheduler};

impl From<TicketError> for WebError {
    fn from(err: TicketError) -> Self {
        let (code, message) = match err {
            TicketError::Forbidden(scope) => return RegistryError::Forbidden(scope).into(),
            TicketError::NotFound => (ErrorCode::NotFound, "no such ticket".to_owned()),
            TicketError::Closed => (ErrorCode::Conflict, "the ticket is closed".to_owned()),
            err @ TicketError::Text => (ErrorCode::ValidationFailed, err.to_string()),
            TicketError::TooMany => (
                ErrorCode::Conflict,
                "the ticket has too many messages; close it".to_owned(),
            ),
            TicketError::Store(_) | TicketError::Audit(_) => {
                tracing::error!(%err, "ticket operation failed");
                return Self::internal();
            }
        };
        Self(ApiError::new(code, message))
    }
}

fn service(state: &WebState) -> Result<&Tickets, WebError> {
    state.tickets.as_ref().ok_or_else(|| {
        WebError(ApiError::new(
            ErrorCode::Unavailable,
            "tickets are not available on this control machine",
        ))
    })
}

/// Names for the ids in tickets, as far as `by` may see them.
struct Names {
    computers: BTreeMap<String, String>,
    users: BTreeMap<String, String>,
}

impl Names {
    async fn load(state: &WebState, by: &Principal) -> Result<Self, WebError> {
        // Someone who may answer but not list computers gets ids only.
        if !by.has(spawn_orch_registry::Scope::NodeRead) {
            return Ok(Self {
                computers: BTreeMap::new(),
                users: BTreeMap::new(),
            });
        }
        let nodes = scheduler(state)?
            .nodes(by, &NodeFilter::default(), false)
            .await?;
        Ok(Self {
            computers: nodes
                .into_iter()
                .map(|view| (view.node.node_id, view.node.display_name))
                .collect(),
            users: state.registry.user_names(by).await?,
        })
    }

    fn user(&self, id: &str) -> String {
        self.users
            .get(id)
            .map_or(id, |name| short_name(name))
            .to_owned()
    }

    fn ticket(&self, ticket: Ticket) -> ApiTicket {
        ApiTicket {
            number: ticket.number,
            computer: self.computers.get(&ticket.node_id).cloned(),
            taken_by: ticket.taken_by.as_deref().map(|user| self.user(user)),
            ticket_id: ticket.ticket_id,
            node_id: ticket.node_id,
            status: ticket.status.as_str().to_owned(),
            waiting: ticket.waiting,
            about: ticket.about,
            opened_at: ticket.opened_at.0,
            updated_at: ticket.updated_at.0,
        }
    }
}

pub(crate) async fn list(
    State(state): State<WebState>,
    Extension(by): Extension<Principal>,
) -> Result<Json<TicketList>, WebError> {
    let tickets = service(&state)?;
    let all = tickets.list(&by).await?;
    let names = Names::load(&state, &by).await?;
    tickets.record_read(&by, None).await?;
    Ok(Json(TicketList {
        tickets: all.into_iter().map(|one| names.ticket(one)).collect(),
    }))
}

fn wanted(path: Result<Path<String>, PathRejection>) -> Result<String, WebError> {
    path.map(|Path(ticket)| ticket)
        .map_err(|_| TicketError::NotFound.into())
}

async fn detail(state: &WebState, by: &Principal, id: &str) -> Result<TicketDetail, WebError> {
    let (ticket, messages) = service(state)?.get(by, id).await?;
    let names = Names::load(state, by).await?;
    Ok(TicketDetail {
        ticket: names.ticket(ticket),
        messages: messages
            .into_iter()
            .map(|message| TicketMessage {
                from: message.user_id.as_deref().map(|user| names.user(user)),
                text: message.text,
                at: message.at.0,
            })
            .collect(),
    })
}

pub(crate) async fn show(
    State(state): State<WebState>,
    Extension(by): Extension<Principal>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<TicketDetail>, WebError> {
    let detail = detail(&state, &by, &wanted(path)?).await?;
    service(&state)?
        .record_read(
            &by,
            Some((&detail.ticket.ticket_id, &detail.ticket.node_id)),
        )
        .await?;
    Ok(Json(detail))
}

pub(crate) async fn reply(
    State(state): State<WebState>,
    Extension(by): Extension<Principal>,
    path: Result<Path<String>, PathRejection>,
    ApiJson(reply): ApiJson<TicketReply>,
) -> Result<Json<ApiTicket>, WebError> {
    let changed = service(&state)?
        .reply(&by, &wanted(path)?, &reply.text)
        .await?;
    Ok(Json(Names::load(&state, &by).await?.ticket(changed)))
}

pub(crate) async fn close(
    State(state): State<WebState>,
    Extension(by): Extension<Principal>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<ApiTicket>, WebError> {
    let changed = service(&state)?.close(&by, &wanted(path)?).await?;
    Ok(Json(Names::load(&state, &by).await?.ticket(changed)))
}
