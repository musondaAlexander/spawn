//! QUIC application close codes: why the orchestrator (or agent) closed a
//! connection. Part of the protocol contract; values never change.

/// Normal close (e.g. agent shutdown).
pub const NORMAL: u32 = 0;
/// The peer's protocol version is outside N/N-1 (see [`crate::negotiate`]).
pub const UNSUPPORTED_VERSION: u32 = 1;
/// The peer broke the protocol (bad first message, malformed frame, timeout).
pub const PROTOCOL_ERROR: u32 = 2;
/// The node key is not enrolled or not yet approved (from S3).
pub const NOT_ENROLLED: u32 = 3;
/// The node has been revoked; the agent must stop reconnecting.
pub const REVOKED: u32 = 4;
/// The orchestrator is shutting down; reconnect with backoff.
pub const SHUTDOWN: u32 = 5;
/// A newer connection from the same node replaced this one.
pub const SUPERSEDED: u32 = 6;

#[cfg(test)]
mod tests {
    #[test]
    fn values_are_stable() {
        assert_eq!(
            [
                super::NORMAL,
                super::UNSUPPORTED_VERSION,
                super::PROTOCOL_ERROR,
                super::NOT_ENROLLED,
                super::REVOKED,
                super::SHUTDOWN,
                super::SUPERSEDED,
            ],
            [0, 1, 2, 3, 4, 5, 6]
        );
    }
}
