# API errors and CLI exit codes

Every error leaving the orchestrator, and every error the CLI prints with `--json`, has this shape
(schema: [`json-schemas/error.schema.json`](json-schemas/error.schema.json)):

```json
{"error": {"code": "not_found", "message": "no such route", "details": {}, "request_id": "…"}}
```

- `code`: branch on this. `message` is for humans and may change.
- `details`: optional structured context (see the table below).
- `request_id`: matches the `x-request-id` response header and the server logs.
- Clients must ignore unknown fields, and must treat unknown `code` values as `unknown`.

## Codes

The table below is pinned by `spawn-api` tests. Changing a row is a contract change.

| `code` | HTTP | CLI exit | `details` |
|---|---|---|---|
| `validation_failed` | 400 | 2 usage | field errors (from S3) |
| `ambiguous_selector` | 400 | 2 usage | `candidates`: matching nodes |
| `unauthorized` | 401 | 1 | n/a |
| `forbidden` | 403 | 1 | n/a |
| `policy_denied` | 403 | 4 policy denied | rule, tier (from S9) |
| `not_found` | 404 | 2 usage | n/a |
| `method_not_allowed` | 405 | 2 usage | n/a |
| `conflict` | 409 | 1 | n/a |
| `node_offline` | 409 | 5 node offline | n/a |
| `rate_limited` | 429 | 1 | `retry_after_s` (also the `Retry-After` header) |
| `internal` | 500 | 1 | never contains internals; see the server log by `request_id` |
| `unavailable` | 503 | 1 | `failing`: names of failing readiness checks |
| `unknown` | n/a | 1 | client-side only: a code from a newer server |

## CLI exit codes (SPAWN.md §4.4)

| Exit | Meaning |
|---|---|
| 0 | OK on every targeted node |
| 1 | Command failed on ≥ 1 node, or a request failure with no dedicated code |
| 2 | Usage error (bad arguments, unknown or ambiguous node) |
| 3 | Approval required (`spawn approve <request-id>`) |
| 4 | Denied by policy |
| 5 | Node offline |

## Probe endpoints

| Endpoint | Success | Failure |
|---|---|---|
| `GET /healthz` | `200 {"status":"ok"}` | process not answering |
| `GET /readyz` | `200 {"status":"ready"}` | `503` `unavailable` with `details.failing` (check names only; reasons are logged, never returned) |
| `GET /metrics` | Prometheus text format | n/a |

`/api/v1/*` is rate-limited per client IP (default: 10 req/s sustained, burst 50). The probes and `/metrics` are not.
