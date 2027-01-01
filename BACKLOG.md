# Backlog

Ideas and scope deferred out of the current sprint. Each item is pulled into a sprint plan only with approval.

## Spec Phase 7: Extensions
- VM lifecycle via Proxmox/libvirt (`spawn snapshot`, `spawn reset`)
- Firmware host helpers (serial console capture, flashing tools)
- MCP wrapper around the CLI/API
- Postgres backend (the storage layer stays behind `spawn-orch-kernel` so this remains a swap)
- MSI package for GPO/Intune

## Deferred from Sprint 0 planning
- Optional Sentry integration as a `sentry-tracing` layer behind a cargo feature + DSN config, off by default, with PII scrubbing
- `cargo-fuzz` target for the postcard frame decoder (needs nightly + Linux CI job)
- Authenticode signing (Windows) and notarisation (macOS) in the release workflow
- Scheduled key rotation (e.g. every 90 days), spec §7
- Serve `/metrics` and `/readyz` on a separate admin listener (or require auth) before the pilot (S14 at the latest); they are unauthenticated on the main listener today
- Post-quantum key exchange (X25519MLKEM768) for node transport: switch `spawn-core::tls::provider()` from `ring` to `aws-lc-rs` (check the Windows build with its prebuilt NASM) before the pilot. rustls 0.23.48 deprecates the ring provider for this reason

## Ideas raised during Sprint 3
- Code-sign `spawn.exe`, `spawn-agent.exe` and the setup files (sign after the bundle is appended), so SmartScreen and antivirus trust them.
- A graphical setup window (or MSI wrapper) instead of the console window, if users find the console off-putting.
- `spawn node-installer --revoke`: withdraw outstanding installer tokens if a setup file leaks (today they expire after at most 30 days, and every node still needs approval).
- ~~Client-only `spawn` build for technician workstations (server edition), reusing `spawn-cli`.~~ Built differently: controllers join a server, 2026-12-27.
- musl static Linux builds; test the Linux control install on a systemd VM.
- iroh (QUIC with NAT traversal and relays) as a reachability option, in case an orchestrator ever has to run behind NAT with no reachable address. Not needed today: nodes dial out, and the CLI pins the orchestrator key over HTTPS. Raised by the user during S3 planning.

## Ideas raised during the iroh sprint
- Linux node setup without systemd (containers, GitHub Codespaces): finish the install and say how to run `spawn-agent service` in the foreground, instead of reporting "Setup did not finish".
- `spawn-agent status` shows the current route (`Direct` / `Relayed`); today only the agent log does.
- Tell a pending agent when it is approved, so it connects at once. Less pressing since 2026-12-21: it asks every 2–4 s for the first 10 minutes.

## Ideas raised with the dashboard (2026-12-21)
- ~~Seeing and controlling the screen of a connected computer.~~ Built for Windows, 2026-12-29.
- ~~A short dialogue on the client ("Support wants to connect. Allow?")~~ Built: connecting by code, 2026-12-21.
- Notice a computer that lost power sooner: it shows as connected for up to 60 s (the transport's idle timeout).
- The installers still start PowerShell with `-EncodedCommand`, so a failing step can report its error as XML.
- Search inside a command's output on its page.
- A Start-menu shortcut that opens the dashboard without a console window flashing up.

## Ideas raised with connecting by code (2026-12-21)
- `spawn connect <code>` in the CLI, which calls like the dashboard does.
- Tell support why a computer went away: the person ended the access, chose a new code, or the computer was uninstalled. Today it only shows as offline.
- An audit row on the control machine when the person ends access (the agent could say so before closing).
- `spawn-agent disconnect` and `spawn-agent new-code` for Linux, where there is no window.
- The window could check that the pipe belongs to the agent service (`GetNamedPipeServerProcessId`) before showing anything.
- Sending a file to a computer, and signed self-update (S14): until then, updating a computer remotely means sending its setup file in pieces through commands.

## Ideas raised with the server edition (2026-12-27)
- `spawn` and Claude Code working through a server from a controller, with a limited key of Claude's own there.
- Rights per controller: only some computers, looking only, or approving as well (today every approved controller is a technician for all of them).
- Tell a controller's person in the dashboard when the server approves or removes them, not only on the *Server* page.
- A second server at the same time.
- The Windows control setup shows a console window; the client's shows a real one.
- Joining a server from the client's setup window, or a client setup file that carries the server's number.

## Ideas raised with tickets (2026-12-27)
- The icon near the clock announces an answer, and the dashboard a new ticket (a sound or a browser notification).
- `spawn ticket ls | show | reply` and Claude reading tickets (new API routes, so rows in G7).
- A picture of the screen with a ticket, taken only when the person chooses to.
- Kinds and urgency of tickets, as managed lists.
- A private note for colleagues in a ticket.

## Ideas raised with updates (2026-12-27)
- Go back to the version before if the new one does not start or does not connect within a few minutes.
- Update all computers at once from the dashboard (needs fan-out, S6), a few at a time.
- Refresh Claude's skill and permissions after an update, the next time the person runs `spawn`.
- `spawn-agent disconnect` for the window's *End access* on Linux.

## Found on 2026-12-28
- RUSTSEC-2026-0724 (`zbus` 5, through egui's accessibility on Linux) is allowed in `deny.toml` with the user's OK: the Spawn window is released for Windows only, so nothing we ship contains it. Remove the exception when egui moves to a corrected `zbus`, or before the window is released for Linux.
- The assistant's check does not hold running a script that was downloaded a step before.
- Delete conversations with the assistant after a while, as job output is (30 days).

## Ideas raised with the screen (2026-12-29)
- The screen of Linux computers (PipeWire and its portal for Wayland, X11 apart).
- The graphics card's video encoder where it is faster than Windows' own (4K at full size, weak processors).
- Reconnect after a short break without asking the person again.
- Copy and paste between the two computers; Ctrl+Alt+Del.
- A single picture of the screen for Claude, to check that a change is live. Needs its own consent.
- Write down the end of a view (`screen.end`) when Spawn Control itself is stopped during it.
- The bar makes a new brush each time Windows redraws its text (`screen/bar.rs`); make it once.
- A test in CI that drives the screen page with a real browser: artificial events missed that real clicks were cancelled.

## Ideas raised with files (2026-12-29)
- Go on with a large file after a break instead of starting again.
- Fetch a whole folder (as a zip).
- `spawn push` and `spawn pull`, and files for Claude, behind the policy (S9).
- Tell the person in the Spawn window when a file from support arrives, and support when the person has dropped one.
- Delete old files in Spawn Files by themselves.
- Files both ways for the Spawn window on Linux, when it is released there.

## Ideas raised after 0.6.1 (2026-12-31)
- Access that ends with the session unless the person chooses to keep it, so that *Accept* does not last by default. Needs the user's decision on the details.
- A warning about scams on the question to connect, as RustDesk has: accept nobody who called you unexpectedly.
- The release key kept off GitHub, so that a stolen GitHub account cannot publish an update that installed programs accept (DECISIONS.md, 2026-12-27, accepted this risk).
- **Output in many small lines arrives slowly over a real network.** Measured on 2027-01-01 from a laptop with Spawn 0.5.1: 20,000 lines were printed there in 2 s and took 60 s to arrive; 5,000 lines took 7 to 14 s. Reading the same output back afterwards took 0.1 s. Probably each line travels by itself. Measure again with a 0.6.3 agent, then send what has gathered in one piece.
