//! Orchestrator tickets module: people at computers asking for help, and the
//! conversation until it is solved. HUMAN-EYES PATH (AGENT.md §3.3).
//!
//! - **From a computer** ([`Tickets::say`], [`Tickets::solved`],
//!   [`Tickets::of_node`]): the caller has proven which node it is. A node
//!   sees and writes only its own tickets, one open at a time.
//! - **By the team**: reading needs `job:read` and answering `node:exec`,
//!   the scopes of those who may see and do things on that computer. Viewers
//!   have neither: people write about private things.
//! - What people write is **untrusted text**: data for people to read, never
//!   a command. It is not copied into the audit log.
//! - Status follows [`Status::may_become`], and a database trigger enforces
//!   it as well.

use std::{sync::Arc, time::Duration};

use serde_json::json;
use spawn_orch_audit::{Action, AuditError, Entry, append};
use spawn_orch_kernel::{Clock, Db, DomainEvent, EventBus, Migrator, Timestamp, ids};
use spawn_orch_registry::{Principal, Scope};
use sqlx::SqliteConnection;

const TICKET_OPEN: Action = Action::new("ticket.open");
const TICKET_TAKE: Action = Action::new("ticket.take");
const TICKET_REPLY: Action = Action::new("ticket.reply");
const TICKET_CLOSE: Action = Action::new("ticket.close");
const TICKET_READ: Action = Action::new("ticket.read");

/// Longest message, in characters.
pub const MAX_TEXT: usize = 2000;
/// Most messages in one ticket.
const MAX_MESSAGES: i64 = 500;
/// Most messages from one computer…
const MAX_RECENT: i64 = 10;
/// …within this time.
const RECENT: Duration = Duration::from_secs(60);
/// Tickets and messages a computer gets back.
const SHOWN_TICKETS: i64 = 3;
const SHOWN_MESSAGES: i64 = 50;
/// Closed tickets on the team's list.
const SHOWN_CLOSED: i64 = 50;

/// This module's migrations.
#[must_use]
pub fn migrator() -> Migrator {
    sqlx::migrate!("./migrations")
}

/// How far a ticket is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Nobody has taken it yet.
    Open,
    /// Somebody works on it.
    InProgress,
    /// Done. Terminal: a new message starts another ticket.
    Closed,
}

impl Status {
    /// Every status.
    pub const ALL: [Self; 3] = [Self::Open, Self::InProgress, Self::Closed];

    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::InProgress => "in_progress",
            Self::Closed => "closed",
        }
    }

    /// Whether a ticket may go from this status to `next`.
    #[must_use]
    pub const fn may_become(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Open, Self::InProgress | Self::Closed) | (Self::InProgress, Self::Closed)
        )
    }

    fn parse(text: &str) -> Self {
        match text {
            "open" => Self::Open,
            "in_progress" => Self::InProgress,
            _ => Self::Closed,
        }
    }
}

/// Why something was not done.
#[derive(Debug, thiserror::Error)]
pub enum TicketError {
    /// The caller's token lacks the scope.
    #[error("this action needs the {0} scope")]
    Forbidden(Scope),
    /// No such ticket.
    #[error("no such ticket")]
    NotFound,
    /// It is closed, or the computer has none open.
    #[error("the ticket is closed")]
    Closed,
    /// Nothing was written, or too much.
    #[error("a message has 1 to {MAX_TEXT} characters")]
    Text,
    /// Too many messages.
    #[error("too many messages")]
    TooMany,
    /// Storage failed.
    #[error("storage error")]
    Store(#[from] sqlx::Error),
    /// Writing the audit row failed, so nothing was changed.
    #[error("audit error")]
    Audit(#[from] AuditError),
}

/// A ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket {
    /// Its id (`k_…`).
    pub ticket_id: String,
    /// Its number, for people.
    pub number: i64,
    /// The computer it came from.
    pub node_id: String,
    /// How far it is.
    pub status: Status,
    /// When it was opened.
    pub opened_at: Timestamp,
    /// When something last happened.
    pub updated_at: Timestamp,
    /// The user who works on it.
    pub taken_by: Option<String>,
    /// Who closed it: a user id, or the node id for the person there.
    pub closed_by: Option<String>,
    /// The first message, which says what it is about.
    pub about: String,
    /// Whether the last word is the person's: they wait for an answer.
    pub waiting: bool,
}

/// One message in a ticket.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Message {
    /// The user who wrote it; `None` is the person at the computer.
    pub user_id: Option<String>,
    /// The text, as written.
    pub text: String,
    /// When.
    pub at: Timestamp,
}

#[derive(sqlx::FromRow)]
struct Row {
    ticket_id: String,
    number: i64,
    node_id: String,
    status: String,
    opened_at: Timestamp,
    updated_at: Timestamp,
    taken_by: Option<String>,
    closed_by: Option<String>,
    about: String,
    waiting: bool,
}

impl From<Row> for Ticket {
    fn from(row: Row) -> Self {
        let status = Status::parse(&row.status);
        Self {
            ticket_id: row.ticket_id,
            number: row.number,
            node_id: row.node_id,
            status,
            opened_at: row.opened_at,
            updated_at: row.updated_at,
            taken_by: row.taken_by,
            closed_by: row.closed_by,
            about: row.about,
            waiting: row.waiting && status != Status::Closed,
        }
    }
}

macro_rules! select {
    ($rest:literal) => {
        concat!(
            "SELECT t.ticket_id, t.number, t.node_id, t.status, t.opened_at, t.updated_at, \
             t.taken_by, t.closed_by, \
             (SELECT text FROM ticket_messages m WHERE m.ticket_id = t.ticket_id \
              ORDER BY message_id LIMIT 1) AS about, \
             (SELECT user_id IS NULL FROM ticket_messages m WHERE m.ticket_id = t.ticket_id \
              ORDER BY message_id DESC LIMIT 1) AS waiting \
             FROM tickets t ",
            $rest
        )
    };
}

/// What someone wrote, made safe to keep: lines and tabs stay, other control
/// characters and those that change the direction of text go.
fn clean(text: &str) -> Result<String, TicketError> {
    let text: String = text
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| {
            matches!(c, '\n' | '\t')
                || !(c.is_control()
                    || matches!(c, '\u{200B}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}'))
        })
        .collect();
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MAX_TEXT {
        return Err(TicketError::Text);
    }
    Ok(text.to_owned())
}

fn require(by: &Principal, scope: Scope) -> Result<(), TicketError> {
    if by.has(scope) {
        Ok(())
    } else {
        Err(TicketError::Forbidden(scope))
    }
}

/// The tickets service. Cheap to clone.
#[derive(Clone)]
pub struct Tickets {
    db: Db,
    clock: Arc<dyn Clock>,
    events: EventBus,
}

impl Tickets {
    /// A service over a migrated store.
    #[must_use]
    pub fn new(db: Db, clock: Arc<dyn Clock>, events: EventBus) -> Self {
        Self { db, clock, events }
    }

    fn publish(&self, kind: &'static str, subject: &str, actor: &str, at: Timestamp) {
        self.events.publish(DomainEvent {
            kind,
            subject: subject.to_owned(),
            actor: actor.to_owned(),
            at,
        });
    }

    // ---- the person at a computer ---------------------------------------

    /// The person at `node_id` wrote something: it goes to their open
    /// ticket, or starts one.
    ///
    /// # Errors
    /// [`TicketError::Text`] or `TooMany`, or storage.
    pub async fn say(&self, node_id: &str, text: &str) -> Result<(), TicketError> {
        let text = clean(text)?;
        let now = self.clock.now();
        let mut tx = self.db.writer().begin().await?;
        let since = Timestamp(now.0 - i64::try_from(RECENT.as_secs()).unwrap_or(60));
        let recent: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM ticket_messages m JOIN tickets t ON t.ticket_id = m.ticket_id \
             WHERE t.node_id = ? AND m.user_id IS NULL AND m.at > ?",
        )
        .bind(node_id)
        .bind(since)
        .fetch_one(&mut *tx)
        .await?;
        if recent >= MAX_RECENT {
            return Err(TicketError::TooMany);
        }
        let open: Option<String> = sqlx::query_scalar(
            "SELECT ticket_id FROM tickets WHERE node_id = ? AND status <> 'closed'",
        )
        .bind(node_id)
        .fetch_optional(&mut *tx)
        .await?;
        let (ticket_id, action) = if let Some(ticket_id) = open {
            (ticket_id, TICKET_REPLY)
        } else {
            let ticket_id = fresh_id(&mut tx).await?;
            sqlx::query(
                "INSERT INTO tickets (ticket_id, number, node_id, status, opened_at, updated_at) \
                 VALUES (?, (SELECT COALESCE(MAX(number), 0) + 1 FROM tickets), ?, 'open', ?, ?)",
            )
            .bind(&ticket_id)
            .bind(node_id)
            .bind(now)
            .bind(now)
            .execute(&mut *tx)
            .await?;
            (ticket_id, TICKET_OPEN)
        };
        write(&mut tx, &ticket_id, None, &text, now).await?;
        record(
            &mut tx,
            now,
            action,
            node_id,
            &ticket_id,
            node_id,
            json!({}),
        )
        .await?;
        tx.commit().await?;
        self.publish("ticket.changed", &ticket_id, node_id, now);
        Ok(())
    }

    /// The person at `node_id` says that their open ticket is solved.
    ///
    /// # Errors
    /// [`TicketError::Closed`] if they have none open, or storage.
    pub async fn solved(&self, node_id: &str) -> Result<(), TicketError> {
        let open: Option<String> = sqlx::query_scalar(
            "SELECT ticket_id FROM tickets WHERE node_id = ? AND status <> 'closed'",
        )
        .bind(node_id)
        .fetch_optional(self.db.reader())
        .await?;
        let ticket_id = open.ok_or(TicketError::Closed)?;
        self.finish(
            &ticket_id,
            node_id,
            json!({ "by": "the person at the computer" }),
        )
        .await?;
        Ok(())
    }

    /// A computer's latest tickets with their latest messages, newest first.
    ///
    /// # Errors
    /// Storage.
    pub async fn of_node(&self, node_id: &str) -> Result<Vec<(Ticket, Vec<Message>)>, TicketError> {
        let rows: Vec<Row> = sqlx::query_as(select!(
            "WHERE t.node_id = ? ORDER BY t.number DESC LIMIT ?"
        ))
        .bind(node_id)
        .bind(SHOWN_TICKETS)
        .fetch_all(self.db.reader())
        .await?;
        let mut out = Vec::new();
        for row in rows {
            let ticket = Ticket::from(row);
            let messages = self.messages(&ticket.ticket_id, SHOWN_MESSAGES).await?;
            out.push((ticket, messages));
        }
        Ok(out)
    }

    // ---- the team -------------------------------------------------------

    /// How many tickets are not closed; `None` if `by` may not read them.
    ///
    /// # Errors
    /// Storage.
    pub async fn open_count(&self, by: &Principal) -> Result<Option<i64>, TicketError> {
        if !by.has(Scope::JobRead) {
            return Ok(None);
        }
        let count = sqlx::query_scalar("SELECT COUNT(*) FROM tickets WHERE status <> 'closed'")
            .fetch_one(self.db.reader())
            .await?;
        Ok(Some(count))
    }

    /// Every ticket that is not closed, those waiting for an answer longest
    /// first, then the last closed ones.
    ///
    /// # Errors
    /// [`TicketError::Forbidden`] without `job:read`, or storage.
    pub async fn list(&self, by: &Principal) -> Result<Vec<Ticket>, TicketError> {
        require(by, Scope::JobRead)?;
        let mut rows: Vec<Row> = sqlx::query_as(select!(
            "WHERE t.status <> 'closed' ORDER BY waiting DESC, t.updated_at, t.number"
        ))
        .fetch_all(self.db.reader())
        .await?;
        let closed: Vec<Row> = sqlx::query_as(select!(
            "WHERE t.status = 'closed' ORDER BY t.closed_at DESC, t.number DESC LIMIT ?"
        ))
        .bind(SHOWN_CLOSED)
        .fetch_all(self.db.reader())
        .await?;
        rows.extend(closed);
        Ok(rows.into_iter().map(Ticket::from).collect())
    }

    /// One ticket, by its id or its number, with its messages, oldest first.
    ///
    /// # Errors
    /// [`TicketError::Forbidden`] without `job:read`, `NotFound`, or storage.
    pub async fn get(
        &self,
        by: &Principal,
        ticket: &str,
    ) -> Result<(Ticket, Vec<Message>), TicketError> {
        require(by, Scope::JobRead)?;
        let ticket = self.one(ticket).await?;
        let messages = self.messages(&ticket.ticket_id, MAX_MESSAGES).await?;
        Ok((ticket, messages))
    }

    async fn one(&self, ticket: &str) -> Result<Ticket, TicketError> {
        let row: Option<Row> = sqlx::query_as(select!("WHERE t.ticket_id = ? OR t.number = ?"))
            .bind(ticket)
            .bind(number(ticket))
            .fetch_optional(self.db.reader())
            .await?;
        row.map(Ticket::from).ok_or(TicketError::NotFound)
    }

    /// Records that `by` was given what people wrote, through the API: all
    /// tickets, or one (its id and its computer's).
    ///
    /// # Errors
    /// Storage.
    pub async fn record_read(
        &self,
        by: &Principal,
        ticket: Option<(&str, &str)>,
    ) -> Result<(), TicketError> {
        let entry = Entry {
            action: TICKET_READ,
            actor: by.user_id(),
            subject: ticket.map_or("all", |(ticket_id, _)| ticket_id),
            node_id: ticket.map(|(_, node_id)| node_id),
            reason: None,
            detail: json!({ "api_token": by.token_id() }),
        };
        let mut tx = self.db.writer().begin().await?;
        append(&mut tx, self.clock.now(), &entry).await?;
        tx.commit().await?;
        Ok(())
    }

    /// `by` works on this ticket from now on, also if somebody else did.
    ///
    /// # Errors
    /// [`TicketError::Forbidden`] without `node:exec`, `NotFound`, `Closed`,
    /// or storage.
    pub async fn take(&self, by: &Principal, ticket: &str) -> Result<(), TicketError> {
        require(by, Scope::NodeExec)?;
        let now = self.clock.now();
        let mut tx = self.db.writer().begin().await?;
        let (ticket_id, node_id, before) = open_ticket(&mut tx, ticket).await?;
        let ticket_id = ticket_id.as_str();
        if before.as_deref() == Some(by.user_id()) {
            return Ok(());
        }
        take(&mut tx, by, ticket_id, &node_id, before, now).await?;
        tx.commit().await?;
        self.publish("ticket.changed", ticket_id, by.user_id(), now);
        Ok(())
    }

    /// Answers the person. Whoever answers a ticket that nobody has taken
    /// takes it.
    ///
    /// # Errors
    /// As [`Tickets::take`], and [`TicketError::Text`] or `TooMany`.
    pub async fn reply(
        &self,
        by: &Principal,
        ticket: &str,
        text: &str,
    ) -> Result<Ticket, TicketError> {
        require(by, Scope::NodeExec)?;
        let text = clean(text)?;
        let now = self.clock.now();
        let mut tx = self.db.writer().begin().await?;
        let (ticket_id, node_id, taken_by) = open_ticket(&mut tx, ticket).await?;
        let ticket_id = ticket_id.as_str();
        if taken_by.is_none() {
            take(&mut tx, by, ticket_id, &node_id, None, now).await?;
        }
        write(&mut tx, ticket_id, Some(by.user_id()), &text, now).await?;
        let detail = json!({ "api_token": by.token_id() });
        record(
            &mut tx,
            now,
            TICKET_REPLY,
            by.user_id(),
            ticket_id,
            &node_id,
            detail,
        )
        .await?;
        tx.commit().await?;
        self.publish("ticket.changed", ticket_id, by.user_id(), now);
        self.one(ticket_id).await
    }

    /// Closes a ticket for good.
    ///
    /// # Errors
    /// As [`Tickets::take`].
    pub async fn close(&self, by: &Principal, ticket: &str) -> Result<Ticket, TicketError> {
        require(by, Scope::NodeExec)?;
        let detail = json!({ "api_token": by.token_id() });
        self.finish(ticket, by.user_id(), detail).await
    }

    async fn finish(
        &self,
        ticket: &str,
        actor: &str,
        detail: serde_json::Value,
    ) -> Result<Ticket, TicketError> {
        let now = self.clock.now();
        let mut tx = self.db.writer().begin().await?;
        let (ticket_id, node_id, _) = open_ticket(&mut tx, ticket).await?;
        let ticket_id = ticket_id.as_str();
        sqlx::query(
            "UPDATE tickets SET status = 'closed', closed_at = ?, closed_by = ?, updated_at = ? \
             WHERE ticket_id = ?",
        )
        .bind(now)
        .bind(actor)
        .bind(now)
        .bind(ticket_id)
        .execute(&mut *tx)
        .await?;
        record(
            &mut tx,
            now,
            TICKET_CLOSE,
            actor,
            ticket_id,
            &node_id,
            detail,
        )
        .await?;
        tx.commit().await?;
        self.publish("ticket.changed", ticket_id, actor, now);
        self.one(ticket_id).await
    }

    /// The last `limit` messages, oldest first.
    async fn messages(&self, ticket_id: &str, limit: i64) -> Result<Vec<Message>, TicketError> {
        let mut messages: Vec<Message> = sqlx::query_as(
            "SELECT user_id, text, at FROM ticket_messages WHERE ticket_id = ? \
             ORDER BY message_id DESC LIMIT ?",
        )
        .bind(ticket_id)
        .bind(limit)
        .fetch_all(self.db.reader())
        .await?;
        messages.reverse();
        Ok(messages)
    }
}

/// `12` or `#12`: a ticket's number as people write it.
fn number(ticket: &str) -> Option<i64> {
    ticket.strip_prefix('#').unwrap_or(ticket).parse().ok()
}

/// A ticket that is not closed, by its id or number: its id, its node, and
/// who has taken it.
async fn open_ticket(
    conn: &mut SqliteConnection,
    ticket: &str,
) -> Result<(String, String, Option<String>), TicketError> {
    let row: Option<(String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT status, ticket_id, node_id, taken_by FROM tickets \
         WHERE ticket_id = ? OR number = ?",
    )
    .bind(ticket)
    .bind(number(ticket))
    .fetch_optional(conn)
    .await?;
    let (status, ticket_id, node_id, taken_by) = row.ok_or(TicketError::NotFound)?;
    if Status::parse(&status).may_become(Status::Closed) {
        Ok((ticket_id, node_id, taken_by))
    } else {
        Err(TicketError::Closed)
    }
}

async fn take(
    conn: &mut SqliteConnection,
    by: &Principal,
    ticket_id: &str,
    node_id: &str,
    before: Option<String>,
    now: Timestamp,
) -> Result<(), TicketError> {
    sqlx::query(
        "UPDATE tickets SET status = 'in_progress', taken_by = ?, updated_at = ? \
         WHERE ticket_id = ?",
    )
    .bind(by.user_id())
    .bind(now)
    .bind(ticket_id)
    .execute(&mut *conn)
    .await?;
    let detail = json!({ "api_token": by.token_id(), "from": before });
    record(
        conn,
        now,
        TICKET_TAKE,
        by.user_id(),
        ticket_id,
        node_id,
        detail,
    )
    .await
}

async fn write(
    conn: &mut SqliteConnection,
    ticket_id: &str,
    user_id: Option<&str>,
    text: &str,
    now: Timestamp,
) -> Result<(), TicketError> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ticket_messages WHERE ticket_id = ?")
        .bind(ticket_id)
        .fetch_one(&mut *conn)
        .await?;
    if count >= MAX_MESSAGES {
        return Err(TicketError::TooMany);
    }
    sqlx::query("INSERT INTO ticket_messages (ticket_id, user_id, text, at) VALUES (?, ?, ?, ?)")
        .bind(ticket_id)
        .bind(user_id)
        .bind(text)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    sqlx::query("UPDATE tickets SET updated_at = ? WHERE ticket_id = ?")
        .bind(now)
        .bind(ticket_id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

async fn record(
    conn: &mut SqliteConnection,
    now: Timestamp,
    action: Action,
    actor: &str,
    ticket_id: &str,
    node_id: &str,
    detail: serde_json::Value,
) -> Result<(), TicketError> {
    let entry = Entry {
        action,
        actor,
        subject: ticket_id,
        node_id: Some(node_id),
        reason: None,
        detail,
    };
    append(conn, now, &entry).await?;
    Ok(())
}

async fn fresh_id(conn: &mut SqliteConnection) -> Result<String, TicketError> {
    for _ in 0..ids::ID_ATTEMPTS {
        let id = ids::new_id("k");
        let taken: Option<i64> = sqlx::query_scalar("SELECT 1 FROM tickets WHERE ticket_id = ?")
            .bind(&id)
            .fetch_optional(&mut *conn)
            .await?;
        if taken.is_none() {
            return Ok(id);
        }
    }
    Err(TicketError::TooMany)
}
