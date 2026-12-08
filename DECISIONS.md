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

### 2026-12-07: Windows key-file protection through icacls with well-known SIDs (S1)
The node key file is locked down on Windows by running `%SystemRoot%\System32\icacls.exe` (by absolute path, so a planted `icacls` on PATH is never used) with `/inheritance:r /grant:r *S-1-5-18:F *S-1-3-4:F`, so only SYSTEM and the file's owner have access. This is safe Rust with no new crate, and it works on any Windows language because it uses SIDs. The ACL is applied to an empty temporary file before the secret is written, then the file is renamed into place (the ACL moves with it). **Rejected:** a scoped `unsafe` exception for Win32 ACL calls, and adding a third-party ACL crate. On Unix, the file is created with mode `0600`, and loading refuses any group- or other-accessible file, as `ssh` does. Windows can't cheaply re-check the ACL on load in safe Rust, so guard G3 verifies it.

### 2026-12-07: Protocol on postcard 1.x; tray IPC messages deferred to S12
`spawn-proto` uses postcard 1.2 (2.0 is still a release candidate) with u32 big-endian length-prefixed frames, a 1 MiB frame limit checked before allocating, and rejection of trailing bytes. Because postcard is not self-describing, enum variants are append-only (docs/protocol.md). The tray⇄agent IPC enums move from S1 to S12, where they are first used: building them now would be speculative.

### 2026-12-07: Per-crate tokio features
Workspace `tokio` declares no features, and each crate enables only what it uses. `spawn-proto` needs only `io-util`, so the agent does not pick up runtime features it doesn't need.

### 2026-12-07: Guards G3 (key-file part) and G9 approved and frozen
The user approved both drafts. Mutation testing during drafting found two real gaps, which were fixed before approval. G9's first draft did not notice reordered enum values, so a test now pins every enum value's wire index. G3's first Windows check failed falsely, because a PowerShell 7 parent breaks module loading in Windows PowerShell 5.1; it now reads the ACL through .NET as SIDs, clears `PSModulePath`, and fails loudly on any script error. Both are release-blocking in CI on all three OSes.

### 2026-12-07: Node transport trusts public keys, not certificates (S2)
Both ends use self-signed ed25519 certificates (generated with `rcgen` at every start) on TLS 1.3 only, with the `ring` provider (as the user approved). The agent pins the orchestrator's **public-key** fingerprint instead of the certificate hash, so certificates can be regenerated freely without breaking pins. The relay accepts any well-formed ed25519 client certificate, and admission is the registry's decision from S3. The key is extracted with `rustls-webpki`, the same parser rustls uses to verify the handshake signature. **Rejected:** hand-matching the SPKI byte pattern (a crafted certificate could carry a second, decoy key), RFC 7250 raw public keys (newer and less widely used), and pinning the certificate hash (it would break on every regeneration).

### 2026-12-07: `ring` provider deprecation accepted for now
rustls 0.23.48 marks `crypto::ring::default_provider` deprecated because it lacks post-quantum key exchange. We keep `ring` (as the user decided) behind a single reasoned `#[allow(deprecated)]` in `spawn-core::tls::provider()`. The move to `aws-lc-rs` with X25519MLKEM768 is in BACKLOG.md, to do before the pilot. Both ends are ours, so it is a one-function change.

### 2026-12-07: Interim relay admission and agent configuration (S2)
Until S3, the relay admits any key that completes the handshake and names it `UNREGISTERED <short fingerprint>`. Nothing can be executed yet, and the orchestrator logs a warning at startup. The agent is configured with flags or environment variables (`--orchestrator`, `--orchestrator-fingerprint`, `--key-file`, `--node-id`, `--print-fingerprint`), and the installer-written config file arrives in S5. The agent has no `clap` dependency, to keep it small. QUIC close codes (`spawn_proto::close`) are now part of the protocol contract.

### 2026-12-07: S3 decisions (user)
**API transport:** the HTTPS API is served with the orchestrator's existing ed25519 key, and the CLI pins its fingerprint just as agents do. Technicians can therefore run the CLI from their own workstations (SPAWN §3), and bearer tokens never cross a network in the clear. **Rejected:** loopback-only HTTP (the CLI would have to run on the orchestrator host) and plain HTTP on any address (a sniffed token could run any command on every node while exec is ungated). The S13 dashboard will need an operator-supplied certificate or a reverse proxy, because browsers do not accept self-signed ed25519 certificates. **Approving generic-token nodes** before the dashboard exists is done with an admin-only `spawn node approve`, which requires the `node:approve` scope (never in a technician or Claude token) and a mandatory reason, and is audited. **Protocol v1 stays open for additions until the first release** (the S5 installers). Nothing has shipped, so `Enroll`/`Enrolled` join v1 with new G9 vectors. After the first release, every addition bumps `PROTO_VER`.

### 2026-12-07: Enrolment over QUIC; tables owned by their modules (S3 assumptions)
Enrolment uses new `Enroll`/`Enrolled` protocol messages on the node's QUIC connection instead of an HTTP route. The agent proves possession of its key in the same TLS handshake it already performs, and it does not need an HTTP client (G2). Because there is no HTTP route, enrolment is rate-limited per source IP in the relay rather than by `tower_governor`. Each orchestrator module ships its own append-only migrations (kernel runs them), so `jobs` and `job_results` are created in S4 by the scheduler that owns them, not in S3. Building them now would be speculative (AGENT §4.4).

### 2026-12-07: Store layout (T3.1)
sqlx 0.9 with bundled SQLite, used only with runtime-checked queries (`query`/`query_as`). The compile-time `query!` macros would need a live `DATABASE_URL` or a committed `.sqlx` cache in every module, so module tests cover the SQL instead. The database runs in WAL mode with foreign keys on. All writes go through a **single-connection writer pool**, so write transactions queue in the pool instead of failing with `SQLITE_BUSY`. That serialisation is also what makes reading the last audit hash and appending the next row safe. Reads use a separate pool of **read-only** connections. **Each module owns its migrations** (`migrations/` in its crate, timestamp versions) and exposes a `Migrator`. The kernel merges them into one ordered set, refuses duplicate versions, and keeps sqlx's check that applied migrations were neither removed nor edited. On Unix the database file is created with mode `0600`. On Windows it relies on the data directory's ACL, which the S5 installer sets. **Rejected:** one shared `migrations/` directory, which would let a module define another module's tables, and a single pool using `BEGIN IMMEDIATE`, where writers would wait in SQLite's busy handler instead of the pool queue.

### 2026-12-07: Guards G5, G3 (token part) and G7 (S3 part) approved
The user approved the drafts as written ("if everything is working just continue"), together with the rules they encode. (1) Default scopes: viewer `node:read`; technician and admin `node:read`, `node:enroll`. `node:approve` and `node:revoke` are human-only: never granted by default, admin-only, and given only on explicit request, so the technician/Claude credential can never approve or deny. (2) Creating a pre-filled enrolment token also needs `node:approve`, because it skips the pending step. (3) `spawn node deny` (pending → revoked) ships with approve, under the same scope. (4) Token formats: `st_` (API) and `se_` (enrolment), each followed by 64 hex characters (256 bits), stored only as SHA-256. (5) `os` and `arch` are reserved tag keys, set by the orchestrator. Every `/api/v1` request is authenticated before routing. A token's scopes are capped by its user's current role. Validation errors name fields and never echo submitted values. Each guard is committed with the task that makes it pass, and is frozen from then on (AGENT §3.1).

### 2026-12-08: Enrolment and admission wiring (T3.3)
**The relay asks, the registry decides.** The relay defines a `NodeDirectory` trait (`admit`, `enroll`), and the orchestrator crate implements it over the registry (`RegistryDirectory`). This keeps the relay free of a registry dependency (G1). To do that, the orchestrator crate is now a library plus binary, so the end-to-end test can run the real wiring in-process. The relay re-exports the protocol types its interface uses, because G1 keeps `spawn-proto` out of the orchestrator's direct dependencies. **Agent:** `--enroll TOKEN` (or `SPAWN_ENROLL_TOKEN`) replaces the S2 `--node-id` flag. The node id comes from the registry and is kept in `node.id` next to the key file, and a node that has a node id ignores its token, so a service restarted with the same token does not re-enrol. A refused token stops the agent with exit code 4. **Hardware fingerprint:** SHA-256 over the product UUID, product serial and motherboard serial, read through sysinfo's `Product` and `Motherboard` (SMBIOS on Windows, `/sys/class/dmi` on Linux). This adds no dependency and no WMI. Vendor placeholders are ignored, and the value is all zeros when nothing can be read (for example, Linux without root). A change raises the node's identity flag; it never blocks the connection. **Rate limit:** `Enroll` is limited per source IP in the relay with `governor` (already in the lock file through `tower_governor`): a burst of 5, then one every 12 s, refused with `UNAVAILABLE` before any lookup. **Revocation is immediate:** the orchestrator listens for `node.revoked` events and closes that node's connection with `REVOKED`. If the listener ever misses events, every node is made to reconnect, so the registry checks each one again. `last_seen` is copied from the relay into the registry every 30 s and at shutdown. **Rejected:** a relay → registry dependency (breaks G1), and a WMI-based hardware id (pulls large Windows COM bindings into the agent).

### 2026-12-08: Guard G3 (token part) strengthened, with sign-off
Mutation testing of the approved G3 draft found that a well-formed but unknown or revoked API token was never tried, so logging such a token would have passed. With the user's sign-off, three cases were added (an unknown, a revoked and an expired API token), and those tokens are now checked against the logs, audit rows, store and `Debug` output. Both log-leak mutations now fail G3.

### 2026-12-08: HTTPS API, CLI and admin commands (T3.4)
**Serving:** the API and probes are served over TLS 1.3 only, on `127.0.0.1:8443` by default, with the orchestrator key, through a small `TlsListener` (`tokio-rustls`, no default features, our `ring` config) plugged into `axum::serve`. Handshakes run in their own tasks with a 10 s deadline, so a slow client cannot stall accepting. `spawn-core` gains a `tls` feature (HTTPS configs only); `transport` is now `tls` plus quinn. **Rejected:** `axum-server` (a second server stack for one listener), and keeping a plain-HTTP port for the probes (one listener, one policy). **CLI:** `reqwest` 0.13 (blocking, `rustls-no-provider`), given our pin-only TLS 1.3 `ClientConfig`, so no CA roots and no second crypto provider are used. The token is read only from `SPAWN_TOKEN`, never from a flag, to keep it out of shell history and the process list. **Auth before the rate limit:** G7 requires 401 for every request without a valid token, so authentication is the outermost `/api/v1` layer. Guessing a 256-bit token is infeasible, and malformed tokens are refused without a lookup. **Admin commands** (`spawn-orchestrator admin create-token | revoke-token | add-site`) work on the local store without a token, because whoever can run them can already read the database and the key. They are audited as `system` and support `--json`. **Body errors** report only the line and column, because serde messages can contain submitted values (G3).

