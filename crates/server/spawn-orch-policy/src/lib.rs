//! Orchestrator policy module. Pure logic.
//!
//! - [`check`]: whether a command the assistant wrote runs by itself or waits
//!   for a person (sprint "Assistant").
//! - Policy TOML, action tier matching, package allow list, and the
//!   consent/policy overlap: implemented in S9.

mod check;
mod read;

pub use check::{Check, Why, check};
pub use read::Language;
