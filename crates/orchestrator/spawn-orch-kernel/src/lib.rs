//! Orchestrator kernel: the small shared area for orchestrator modules.
//!
//! Will own: typed ids, clock, database pool and migration runner, and the
//! in-process domain event bus (PLAN.md §4). Implemented from S3.
