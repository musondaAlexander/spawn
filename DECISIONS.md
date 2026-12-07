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
The orchestrator uses `tracing` JSON logs, `/healthz`, `/readyz` and Prometheus `/metrics`, with `ERROR`-level `tracing` events as the error stream. The seam for an external tracker is an additional `tracing` layer, which is idiomatic and needs no custom trait (revised during T0.3 from a planned `ErrorSink` trait). No external error-tracking service is used by default, because job output and ticket text may contain personal data (SPAWN §16) and the product is self-hosted. Optional Sentry support is in BACKLOG.md.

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

### 2026-12-07: Separate `release-server` profile for the orchestrator
The spec's shared release profile sets `panic = "abort"`, which is right for the agent (smaller binary, and the service manager restarts it) but would let one panicking request kill every node session on the orchestrator. The orchestrator therefore builds with `--profile release-server` (inherits `release`, `opt-level = 3`, `panic = "unwind"`), and the web layer turns handler panics into a 500 `internal` envelope. **Rejected:** a single abort profile for every binary.

### 2026-12-07: Error-code mapping and forward compatibility
`spawn-api::ErrorCode` maps each code to an HTTP status and a CLI exit code (table in `docs/api-errors.md`, pinned by tests). **Assumption:** spec §4.4 defines no exit codes for auth, rate-limit or server failures, so those use exit 1 and the envelope's `code` tells them apart. Adding exit codes would change the external contract and needs approval. Readers are tolerant: unknown fields are ignored, and unknown codes deserialise to `unknown`, so an N-1 CLI keeps working against a newer server.

### 2026-12-07: Rate limiting and probes
`/api/v1/*` is rate-limited per client IP with `tower_governor` (default 10 req/s, burst 50). Note: `tower_governor`'s `per_second(n)` means "one request every n seconds", so the configuration uses an explicit `period`. The probes (`/healthz`, `/readyz`) and `/metrics` are not rate-limited, so monitoring can't lock itself out. A failing `/readyz` returns only check *names*. Failure reasons go to the log, because they can contain paths or hosts.

### 2026-12-07: API served over plain HTTP on loopback until S3
Sprint 0 has no credentials on the wire, so the orchestrator binds `127.0.0.1:8080` over plain HTTP by default (`SPAWN_LISTEN`). TLS for the HTTPS API must be in place before scoped API tokens ship in S3.

### 2026-12-07: Guards G1 and G2 approved and frozen
The user approved the drafts as proposed. **G1** (`tests/architecture/tests/g1_boundaries.rs`) is the single source of truth for crate boundaries. It adds two edges that PLAN.md §4 now lists: `spawn-cli → spawn-core` (shared stderr telemetry) and `spawn-orchestrator → spawn-core, spawn-api`. cargo-deny is not used for boundary bans, to avoid keeping two lists. **G2** (`cargo xtask size-check`) limits the release agent to **4,000,000 bytes** (the strict decimal reading of "4 MB"). It runs on the host target of each CI OS, and the musl/ARM release targets get the same check in the release workflow (S5/S14). Neither guard may be changed or loosened without the user's explicit sign-off (AGENT §3.1).
