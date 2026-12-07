# Node protocol (v1)

Wire protocol between `spawn-agent` and `spawn-orchestrator` (SPAWN.md §6). All the types live in the `spawn-proto` crate.

## Transport and framing
- The node always opens the connection (QUIC/TLS 1.3, from S2). Each job runs on its own stream.
- A frame is a **`u32` big-endian body length** followed by a **postcard** body.
- Bodies above `MAX_FRAME_LEN` (1 MiB) are refused, and the length is checked *before* any allocation. Trailing bytes after a message are an error. A clean EOF between frames ends the stream normally; an EOF inside a frame is `Truncated`.

## Connection and handshake (S2)
- **TLS 1.3 only**, ALPN `spawn/1`, server name `spawn-orchestrator`. Both ends present **self-signed ed25519 certificates** that wrap their identity keys. Trust comes from the *public key*, not from a CA:
  - the agent pins the orchestrator key fingerprint (`SHA256:<hex>`, written to `data/orchestrator.fingerprint` at first start);
  - the relay accepts any well-formed ed25519 client certificate, and the registry admits only enrolled, active keys (from S3).
- Key possession is proven by the TLS `CertificateVerify` signature. The pinned key is taken from the same parsed SPKI that rustls verifies.
- Keep-alive is 15 s from the client. The idle timeout is 60 s.
- The agent opens the first bidirectional stream, which is the **control stream**: `Hello` → (version negotiation) → `Welcome`, then a `Heartbeat` every 30 s. `Hello` must arrive within 10 s. Jobs use their own streams (S4).
- The agent reconnects with jittered exponential backoff from 1 s to 60 s, drawing each delay uniformly from `[d/2, d]`.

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

## Messages
| Node → orchestrator (`NodeToServer`) | Orchestrator → node (`ServerToNode`) |
|---|---|
| `Hello` (first message: id, protocol and agent versions, OS, arch, hardware fingerprint) | `Welcome` (display name, policy digest) |
| `Heartbeat` (every 30 s, `HealthSummary`) | `Exec` (command, shell, cwd, env, timeout) |
| `JobOutput` (stdout/stderr chunk) | `PtyOpen` |
| `JobExit` (exit code, duration) | `FilePut` / `FileGet` |
| `Ticket` (user help request; **untrusted text**) | `Health` |
| `ConsentReply` | `ConsentRequest` |
| `KeyRotate` (new key signed by the old key) | `Cancel`, `Revoke`, `Update` (signed release) |

Messages are added as their sprints need them (for example, enrolment in S3, and tray⇄agent IPC in S12).

## Compatibility rules (postcard is not self-describing)
1. **Enum variants are append-only.** Never reorder, remove, or change the fields of an existing variant. To change a message, add a new variant and bump `PROTO_VER`.
2. The orchestrator accepts versions **N and N-1** (`negotiate`).
3. **Guard G9** (`crates/spawn-proto/tests/g9_compat.rs`) pins the bytes of every v1 message (`tests/vectors/v1.txt`) and the wire index of every enum value. Adding vectors is allowed. Changing or removing one needs the owner's sign-off.

## Node identity (`spawn-core::identity`)
- Each node has an ed25519 keypair. The fingerprint is `SHA256:<hex of SHA-256(public key)>`, and its short form is `7f3a-9c21-0b4e-55d2`.
- The key file is the magic `SPAWNKEY1` followed by the 32-byte seed. Permissions are restricted before the secret is written (Unix `0600`; on Windows, no inherited permissions and access only for SYSTEM and OWNER RIGHTS). An existing key file is never overwritten.
- Guard G3 (`crates/spawn-core/tests/g3_key_file.rs`) enforces this, and also checks that the secret never appears in `Debug` output, fingerprints or errors.
