//! Spawn HTTPS API contract shared by `spawn-cli` and `spawn-orch-web`.
//!
//! This crate is the single serialization path outward (AGENT.md §1.2): every
//! JSON shape that leaves the orchestrator or the CLI is defined here.
