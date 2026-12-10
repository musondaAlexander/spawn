# Node protocol (v1)

Wire protocol between `spawn-agent` and `spawn-orchestrator` (SPAWN.md §6). All the types live in the `spawn-proto` crate.

## Transport and framing
- The node always opens the connection (QUIC/TLS 1.3, from S2). Each job runs on its own stream.
- A frame is a **`u32` big-endian body length** followed by a **postcard** body.
- Bodies above `MAX_FRAME_LEN` (1 MiB) are refused, and the length is checked *before* any allocation. Trailing bytes after a message are an error. A clean EOF between frames ends the stream normally; an EOF inside a frame is `Truncated`.

## Connection and handshake
- **TLS 1.3 only**, ALPN `spawn/1`, server name `spawn-orchestrator`. Both ends present **self-signed ed25519 certificates** that wrap their identity keys. Trust comes from the *public key*, not from a CA:
  - the agent pins the orchestrator key fingerprint (`SHA256:<hex>`, written to `data/orchestrator.fingerprint` at first start);
  - the relay accepts any well-formed ed25519 client certificate at the TLS layer; after the first message the registry admits only enrolled, **active** keys (relay → `NodeDirectory` → registry).
- Key possession is proven by the TLS `CertificateVerify` signature. The pinned key is taken from the same parsed SPKI that rustls verifies.
- Keep-alive is 15 s from the client. The idle timeout is 60 s.
- The agent opens the first bidirectional stream, which is the **control stream**: `Hello` → (version negotiation) → admission → `Welcome`, then a `Heartbeat` every 30 s. The first message must arrive within 10 s. Jobs use their own streams (S4).
- `Hello.node_id` is informational: the **key** identifies the node. On admission the registry refreshes OS, arch, agent version and `last_seen`. A changed hardware fingerprint raises the node's *identity flag* (and an audit row) but does not block the connection. While connected, `last_seen` is copied from heartbeats into the registry every 30 s.
- A node revoked while connected is closed at once with `REVOKED`.

### Enrolment (S3)
- A node without a node id that was given a one-time token (`spawn-agent --enroll se_…`) sends **`Enroll`** as its first message instead of `Hello`: protocol and agent versions, OS, arch, hardware fingerprint, host name and the token. The key being enrolled is the TLS client key.
- The relay rate-limits `Enroll` per source IP (default: a burst of 5, then one every 12 s); over the limit it closes with `UNAVAILABLE` before any lookup.
- The registry checks, in one transaction: the key is not already known (a known or revoked key never enrols again), and the token exists, is unused and unexpired. It then creates the node, marks the token used and writes the `node.enroll` audit row. A refusal changes nothing and does not use up the token.
- On success the relay answers **`Enrolled`** (node id, display name, `pending`) and closes; the agent writes the node id to `node.id` next to its key and reconnects with `Hello`. With a generic token the node is `pending` and is refused with `NOT_ENROLLED` (the agent polls at maximum backoff) until an admin approves it after comparing the fingerprint the agent printed. A pre-filled token, which needs the `node:approve` scope to create, makes the node active at once.
- Refusals close with `ENROLL_REFUSED` without saying why (the reason is logged on the orchestrator). The agent stops with exit code 4: a new token is needed.
- Hardware fingerprint: SHA-256 over the SMBIOS/DMI product UUID, product serial and motherboard serial (vendor placeholders ignored); all zeros when none can be read.
- The agent reconnects with jittered exponential backoff from 1 s to 60 s, drawing each delay uniformly from `[d/2, d]`.

### Job streams (S4)
- Each job runs on its own bidirectional stream, **opened by the control service** on the node's connection (SPAWN §6). It carries `Exec` (job id, command, shell, cwd, env, timeout), possibly `Cancel`, and from the node `JobOutput` chunks (at most 64 KiB each, at most 10 MB per stream) and one `JobExit` (code `-1` if killed).
- The agent runs at most 8 jobs at once. Shells: `Default` is `sh` on Unix and Windows PowerShell on Windows (sent as `-EncodedCommand`, UTF-8 output, `-OutputFormat Text`); `cmd` gets the command line untouched. Timeout, `Cancel` or a lost stream kills the whole process tree (process group on Unix, `taskkill /T` on Windows). Commands are not logged on the node.
- The control service applies its own deadline (timeout + 30 s), so a silent node cannot hold a job open.

### Close codes (`spawn_proto::close`)
| Code | Name | Agent behaviour |
|---|---|---|
| 0 | `NORMAL` | reconnect with backoff |
| 1 | `UNSUPPORTED_VERSION` | log an error, retry at maximum backoff (until self-update) |
| 2 | `PROTOCOL_ERROR` | reconnect with backoff |
| 3 | `NOT_ENROLLED` | retry at maximum backoff (waiting for approval) |
| 4 | `REVOKED` | stop permanently (exit code 3) |
| 5 | `SHUTDOWN` | reconnect with backoff |
| 6 | `SUPERSEDED` | a newer connection from the same key replaced this one |
| 7 | `ENROLL_REFUSED` | stop (exit code 4): the token is bad, expired or used, or the key is already enrolled |
| 8 | `UNAVAILABLE` | reconnect with backoff (registry unavailable, or the enrolment rate limit) |

## Messages
| Node → orchestrator (`NodeToServer`) | Orchestrator → node (`ServerToNode`) |
|---|---|
| `Hello` (first message: id, protocol and agent versions, OS, arch, hardware fingerprint) | `Welcome` (display name, policy digest) |
| `Enroll` (first message of an enrolment: protocol and agent versions, token, OS, arch, hardware fingerprint, host name) | `Enrolled` (node id, display name, pending) |
| `Heartbeat` (every 30 s, `HealthSummary`) | `Exec` (command, shell, cwd, env, timeout) |
| `JobOutput` (stdout/stderr chunk) | `PtyOpen` |
| `JobExit` (exit code, duration) | `FilePut` / `FileGet` |
| `Ticket` (user help request; **untrusted text**) | `Health` |
| `ConsentReply` | `ConsentRequest` |
| `KeyRotate` (new key signed by the old key) | `Cancel`, `Revoke`, `Update` (signed release) |

Messages are added as their sprints need them (for example, tray⇄agent IPC in S12). The enrolment token type `EnrollToken` prints as `EnrollToken(<redacted>)` in `Debug` output.

## Compatibility rules (postcard is not self-describing)
1. **Enum variants are append-only.** Never reorder, remove, or change the fields of an existing variant. To change a message, add a new variant and bump `PROTO_VER`.
2. The orchestrator accepts versions **N and N-1** (`negotiate`).
3. **Guard G9** (`crates/spawn-proto/tests/g9_compat.rs`) pins the bytes of every v1 message (`tests/vectors/v1.txt`) and the wire index of every enum value. Adding vectors is allowed. Changing or removing one needs the owner's sign-off.

## Node identity (`spawn-core::identity`)
- Each node has an ed25519 keypair. The fingerprint is `SHA256:<hex of SHA-256(public key)>`, and its short form is `7f3a-9c21-0b4e-55d2`.
- The key file is the magic `SPAWNKEY1` followed by the 32-byte seed. Permissions are restricted before the secret is written (Unix `0600`; on Windows, no inherited permissions and access only for SYSTEM and OWNER RIGHTS). An existing key file is never overwritten.
- Guard G3 (`crates/spawn-core/tests/g3_key_file.rs`) enforces this, and also checks that the secret never appears in `Debug` output, fingerprints or errors.
