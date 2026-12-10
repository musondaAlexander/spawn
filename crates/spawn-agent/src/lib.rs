//! `spawn-agent` library: everything the node service does, so integration
//! tests can drive it in-process. The binary (`main.rs`) only wires it up.

mod backoff;
pub mod config;
pub mod exec;
mod health;
pub mod host;
pub mod setup;
pub mod transport;

pub use config::{AgentConfig, ConfigError};
pub use transport::{AgentError, Status, Stop, run};
