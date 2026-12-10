# Quickstart

**Installing for real:** see the [README](../README.md). Build `dist/Spawn Control Setup.exe` with `cargo xtask dist`, double-click it on the control machine, then run the node setup file it leaves on your Desktop on each machine. Nothing needs typing until you approve machines.

This page is the developer path: run everything in terminals, without installing services.

## Build
```sh
cargo build --release -p spawn-agent                        # target/release/spawn-agent(.exe)
cargo build --profile release-server -p spawn-orchestrator  # target/release-server/spawn(.exe)
```

## 1. Control service in a terminal
```sh
spawn serve --data-dir data --listen 127.0.0.1:8443 --quic-listen 0.0.0.0:4433
```
This creates `data/orchestrator.key` and `data/orchestrator.fingerprint` on first start, and logs JSON to stderr. `--advertise HOST:PORT,…` sets the addresses given to nodes (detected by default).

## 2. A token and the CLI settings
```sh
spawn admin --data-dir data create-token --user alex --role admin \
  --scope node:read --scope node:enroll --scope node:approve --scope node:revoke
export SPAWN_URL=https://127.0.0.1:8443
export SPAWN_FINGERPRINT=$(cat data/orchestrator.fingerprint)
export SPAWN_TOKEN=st_…
spawn whoami
```
(The installed control service writes these settings to the user's `client.conf` instead.)

## 3. A node
Either make setup files, which need a `cargo xtask dist` build because they are made from the agents it carries:
```sh
spawn node-installer --out .
```
or enrol by hand with a one-time token:
```sh
spawn enroll-token --ttl 1h
spawn-agent --orchestrator 127.0.0.1:4433 --orchestrator-fingerprint SHA256:… --key-file node/node.key --enroll se_…
```

## 4. Approve
```sh
spawn node pending
spawn node approve n_… --name "BUILD 01" --device-type server --purpose dev --reason "test"
```
The agent connects within about a minute. Agent exit codes: 0 stopped, 1 error, 2 bad configuration, 3 revoked, 4 enrolment token refused.

More: [api.md](api.md), [protocol.md](protocol.md), [audit.md](audit.md).
