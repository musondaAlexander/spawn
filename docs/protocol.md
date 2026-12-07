# Node protocol (v1)

Wire protocol between `spawn-agent` and `spawn-orchestrator` (SPAWN.md §6). All the types live in the `spawn-proto` crate.

## Transport and framing
- The node always opens the connection (QUIC/TLS 1.3, from S2). Each job runs on its own stream.
- A frame is a **`u32` big-endian body length** followed by a **postcard** body.
- Bodies above `MAX_FRAME_LEN` (1 MiB) are refused, and the length is checked *before* any allocation. Trailing bytes after a message are an error. A clean EOF between frames ends the stream normally; an EOF inside a frame is `Truncated`.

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
