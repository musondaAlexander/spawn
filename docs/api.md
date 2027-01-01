# HTTPS API (v1)

The orchestrator serves `/api/v1` and the probes (`/healthz`, `/readyz`, `/metrics`) over **HTTPS only**, on `127.0.0.1:8443` by default (`--listen` / `SPAWN_LISTEN`; use `0.0.0.0:8443` to let technicians reach it from their workstations).

## Transport
- TLS 1.3 only, with the orchestrator's own ed25519 key. It is the same key agents pin, and its fingerprint is in `data/orchestrator.fingerprint`.
- Clients trust the **key**, not a CA or a host name: the CLI pins `SPAWN_FINGERPRINT`, so the API can be reached by IP address. Browsers do not accept self-signed ed25519 certificates, so the [dashboard](#the-dashboard) has its own listener on the control machine; opening it to other computers (S13) will need an operator certificate or a reverse proxy.
- TLS handshakes must finish within 10 s. They run concurrently, so a slow client never blocks the others.

## Authentication and authorisation
- Every `/api/v1` request needs `Authorization: Bearer st_…` and is authenticated **before routing**: without a valid token, even an unknown route or method gets `401 unauthorized` with `WWW-Authenticate: Bearer realm="spawn"`.
- The scheme is case-insensitive, followed by exactly one space and the token. Malformed tokens are refused without a database lookup.
- After authentication, requests are rate-limited per client IP (10/s sustained, burst 50).
- Tokens carry scopes, capped by the user's **current** role (guard G7):

  | Role | Default scopes | May also hold |
  |---|---|---|
  | viewer | `node:read` | — |
  | technician | `node:read`, `node:enroll`, `node:exec`, `job:read` | — |
  | admin | `node:read`, `node:enroll`, `node:exec`, `job:read` | `node:approve`, `node:revoke` (only on explicit request) |

  `node:approve` and `node:revoke` are human-only: the technician/Claude credential can never approve, deny or revoke. `job:read` covers job history and output; commands and output can contain passwords, so viewers can never hold it.
- A missing scope gets `403 forbidden` and changes nothing.

## Tokens
- API tokens are `st_` + 64 hex characters; enrolment tokens are `se_` + 64 hex characters. Both are stored only as SHA-256 hashes.
- A token appears in exactly one response, the one that creates it (guard G3). No error message repeats a request value: a body that cannot be parsed is reported by line and column only.
- API tokens are issued on the orchestrator host with `spawn-orchestrator admin create-token` (default lifetime 90 days) and revoked with `admin revoke-token`.

## Routes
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
| `GET /api/v1/jobs?node=&status=&before=&limit=` | `job:read` | → 200, newest first | `job-list` |
| `GET /api/v1/jobs/{id}` | `job:read` | → 200, with the last 50 lines per stream | `job-detail` |
| `GET /api/v1/tickets` | `job:read` | → 200, waiting longest first, the last closed ones at the end | `ticket-list` |
| `GET /api/v1/tickets/{ticket}` | `job:read` | → 200, by number or id, with the conversation | `ticket-detail` |
| `POST /api/v1/tickets/{ticket}/reply` | `node:exec` | `ticket-reply` → 200; takes the ticket if nobody has | `ticket` |
| `POST /api/v1/tickets/{ticket}/close` | `node:exec` | → 200 | `ticket` |
| `GET /api/v1/jobs/{id}/output?node=&stream=&…` | `job:read` | → 200: a selection, the whole stream, or live | `job-output`; with `follow=true`, `job-output-event` per line |
| `POST /api/v1/dashboard-links` | any valid token | no body → 201 | `dashboard-link` |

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
- A client that disconnects does not stop the job: it runs to its end or its timeout, and its output is kept. `POST /api/v1/jobs/{id}/cancel` stops it (audited as `job.cancel`: actor, job, node); the CLI sends it when someone presses Ctrl-C.
- Output is kept in the control data folder (`jobs/<job>/<node>.stdout|stderr`, at most 10 MB per stream) for 30 days. Environment values are never stored.

### Job history and output (`GET /api/v1/jobs…`)
All three routes need `job:read`, checked before the job is looked up: without it the answer is `403`, whether or not the job exists. Every answer that contains output is audited (`job.output.read`: actor, job, node, stream, kind of selection); the list, which has none, is not.

- **`GET /jobs`** lists jobs with their result on each machine. Filters: `node` (id, alias or words of the name) and `status` (`running`, `ok`, `failed`, `timeout`, `cancelled`, `offline`, `lost`). `limit` is 1–500. When the answer has `next_before`, pass it as `before` for the next page.
- **`GET /jobs/{id}`** is one job: command, shell, folder, timeout, and per machine the result, times, bytes printed and the last 50 lines of each stream.
- **`GET /jobs/{id}/output`** reads one stream of one machine. `stream` is `stdout` (default) or `stderr`; `node` is needed only when the job ran on several machines (otherwise `400`, with the machines in `details.nodes`). Choose at most one selection:

  | Query | Gives |
  |---|---|
  | (none) | everything kept |
  | `tail=N` | the last N lines |
  | `lines=A-B`, `A-` or `A` | those lines, counted from 1 |
  | `grep=TEXT` | the lines containing the text (upper and lower case alike), each as `<line number>:<line>` |
  | `offset=N` | everything from byte N; continue from the answer's `next_offset` |

  - The answer says how much was printed and kept, and `truncated` when output beyond 10 MB was not kept.
  - `format=raw` downloads the whole kept stream as a file, without a selection.
  - `follow=true` (from the start, `tail=` or `offset=`) streams one JSON object per line while the job runs: `{"event":"output","data":"…"}`, `{"event":"keepalive"}` every 15 s of silence, then `{"event":"end",…}` with the result. A client that goes away stops following; the job carries on.
- Output is deleted after 30 days; then the answer is `404 not_found`, and the job stays in the history.

### The dashboard
The dashboard is a web page for people, on `127.0.0.1` of the control machine only (plain HTTP, default port 8444; `dashboard_port` in `control.conf`, `0` turns it off). The setting is a port, not an address, so it can never be opened to the network, even when `listen` is.

`POST /api/v1/dashboard-links` makes a login link: it works once, for a short time (`expires_at`), and signs the browser in with the permissions of the token that asked for it. Revoking the token ends the session. The link is a credential until it is used, so it is never logged. `503 unavailable` means the dashboard is turned off or could not open its port. `spawn dashboard` does all this and opens the browser.

**For the desktop app, the same pages are data.** With `Accept: application/json`, every address of the dashboard answers with what its page shows (`desk-page` in `docs/json-schemas/`; `spawn_api::desk` says which type belongs to which address), and every problem with its title and what to do. Nothing else differs: the app signs in with the same kind of link, sends the same forms with the same `csrf` value, follows the same redirects, and every check and audit row is the page's own. Files travel as the body of one request (`/computers/{id}/files/send`, `…/fetch`), and a screen through a WebSocket (`…/screen/live`), as for the browser.

## CLI
The `spawn` command is part of Spawn Control. On the control machine it needs no setup: the installer writes the user's `client.conf` (`%APPDATA%\Spawn` or `~/.config/spawn`, readable only by that user) with the URL, fingerprint and an admin token. Elsewhere, set the environment; this wins over the file:
```sh
export SPAWN_URL=https://10.0.0.5:8443
export SPAWN_FINGERPRINT=SHA256:…   # from orchestrator.fingerprint in the control data folder
export SPAWN_TOKEN=st_…             # from `spawn admin create-token`
spawn whoami
spawn dashboard                                    # opens the dashboard (on the control machine)
spawn node-installer                               # node setup files (installer token, 30 days, 100 uses)
spawn enroll-token --ttl 24h                       # one generic token: the node waits for approval
spawn node pending                                 # compare fingerprints with the node's
spawn node approve n_… --name "BUILD 01" --device-type server --purpose dev --reason "racked today"
spawn node deny n_… --reason "unknown machine"
spawn ls --online                                  # machines, connected or not
spawn info "james front desk"                      # id, alias or words of the name
spawn exec build-01 cargo test --workspace         # live output; Ctrl-C stops it on the node
spawn --json exec build-01 "uname -a"              # one result document
spawn exec --detach build-01 ./long-build.sh       # prints the job id and returns at once
spawn job wait j_… --timeout 540                   # the result once it ends (the job is never stopped)
spawn job cancel j_…                               # stop it
spawn job ls --node build-01                       # past and running jobs
spawn job output j_… --grep error                  # read back what a job printed
```
The token is never accepted as a flag, so it stays out of shell history and the process list. Every command supports `--json`.

Exit codes: 0 ok, 1 failed (including a command that exited non-zero, timed out or was cancelled, and `unauthorized`, `forbidden`, `conflict`, an unreachable control service or wrong key), 2 usage, `validation_failed`, `not_found` or `ambiguous_selector`, 5 node offline.

`spawn exec` prints the job id on stderr as soon as the job starts, also with `--json`. If `spawn exec` is ended any way other than Ctrl-C (a closed window, or Claude Code's command tool ending it after its time limit), the job carries on: `spawn job wait <job>` gives its result. `spawn job wait` exits like `spawn exec` would have, and with 1 when the job is still running at the end of the wait; its document then says `running`, so wait again.
