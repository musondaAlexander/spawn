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
- iroh (QUIC with NAT traversal and relays) as a reachability option, in case an orchestrator ever has to run behind NAT with no reachable address. Not needed today: nodes dial out, and the CLI pins the orchestrator key over HTTPS. Raised by the user during S3 planning.
