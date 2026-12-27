//! Joining a server by its number (ALPN `spawn-join/1`). Here a **computer
//! or a controller dials the server**, which it found by its number; both
//! ends are authenticated by key.
//!
//! The joiner opens one bidirectional stream and sends one [`ToServer`].
//!
//! - A **client** gets one [`FromServer`] and hangs up. Once a person on the
//!   server approved it, it connects as a node, with `Hello` (`spawn/1`).
//! - A **controller** stays connected. The server says what it thinks of it
//!   and says so again when that changes. An approved controller may ask for
//!   [`ToServer::SignIn`], and every further stream it opens carries one
//!   HTTP connection to the server's dashboard.
//!
//! These enums are separate from the node channel's, so they do not affect
//! [`crate::PROTO_VER`]; they are append-only as well, and an incompatible
//! change gets a new ALPN.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{
    bytes::Digest,
    ids::NodeId,
    types::{Arch, Os},
};

/// Sent by whoever joins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToServer {
    /// A computer asks to be managed by the server, as in `Enroll`.
    Client {
        /// Agent build version.
        agent_ver: String,
        /// Operating system.
        os: Os,
        /// CPU architecture.
        arch: Arch,
        /// Hardware fingerprint.
        hw_fp: Digest,
        /// Host name.
        hostname: String,
    },
    /// A controller asks to work through the server. Both names are claims:
    /// only the key of the connection is proven.
    Controller {
        /// Who asks.
        who: String,
        /// The controller's machine name.
        machine: String,
    },
    /// An approved controller wants to open the server's dashboard.
    SignIn,
}

/// Sent by the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromServer {
    /// The computer is registered; it may connect with `Hello`.
    Client {
        /// Its id on the server.
        node_id: NodeId,
        /// The server's name.
        server: String,
    },
    /// The controller waits for someone on the server to approve it.
    Waiting {
        /// The server's name.
        server: String,
    },
    /// The controller is approved.
    Approved {
        /// The server's name.
        server: String,
    },
    /// The server removed this computer or controller, or refuses it.
    Refused,
    /// The server cannot answer now; try again later.
    Unavailable,
    /// Answer to [`ToServer::SignIn`]: signs in to the dashboard once.
    SignIn {
        /// The one-time code.
        code: SignInCode,
    },
}

/// A one-time dashboard sign-in code. Never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInCode(String);

impl SignInCode {
    /// Wraps a code.
    #[must_use]
    pub fn new(code: String) -> Self {
        Self(code)
    }

    /// The code itself, for the link it goes into.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SignInCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SignInCode(<redacted>)")
    }
}
