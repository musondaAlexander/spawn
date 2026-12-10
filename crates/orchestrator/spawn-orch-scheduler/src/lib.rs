//! Orchestrator scheduler module: jobs, fan-out, concurrency limits, timeouts,
//! cancellation and per-node results. S4 runs a command on one node; fan-out
//! arrives in S6.

use spawn_orch_kernel::Migrator;

/// This module's migrations (`jobs`, `job_results`).
#[must_use]
pub fn migrator() -> Migrator {
    sqlx::migrate!("./migrations")
}
