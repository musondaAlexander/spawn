//! Protocol versioning: the orchestrator accepts versions N and N-1.

/// Current protocol version, sent by the agent in `Hello`.
pub const PROTO_VER: u16 = 1;

/// Oldest version still accepted (N-1, or N while only version 1 exists).
pub const MIN_PROTO_VER: u16 = if PROTO_VER > 1 {
    PROTO_VER - 1
} else {
    PROTO_VER
};

/// A peer spoke a protocol version outside `MIN_PROTO_VER..=PROTO_VER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("unsupported protocol version {peer} (supported {MIN_PROTO_VER}..={PROTO_VER})")]
pub struct UnsupportedVersion {
    /// The version the peer sent.
    pub peer: u16,
}

/// Returns the version to speak with a peer that announced `peer`.
///
/// # Errors
/// [`UnsupportedVersion`] if `peer` is older than N-1 or newer than N.
pub const fn negotiate(peer: u16) -> Result<u16, UnsupportedVersion> {
    if peer >= MIN_PROTO_VER && peer <= PROTO_VER {
        Ok(peer)
    } else {
        Err(UnsupportedVersion { peer })
    }
}
