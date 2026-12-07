//! Shared foundations for Spawn binaries.
//!
//! - [`telemetry`]: structured logging setup used by every binary.
//! - Node identity (ed25519 keys, fingerprints, key-file permissions) lands in S1.

pub mod telemetry;
