//! Orchestrator registry module: sites, nodes, tags, enrolment tokens, users,
//! scoped API tokens (SPAWN.md §5, §7). HUMAN-EYES PATH (AGENT.md §3.3).
//!
//! - **Authorisation is enforced here**, not by callers: every operation on
//!   behalf of a user takes the [`Principal`] from [`Registry::authenticate`]
//!   and checks its scope itself, so a new route cannot forget (guard G7).
//! - **Node lifecycle** follows [`NodeStatus::apply`], and a database trigger
//!   enforces it as well (guard G5).
//! - **Tokens** are stored only as SHA-256 hashes, and [`Secret`] cannot be
//!   logged (guard G3).
//! - Every change writes its audit row in the same transaction and publishes
//!   a domain event after commit.

mod ask;
mod controllers;
mod enrol;
mod error;
mod model;
mod nodes;
mod resolve;
mod secret;
mod tokens;
mod validate;

use std::sync::Arc;

use spawn_orch_kernel::{Clock, DomainEvent, EventBus, Migrator, Timestamp, ids};
use sqlx::SqliteConnection;

pub use ask::Adoption;
pub use controllers::{
    Controller, ControllerStatus, Decider, JoinRefused, ServerAction, short_name,
};
pub use enrol::{
    Enrolled, Enrolment, IssuedEnrollToken, MAX_INSTALLER_USES, NewEnrollToken, NewInstallerToken,
    Prefill,
};
pub use error::{AuthError, EnrollRefused, Refusal, RegistryError};
pub use model::{InvalidTransition, NodeEvent, NodeStatus, Role, Scope, UnknownValue};
pub use nodes::{
    Admitted, Approval, CONNECT_CODE_DIGITS, Connect, Node, PendingNode, connect_code, fingerprint,
};
pub use resolve::{Candidate, Choice, NodeFilter, Vocabulary};
pub use secret::Secret;
pub use tokens::{IssueApiToken, IssuedApiToken, Principal};

/// The actor recorded for actions taken on the orchestrator's own console
/// (`spawn-orchestrator admin …`).
pub const LOCAL_ADMIN: &str = "system";

/// This module's migrations.
#[must_use]
pub fn migrator() -> Migrator {
    sqlx::migrate!("./migrations")
}

/// The registry service. Cheap to clone.
#[derive(Clone)]
pub struct Registry {
    db: spawn_orch_kernel::Db,
    clock: Arc<dyn Clock>,
    events: EventBus,
}

impl Registry {
    /// A registry over a migrated store.
    #[must_use]
    pub fn new(db: spawn_orch_kernel::Db, clock: Arc<dyn Clock>, events: EventBus) -> Self {
        Self { db, clock, events }
    }

    fn now(&self) -> Timestamp {
        self.clock.now()
    }

    fn publish(&self, kind: &'static str, subject: &str, actor: &str, at: Timestamp) {
        self.events.publish(DomainEvent {
            kind,
            subject: subject.to_owned(),
            actor: actor.to_owned(),
            at,
        });
    }
}

/// A new `prefix_xxxxxxxx` id not yet present according to `exists_sql`
/// (`SELECT 1 FROM … WHERE id = ?`). Run inside the write transaction.
async fn fresh_id(
    conn: &mut SqliteConnection,
    prefix: &str,
    exists_sql: &'static str,
) -> Result<String, RegistryError> {
    for _ in 0..ids::ID_ATTEMPTS {
        let id = ids::new_id(prefix);
        let taken = sqlx::query_scalar::<_, i64>(exists_sql)
            .bind(&id)
            .fetch_optional(&mut *conn)
            .await?
            .is_some();
        if !taken {
            return Ok(id);
        }
    }
    Err(RegistryError::Conflict("could not allocate an id".into()))
}
