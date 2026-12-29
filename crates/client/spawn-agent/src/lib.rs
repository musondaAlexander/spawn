//! `spawn-agent` library: everything the node service does, so integration
//! tests can drive it in-process. The binary (`main.rs`) only wires it up.

mod ask;
mod backoff;
pub mod config;
pub mod console;
mod controls;
mod desk;
pub mod exec;
mod files;
mod health;
pub mod host;
mod ipc;
mod screen;
mod server;
pub mod setup;
mod tickets;
pub mod transport;
mod updates;

pub use config::{AgentConfig, ConfigError};
pub use controls::start_over;
pub use transport::{AgentError, Status, Stop, run};
pub use updates::Updates;
