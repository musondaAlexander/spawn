# Decisions

Dated, one-paragraph records: what was decided, why, and what was rejected. Newest at the bottom.

---

### 2026-12-07 — Stack mapping adopted
The AGENT.md §9 mapping was approved as proposed in PLAN.md §2: Rust 1.97.1 (pinned), rustfmt, clippy `-D warnings` with workspace lints, cargo-deny, cargo test/nextest with proptest and insta, Cargo crates as the module system, and `cargo_metadata` architecture tests for boundary enforcement.

### 2026-12-07 — Orchestrator split into one crate per module (Q1)
The orchestrator modules (kernel, audit, registry, policy, relay, scheduler, artifacts, tickets, web) are separate crates under `crates/orchestrator/`, wired together by a thin `spawn-orchestrator` binary crate. **Why:** AGENT §4.3 requires executable boundary checks, and crate visibility plus a dependency-graph test is the idiomatic, compiler-enforced way to get them in Rust. **Rejected:** one crate with internal `mod`s, as in SPAWN.md §13, which could only be checked by a fragile source-scanning test.

### 2026-12-07 — Keep the spec phase order (Q2), with an accepted risk
The sprints follow SPAWN.md §14 phase order: remote exec (Phase 1) ships before the policy engine and approvals (Phase 3). **Rejected:** a security-first reorder that would have built audit and policy before exec, at a cost of about 1–2 extra weeks to the MVP. **Accepted risk:** from the exec sprint (S4) until Phase 3 exits (S10), any valid API token can run any command on any enrolled node. Mitigation: enrol only dev/test machines (no production or support machines) until Phase 3 exits.

### 2026-12-07 — Audit rows written from Phase 1
Spec Phase 1 already creates the `audit` table, and AGENT §1.3 requires an audit record for every privileged action. So enrolment approval, renames and exec are audited from S3/S4 onward, and `prev_hash`/`hash` are computed on write (the columns are NOT NULL). `audit --verify` and guard G4 arrive in Phase 3 (S10). An explicit `reason` column is added to `audit` (AGENT §1.3). It is mandatory for approve, deny, revoke, kill and rename.

### 2026-12-07 — Domain vocabulary as lookup tables (Q3)
`device_type` and `purpose` move from SQL `CHECK` enums to seeded lookup tables (`device_types`, `purposes`). Policy TOML `[purpose.*]` sections are validated against `purposes` when loaded. Lifecycle `status` columns (node, ticket, approval) stay as code-level state machines, because they encode behaviour rather than vocabulary. **Rejected:** keeping the CHECK enums, which would make adding a purpose such as `kiosk` require a migration and a release.

### 2026-12-07 — New `spawn-api` crate
The HTTPS request/response types, the error envelope and the CLI exit codes live in a `spawn-api` crate shared by the CLI and `spawn-orch-web`. JSON schemas in `docs/json-schemas/` are generated from it and snapshot-tested. **Why:** AGENT §1.2 calls for one serialization path outward, and SPAWN §4.4 requires a stable `--json` schema. **Rejected:** duplicating the types in the CLI and the orchestrator.

### 2026-12-07 — Observability is self-hosted
The orchestrator uses `tracing` JSON logs, `/healthz`, `/readyz` and Prometheus `/metrics`, with errors routed through an `ErrorSink` interface. No external error-tracking service is used by default, because job output and ticket text may contain personal data (SPAWN §16) and the product is self-hosted. Optional Sentry support is in BACKLOG.md.

### 2026-12-07 — Human-only actions enforced on the server
Approve, deny, kill, revoke and rename must be refused by the orchestrator for the credential Claude uses, not only by the client-side `.claude/settings.json` deny list. The reason is that Claude runs the CLI on the technician's workstation, with the technician's credentials. The direction is approved. The mechanism (proposed: TOTP step-up) is open decision D4, due before S10.

### 2026-12-07 — Soft delete for user-generated content
`tickets` and `ticket_notes` get a `deleted_at` column. Hard purges run only through an audited routine (AGENT §1.4).

### 2026-12-07 — No `org_id` column; tenancy by deployment
SPAWN.md non-goals specify one self-hosted orchestrator per organisation, so tenant isolation comes from separate deployments, and no tenant column is added (AGENT §4.4: only dimensions the concept names). Licensing and per-customer Claude credentials remain open (D2).

### 2026-12-07 — Edition 2024, toolchain pinned
Assumption A1: edition 2024 instead of the spec's 2021, because it is the current default and has been stable since Rust 1.85. The toolchain is pinned to 1.97.1 in `rust-toolchain.toml`, and bumps are deliberate and recorded here.

### 2026-12-07 — Commit attribution
Commits carry no AI attribution trailers (AGENT §7). This overrides the tool's default commit footer.
