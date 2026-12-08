//! Shared foundations for Spawn binaries.
//!
//! - [`telemetry`]: structured logging setup used by every binary.
//! - [`identity`]: the node's ed25519 keypair and its owner-only key file.
//! - [`time`]: human durations (`90d`) and UTC timestamps.
//! - `tls` (feature `tls`): HTTPS configs with public-key pinning; with
//!   feature `transport`, also the node QUIC configs.

pub mod identity;
pub mod telemetry;
pub mod time;
#[cfg(feature = "tls")]
pub mod tls;
