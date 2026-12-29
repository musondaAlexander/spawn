//! Spawn wire protocol (SPAWN.md §6).
//!
//! Every type that crosses a process boundary to or from a node lives here.
//! The encoding is `postcard` (compact, not self-describing), so the layout
//! rules in `docs/protocol.md` are strict:
//!
//! - Enum variants are **append-only**. Never reorder, remove or change an
//!   existing variant; add a new one and bump [`PROTO_VER`].
//! - The orchestrator accepts protocol versions N and N-1 ([`negotiate`]).
//! - Guard G9 pins the byte layout of every message with golden vectors.
//!
//! [`AskToNode`] / [`AskToControl`] (connecting by code), [`ToServer`] /
//! [`FromServer`] (joining a server by its number), [`screen`] (seeing a
//! computer's screen), [`files`] (moving files) and [`ipc`] (the window on the
//! node) are separate conversations with their own versions.

mod ask;
mod bytes;
pub mod close;
pub mod files;
mod framing;
mod ids;
pub mod ipc;
mod join;
mod messages;
pub mod screen;
mod tickets;
mod token;
mod types;
mod version;

pub use ask::{AskToControl, AskToNode};
pub use bytes::{Digest, FixedBytes, PublicKeyBytes, SignatureBytes};
pub use framing::{FrameError, MAX_FRAME_LEN, decode, encode, read_frame, write_frame};
pub use ids::{JobId, NodeId, RequestId};
pub use join::{FromServer, SignInCode, ToServer};
pub use messages::{NodeToServer, ServerToNode};
pub use tickets::{
    FromTickets, MAX_MESSAGE, Ticket, TicketMessage, TicketProblem, TicketStatus, ToTickets,
};
pub use token::EnrollToken;
pub use types::{Arch, HealthSummary, Os, OutputStream, Shell};
pub use version::{MIN_PROTO_VER, PROTO_VER, UnsupportedVersion, negotiate};
