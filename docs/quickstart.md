# Quickstart: first build (Sprint 3)

What works: enrol machines, approve them, and keep them connected over pinned, mutually authenticated QUIC. Commands (`spawn exec`, `spawn ls`) arrive in S4, and installers and services in S5. Until then, everything runs in the foreground.

## Build
```sh
cargo build --release -p spawn-agent -p spawn-cli          # target/release/spawn-agent(.exe), spawn(.exe)
cargo build --profile release-server -p spawn-orchestrator # target/release-server/spawn-orchestrator(.exe)
```
Linux agent and CLI from a Windows host (glibc build; musl comes with the S5 installers):
```sh
docker run --rm -v "$PWD:/src:ro" -v "$PWD/target/linux-out:/out" -v spawn-linux-target:/build \
  -e CARGO_TARGET_DIR=/build -w /src rust:1.97.1 \
  sh -c 'cargo build --release --locked -p spawn-agent -p spawn-cli && cp /build/release/spawn-agent /build/release/spawn /out/'
```

| Binary | Size (first build) |
|---|---|
| `spawn-agent` Windows x86_64 / Linux x86_64 | 1.8 MB / 2.2 MB (G2 limit 4 MB) |
| `spawn` CLI Windows / Linux | 1.8 MB / 2.2 MB |
| `spawn-orchestrator` Windows | 8.4 MB |

## 1. Start the orchestrator
```sh
spawn-orchestrator --data-dir data --listen 0.0.0.0:8443 --quic-listen 0.0.0.0:4433
```
- On first start it creates `data/orchestrator.key` (owner-only) and writes its fingerprint to `data/orchestrator.fingerprint`. Agents and the CLI pin that fingerprint.
- The database is `data/spawn.db`.
- Logs are JSON on stderr.

## 2. Bootstrap an admin token (on the orchestrator host)
```sh
spawn-orchestrator --data-dir data admin create-token --user alex --role admin \
  --scope node:read --scope node:enroll --scope node:approve --scope node:revoke
```
The token is printed once. Technicians get the defaults instead (`--role technician`: `node:read`, `node:enroll`), which can never approve. Revoke a token with `admin revoke-token t_… --reason "…"`, and add sites with `admin add-site lusaka-hq "Lusaka HQ"`.

## 3. Point the CLI at it (any workstation)
```sh
export SPAWN_URL=https://<orchestrator-ip>:8443
export SPAWN_FINGERPRINT=SHA256:…    # contents of data/orchestrator.fingerprint
export SPAWN_TOKEN=st_…
spawn whoami
```

## 4. Enrol a machine
```sh
spawn enroll-token --ttl 24h        # generic one-time token
```
On the machine (as root or Administrator, so it can write the key):
```sh
spawn-agent --print-fingerprint     # note it
spawn-agent --orchestrator <orchestrator-ip>:4433 --orchestrator-fingerprint SHA256:… --enroll se_…
```
The agent enrols, saves `node.id` next to its key, and waits for approval (it retries every minute or so).

A pre-filled token skips approval and needs `node:approve`: `spawn enroll-token --name "FRONT DESK LAPTOP" --device-type laptop --purpose support`.

## 5. Approve it
```sh
spawn node pending                  # compare the fingerprint with the one the agent printed
spawn node approve n_… --name "BUILD 01" --device-type server --purpose dev --reason "racked today"
spawn node deny n_… --reason "unknown machine"   # or turn it away for good
```
The agent connects within about a minute of approval. Its key and `node.id` are all it needs from then on: if it is restarted with `--enroll` still set, the used token is ignored.

Agent exit codes: 0 stopped, 1 error, 2 bad configuration, 3 revoked, 4 enrolment token refused.

More detail: [api.md](api.md) (HTTPS API, scopes, CLI), [protocol.md](protocol.md) (enrolment and admission), [audit.md](audit.md).
