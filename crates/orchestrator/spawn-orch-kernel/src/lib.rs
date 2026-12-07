//! Orchestrator kernel: the small shared area for orchestrator modules
//! (PLAN.md §4). Keep it small; growth here is a design smell (AGENT.md §4.2).
//!
//! - [`db`]: the SQLite store (WAL), one writer and a read-only pool, and the
//!   migration runner that applies every module's own migrations.
//! - [`ids`]: random, prefixed identifiers such as `n_7f3a9c21`.
//! - [`clock`]: [`Timestamp`] and an injectable [`Clock`].
//! - [`events`]: the in-process [`EventBus`] for domain events.

pub mod clock;
pub mod db;
pub mod events;
pub mod ids;

pub use clock::{Clock, ManualClock, SystemClock, Timestamp};
pub use db::{Db, DbError, Migrator};
pub use events::{DomainEvent, EventBus};
