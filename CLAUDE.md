# Spawn: development guide for Claude Code

## Start of every session
1. Read `AGENT.md` (the directives; they override defaults), `DECISIONS.md`, and the current sprint in `PLAN.md`.
2. Read the last **Session status** block at the bottom of `PLAN.md`.
3. Full product spec: `SPAWN.md`.

## Project
A Rust workspace for remote support and multi-machine build orchestration.
- Shared crates: `spawn-proto` (node wire + IPC messages), `spawn-core` (identity, telemetry), `spawn-api` (HTTPS types, error envelope, exit codes)
- Binaries: `spawn` (Spawn Control: the control service plus the CLI commands from the `spawn-cli` library, built by `spawn-orchestrator`), `spawn-agent` (node), `spawn-tray` (S12). Both self-install; `cargo xtask dist` assembles `Spawn Control Setup.exe`
- Folders by edition: `crates/shared`, `crates/client` (agent, window), `crates/controller` (`spawn-cli`, `spawn-orchestrator`, and the Windows app `spawn-desktop`, which has its own workspace: build it from its folder), `crates/server` (the control modules, which the controller and the server edition both run)
- Orchestrator modules, one crate each, under `crates/server/`: `spawn-orch-{kernel,audit,registry,policy,relay,scheduler,artifacts,tickets,web}`

## Rules
- The agent must stay tiny: no heavy dependencies in `spawn-agent`. Check the binary size after adding any dependency (guard G2, ≤ 10 MB since the iroh transport; it was 4 MB).
- Crate dependency rules are in PLAN.md §4 and enforced by `tests/architecture` (G1). Never work around them.
- All wire types live in `spawn-proto`. Bump `PROTO_VER` on breaking changes and keep N-1 compatibility.
- All HTTPS/JSON types live in `spawn-api`. Internal models never leave a crate directly.
- Never log secrets, keys or tokens. Keys are readable only by the service account.
- Every orchestrator action that touches a node, and every privileged action, writes an audit row (actor, action, subject, reason, timestamp).
- Every CLI command supports `--json` with a stable schema. Update `docs/json-schemas` and snapshots when output changes.
- Policy is enforced in the orchestrator. Never add a bypass path. Unmatched raw commands default to Tier 3.
- Domain vocabulary (purposes, device types, sites) is data, not code.
- Guard tests are owned by the user. Never modify one without explicit sign-off.
- Commits: conventional, module-scoped, imperative, and **no AI attribution trailers**.

## Commands
- Build:  `cargo build --workspace`
- Test:   `cargo test --workspace`
- Lint:   `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings`
- Deny:   `cargo deny check`
- Size:   `cargo xtask size-check` (guard G2)
- Dist:   `cargo xtask dist` (release setup file in `dist/`)
- Guards: `cargo test -p spawn-architecture-tests` (guard G1)
- E2E:    `docker compose -f tests/e2e/compose.yml up --build --abort-on-container-exit`
