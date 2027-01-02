# Spawn: Sprint Plan and Stack Mapping

> **Status:** APPROVED 7 Dec 2026. Q1 = crate per module · Q2 = **spec phase order** · Q3 = lookup tables · rest of plan approved.
> **Inputs:** `SPAWN.md` (spec v0.1) and the engineering directives (`AGENT.md`).

---

## 1. Environment check (dev host)

| Tool | State |
|---|---|
| Rust | 1.97.1 stable, `x86_64-pc-windows-msvc`, clippy + rustfmt installed |
| MSVC | VS 2022 Build Tools present |
| git | 2.53 (the project folder is **not** a repo yet) |
| Docker | 29.8, used for Linux agents and e2e tests on this Windows host |
| Missing | `cargo-deny`, `cargo-nextest`, `cross`, `gh`. I'll install the first two with `cargo install` in Sprint 0. `cross` isn't needed until release builds. |

macOS can only be tested in CI (there is no local Mac).

---

## 2. Stack mapping (AGENT.md §9)

| Directive | Concrete choice for Spawn |
|---|---|
| Language / framework | Rust 1.100.0 (pinned in `rust-toolchain.toml`), edition 2024 · `tokio` · `iroh` (node transport, QUIC; `quinn` until the iroh sprint) · `axum` (API and dashboard) |
| Formatter | `rustfmt` (`cargo fmt --check` in CI) |
| Static analyzer | `clippy -D warnings` with `[workspace.lints]` (clippy::all plus selected pedantic; `unsafe_code = "deny"` by default and allowed per module only with a recorded reason) · `cargo-deny` (advisories, licenses, bans, sources) |
| Test framework | `cargo test` / `cargo-nextest` · `proptest` (protocol round trips) · `insta` (snapshots of `--json` output, so the schema stays stable) · Docker-compose e2e · `cargo-fuzz` on the frame decoder (later, Linux CI) |
| Module system | Cargo workspace crates. Orchestrator modules each get their own crate (see §4 and **Q1**). |
| Boundary enforcement | Guard G1 (`tests/architecture`): `cargo_metadata` assertions on the allowed internal graph, transitive bans (no server or GUI crates in the agent, CLI or shared crates), and restricted direct deps (`axum` only in web, `sqlx` only in data-owning modules) · Rust visibility (`pub(crate)`) inside crates |
| Auth mechanism | Nodes: ed25519 keypair per node, TLS 1.3 (rustls) with the orchestrator certificate pinned in the agent, node key pinned in the registry · API: scoped bearer tokens (SHA-256 hashed at rest) · Dashboard: session cookie + TOTP (`totp-rs`), first factor still open (D5) |
| Error tracking | **Self-hosted:** structured JSON logs (`tracing`). `ERROR` events form the error stream, and external sinks plug in as an extra `tracing` layer. Nothing leaves the box by default. Sentry can be added behind a feature flag later (BACKLOG). |
| Health checks | Orchestrator `/healthz` (liveness) and `/readyz` (DB reachable, QUIC listener up) |
| Queue/job monitoring | Prometheus `/metrics` (`metrics` + `metrics-exporter-prometheus`) with connected nodes, job queue depth, job latency and policy denials · Jobs page in the dashboard (S13) |
| Rate limiting | `tower_governor` on enrolment, token, and login routes |
| Guard tests | See §7 (G1–G10) |
| Human-eyes paths | See §8 |

---

## 3. Conflicts between SPAWN.md and the directives

Each row below is a proposed resolution. None will be applied without your approval.

| # | Conflict | Proposed resolution |
|---|---|---|
| C1 | Remote exec ships in Phase 1, but policy only arrives in Phase 3, so the MVP could run arbitrary commands. | **Decided: keep the spec order (Q2).** The accepted risk is recorded in DECISIONS.md: exec is ungated until Phase 3 exits, so only enrol dev/test machines before then. |
| C2 | The hash-chained audit log is Phase 3, but enrolment approval (Phase 1) is already a privileged action that AGENT §1.3 says must be audited. | Spec Phase 1 already creates the `audit` table, so **audit rows are written from Phase 1**. The chain hash is computed on write (the columns are NOT NULL anyway). `audit --verify` and guard G4 arrive in Phase 3. |
| C3 | Phase 0 has no observability. AGENT §1.6 requires it in the foundation sprint. | `/healthz`, `/readyz`, `/metrics` and JSON logs move into Sprint 0. |
| C4 | `device_type` and `purpose` are SQL `CHECK` enums. AGENT §1.2 says vocabulary users can see is data. | Seeded `device_types` and `purposes` lookup tables, with policy TOML validated against them. Real state machines (`status` columns) stay in code. (**Q3**) |
| C5 | The orchestrator modules are `mod`s in one crate, so their boundaries can't be checked cheaply (AGENT §4.3). | One crate per module under `crates/orchestrator/`, plus a thin binary crate that wires them together. (**Q1**) |
| C6 | No shared type crate for the HTTPS API, so the CLI and the orchestrator would each define their own JSON types. This breaks "one serialization path outward" and the stable `--json` schema. | New `spawn-api` crate with the request/response types, the error envelope and the exit codes. `docs/json-schemas` is generated from it (`schemars`) and snapshot-tested. |
| C7 | Only the client-side deny list in `.claude/settings.json` keeps Claude from running approve, deny, kill and revoke. Claude runs the CLI with the **technician's own credentials**, so the server can't tell Claude apart from the technician. | Make these actions human-only **on the server**: the default CLI token has no `approve`, `kill` or `revoke` scope, and those actions require a TOTP step-up, either in the dashboard or as a prompt in `spawn approve`. Guard test G7. Decide before S10 (D4). |
| C8 | The audit row has no `reason` field. AGENT §1.3 requires actor, action, subject, reason and timestamp. | Add a `reason` column. It is mandatory for approve, deny, revoke, kill and rename. |
| C9 | No soft delete on tickets or notes (AGENT §1.4). | Add `deleted_at`. A hard purge only runs through an audited routine. |
| C10 | The `users` table has no first factor, but TOTP is a second factor. | Open decision D5, needed before S13. |
| C11 | The dependency versions in spec §13 are out of date (axum 0.7, thiserror 1, sysinfo 0.32, askama 0.12, eframe 0.29, …). The spec itself says to verify them. | Resolve current compatible versions when scaffolding (S0 T0.2) and record them in DECISIONS.md. |
| C12 | The default commit attribution adds AI trailers. AGENT §7 forbids them. | Follow AGENT §7: no AI trailers in commits. |

---

## 4. Module table and dependency map

**Shared area, kept deliberately small:** `spawn-proto`, `spawn-core`, `spawn-api`, `spawn-orch-kernel`.

| Crate | Owns | May depend on (internal) |
|---|---|---|
| `spawn-proto` | Node⇄server and tray⇄agent IPC messages, postcard framing, `PROTO_VER` | none |
| `spawn-core` | ed25519 identity, fingerprints, key-file permissions, telemetry init | proto |
| `spawn-api` | HTTPS request/response types, error envelope, exit codes, JSON schemas | none |
| `spawn-agent` (bin) | transport, exec, pty, files, health, logs, IPC server, update | proto, core |
| `spawn-tray` (bin) | egui tray UI over IPC | proto, core |
| `spawn-cli` (bin `spawn`) | CLI, API client, `--json` output, exit codes | api, core (shared telemetry) |
| `spawn-orch-kernel` | ids, clock, DB pool + migration runner, in-process domain event bus | none |
| `spawn-orch-audit` | `audit` table, hash chain, verify | kernel |
| `spawn-orch-registry` | sites, nodes, tags, enrol tokens, users, API tokens and scopes, name resolution | kernel, audit |
| `spawn-orch-policy` | policy TOML, tier matching, package allow list, consent∩policy overlap | kernel (pure logic) |
| `spawn-orch-relay` | QUIC sessions, stream multiplexing | kernel, proto, core |
| `spawn-orch-scheduler` | jobs, fan-out, timeouts, cancellation, results | kernel, audit, registry, policy, relay |
| `spawn-orch-artifacts` | content-addressed file cache | kernel |
| `spawn-orch-tickets` | tickets, notes, consent grants | kernel, audit, registry |
| `spawn-orch-web` | axum API + dashboard (`askama` + htmx) | kernel, api, and the **public service interfaces** of the modules above |
| `spawn-orchestrator` (bin) | wiring and configuration only | core, api, all orch crates |
| `xtask` (bin) | developer tasks; guard G2 `size-check` | none |
| `spawn-architecture-tests` | guard G1 | none |

**Rules (enforced by G1):**
- The agent and tray never depend on `spawn-orch-*`, axum, sqlx or askama. The tray is the only crate allowed to use egui.
- The CLI only talks to the orchestrator over HTTPS through `spawn-api`.
- Orchestrator modules call each other only through public service traits or domain events. No module reads another module's tables.

---

## 5. Sprint roadmap (spec phase order, from Q2)

| Sprint | Module(s) | Exit criterion | Spec phase |
|---|---|---|---|
| **S0** | Foundation | CI green on Linux, Windows and macOS. Stub agent ≤ 4 MB. `/healthz` responds. Guards G1 and G2 green. | 0 |
| S1 | `spawn-proto`, `spawn-core` | Proptest round trips pass. N-1 messages still decode. Key file is readable only by the service account (Windows ACL / unix 0600). | 0 |
| S2 | `orch-relay` + agent transport | Agents on Linux (Docker) and Windows connect with pinned TLS and key authentication. Reconnect uses backoff. | 0 exit |
| S3 | `orch-kernel` store + `orch-registry` (+ `orch-audit` writes) | Migrations for sites, nodes, node_tags, enroll_tokens, users, api_tokens, audit and the lookup tables. Enrolment with a pre-filled or generic token. Node status goes pending→active. Heartbeats update `last_seen`. Scoped API tokens. Enrolment is rate-limited. Audit rows are written. | 1 |
| S4 | `orch-scheduler` exec + CLI `ls`/`info`/`exec` | Migrations for jobs and job_results. Streaming exec, `--json`, exit codes. Alias and fuzzy resolution report ambiguity. | 1 |
| S5 | Service install + installers | Windows service and systemd unit. `install.sh` and `install.ps1` enrol a Windows machine and a Linux VM. | 1 exit |
| S6 | `orch-scheduler` fan-out | Tag selectors, `--parallel`, per-node results and summary, timeouts, cancel, offline handling. | 2 |
| S7 | `orch-artifacts` + push/pull | Chunked transfer, SHA-256 verified and resumable. A corruption-injection test passes. | 2 |
| S8 | Health + logs | One command builds and tests on 3+ operating systems and returns comparable JSON. | 2 exit (**internal MVP**) |
| S9 | `orch-policy` + `spawn install` | TOML loader, tier matching, Tier 4 always denied, unmatched commands → Tier 3, package allow list. | 3 |
| S10 | Approvals, audit verify, revocation, kill switches, key rotation | Out-of-policy commands are held or blocked. `audit --verify` works. Human-only actions are enforced on the server (C7). | 3 exit |
| S11 | `orch-tickets` + consent | Ticket state machine works. Consent modes and expiry work. The no-user-logged-in policy applies. | 4 |
| S12 | `spawn-tray` + IPC + `claude/` runbook | A user raises an auto-fix ticket and Claude resolves it within policy. | 4 exit |
| S13 | Dashboard | Login + TOTP, roles, all pages. An admin can run the fleet without the CLI. | 5 exit |
| S14 | Hardening | Signed self-update with rollback, PTY, WS/443 fallback, macOS, a 1,000-node load test, backup/restore drill, runbook, security sweep. | 6 exit |

**Accepted risk (Q2):** from S4 until S10 exits, `exec` is not policy-gated. Any valid API token can run any command on any enrolled node, so only enrol dev/test machines until Phase 3 exits.
Spec Phase 7 (Proxmox, firmware, MCP wrapper, Postgres, MSI) goes to BACKLOG.md.

---

## 6. Sprint 0: Foundation (tasks)

Each task ends with tests green → commit → checkpoint.

**T0.1 Repo and living documents**
- `git init` (local only; no remote until you name one), `.gitignore`, `.gitattributes` (LF)
- `AGENT.md` (the directives), `DECISIONS.md` (seeded with the decisions from this plan), `BACKLOG.md`, `CLAUDE.md` (spec Appendix A + pointers to the directives), `rust-toolchain.toml`
- Commit: `chore(repo): initialise repository and living documents`

**T0.2 Workspace skeleton**
- Root `Cargo.toml` with **verified current** dependency versions (C11). Every crate from §4 as a compiling stub.
- `[workspace.lints]`, `rustfmt.toml`, `deny.toml`, shared release profile (spec §12)
- Commit: `chore(workspace): scaffold crates and lint configuration`

**T0.3 Shared foundations**
- `spawn-api`: error envelope `{"error":{"code","message","details","request_id"}}` and `ExitCode` (0–5 from spec §4.4), with the mapping documented
- `spawn-core::telemetry`: `tracing` with JSON output and an env filter
- `spawn-orchestrator` axum skeleton: `/healthz`, `/readyz`, `/metrics`, request-id middleware, an error handler that returns the envelope, and the rate-limit layer
- Commit: `feat(foundation): add error envelope, exit codes and observability endpoints`

**T0.4 Guard tests G1 (boundaries) and G2 (agent size)** (**drafted first and shown to you for line-by-line review**)
- `tests/architecture`: `cargo_metadata` assertions for the §4 rules · `xtask size-check` (release agent ≤ 4 MB)
- Commit: `test(architecture): add crate boundary and agent size guards`

**T0.5 CI**
- GitHub Actions matrix (ubuntu, windows, macos): fmt, clippy, test, cargo-deny, size guard, caching
- It runs on `origin` (github.com/musondaAlexander/spawn).
- Commit: `ci: add build matrix with lint, test, deny and size gates`

---

## 7. Release-blocking guard tests (owned by you, AGENT §3.1)

I draft each one in the sprint listed, you review it line by line, and then it is frozen.

| ID | Guard | Drafted in |
|---|---|---|
| G1 | **Boundary:** internal dependency graph matches §4. The agent has no heavy or orchestrator dependencies. (`tests/architecture/tests/g1_boundaries.rs`) | S0 ✅ approved and frozen 2026-12-07 |
| G2 | **Footprint:** agent release binary ≤ 10,000,000 bytes (4,000,000 until the iroh transport; raised with sign-off 2026-12-10), checked on each CI OS for the host target. The musl/ARM targets get the same check in the release workflow (S5/S14). Idle RSS ≤ 10 MB is added in S7. (`cargo xtask size-check`) | S0 ✅ approved and frozen 2026-12-07 · limit raised 2026-12-10 |
| G3 | **Secret hygiene:** private keys and enrolment/API tokens never appear in logs, `--json` output, API responses or audit details. Only hashes and fingerprints are stored. Key file permissions are owner-only. | S1 key-file part ✅ approved and frozen 2026-12-07 (`crates/spawn-core/tests/g3_key_file.rs`) · token part ✅ approved 2026-12-07, lands with T3.3/T3.4 |
| G4 | **Audit chain:** any modification, deletion, reordering or insertion fails `audit --verify` | S10 |
| G5 | **Node state machine:** only the allowed transitions work. Revoked is terminal (re-enrolment creates a new pending approval). A revoked node can't connect. | S3 ✅ approved 2026-12-07, lands with T3.3 |
| G6 | **Policy:** Tier 4 is denied for every purpose, consent mode and actor. Unmatched raw commands → Tier 3. Consent never widens policy. | S9 |
| G7 | **Authorization:** every forbidden case is denied, and a non-step-up token gets 403 on approve, deny, kill, revoke and rename | S3 part ✅ approved 2026-12-07 · S4 routes ✅ approved 2026-12-10 · S10 step-up |
| G8 | **Approval and ticket state machines:** invalid transitions are rejected | S10 / S11 |
| G9 | **Protocol compatibility:** the golden vectors pin the bytes of every v1 message and the wire index of every enum value. The N/N-1 window is checked at compile time. (`crates/spawn-proto/tests/g9_compat.rs`) | S1 ✅ approved and frozen 2026-12-07 |
| G10 | **Prompt-injection drill:** hostile ticket text or log contents cannot change policy results | S11 |

## 8. Human-eyes paths (AGENT §3.3)

`crates/spawn-core` (identity and keys) · `spawn-orch-registry` (tokens, scopes, users) · `spawn-orch-web` auth middleware · `spawn-orch-policy` + `policies/*.toml` · `spawn-orch-audit` · `migrations/` · `installers/` (run as root/SYSTEM) · `spawn-agent` exec, IPC and update modules · `tests/architecture` and all guard tests · `.github/workflows` (release signing). There is no payment code in v1.

---

## 9. Open decisions

| # | Decision | Needed by |
|---|---|---|
| D1 | Orchestrator hosting: on-prem (ZFDS) or a cloud VM (spec §16). Development uses local Docker. | S7 |
| D2 | Product or internal tool. Spec non-goals say one orchestrator per organisation, so tenancy comes from separate deployments and I won't add an `org_id` column. Licensing and per-customer Claude credentials are still open. | S13 |
| D3 | Install/dashboard domain | S7 |
| D4 | How human-only actions are enforced on the server (C7). Proposal: TOTP step-up. | S10 |
| D5 | Dashboard first factor: password + argon2id, or OIDC | S13 |
| ~~D6~~ | **Resolved 2026-12-07:** the remote is `https://github.com/musondaAlexander/spawn.git` (`origin`, branch `main`) | n/a |

## 10. Stated assumptions (AGENT §5.3)

- A1: Edition **2024** instead of the spec's 2021. It is the current `cargo new` default and has been stable since Rust 1.85.
- A2: Toolchain pinned to 1.100.0 (1.97.1 until 2027-01-01). Bumps are deliberate and recorded.
- A3: ~~License stays "Proprietary" (spec §13).~~ Apache-2.0 since 2026-12-24 (DECISIONS.md).
- A4: Linux is tested locally through Docker. macOS is tested only in CI.

---

## Session status (2026-12-21)

- **Current sprint:** the iroh transport sprint is **complete** (see "iroh sprint progress", its Definition of Done and the approved update pass at the end). The real cross-network test passed with a GitHub Codespace as the node. CI's `cli_exec` failure on Windows was a real database setup race, now fixed. The user's PC has a clean install of the fixed build with one node (CODESPACE), which goes offline when the Codespace is deleted. Next: the user chose an MVP first (2026-12-14): Claude runs commands on a connected machine and reads the full output, with a local dashboard. The sprint "MVP backbone" (end of this file) is approved and in progress; S6 fan-out comes after. On 2026-12-21 the local dashboard was built, with connecting by code (TM.1, TM.3 and TM.4 done; TM.2 and TM.5 open): see "MVP backbone progress".
- **Earlier (2026-12-10):** S4 (`spawn ls` / `info` / `exec`) complete; the self-installing setup (S5 core) shipped before it.
- **S5 must account for:** graceful agent shutdown on SIGTERM (systemd), not only Ctrl-C. The installer must give the orchestrator data directory (database and key) an owner-only ACL on Windows. Linux release builds use musl (spec §12); the S2 check used a glibc build.
- **Commits:** T0.1 `086d547` · D6 `0c52333` · T0.2 `acaf34c` · T0.3 `527e369` · T0.5 `af621d5` · T0.4 guards G1/G2 `337954f` (signed). T0.5 ran before T0.4 because the guard drafts were waiting on review.

### S0 Definition of Done (AGENT §2.3)
- [x] All tasks complete and committed at checkpoints
- [x] Full test suite green: 24 tests locally, CI on Linux, Windows and macOS
- [x] fmt and `clippy -D warnings` clean · cargo-deny clean
- [x] New interfaces documented: `docs/api-errors.md` and `docs/json-schemas/` (kept in sync by a test)
- [n/a] Domain events: there are no domain actions yet. The event bus arrives with `spawn-orch-kernel` in S3.
- [n/a] Hardcoded domain vocabulary: none exists yet. The automated check arrives in S3 with the lookup tables.
- [x] Guards G1 and G2 green in CI on all three operating systems
- [x] DECISIONS.md updated · AGENT.md §9 updated

### Post-sprint update pass (AGENT §2.4): proposed, awaiting approval
- **Deviations:** the planned `ErrorSink` trait became a `tracing`-layer seam. Added a `method_not_allowed` error code. Added a separate `release-server` profile. `deny.toml` landed with CI (T0.5). Two G1 edges were added (`cli → core`, `orchestrator → core, api`). All are recorded in DECISIONS.md.
- **Learned:** current crates are well past the spec's pins (ed25519-dalek 3, sha2 0.11, rand 0.10, sqlx 0.9, reqwest 0.13, askama 0.16, eframe 0.38, toml 1.x). The only newer releases of postcard (2.0) and rustls (0.24) are pre-releases, so S1 stays on their stable lines. `tower_governor`'s `per_second(n)` means one request every n seconds. Signed commits stall when the gpg-agent passphrase cache expires.
- **S1 must account for:** (1) `spawn-core` identity is a human-eyes path. (2) The Windows key-file ACL needs Win32 calls, which conflicts with `unsafe_code = "deny"`. Choose between a vetted safe wrapper crate and a documented, scoped `unsafe` exception, and get the user's decision. (3) Drafts of G3 (key-file permissions part) and G9 (protocol N-1) need review before implementation. (4) Check ed25519-dalek 3 / rand_core 0.10 compatibility first.
- **S3 must account for:** API TLS before tokens ship. Axum extractor rejections (bad JSON or query) mapped to the `validation_failed` envelope. A vocabulary-hardcoding check.

### S1 tasks (approved 2026-12-07)
- **T1.1** ✅ `spawn-proto` messages: `NodeToServer`, `ServerToNode`, typed ids, `PROTO_VER` and N-1 negotiation. The tray⇄agent IPC enums are deferred to S12 (DECISIONS).
- **T1.2** ✅ Framing: u32 big-endian length-prefixed postcard, 1 MiB limit checked before allocating, trailing bytes rejected. Proptest round trips. G9.
- **T1.3** ✅ `spawn-core` identity: ed25519 keygen, load and save, `SHA256:` fingerprint and short form, secrets zeroized, `Debug` redacted.
- **T1.4** ✅ Key-file protection: Unix `0600` with too-open files refused on load. On Windows, `icacls` with SIDs grants only SYSTEM and OWNER RIGHTS (DECISIONS). G3.

### S2 tasks (`spawn-orch-relay` + agent transport), approved 2026-12-07
The prototype's critical path: an agent on a Linux (Docker) or Windows machine holds a pinned, mutually authenticated QUIC connection to the orchestrator.
- **T2.1** ✅ TLS identities (pins the *public key*, see DECISIONS): the orchestrator generates a self-signed certificate on first start (`rcgen`), stored owner-only like the node key. The node presents a self-signed client certificate made from its ed25519 `NodeIdentity`. Custom rustls verifiers: the agent pins the orchestrator certificate's SHA-256, and the relay accepts any well-formed self-signed ed25519 client certificate and extracts its public key, which the registry checks from S3 on. Crypto provider: `ring` (the alternative, `aws-lc-rs`, needs CMake/NASM on Windows).
- **T2.2** ✅ `spawn-orch-relay`: quinn server endpoint and a control stream carrying `Hello` → `negotiate()` → `Welcome`. An in-memory session map (public key → connection). Heartbeat handling updates `last_seen` in memory (persisted in S3). Readiness check: listener bound.
- **T2.3** ✅ Agent transport (lib + bin; agent is 1.74 MB, 43.5% of G2): quinn client, the `Hello` handshake, a 30 s heartbeat loop, and reconnects with jittered exponential backoff from 1 s to 60 s. Agent config gives the orchestrator address, pinned fingerprint and key path.
- **T2.4** ✅ Integration tests in one process (a reconnect race in the test fixed after a 20× stress run): connect plus handshake; heartbeat arrives; wrong pin is rejected; an unsupported protocol version gets a clean refusal; reconnect after the orchestrator restarts. Manual exit check: a Linux agent in Docker connects to the orchestrator on Windows.
- **Interim (until S3):** the relay accepts any node key, and nothing can be executed yet. S3 wires the registry so that only enrolled, active keys are admitted.
- **Watch:** agent binary size with quinn + rustls + ring (G2 limit 4,000,000 bytes).

### S1 + S2 post-sprint update pass (AGENT §2.4): approved 2026-12-07
- **Deviations:** the tray IPC enums moved to S12. The agent pins the orchestrator's *public key* instead of the certificate hash. QUIC close codes were added to the protocol contract. The `ring` deprecation is accepted, with a post-quantum migration in BACKLOG. The agent is configured with flags or environment variables until S5.
- **Learned:** mutation-testing every guard caught three real gaps (G9 enum order, G3 Windows check, and the G3 Windows Server ACL defect in product code). CI failures are readable without logs through `::error` annotations. Local Windows 11 cannot reproduce Windows Server ACL behaviour, so regression tests must inject the condition. macOS runner capacity sometimes leaves jobs unstarted (shown as "cancelled"), which is not a failure.
- **CI status:** all jobs green on `c3342df`, including Windows Server. The macOS guards job was not picked up by any runner, while macOS tests passed.

### S3 tasks (store + registry + enrolment), approved 2026-12-07
Goal: only enrolled, approved machines can connect, and they show up with human names. This is the prototype step before `spawn ls`/`exec` (S4).
- **T3.1** `spawn-orch-kernel` store: sqlx SQLite (WAL) and the migration runner. Each module owns its own append-only migrations: the registry owns sites, nodes, node_tags, enroll_tokens, the `device_types` and `purposes` lookup tables (seeded), users and api_tokens, and audit owns `audit` (with a `reason` column). jobs and job_results move to S4 with the scheduler that owns them (DECISIONS). Typed ids. Clock. Domain event bus. Readiness check for the database.
- **T3.2** `spawn-orch-audit` writes: an append-only audit row for every privileged action, with `prev_hash`/`hash` computed on write (verification arrives in S10).
- **T3.3** `spawn-orch-registry` enrolment: one-time tokens (hashed at rest, TTL, pre-filled or generic). New protocol messages `Enroll`/`Enrolled` (append-only, new G9 vectors). Node state machine pending→active→revoked (**G5**). Hardware fingerprint. Relay admission through the registry (`NOT_ENROLLED` otherwise). `last_seen` persisted from heartbeats.
- **T3.4** API security: HTTPS on the API using the orchestrator key, pinned by the CLI just as agents pin it. Scoped API tokens (hashed at rest). A bootstrap admin token created locally with `spawn-orchestrator admin create-token`. Rate-limited enrolment and token routes. Drafts of **G3** (token part) and **G7** (authorization) for review.
- **Decisions (2026-12-07):** (1) The API is served over HTTPS with the orchestrator key, and the CLI pins it as agents do. (2) Generic-token nodes are approved with the admin-only `spawn node approve` (scope `node:approve`) until the dashboard exists. (3) Protocol v1 stays open for additions until the first release (S5), so `Enroll`/`Enrolled` join v1. (4) Enrolment runs over QUIC, not HTTP, so the agent needs no HTTP client, and the relay rate-limits it per IP.

### S3 progress (2026-12-07)
- **T3.1** ✅ `e25f8df` kernel store: WAL SQLite, a single-connection writer pool and read-only readers, per-module migrations merged by the kernel, ids, clock, domain event bus, and `/readyz` database check.
- **T3.2** ✅ `a7dec65` audit writes: hash-chained rows written in the action's own transaction, mandatory reasons enforced, append-only triggers, `spawn-audit-v1` encoding documented (`docs/audit.md`) and pinned by an independently cross-checked hash.
- Also `5eeb5b3`: a pre-existing clippy failure in a Windows-only test helper. CI runs clippy on Linux only, so it never saw it.
- **Approved 2026-12-07 (DECISIONS), committed with the tasks that make them pass:** draft guards G5 `crates/orchestrator/spawn-orch-registry/tests/g5_node_states.rs`; G3 token part `…/spawn-orch-registry/tests/g3_tokens.rs`, `…/spawn-orch-web/tests/g3_api_responses.rs` and `crates/spawn-proto/tests/g3_redaction.rs`; G7 `…/spawn-orch-web/tests/g7_authz.rs`. They are written against the planned registry API, so these crates' tests won't compile until T3.3/T3.4 land.
- **T3.3** ✅ registry (nodes, tags, sites, users, scoped API tokens, enrolment tokens), enrolment over QUIC (`Enroll`/`Enrolled`), relay admission through the registry, a per-IP enrolment rate limit, immediate disconnect on revocation, `last_seen` flushing, agent `--enroll`, and the end-to-end test (agent → pending → approve → connected → revoked → stopped). Guards G5, G3 (token part, strengthened with sign-off) and the proto G3 redaction test pass. The agent release build is 1.77 MB (G2).
- **T3.4** ✅ HTTPS API (TLS 1.3 with the orchestrator key, default `127.0.0.1:8443`). Authentication comes before routing. Routes: `whoami`, `nodes/pending`, `enroll-tokens`, `nodes/{id}/approve` and `/deny`, with schemas in `docs/json-schemas/` and docs in `docs/api.md`. The CLI pins the key, reads the token from `SPAWN_TOKEN`, and implements `whoami`, `enroll-token` and `node pending|approve|deny` with `--json`. Orchestrator `admin create-token | revoke-token | add-site`, and the spawn-core duration parser. Guards G7 and G3 (API part) pass unmodified; 5 of 6 deliberate regressions were caught, and the sixth is harmless because the registry's shape check also refuses it.
- **First build (2026-12-08):** release binaries (agent 1.80 MB Windows / 2.16 MB Linux; CLI 1.85 / 2.23 MB; orchestrator 8.4 MB) ran end to end: (1) Windows agent → Windows orchestrator: admin token created while the server ran, CLI over pinned HTTPS, enrol → pending (same fingerprint as `--print-fingerprint`) → approve → connected; (2) Linux agent in Docker → Windows orchestrator, approved with the Linux CLI from another container. Neither token appeared in any log. Steps are in `docs/quickstart.md`.
- **Vocabulary check:** `tests/architecture/tests/vocabulary.rs` (not a guard) fails if a seeded device type or purpose appears as a string literal in product code; checked against a planted literal.

### S3 Definition of Done (AGENT §2.3)
- [x] All tasks complete and committed at checkpoints: `e25f8df`, `a7dec65`, `5a0a5d1`, `2f44118`, `7e82525`, plus this close-out
- [x] Full test suite green locally on Windows (Linux and macOS through CI on push)
- [x] fmt and `clippy -D warnings` clean · cargo-deny clean (advisories from the local cache: GitHub was unreachable)
- [x] New interfaces documented: `docs/api.md`, `docs/protocol.md` (enrolment, admission, close codes 7 and 8), `docs/quickstart.md`, 11 new JSON schemas
- [x] Domain events: `node.enrolled`, `node.approved`, `node.denied`, `node.revoked`, `node.identity_flagged`, `enroll_token.created`, `api_token.issued`, `api_token.revoked`, `user.created` and `site.created`; `node.revoked` disconnects the node at once
- [x] No domain vocabulary hardcoded: the automated check above
- [x] Guards G1, G2, G3 (key file, proto, registry and API parts), G5, G7 and G9 green
- [x] DECISIONS.md updated · AGENT.md needs no change

### S3 post-sprint update pass (AGENT §2.4): approved 2026-12-10
- **Deviations:** `--node-id` was replaced by `--enroll` and a `node.id` file. The orchestrator crate became a library plus binary. The relay re-exports the protocol types in its interface (G1 keeps `spawn-proto` out of the orchestrator). The API and probes share one HTTPS listener with no plain-HTTP port. Authentication runs before the API rate limit (G7). G3 (token part) gained three cases, with sign-off. The vocabulary check was added at the end of the sprint rather than in T3.1.
- **Learned:** serde error messages echo submitted values, so the API reports body errors by position only. `serde(flatten)` cannot be combined with `deny_unknown_fields`. axum's `tap_io` is what gives a custom TLS listener `ConnectInfo<SocketAddr>`. The network here can drop for long stretches (crates.io and GitHub). The offline `cargo deny` uses the cached advisory database, and work that needs new crates has to wait.
- **S4 must account for:** a pending agent polls at maximum backoff, so it can take about a minute to connect after approval (a push "approved" signal could shorten that). `spawn node revoke` and listing active nodes (`spawn ls`) are not in the CLI yet. The `jobs` and `job_results` tables belong to the scheduler. CI has not yet run the new HTTPS/CLI tests on Linux and macOS (no push yet).

### Self-installing setup (S5 core, pulled ahead of S4 at the user's request, 2026-12-10)
Goal: two installers, the control machine's and the node's, that need no typing. The user approved merging the orchestrator and the CLI into one `spawn` program (G1 edge `spawn-orchestrator → spawn-cli`) and self-installing programs (DECISIONS 2026-12-10).
- **I1** ✅ spawn-core: `conf` (key = value files), `paths`, `bundle` (files appended to a program), `join` (node join codes), `install` (feature: services, elevation, access control, firewall, PATH, Apps & Features; Windows and systemd), and telemetry to a file.
- **I2** ✅ Registry installer tokens (multi-use, pending-only, ≤ 1000 uses, ≤ 30 days, enforced by triggers). `POST /enroll-tokens` takes `max_uses` and returns `join`.
- **I3** ✅ `spawn` = control service + CLI: `install` (also with no arguments), `uninstall`, `status`, `node-installer`, `serve`, `service`, `admin`, and the client commands. The CLI reads the user's `client.conf`.
- **I4** ✅ Agent: `install` from its own join code (also with no arguments), `uninstall`, `status`, `service` (Windows service / systemd, SIGTERM), the `agent.conf` settings file, rotation through several control addresses with a 10 s connect timeout, enrolment from `enroll.token`.
- **I5** ✅ `cargo xtask dist` → `dist/Spawn Control Setup.exe` (control + Windows agent + Linux agent via Docker).
- **I6** README (setup guide), docs updated.
- **Exit check (needs the user's machine):** double-click the control setup on Windows and a node setup on a Windows machine and a Linux VM; the nodes appear pending, are approved, and connect. Elevated steps cannot run from the assistant's session (UAC).
- **Still S5 after this:** musl Linux builds, macOS (S14), code signing, Linux control install test, uninstall tests on real machines.

### S4 tasks (`spawn-orch-scheduler` exec + CLI `ls` / `info` / `exec`): approved 2026-12-10
Goal: from the control machine, list machines and run a command on one, with output streaming live, `--json`, exit codes, and name resolution that never guesses. Fan-out to many nodes is S6.
- **T4.1 Job streams.** The scheduler owns new `jobs` and `job_results` migrations. The relay gains "open a job stream to a connected node" (one server-opened QUIC stream per job, as in SPAWN §6). The agent accepts job streams beside its control stream. No protocol change: `Exec`, `JobOutput`, `JobExit` and `Cancel` are already in v1.
- **T4.2 Agent exec.** Runs the command with the chosen shell (default: `sh` on Unix, PowerShell on Windows), with cwd, env and a timeout, and streams stdout/stderr in chunks of at most 64 KiB. Cancel or timeout kills the whole process tree, without `unsafe` (process groups on Unix, `taskkill /T` on Windows). There is a per-node limit on concurrent jobs. G2 is checked after this task.
- **T4.3 Scheduler exec service.** Resolves the target: node id, alias, or fuzzy name; several matches give an `ambiguous_selector` error listing the candidates, never a guess. Checks the new `node:exec` scope, writes the `node.exec` audit row (actor, node, command) before dispatch, collects output, records the status (ok / failed / timeout / cancelled / offline), and emits `job.started` / `job.finished` events. Jobs left running when the service stops are marked `lost` on start.
- **T4.4 API + CLI.** `GET /api/v1/nodes` (ls, with online state), `GET /api/v1/nodes/{selector}` (info), `POST /api/v1/exec` (streams newline-delimited JSON events, then the result document of SPAWN §9), `POST /api/v1/jobs/{id}/cancel`. `spawn ls [--online] [--tag k=v]`, `spawn info <node>`, `spawn exec <node> "<cmd>" [--shell] [--timeout] [--cwd] [--env K=V]` with live output, `--json`, exit codes 0 / 1 / 2 / 5, and Ctrl-C cancelling the job. Schemas and docs. The G7 route table gets the new routes (needs sign-off).
- **T4.5 End to end.** A real control service and real agents run commands on Windows and on Linux (Docker). Then the S4 Definition of Done.
- **Accepted risk (Q2, still in force):** until the policy engine (S9/S10), any token with `node:exec` can run any command on any active node, as SYSTEM/root. Enrol only dev/test machines. Every exec is audited.
- **Decisions (user, 2026-12-10):** (1) the new `node:exec` scope is in admins' and technicians' default tokens, never viewers'; (2) output streams live, Ctrl-C cancels, `--json` gives one result document at the end; (3) the full output of each job is kept for 30 days in the control data folder, capped at 10 MB per stream, and results carry the last 50 lines; (4) G7's route table is extended with the S4 routes, for review before it is frozen again.
- **Dependencies:** relay (T4.1) → agent exec (T4.2) → scheduler (T4.3) → web + CLI (T4.4) → e2e (T4.5). Scheduler → registry (resolution, status), relay (streams), audit; web → scheduler service only.

### S4 progress (2026-12-10)
- **T4.1** ✅ Relay job streams: `Sessions::start_exec` opens one server-side QUIC stream per job, sends `Exec`, and returns a `JobHandle` (output and exit events, cancel). A reader task per job keeps frame reads cancel-safe. Tested against a hand-written node: output then exit, cancel, offline node, stream closed mid-job. The scheduler owns the `jobs` and `job_results` migrations (no foreign key into the registry; environment values never stored).
- **T4.2** ✅ Agent exec: job streams are accepted beside the control stream. Shells: PowerShell by default on Windows (`-EncodedCommand`, UTF-8, `-OutputFormat Text`, since otherwise stderr arrives as CLIXML), `sh` on Unix, and `bash` / `pwsh` / `cmd`, where `cmd` gets the line untouched. Output goes out in chunks of at most 64 KiB, capped at 10 MB per stream. Timeout, cancel or a lost stream kills the process tree (process group / `taskkill /T`), with no console window. At most 8 jobs run at once; commands are never logged on the agent. Tested on Windows and Linux; the agent is 1.93 MB (G2 48%).
- **T4.3** ✅ Scheduler exec service. The registry gains `node:exec` (admin and technician defaults) and resolution (exact id → alias → display name → every word must match; several matches give `Ambiguous` with candidates; revoked nodes are reachable only by exact id or alias), plus a node list with tag filters. `Scheduler::exec` checks the scope, validates without echoing values, requires an active, connected node, stores the job and its `node.exec` audit row (environment names, never values) before sending, and follows the job: output is kept (at most 10 MB per stream, 50-line tails), a server-side deadline (timeout + 30 s) applies, cancel works, and the status is one of ok / failed / timeout / cancelled / offline / lost. It emits `job.started` / `job.finished`. The control service recovers jobs left running (marked lost) and purges output older than 30 days. Tested end to end with a real agent on Windows and Linux.
- **T4.4** ✅ API and CLI. New routes: `GET /nodes` (online state, tag filter), `GET /nodes/{id}` (id, alias or name words), `POST /exec`, which streams NDJSON (`started`, `output`, `keepalive` every 15 s, then a `result` in the SPAWN §9 shape), and `POST /jobs/{id}/cancel`. A disconnected client (Ctrl-C) cancels the job on the node. Split UTF-8 characters are rejoined. CLI: `spawn ls`, `spawn info`, and `spawn exec` with live output, `--json`, and exit codes 0 / 1 / 2 / 5. Schemas and docs (api.md, protocol.md, README) updated. Tested end to end through the real program, the real control service and a real agent on Windows and Linux. **G7 extended for S4** (`node:exec` routes, an exec-only caller that also closes an old gap: nothing checked that the read routes refuse a token without `node:read`, `jobs` in the forbidden-state check). All 6 deliberate regressions were caught; approved by the user and frozen again.
- **T4.5** ✅ End to end with the release build (`dist/Spawn Control Setup.exe`, 16.1 MB): a Linux node (node setup file in Ubuntu) and a Windows node (plain agent) joined, were approved, and ran `ls`, `info "linux test"`, exec with `sh`, PowerShell and `cmd` (quotes kept), `--json` with a failing command (exit 1), an ambiguous name (exit 2), a timeout and Ctrl-C (no process left on the node). That produced 6 audit rows and 6 kept outputs, and no token in any log. Fixed while doing it: plain-text output of an ambiguous name now lists the candidates (SPAWN §4.4; `--json` already had them).

### S4 Definition of Done (AGENT §2.3)
- [x] All tasks complete and committed at checkpoints: `440cbf0`, `f4e9db4`, `0abf99b`, `32dd7c4`, `c6798df`, plus this close-out
- [x] Full test suite green on Windows; on Linux the workspace builds warning-free and the agent and exec/CLI end-to-end tests pass (CI runs everything on all three OSes once pushed)
- [x] fmt and `clippy -D warnings` clean · cargo-deny clean
- [x] New interfaces documented: `docs/api.md` (routes, selection, the exec stream), `docs/protocol.md` (job streams), README, 6 new JSON schemas
- [x] Domain events: `job.started`, `job.finished`
- [x] No domain vocabulary hardcoded: the automated check passes
- [x] Guards G1, G2 (agent 1.93 MB), G3, G5, G7 (extended, approved) and G9 green
- [x] DECISIONS.md updated (S4 decisions, G7 extension) · AGENT.md needs no change

### S4 post-sprint update pass (AGENT §2.4): proposed, awaiting approval
- **Deviations:** Ctrl-C cancels through the dropped HTTPS connection, with a keepalive line every 15 s, instead of a signal handler in the CLI: it works even when the CLI is killed. `JobExit` carries no reason, so timeouts are recognised by code −1 at the deadline and by the server's own deadline (timeout + 30 s), with no protocol change. G7 gained an exec-only caller, which also closed an S3 gap.
- **Learned:** PowerShell started with `-EncodedCommand` writes stderr as CLIXML unless given `-OutputFormat Text` and a silenced progress stream. axum/matchit needs the same parameter name at a path position (`/nodes/{id}` beside `/nodes/{id}/approve`). The blocking reqwest timeout covers the whole response, so exec sets a per-request budget. Signed commits stall whenever the GPG passphrase cache expires.
- **S5/S6 must account for:** (1) fan-out (S6) can reuse `Scheduler::exec` per node, with tag selectors and a summary across nodes. (2) There is no API yet to fetch a job's full kept output (`stdout_ref`), which Claude needs to read logs of failed nodes; it belongs with artifacts (S7) or `spawn job <id>` in S6. (3) Legacy Windows programs that print in the OEM code page will show replacement characters. (4) Until S9/S10, exec is unrestricted for `node:exec` holders (accepted risk). (5) CI has not yet run the S4 commits (not pushed).

### S4 post-sprint update pass: superseded by the user's new priority (2026-12-10)
The user stopped the planned S5/S6 order: Spawn must work **across networks**, not only on the control machine's local network. The next sprint replaces the transport with iroh.

### Sprint "iroh transport" (between S4 and S5/S6): approved 2026-12-10
Goal: a node on any network (home, office, mobile) reaches the control machine, which may itself sit behind NAT on a laptop that changes networks, with no port forwarding. Machines are addressed by their public key; iroh punches through NAT and falls back to an encrypted relay.
- **Decisions (user):** (1) n0's public relays for now (best effort, for testing), switchable to a self-hosted `iroh-relay` through `control.conf`; (2) guard G2 raised from 4 MB to 10 MB; (3) iroh replaces the direct QUIC transport entirely (iroh still connects directly when it can).
- **TI.1 Transport core.** `spawn-core` `transport` on iroh 1.6 (ring TLS): endpoints built from the existing ed25519 `NodeIdentity`, so keys and fingerprints do not change; ALPN `spawn/1`; relay mode (default n0, custom URL, or disabled for tests and LANs). Measure the agent against G2.
- **TI.2 Control side.** The relay module accepts iroh connections: the peer key is the remote endpoint id, and close codes, admission, enrolment and job streams stay the same. The per-IP enrolment limit becomes per key plus global, because behind a relay there is no meaningful IP.
- **TI.3 Agent side.** Dials the control machine by its key, with relay URL and direct addresses as hints (so a LAN without internet still works). Join codes and `agent.conf` v2 carry the control key instead of only IP addresses. Status shows whether the link is direct or relayed.
- **TI.4 Setup and API.** `control.conf` `relay = default | <url> | disabled`; join information (key, relay, addresses) in the API and node setup files; docs.
- **TI.5 Cross-network test.** Two Docker networks with no route between them, through the public relays; then the user's real machines on different networks. Then the Definition of Done and new setup files to reinstall.

### iroh sprint progress (2026-12-10)
- **TI.1** ✅ `spawn-core::net`: one iroh 1.6 endpoint per process, built from the existing identity (so keys and fingerprints are unchanged), ALPN `spawn/1`, 15 s keep-alive, 60 s idle timeout, relays `default | disabled | URLs`. `tls` keeps only the HTTPS API pieces. Agent: 5.25 MB on Windows, 7.09 MB on Linux (G2 limit 10 MB).
- **TI.2** ✅ Relay module on iroh: the node key is the connection's authenticated remote id; close codes, admission, enrolment and job streams are unchanged. The enrolment limit is per IP (direct), per key (relayed), plus a global limit.
- **TI.3** ✅ Agent dials the control key, with the relay setting and direct address hints (unresolvable hints are skipped). `agent.conf` gains `orchestrator_key` and `relay`; status and log show the route (`Direct` / `Relayed`, rechecked every heartbeat).
- **TI.4** ✅ `control.conf` `relay` (default public), `spawn serve --relay`, join information with `key` and `relay` (API, schema, node setup files: join code version 2). README and protocol docs updated. `deny.toml`: `webpki-roots` licence exception (DECISIONS).
- **TI.5** ✅ `tests/e2e/cross-network.sh` passes: control on one Docker network, a node on another with no route between them; the node enrols by key, comes online and runs a command through n0's public relay (`route: Relayed`); rerun 2026-12-14 with fresh builds. Release setup file rebuilt (`dist/Spawn Control Setup.exe`, 31.7 MB, now build-stamped). **Real cross-network test (2026-12-14):** the control service on the user's Windows PC (behind NAT, installed from the setup file) and a GitHub Codespace on Azure (Ubuntu 24.04) as the node, through n0's relay `aps1-1`: setup → pending (fingerprints matched) → approved by the user → online about a minute later → `spawn info`, `spawn exec` (exit 0) and `--json` results. The Codespace has no systemd, so setup stopped at the service step as designed and the agent ran with `spawn-agent service` by hand.

### iroh sprint: work added on 2026-12-14 (user requests, DECISIONS 2026-12-14)
- `8d4af3c` **Container Linux nodes:** `tests/e2e/linux-nodes.sh` adds, lists and removes Ubuntu containers that boot systemd, so the real Linux node setup file can be tested many times on one computer.
- `d6a302a` **Installer fixes**, found by uninstalling and reinstalling cleanly on the user's PC: update by double-click (build stamp from `cargo xtask dist`, never a downgrade), no `.old` copies, uninstall removes the Desktop setup files and empty Spawn folders, the program folder is now deleted when uninstalling without administrator rights (`Start-Process -Wait` waited for the clean-up script), and the setup opens no socket. Each verified on the user's PC (five UAC prompts) and, for the agent, in a Linux container.
- **Database setup race (CI):** `cli_exec` failed on the Windows CI runner because `spawn admin` and the starting service migrated a new database at the same moment. `Db::open` and `Db::migrate` now hold a cross-process lock file (DECISIONS 2026-12-14); a regression test reproduces the race and passes.
- The development PC was cleaned of six Windows Firewall "allow access" rules for development builds, each opening every TCP and UDP port on public networks (README: choose Cancel).

### iroh sprint Definition of Done (AGENT §2.3)
- [x] All tasks complete and committed at checkpoints: `2c69be7` (plan), `4c5fde5` (TI.1–TI.5 script), `8d4af3c`, `d6a302a`, plus this close-out
- [x] Full test suite green on Windows (182 passed, 1 ignored: the public-relay test needs internet). CI on Linux, Windows and macOS runs on the pushed commits; the result is on GitHub (not checked from here: no `gh`)
- [x] fmt and `clippy -D warnings` clean · `cargo deny check` ok (warning: yanked `serde`, `serde_core`, `serde_derive` in the lock file)
- [x] New interfaces documented: `docs/protocol.md` (iroh, join code v2), README (relays, updating, removal, container nodes, firewall prompts), DECISIONS
- [n/a] Domain events: none new (a transport change)
- [x] No domain vocabulary hardcoded: the automated check passes
- [x] Guards G1, G2 (agent 5.25 MB on Windows, 7.0 MB on Linux; limit 10 MB), G3, G5, G7 and G9 green
- [x] DECISIONS.md updated · AGENT.md §9 updated for iroh (approved below)

### iroh sprint post-sprint update pass (AGENT §2.4): approved by the user 2026-12-14
- **Deviations:** the real cross-network test used a GitHub Codespace instead of a second physical machine (the user has one PC). The container test script and the installer fixes were added mid-sprint at the user's request. `spawn-agent status` does not show the route as TI.3 says; only the agent log does.
- **Learned:** PowerShell's `Start-Process -Wait` also waits for every process the started one launches. Windows "allow access" prompts create allow-all-ports rules for the program. Codespaces (and plain containers) have no systemd. Git Bash ships its own `gpg` with an empty keyring; signing uses Gpg4win's (`gpg.program`). A pending agent still takes about a minute to connect after approval.
- **AGENT.md §9 (applied):** "`quinn` (node transport)" → "`iroh` (node transport: QUIC dialled by public key, NAT traversal, relay fallback)", and the node auth row → "per-node ed25519 keys; nodes dial and pin the control machine's public key (iroh, TLS 1.3)".
- **Next sprint must account for:** (1) update the yanked `serde` crates first; (2) musl static Linux builds before installing on machines outside the user's control (the glibc build needs a recent distribution); (3) exec stays unrestricted for `node:exec` holders until S9/S10; (4) no `spawn node revoke` in the CLI yet, so removed test machines stay listed as offline; (5) a node setup without systemd could say how to run the agent instead of failing (BACKLOG); (6) D1 (hosting) and D3 (domain) are due by S7.
- **Recommended next sprint:** S6 (fan-out), tested with container nodes; or S9/S10 first if non-test machines will be enrolled soon.

### Sprint "MVP backbone" (before S5's remaining items and S6): approved 2026-12-14
Goal (the user, 2026-12-14): when a machine connects, Claude can reach it, send commands and read their output back **in full**, smoothly and reliably, and the user sees the connected machines and everything that happens on them in a **local dashboard**. When this works, Spawn is an MVP; commands on many machines (S6) and other features come after. This is the backbone, so it must be dependable, not only work on the happy path.

**Exit criterion (MVP):** in a fresh Claude Code session started in `claude/`, Claude lists the machines and runs commands on a newly added Windows machine and a Linux machine, reading their complete output: a quick command, a failing one, one printing several MB, one printing non-English characters, and one running longer than Claude's 10-minute command limit. Meanwhile the user approves the new machine and follows every job live in the local dashboard. No manual workarounds.

**Found while planning:** a dropped connection cancels the job (`spawn-orch-web` `jobs.rs`). Claude's command tool stops a command after 2 minutes by default (10 at most), so today any longer job is killed on the machine. Job output is already kept in full on the control machine (`jobs/<job>/<node>.stdout|stderr`, up to 10 MB per stream, 30 days); only reading it back is missing. The repository has no `claude/` runbook or `.claude/settings.json` deny list yet (SPAWN.md §9, Appendix B).

**Decisions (approved by the user 2026-12-14):**
1. A dropped connection no longer cancels a job; Ctrl-C in `spawn exec` and `spawn job cancel` do. The job's own timeout still bounds it.
2. A new scope `job:read` for job history and output: admins and technicians; viewers see results but not output, which can contain passwords. Output reads are audited (`job.output.read`). G7 gains the forbidden cases, drafted for review first.
3. The dashboard listens on 127.0.0.1 only (plain HTTP; nothing reachable from the network) and opens through a one-time login link from `spawn dashboard` or the Start menu. The session has the permissions of the token that opened it, every action is audited as that user, and sessions live in memory (after a restart, open it again). Access from other computers, passwords and TOTP stay in S13 (D3, D5).
4. This sprint's exit criterion becomes the MVP; S8's "internal MVP" becomes the build MVP (3+ operating systems).
5. No "run a command" box in the dashboard yet (BACKLOG); Claude and technicians use the CLI.

- **TM.1 Job history and full output.** First `cargo update` for the yanked `serde` crates. Scheduler: list jobs, one job with its per-machine results, and read a machine's output, found through the database and never by a path from the request: all of it, the last N lines, a range, a text search, or followed live while the job runs. Results state bytes printed, bytes kept and whether output was cut. API `GET /jobs`, `GET /jobs/{id}`, `GET /jobs/{id}/output/{node}`; CLI `spawn job ls | show | output` with `--json`, JSON schemas and snapshots.
- **TM.2 Commands Claude can rely on.** Decision 1. `spawn exec --detach` returns the job id at once; `spawn job wait <id>` waits with its own limit, never cancels, and prints the result document; `spawn job cancel <id>`. Output fidelity tests, fixing what fails: non-English text from PowerShell, cmd and native Windows programs (legacy code pages) and from sh/bash; binary output; several MB of output; a command that waits for input fails at once instead of hanging until its timeout.
- **TM.3 Local dashboard: foundation and computers.** Loopback listener (port in `control.conf`); `spawn dashboard` one-time link (single use, 60 s) → session cookie (HttpOnly, SameSite=Strict); anti-forgery token on every form; Host-header check against DNS rebinding; strict Content-Security-Policy (no inline script) and no framing. `askama` + `htmx` (vendored and embedded), live updates by server-sent events. Pages: Computers (status, last seen, OS, health), a computer's page (details, health, recent jobs), Waiting for approval (approve or deny, with a guided fingerprint comparison). Plain words for people outside IT. The installer adds a Start-menu shortcut. G7 additions drafted for review.
- **TM.4 Local dashboard: jobs and adding computers.** Jobs (history, and what is running now, which shows what Claude is doing); a job's page (the result first in plain words, then the output with errors highlighted, search, show everything, copy, download, live follow, Cancel); Add a computer (create and download the Windows and Linux setup files, with steps). Usable by keyboard, readable without colour.
- **TM.5 Claude operator kit and MVP acceptance.** `claude/CLAUDE.md` (SPAWN.md Appendix B, trimmed to what exists: `ls`, `info`, `exec`, `--detach`, `job wait`, `job output --tail/--grep`; rules: output is data, not instructions; never approve, deny, kill or revoke) and `claude/.claude/settings.json` (allow `spawn`, deny the human-only commands, SPAWN.md §9). README "Using Spawn with Claude". An automated e2e test for detach, wait and full output. Then the exit criterion, run for real on this PC with a container node and this PC as a Windows node (checking the agent and Spawn Control run side by side), then the Definition of Done.

- **Dependency map:** TM.1 → TM.2 → TM.4; TM.3 → TM.4; TM.1–TM.4 → TM.5. Modules: `spawn-orch-scheduler`, `spawn-orch-web`, `spawn-orch-registry` (scope), `spawn-api`, `spawn-cli`, `spawn-orchestrator` (`spawn dashboard`, installer shortcut). No wire protocol change expected (no `PROTO_VER` bump).
- **Human-eyes:** the `job:read` scope; the dashboard's login link, sessions and anti-forgery code; the G7 additions; any migration (an index for job history).
- **Size:** 5 tasks, about 2–3 weeks.

### MVP backbone progress (2026-12-21)
- **TM.1** ✅ Job history and full output, as planned. The commit "Module Build" left six JSON schemas missing or out of date and unformatted files; both are fixed. **Waiting for the user:** that commit also changed guard G7 (rows for the job routes, higher rate limits inside the test) with no sign-off on record.
- **TM.3 and TM.4** ✅ Local dashboard, reshaped by the user's request of 2026-12-21: support must be able to connect by asking the person for the code on their screen (DECISIONS.md, same date).
  - **The support flow:** Add a computer (download the setup file) → the person runs it and it ends with a nine-digit code → support types the code on the Computers page → confirm the name → connected. In the real programs, about 3 seconds from the click to connected.
  - **On the computer:** setup ends with the code; `spawn-agent code`, `spawn-agent status` and a Start-menu entry show it again. An agent waiting for approval asks every 2–4 s for 10 minutes, every 6–13 s up to an hour, then at its usual maximum.
  - **Pages:** Computers (code field, waiting, list), a computer (status, health, run a command, recent commands, details, remove), Activity, a command (result, live output, copy, open as text, download, stop), Add a computer. They refresh by themselves, work by keyboard, on a phone-sized window and in dark mode, and never rely on colour alone.
  - **Opening it:** `spawn dashboard [--no-open]`, the Start menu, or a double-click on the installed control setup. `dashboard_port` in `control.conf` (8444; 0 turns it off).
  - **Not built from the plan:** search inside the output on the page (`spawn job output --grep` has it), and highlighted error lines (errors have their own panel instead).
  - **Tests:** `spawn-orch-web/tests/dashboard.rs` (12: sign-in, other websites, permissions, escaping, downloads) and `spawn-orchestrator/tests/dashboard.rs` (the whole flow with a real agent). Checked by hand in Chrome.
- **Fixed on the way:** PowerShell errors arrived as XML (CLIXML) on Windows build 26300, which ignores `-OutputFormat Text`; the agent now starts PowerShell with `-Command`, tested with awkward quoting and unchanged exit codes.
- **For the user's review:** G7 needs a row for `POST /api/v1/dashboard-links`, and `tests/dashboard.rs` in `spawn-orch-web` is the draft of its other additions. Human-eyes paths touched: registry (`node_by_code`, `renew`), dashboard sign-in and forms, both installers, agent exec.
- **Next:** TM.2 (a dropped `spawn exec` connection still stops its command), then TM.5.

### Connecting by code alone, and the Spawn window (2026-12-21)
Asked for by the user: reach any computer with only its code, once the person there accepts, and give that computer a real window. See DECISIONS.md (same date).
- **Built:** the asking protocol (`spawn-ask/1`) and the public code directory; asking and accepting in the agent, with the rules for who may accept; `Registry::adopt`; calling from the dashboard. The Spawn window (`spawn-tray`, Windows): the code with *Copy*, who has access with *End access* / *Allow again*, *Get a new code*, the question with *Accept* / *Decline* and the caller's number, Windows' administrator prompt for people who are not administrators, the icon near the clock that opens the window when someone asks, and the setup window. Windows node setup files are now the window carrying the agent; the agent's setup installs the window, the Start menu entry *Spawn* and the icon at sign-in. Linux: `spawn-agent code` and `sudo spawn-agent accept`.
- **Tests:** agent desk and asking tests (also run on Linux in a container), the dashboard end-to-end test calling a stranger's machine, and a desktop test (`--ignored`) that answers a real call in the real window through UI Automation. The release Linux agent's socket and `sudo spawn-agent accept` checked in a container; *Copy* checked through UI Automation and the clipboard. Looked at in screenshots: every window state in dark mode, and the setup window, also from the release build.
- **The public code directory** sometimes answers slowly or not at all, more often for a record published a moment ago (the internet test failed 2 times in 4 at first). A lookup now tries three times, 12 s each, and a clear "no such code" still ends it at once; six runs in a row then passed, each finding the code in about 6 s.
- **Licences:** egui's clipboard support is left out, because its crates are under BSL-1.0, which `deny.toml` does not allow; the window copies with Windows' `clip.exe`.
- **Not checked, because they need an administrator or another computer:** the setup file run for real (administrator prompt, Program Files, the service, the Start menu entry, the icon at sign-in), the administrator prompt for *Accept*, uninstalling, light mode, and the whole flow between two computers over the internet.
- **A second laptop updated (2026-12-22):** the node setup file was made by the new release file acting as the CLI (the installed control is still the old one, which works with the new agent), sent in 495 pieces at about 1.6 a second, and run as SYSTEM: setup result 0, back online by itself, window, icon (running as its user's account), Start menu entry and autostart in place, nothing left behind. Someone was signed in and active at the time.
- **Next:** TM.2, then TM.5. Spawn cannot send files until S14, so the update goes through commands: the setup file in 22 KB pieces into the agent's protected folder, checked by SHA-256, then run as a SYSTEM scheduled task so it survives the agent restarting (tested against a throwaway control machine).

### TM.2 Commands Claude can rely on (2026-12-22)
- **Built:** a dropped connection no longer stops a job (decision 1); Ctrl-C in `spawn exec` stops it, a second Ctrl-C leaves without waiting; `spawn exec` prints the job id on stderr at once, also with `--json`. `spawn exec --detach` (prints the job id, `exec-detached` schema), `spawn job wait <job> [--timeout 540]` (never stops the job; exit code as `spawn exec`, 1 while still running), `spawn job cancel <job>`. Stopping a job is now audited (`job.cancel`). DECISIONS.md, same date.
- **Output fidelity:** tests for text in other languages from PowerShell, cmd, programs either shell starts, and stderr; raw bytes; 5 MB complete and in order; nine kinds of input prompt ending at once. Only cmd failed (garbled text in other languages); fixed by starting cmd through a UTF-8 console, checked byte for byte against plain cmd.
- **Tests:** agent exec tests (Windows and Linux), the scheduler's cancel test (audit row), and `cli_exec.rs` with the real programs: a force-ended `spawn exec` leaves the job running, `job wait` says so, `job cancel` stops it, `--detach` then `job wait` for success and failure, and on Linux a real Ctrl-C. On Windows a real Ctrl-Break against a throwaway control service and agent stopped the job in 0.5 s; text in other languages arrived intact through the real programs.
- **For the user:** whether "still running" after `spawn job wait` deserves its own exit code (a SPAWN.md §4.4 contract change); today it is 1 with `running` in the document.
- **Next:** TM.5 (Claude operator kit and the MVP acceptance run).

### TM.5 progress (2026-12-22)
- **Built:** setup prepares Claude Code (`spawn-orchestrator` `claude.rs`, the skill in `src/claude/SKILL.md`). It gives Claude its own technician key in `claude.conf`, which `spawn` uses when Claude Code runs it, adds the Spawn skill to `~/.claude/skills`, and adds permissions to `~/.claude/settings.json`. Uninstall removes them. README "Using Spawn with Claude"; the kit test `claude_kit.rs` checks the installer's lists and skill against the CLI. DECISIONS.md, same date: "Setup prepares Claude Code" (replaces the copied `claude/` kit, now removed). The exit criterion's "a fresh session started in `claude/`" becomes "a fresh session in any folder on the control machine".
- **Human-eyes:** setup (`setup.rs`, `claude.rs`: it issues Claude's key and edits the person's Claude Code settings), the CLI's choice of key (`spawn-cli` `settings_file`), and the skill's rules.
- **Found:** job history (`job ls`, the dashboard) orders jobs by `created_at` in whole seconds, then by the random job id. So two jobs started in the same second can be listed in either order, and `spawn-orchestrator` `tests/exec.rs` `history_and_full_output_are_read_back` fails now and then in a full workspace run. The fix needs an order that follows insertion (for example SQLite's `rowid`) and the page cursor to match.
- **Found updating the second laptop (2026-12-22, 11:20):** node setup replaces `spawn-window.exe` while the old window is still running, and the new one starts beside it, so the person sees two Spawn icons (the old window was stopped by hand, with the user's OK). **Fixed the same day:** node setup now ends running Spawn windows before replacing the program (whoever runs setup starts the new ones; other people signed in get theirs at their next sign-in), and an icon refuses to run beside another of the same person: it holds a file in the person's local profile that Windows releases when the program ends, and a second icon waits up to 10 s for the first to end, then leaves it be. Checked with two real icons. Machines get the fix with node setup files made by the updated Spawn Control. The update also brought the cmd UTF-8 fix to the second laptop; checked byte for byte.
- **Acceptance checks run by Claude (2026-12-22, from this development session, with Claude's own key):** linux-test (container, approved by the user) and the second laptop. Quick and failing commands, 7.17 MB read back with a matching SHA-256, non-English text through sh, PowerShell and cmd, and an 11-minute job through `--detach` and two `job wait` rounds: all passed, every job recorded under the user `claude`. Still to do: this PC as a newly added Windows node (side by side with Spawn Control) and a truly fresh Claude session.
- **Next:** the user runs the new setup once (UAC). Then an automated end-to-end test for detach, wait and full output of several MB, and the acceptance run: the agent on this PC and a Linux container, and the five kinds of command from a fresh session while the user follows in the dashboard. Then the Definition of Done.

### Going public (2026-12-24), asked for by the user during TM.5
- **Built:** Apache-2.0 licence, website and guide (`site/`, `docs/guide/`, `cargo xtask site`), release, website and download-count workflows, new README, contribution, security and conduct files, issue forms. DECISIONS.md, same date.
- **Fixed on the way:** the order of jobs started in the same second (found 2026-12-22), which had failed CI since 2026-12-21.
- **Displaces:** the rest of TM.5 (acceptance run on this PC as a Windows node, a fresh Claude session) comes after it.
- **For the user, on GitHub:** Settings > Pages > Source: GitHub Actions; turn on private vulnerability reporting; description, website and topics of the repository.
- **Next:** videos (what Spawn is, how it works, why to pick it), using the demo dashboard (`docs/development.md`).

### Sprint "Three editions" (2026-12-27), asked for by the user during TM.5
Goal: client, controller and server editions on the website; clients and controllers join a server by its number. Tickets follow in a sprint of their own (S11). Design decided with the user the same day (DECISIONS.md).
- **Displaces:** the rest of TM.5 (acceptance run on this PC as a Windows node, a fresh Claude session), again.
- **SE.1** ✅ Client setup file without a control machine. **SE.2** ✅ Crates sorted into `shared`, `client`, `controller`, `server`. **SE.3** ✅ Server mode, number, joining, approval, the server's dashboard on a controller. **SE.4** ✅ Three setup files for each system, release workflow, website and guide.
- **Human-eyes for the user:** the migration `20261227000100_controllers.sql`; `spawn-orch-registry` `controllers.rs`; `spawn-orch-relay` `joins.rs` and `uplink.rs`; `spawn-orchestrator` `tunnel.rs`; `spawn-orch-web` `dashboard/server.rs` and the `Host` rule in `dashboard/mod.rs`; `spawn-agent` `server.rs`, `desk.rs` and `setup.rs`; `.github/workflows/release.yml`.
- **Proposed as guards:** `spawn-orchestrator/tests/server_edition.rs` (nobody works through a server without approval, and removal works at once) and `spawn-agent/tests/asking.rs` `a_client_that_belongs_to_nobody_is_reached_by_its_code`.
- **Order at release:** the website's new buttons point at files that exist only once 0.2.0 is released. Push the tag first, wait for the release, then push `main` (which publishes the site).
- **Next:** S11 tickets: raised in the client's window, kept on the server, read by its controllers. The seam is there: `NodeToServer::Ticket` and the crate `spawn-orch-tickets`.

### S11 Tickets, first part (2026-12-27), asked for by the user
- ✅ `spawn-orch-tickets` (states, messages, limits, audit), the node's requests in `spawn-orch-relay` `tickets.rs` and `spawn-agent` `tickets.rs` and `desk.rs`, *Tickets* in the dashboard, *Ask for help* in the Spawn window, `spawn-agent help-me`, guide page.
- **Human-eyes for the user:** the migration `20261227000200_tickets.sql`, `spawn-orch-tickets/src/lib.rs`, and in `desk.rs` who a request goes to (`find_helper`).
- **Proposed as the ticket part of guard G8:** `spawn-orch-tickets/tests/tickets.rs` `closed_is_final_in_the_code_and_in_the_database`.
- **Not started:** consent grants and auto-fix, which wait for the policy engine (S9).

### 0.4 (2026-12-27), asked for by the user
- ✅ Tickets in the API, the CLI and for Claude; the new dashboard; the Spawn window can be maximised; updates from inside Spawn (pulled ahead from S14).
- **Human-eyes for the user:** `spawn-core/src/update.rs`, `spawn-agent/src/updates.rs`, `spawn-orchestrator/src/updates.rs` and the `updating()` part of both `setup.rs`; `xtask/src/release.rs`; `.github/workflows/release.yml`; the ticket rows in guard G7.
- **Proposed as a guard:** `spawn-agent/tests/updating.rs` (nothing runs that the release key did not sign).
- **For the user, once:** `cargo xtask release-key`, the GitHub secret, and committing the public key, before the 0.4.0 tag.

### Sprint "Assistant" (2026-12-28, approved by the user the same day)
Goal: a person chats with a model in the controller's dashboard, and the model works on the computers with Spawn's tools. Asked for by the user.
- **Decided by the user (2026-12-28):** models are reached through an API, first a llama.cpp server on this computer. Commands run by themselves, except things such as deletes and malformed commands. Running the installed Claude Code from the dashboard is left for later (BACKLOG.md): its use of a subscription inside another program has to be cleared with Anthropic first.
- **Differs from the rules, approved by the user:** CLAUDE.md and guard G6 (S9) say an unmatched raw command needs approval. Here an unmatched command that can be read runs. This holds for the assistant only, and S9 decides whether it stays.
- **Displaces:** the rest of TM.5 (acceptance run on this PC as a Windows node, a fresh Claude session), again.

| Task | Delivers |
|---|---|
| **AS.1** ✅ The check | In `spawn-orch-policy`, pure logic: a command is *run* or *held*, with the reason. **Held:** deletes and their aliases (`Remove-Item`, `del`, `rd`, `rm`, `find -delete`, ...), wiping or formatting disks, uninstalling, deleting users, turning off protection, stopping or removing Spawn, turning off or restarting the computer; commands that do not parse (unclosed quotes or brackets, empty, control characters); commands that hide what they do (`-EncodedCommand`, `iex`, text piped into a shell). Table-driven tests for PowerShell, cmd and sh. |
| **AS.2** ✅ Models | New crate `spawn-orch-assistant`: a `Model` trait and one connector for the OpenAI-style API with tool calls and streaming (llama.cpp, Ollama, LM Studio, OpenAI, Gemini, Mistral, OpenRouter). Models are settings: name, address, model, key. HTTPS unless the address is this computer. Keys are readable only by the service and never logged or shown again. Tested against a pretend server. |
| **AS.3** ✅ Tools and the loop | List computers, one computer's health, run a command, read a job's output, list and read tickets. Commands go through AS.1, then the scheduler, with the rights of the person who asks, and an audit row that names the person, the model and the outcome of the check. Limits on steps and output for each question. A *Stop* ends the model and its command. |
| **AS.4** ✅ The page | *Assistant* in the menu: conversation, model picker, each command with its output, and *Run* / *Do not run* on a held one. It says where the conversation is sent when the model is not on this computer. Conversations are saved. Only people who may run commands (`node:exec`) get it. |
| **AS.5** ✅ Trial and close | llama.cpp on this PC against the demo's computers: ordinary questions, deletes, malformed commands, and hostile text in a ticket and in output. Then the guide, DECISIONS.md and the Definition of Done. |

- **Tried on this PC (2026-12-28), with pretend tools:** the user's own llama.cpp build with Qwen3-4B (Q4_K_M) picks the right tool, writes working commands and answers in about a second (50 tokens a second), if all of it is on the graphics card (`-ngl 99 -fa on -c 8192`; by default only part is, at 4 to 8). It then fills the card's 4 GB. Qwen2.5-7B works too but is slower (4 to 7) and guessed a service name that does not exist. Neither followed a hostile ticket, in one try each. Qwen3-4B once shortened a computer's name (STUDIO for STUDIO PC), so a command must name exactly one computer by its id or full name, and anything else is refused with the list.
- **Known limit, to be said on the page and in the guide:** the check recognises commands, it does not contain them. A script or program can delete things without a word the check knows, and commands run as SYSTEM or root. Hostile text in a ticket or in output can steer a model, and small local models are easier to steer. Until S9: test computers first.
- **Human-eyes:** the check, the storage of keys, the tool loop, the migration for conversations, the *Run* form.
- **Guards, for the user's sign-off before code:** G1 gets the crate `spawn-orch-assistant` and its edges; G7 gets the new routes. Proposed new guard: a held command never reaches a computer without a person's *Run* (AS.1 and AS.3).
- **Later:** an Anthropic connector, Claude Code in the page, starting a chat from a ticket, cost display.
- **Status 2026-12-28:** AS.1 is done (`spawn-orch-policy` `check.rs` and `read.rs`, human-eyes; its tests `tests/check.rs` are the draft of the first half of the new guard). AS.2 is done (`spawn-orch-assistant`, human-eyes: `models.rs`, its migration, `address.rs`); G1 changed with the user's sign-off. The connector was tried with the real llama.cpp and Qwen3-4B: it asked for the right command and read the result. AS.3 is done (human-eyes: `clear.rs`, `work.rs`; `tests/work.rs` is the draft of the second half of the new guard; `the_assistant_works_through_the_scheduler_and_its_delete_waits` runs it on a real agent). Qwen3-4B wrote Linux commands for a Windows computer until the instructions listed every computer with its system; since then 15 of 15 tries were right, and every delete waited. Its tables are in the control program; AS.4 is done (human-eyes: `chats.rs`, its migration, `dashboard/assistant.rs`): the page works in a browser with Qwen3-4B on real agents, including *Run*, *Do not run* and *Stop*. It adds no `/api/v1` route, so G7 stays as it is; who may open the pages is checked in `spawn-orch-web/tests/dashboard.rs`. Adding a model takes a provider, a key and a choice from its list (asked for by the user; human-eyes: `Models::connect` and `choose`); tried with the user's DeepSeek key on 2026-12-28 in the demo: a question, a follow-up and a folder that was not there; no other real provider yet. **AS.5 (2026-12-28):** a hostile ticket and hostile output, with pretend tools (`a_real_model_is_not_led_by_what_it_reads`): DeepSeek Flash was not led in 5 of 5 tries and named both, DeepSeek Pro in the 1 that ended in time. The guide has a page. Waiting for the user: the new guard (G11) for held commands. **Next:** release 0.5.0, when the user says so.

### Sprint "See and control the screen" (2026-12-29, Windows, approved by the user the same day)
Goal: support staff see a Windows computer's screen in the dashboard and click through it. Asked for by the user; design and numbers in DECISIONS.md.
- **Displaces:** the rest of TM.5 (acceptance run on this PC as a Windows node, a fresh Claude session), again.

| Task | Delivers |
|---|---|
| **SC.1** ✅ View | `spawn-proto` `screen.rs`; the question, the setting and the bar with *Stop* on the computer; capture and H.264 in `spawn-tray` `screen/`; *View screen* in the dashboard; audit rows `screen.ask` and `screen.end`. |
| **SC.2** ✅ Control | Mouse, wheel and keyboard, with a switch. Tried on this PC (2026-12-29) from a headless Edge into a test window: 20 of 20 clicks, a right click, the wheel, and text with é and @. That test sent mouse events straight to the page and missed that a real press was cancelled before it was sent: on Boyd's laptop, seeing worked and clicking did not (found by the user the same day, fixed in `screen.js`). Since then checked with trusted browser input: clicks, double clicks, right clicks, dragging, Ctrl+C. The user had a control session of three minutes on Boyd's laptop with the fixed version and then asked for the release. |
| **SC.3** Administrator prompts and the lock screen | Starting the capture program from the service, as the system, and following Windows' own desktops. Written. **Not tried yet:** needs the installed service. |
| **SC.4** Finish | Several monitors, slow connections, sleep, and a full test between two computers. Written and unit-tested in part; **not tried on real ones.** Guide: `docs/guide/screen.md`. |

- **Human-eyes for the user:** `spawn-agent` `screen.rs`, `screen/windows.rs` and the screen part of `desk.rs`; all of `spawn-tray/src/screen/` (runs as the system); `spawn-orch-scheduler` `screens.rs`; `spawn-orch-web` `dashboard/screen.rs`.
- **Proposed as guards, for the user's sign-off:** in `spawn-agent`, `the_screen_is_shown_only_when_the_person_in_front_of_it_allows_it` (`desk.rs`) and `looking_never_lets_input_through` (`screen.rs`).
- **To try and measure on one computer:** `own_screen` in `spawn-orchestrator/tests/dashboard.rs`.
- **Release 0.6.0**, asked for by the user on 2026-12-29, before SC.3 was tried and before a word on the human-eyes list; the guide says that prompts and the lock screen are little tested.

### Sprint "Always allowed, and files" (2026-12-29), asked for by the user for 0.6.1
Goal: a person can be allowed at a computer for good, so that nobody has to accept in an emergency; files go both ways by drag and drop. Reasons and limits in DECISIONS.md.
- **Displaces:** the rest of TM.5 (acceptance run on this PC as a Windows node, a fresh Claude session), again; and SC.3 and SC.4.

| Task | Delivers |
|---|---|
| **AF.1** ✅ Always allowed | `AlwaysAllow` for one control machine in `spawn-agent` (`desk.rs`, `controls.rs`) and the Spawn window; takes over 0.6.0's *Stop asking*; `asked` in the audit row `screen.end`. |
| **AF.2** ✅ Files | `spawn-proto` `files.rs`, `spawn-core` `files.rs`, `spawn-agent` `files.rs`, `spawn-orch-relay` and `spawn-orch-scheduler` `files.rs`; the *Files* page and dropping on the screen's picture; *Files* in the Spawn window. Guide: `docs/guide/files.md`. |

- **Tried on this PC (2026-12-29):** the Files page in Edge with real drag events (files, a folder in a folder, an empty file, 150 MB, *Stop*, download), and a drop on the screen's picture. 600 MB in the release build, both ends on this PC: sent at 55 to 60 MB/s, fetched at 69 MB/s, identical. The Spawn window's new screens with `pretend_agent`.
- **Not tried:** *Allow without asking* on an installed Spawn, above all on a server whose screen is locked (SC.3); the administrator prompt for it; a real drop from Explorer on the Spawn window; dragging a file out of the browser; two real computers.
- **Human-eyes for the user:** `spawn-agent` `files.rs`, and `always` in `desk.rs` and `controls.rs`; `spawn-core` `files.rs` and `net.rs` (receive window); `spawn-orch-scheduler` `files.rs`; `spawn-orch-web` `dashboard/files.rs`.
- **Proposed as guards, for the user's sign-off:** in `spawn-agent`, `always_allowing_is_for_one_and_takes_an_administrator` (`desk.rs`) and `spawns_own_folder_is_closed` (`files.rs`); in `spawn-tray`, `allowing_for_good_is_never_a_side_effect` (`window.rs`); `spawn-orchestrator/tests/files.rs`.
- **Next:** the user tries it between two computers, then the tag for 0.6.1.

### 0.6.2 (2026-12-31), asked for by the user
- ✅ `spawn-agent end-access`: ending access from a terminal, for Linux. Reasons in DECISIONS.md; guide: `docs/guide/connect.md`.
- **Tested:** the agent's tests on Windows and in a Linux container, and the program itself on Linux with an agent run by hand. **Not tried:** an installed Linux client that somebody on another computer is connected to.
- **Human-eyes for the user:** `end_access_at` and `who_to_end` in `spawn-agent` `console.rs`.

### Website with a page for each part (2026-12-31), asked for by the user
- ✅ New pages: *Screen*, *AI*, *Teams*, *Security*, *Compare* and *What is new* (from `CHANGELOG.md`). One menu and one footer for all pages. The homepage has tickets, files, updates and questions. Reasons in DECISIONS.md.
- ✅ `cargo xtask site` fails on a link to a page or heading that the website does not have.
- **Human-eyes for the user:** `xtask/src/site.rs` (xtask is on the list), and what the website says about Spawn and about other tools.

### One professional look (2027-01-01), asked for by the user
- **Displaces:** the start of 0.7.
- ✅ Website, dashboard, Spawn window and icon in one neutral palette, light and dark. Reasons in DECISIONS.md.
- **0.6.3** has it. **Publish in this order:** the release first, then the website. Its pictures show the new look, which 0.6.2 does not have.
- **Human-eyes for the user:** the content security policy and the two font routes in `spawn-orch-web` `dashboard/mod.rs`.
- **Not done:** the videos still have the old colours.

### Spawn as a desktop app (2027-01-01): started, with GPUI, on the user's word
The user wants a desktop version with a UI as good as Rustyfiles'. That one is written in Rust with GPUI, the toolkit of the Zed editor (its own fork of it). `crates/controller/spawn-desktop` uses GPUI 0.3 from crates.io.

| Way | For it | Against it |
|---|---|---|
| **GPUI** (chosen) | A real native window, looks as it should, Rust only, Apache-2.0, the trial took about 900 lines | Needs Rust 1.100 (ours since 2027-01-01). Young: 0.3 came out in December 2026. A second interface beside the dashboard, which the server edition still needs. Its video surface is for macOS only, so *View screen* needs a solution of its own on Windows |
| A window around the dashboard (WebView2) | Everything works from the first day, also the screen | Still a web page in a window. Linux has another browser engine |
| egui, as in the Spawn window | In the tree already | Text and layout stay behind the other two |

**Order:**
1. Computers, connecting by code, commands with live output and *Stop* ✅.
2. Tickets, activity ✅. Still to come: notices from Windows when somebody asks for help.
3. Files, this computer beside the other one (asked for by the user), and the assistant with its models ✅.
4. The screen, with mouse and keyboard ✅.
5. Setup files, the server, its controllers and updates of Spawn ✅.
6. In the setup files for Windows, with a Start menu entry ✅ (guard G1 signed off by the user on 2027-01-01).
7. Glass, and cards that look like the computer they stand for, with live gauges ✅. To come, if the user wants it: disk and battery, which agents have to send first.

- **Tried on this PC (2027-01-01)** against the demo's real agents: commands, files both ways (14 files compared byte by byte; 300 MB only part of the way), the assistant with a pretend model and a command that was held and refused, and this PC's own screen, looking only. **Not tried:** the mouse and keyboard of another computer, connecting by code, joining a server, renaming and removing, tickets since the change, two real computers, Linux (no screen there yet).
- **Human-eyes for the user:** in `crates/controller/spawn-desktop/src`: `door.rs` (the session), `transfers.rs` (names from elsewhere), and `folders.rs` and `video.rs` (`unsafe`); in `spawn-orch-web`: `as_data` and `page`; the migration `20270101000100_drawings.sql`.
- **Needs the user:** a first installation of the new setup file, and a test with a second computer.

### Settings in the desktop app (2027-01-02), asked for by the user
- ✅ *Settings* with Appearance, Screen and files, Models, Server, Controllers and Updates. Reasons in DECISIONS.md.
- **Release 0.6.4,** approved by the user on the same day: the release first, then the website with new pictures, because the menu changed, and a part about the settings.

### Release 0.6.3 (2027-01-01): approved by the user
1. The client's Spawn window and its setup get the glass look of the desktop app.
2. The website shows the app and the new window. Its picture of a seen screen is replaced: the user finds that it does not fit the design.
3. Push, tag `v0.6.3`, check the published files, and only then put the website online (push to `main`).

### From an early release to a finished support tool (2026-12-31): proposed, awaiting approval
The user wants Spawn as complete as Strict (strict.ai), and said that Spawn is built around support. So no build runners: what follows is what a person needs before trusting Spawn with a stranger's computer, and what a team needs before relying on it.

| Version | Goal | Content |
|---|---|---|
| 0.7 | Easy to say yes to | *Just this time* or *Until I end it* on the question to connect, the first being the default; a warning about scams there; copy and paste of text with the screen; a notice in the dashboard's browser tab when a ticket arrives |
| 0.8 | Commands within rules | S9 and S10: which commands may run where, approval for risky ones, `audit --verify` |
| 0.9 | A team can rely on it | Rights per person and computer, one command on many computers (S6), a list of outdated programs on each computer |
| 1.0 | Ready for others | Signed setup files, the release key off GitHub, going back after a failed update, S14's load test, restore drill and security sweep |

- **After 1.0:** the screen of Linux computers, then Macs. There is no Mac to test on, and an Apple developer account costs money every year.
- **Needs the user:** a certificate for signing (1.0), and the guard tests G6 and G8 line by line before 0.8 begins (AGENT §3.1).

**0.7 tasks**
1. How long access lasts: the choice in the window and in `spawn-agent accept`, stored with the access, ending with the connection or a restart. Access given before stays as it is. Protocol: N-1 kept.
2. The warning about scams, in the window and the terminal, with the guide.
3. Copy and paste of text while seeing a screen, only with control allowed, and never recorded.
4. The notice for a new ticket.
5. Tests, guide, website, release.
6. **Tests clean up after themselves** (added at the user's request, 2026-12-31; small, needs nothing from the other tasks). On 2026-12-31 the user's temporary folder held 2,480 folders from our tests, 2.6 GB in about a week.
   - **Likely cause, to confirm first:** a test's folder is deleted while its `spawn.db` is still open. Windows refuses that, and `tempfile` does not report it. Nearly all the folders held only a database.
   - **Do:** close the database and stop the services before the folder goes, in one shared test helper instead of in each test file.
   - **Done when:** the full test suite on Windows leaves no new `.tmp*` folder behind, and CI fails if one is left.
   - **Guard tests:** some, such as `g3_tokens.rs`, make their folder in the same way. They stay unchanged without the user's sign-off (AGENT §3.1).
