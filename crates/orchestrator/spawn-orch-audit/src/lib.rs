//! Orchestrator audit module: the append-only, hash-chained `audit` table.
//!
//! Rows are written from Phase 1 (S3); `audit --verify` and guard G4 land in S10.
