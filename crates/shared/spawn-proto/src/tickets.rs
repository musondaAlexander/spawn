//! Asking for help from a computer (tickets). The **node opens a stream** of
//! its own on its connection (`spawn/1`) for each request: one [`ToTickets`],
//! one [`FromTickets`]. The control machine opens the streams for jobs, so
//! the two never meet.
//!
//! A control machine from before this does not take such streams; the node
//! gives up after a moment and says so. These enums are separate from the
//! control stream's and do not affect [`crate::PROTO_VER`]; they are
//! append-only as well.

use serde::{Deserialize, Serialize};

/// Longest message, in characters.
pub const MAX_MESSAGE: usize = 2000;

/// Sent by the node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToTickets {
    /// This computer's tickets.
    List,
    /// The person wrote something: it goes to the open ticket, or starts one.
    /// Untrusted text.
    Say {
        /// What they wrote.
        text: String,
    },
    /// The person says that their open ticket is solved.
    Solved,
}

/// Sent by the control machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromTickets {
    /// How things are now, the newest ticket first.
    Tickets(Vec<Ticket>),
    /// Nothing was changed.
    Refused(TicketProblem),
}

/// A ticket as the person at the computer sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    /// Its number, for talking about it.
    pub number: u32,
    /// How far it is.
    pub status: TicketStatus,
    /// Who works on it, once somebody does.
    pub taken_by: Option<String>,
    /// What was written, oldest first.
    pub messages: Vec<TicketMessage>,
}

/// How far a ticket is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TicketStatus {
    /// Nobody has taken it yet.
    Open,
    /// Somebody works on it.
    InProgress,
    /// Done. New messages start another ticket.
    Closed,
}

/// One message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketMessage {
    /// Who wrote it; `None` is the person at the computer.
    pub from: Option<String>,
    /// The text.
    pub text: String,
    /// When (Unix seconds, UTC).
    pub at: i64,
}

/// Why a request was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TicketProblem {
    /// Nothing was written, or too much.
    Text,
    /// Too many messages in a short time, or in this ticket.
    TooMany,
    /// It cannot be done now.
    Unavailable,
    /// The control machine does not know tickets yet (said by the node).
    TooOld,
    /// Not connected to anybody who could help (said by the node).
    NotConnected,
}
