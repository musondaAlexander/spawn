# HTTPS API (v1)

The orchestrator serves `/api/v1` and the probes (`/healthz`, `/readyz`, `/metrics`) over **HTTPS only**, on `127.0.0.1:8443` by default (`--listen` / `SPAWN_LISTEN`; use `0.0.0.0:8443` to let technicians reach it from their workstations).

## Transport
- TLS 1.3 only, with the orchestrator's own ed25519 key. It is the same key agents pin, and its fingerprint is in `data/orchestrator.fingerprint`.
- Clients trust the **key**, not a CA or a host name: the CLI pins `SPAWN_FINGERPRINT`, so the API can be reached by IP address. Browsers do not accept self-signed ed25519 certificates; the S13 dashboard will need an operator certificate or a reverse proxy.
- TLS handshakes must finish within 10 s. They run concurrently, so a slow client never blocks the others.

## Authentication and authorisation
- Every `/api/v1` request needs `Authorization: Bearer st_…` and is authenticated **before routing**: without a valid token, even an unknown route or method gets `401 unauthorized` with `WWW-Authenticate: Bearer realm="spawn"`.
- The scheme is case-insensitive, followed by exactly one space and the token. Malformed tokens are refused without a database lookup.
- After authentication, requests are rate-limited per client IP (10/s sustained, burst 50).
- Tokens carry scopes, capped by the user's **current** role (guard G7):

  | Role | Default scopes | May also hold |
  |---|---|---|
  | viewer | `node:read` | — |
  | technician | `node:read`, `node:enroll` | — |
  | admin | `node:read`, `node:enroll` | `node:approve`, `node:revoke` (only on explicit request) |

  `node:approve` and `node:revoke` are human-only: the technician/Claude credential can never approve, deny or revoke.
- A missing scope gets `403 forbidden` and changes nothing.

## Tokens
- API tokens are `st_` + 64 hex characters; enrolment tokens are `se_` + 64 hex characters. Both are stored only as SHA-256 hashes.
- A token appears in exactly one response, the one that creates it (guard G3). No error message repeats a request value: a body that cannot be parsed is reported by line and column only.
- API tokens are issued on the orchestrator host with `spawn-orchestrator admin create-token` (default lifetime 90 days) and revoked with `admin revoke-token`.

## Routes (S3, S4)
| Method and path | Scope | Body → response | Schemas (`docs/json-schemas/`) |
|---|---|---|---|
| `GET /api/v1/whoami` | any valid token | → 200 | `whoami` |
| `GET /api/v1/nodes/pending` | `node:read` | → 200, oldest first | `pending-nodes` |
| `POST /api/v1/enroll-tokens` | `node:enroll`, plus `node:approve` with `prefill` | `create-enroll-token` → 201 | `enroll-token-created` |
| `POST /api/v1/nodes/{id}/approve` | `node:approve` | `approve-node` → 200 | `node` |
| `POST /api/v1/nodes/{id}/deny` | `node:approve` | `deny-node` → 200 | `node-status-changed` |
| `GET /api/v1/nodes?online=true&tags=k=v,…&all=true` | `node:read` | → 200, by display name | `node-list` |
| `GET /api/v1/nodes/{id}` (id, alias or words of the name) | `node:read` | → 200 | `node-info` |
| `POST /api/v1/exec` | `node:exec` | `exec-request` → 200 `application/x-ndjson` | `exec-event` per line, last one `exec-result` |
| `POST /api/v1/jobs/{id}/cancel` | `node:exec` | → 202 | `job-cancelled` |

- Request bodies refuse unknown fields. Times are Unix seconds (UTC).
- Enrolment tokens live 24 h unless `ttl_s` says otherwise (60 s to 30 days).
- `max_uses` above 1 (at most 1000) makes an **installer token** for node setup files. It can never be pre-filled, so every node it enrols is pending until approved. It stops at `max_uses` enrolments or at expiry.
- The response carries `join` (the addresses nodes should dial, and the key fingerprint), so clients can build agent commands and node setup files.
- `reason` is mandatory for approve and deny, and is audited.
- An invalid lifecycle change (for example, approving an active node) is `409 conflict`.
- Errors use the envelope in [api-errors.md](api-errors.md).

### Selecting a node
`{id}` and `selector` accept a node id, an alias, a display name, or words of it (`james front desk`). The first rule that matches wins: exact id, then alias, then display name, then every word appearing in the name, alias, host name or owner. Several matches give `400 ambiguous_selector`, with `details.candidates` listing them; it never guesses. Revoked nodes are found only by exact id or alias.

### Running a command (`POST /api/v1/exec`)
- Accepted risk until the policy engine (S9/S10): any token with `node:exec` (admin and technician defaults) can run any command on any active node, as SYSTEM/root. Every run is audited (`node.exec`: actor, node, command, shell, cwd, timeout, environment *names*) before it is sent.
- Refused before starting, with the normal envelope: `node_offline` (409; the CLI exits 5), `conflict` (node not active), `not_found`, `ambiguous_selector`, `validation_failed` (empty command, timeout outside 1 s–1 day, bad environment names).
- Otherwise the answer streams one JSON object per line: `{"event":"started","job_id":…,"node":{…}}`, then `{"event":"output","stream":"stdout"|"stderr","data":"…"}` (UTF-8 text) and `{"event":"keepalive"}` every 15 s of silence, then one `{"event":"result",…}` with the SPAWN §9 document (status `ok`, `failed`, `timeout`, `cancelled`, `offline` or `lost`; exit code; 50-line tails; `stdout_ref`/`stderr_ref`).
- If the client disconnects (Ctrl-C), the job is cancelled on the node. `POST /api/v1/jobs/{id}/cancel` does the same from elsewhere.
- Output is kept in the control data folder (`jobs/<job>/<node>.stdout|stderr`, at most 10 MB per stream) for 30 days. Environment values are never stored.

## CLI
The `spawn` command is part of Spawn Control. On the control machine it needs no setup: the installer writes the user's `client.conf` (`%APPDATA%\Spawn` or `~/.config/spawn`, readable only by that user) with the URL, fingerprint and an admin token. Elsewhere, set the environment; this wins over the file:
```sh
export SPAWN_URL=https://10.0.0.5:8443
export SPAWN_FINGERPRINT=SHA256:…   # from orchestrator.fingerprint in the control data folder
export SPAWN_TOKEN=st_…             # from `spawn admin create-token`
spawn whoami
spawn node-installer                               # node setup files (installer token, 30 days, 100 uses)
spawn enroll-token --ttl 24h                       # one generic token: the node waits for approval
spawn node pending                                 # compare fingerprints with the node's
spawn node approve n_… --name "BUILD 01" --device-type server --purpose dev --reason "racked today"
spawn node deny n_… --reason "unknown machine"
spawn ls --online                                  # machines, connected or not
spawn info "james front desk"                      # id, alias or words of the name
spawn exec build-01 cargo test --workspace         # live output; Ctrl-C stops it on the node
spawn --json exec build-01 "uname -a"              # one result document
```
The token is never accepted as a flag, so it stays out of shell history and the process list. Every command supports `--json`.

Exit codes: 0 ok, 1 failed (including a command that exited non-zero, timed out or was cancelled, and `unauthorized`, `forbidden`, `conflict`, an unreachable control service or wrong key), 2 usage, `validation_failed`, `not_found` or `ambiguous_selector`, 5 node offline.
