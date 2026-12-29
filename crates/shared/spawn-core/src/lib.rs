//! Shared foundations for Spawn binaries.
//!
//! - [`telemetry`]: structured logging setup used by every binary.
//! - [`identity`]: the node's ed25519 keypair and its owner-only key file.
//! - [`time`]: human durations (`90d`) and UTC timestamps.
//! - [`conf`], [`paths`], [`bundle`], [`join`]: configuration files, install
//!   locations, files appended to an executable, and node join codes.
//! - [`files`]: saving files that come from somewhere else.
//! - `install` (feature `install`): services, elevation, permissions,
//!   firewall and PATH for the self-installing programs.
//! - `tls` (feature `tls`): HTTPS configs with public-key pinning.
//! - `net` (feature `transport`): the node transport, iroh endpoints
//!   addressed by public key.
//! - `codes` (feature `transport`): finding a computer by its connect code.
//! - `update` (feature `update`): new versions of Spawn.
//! - `ipc` (feature `ipc`): the agent's local channel to its window.

pub mod bundle;
#[cfg(feature = "transport")]
pub mod codes;
pub mod conf;
pub mod files;
pub mod identity;
#[cfg(feature = "install")]
pub mod install;
#[cfg(feature = "ipc")]
pub mod ipc;
pub mod join;
#[cfg(feature = "transport")]
pub mod net;
pub mod paths;
pub mod telemetry;
pub mod time;
#[cfg(feature = "tls")]
pub mod tls;
#[cfg(feature = "update")]
pub mod update;
