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
- Client-only `spawn` build for technician workstations (server edition), reusing `spawn-cli`.
- musl static Linux builds; test the Linux control install on a systemd VM.
- iroh (QUIC with NAT traversal and relays) as a reachability option, in case an orchestrator ever has to run behind NAT with no reachable address. Not needed today: nodes dial out, and the CLI pins the orchestrator key over HTTPS. Raised by the user during S3 planning.

## Ideas raised during the iroh sprint
- Linux node setup without systemd (containers, GitHub Codespaces): finish the install and say how to run `spawn-agent service` in the foreground, instead of reporting "Setup did not finish".
- `spawn-agent status` shows the current route (`Direct` / `Relayed`); today only the agent log does.
- Tell a pending agent when it is approved, so it connects at once. Less pressing since 2026-12-21: it asks every 2–4 s for the first 10 minutes.

## Ideas raised with the dashboard (2026-12-21)
- Seeing and controlling the screen of a connected computer. Spawn runs commands; it is not a remote desktop. Needs its own design (consent of the person, capture in the user's session, bandwidth).
- A short dialogue on the client ("Support wants to connect. Allow?") for computers people use themselves.
- Notice a computer that lost power sooner: it shows as connected for up to 60 s (the transport's idle timeout).
- The installers still start PowerShell with `-EncodedCommand`, so a failing step can report its error as XML.
- Search inside a command's output on its page.
- A Start-menu shortcut that opens the dashboard without a console window flashing up.
