//! Connecting by code: a control machine asks the person at a node for
//! access (ALPN `spawn-ask/1`). Here the **control machine dials the node**,
//! which it found by its connect code; both ends are authenticated by key.
//!
//! One bidirectional stream: [`AskToNode::Ask`], then any number of
//! [`AskToControl`] answers of which only `Ringing` is not final, then after
//! `Accepted` one [`AskToNode::Joined`]. Closing the connection withdraws
//! the request. These enums are separate from the node channel's, so they do
//! not affect [`crate::PROTO_VER`]; they are append-only as well, and an
//! incompatible change gets a new ALPN.

use serde::{Deserialize, Serialize};

use crate::{
    bytes::Digest,
    ids::NodeId,
    types::{Arch, Os},
};

/// Sent by the control machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AskToNode {
    /// Asks the person at the node for access. Who is asking is a claim:
    /// only the key of the connection is proven.
    Ask {
        /// The technician's user name.
        who: String,
        /// The control machine's name.
        machine: String,
        /// The control machine's relay, if not the public default (as in a
        /// join code), so the node can dial back.
        relay: Option<String>,
        /// Direct address hints of the control machine (`host:port`).
        addresses: Vec<String>,
    },
    /// After `Accepted`: the node is registered and may connect with `Hello`.
    Joined {
        /// Its id on this control machine.
        node_id: NodeId,
    },
}

/// Sent by the node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AskToControl {
    /// The question is on the screen; the answer follows.
    Ringing,
    /// Accepted (now, or earlier and never withdrawn). What the node
    /// reports about itself, as in `Enroll`.
    Accepted {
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
    /// The person said no.
    Declined,
    /// Nobody answered in time.
    NoAnswer,
    /// No Spawn window can show the question (nobody is signed in).
    NobodyThere,
    /// Another request is being answered, or there were too many.
    Busy,
}
