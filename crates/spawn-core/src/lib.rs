//! Shared foundations for Spawn binaries.
//!
//! - [`telemetry`]: structured logging setup used by every binary.
//! - [`identity`]: the node's ed25519 keypair and its owner-only key file.
//! - `tls` (feature `transport`): QUIC/TLS configs with public-key pinning.

pub mod identity;
pub mod telemetry;
#[cfg(feature = "transport")]
pub mod tls;
