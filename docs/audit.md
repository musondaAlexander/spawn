# Audit log

Every privileged action, and every action that touches a node, appends one row to the `audit` table (SPAWN.md §7, AGENT.md §1.3). The `spawn-orch-audit` crate owns the table. Other modules write rows through `spawn_orch_audit::append`, in the **same transaction** as the action, so an action cannot commit without its audit row.

## Columns
| Column | Meaning |
|---|---|
| `seq` | Position in the chain, starting at 1, with no gaps |
| `at` | Unix seconds (UTC) |
| `actor` | Who did it: a user id (`u_…`), a node id (`n_…`) or `system` |
| `action` | Dotted name owned by the acting module, e.g. `node.approve` |
| `subject` | What it was done to: a node, token or user id |
| `node_id` | The node concerned, if any (the index behind `spawn audit --node`) |
| `reason` | Why. **Mandatory** for approve, deny, revoke, kill and rename, and `append` refuses those actions without a non-blank reason |
| `detail` | A JSON object of ids, names and flags. **Never secrets** (guard G3): tokens and keys appear only as ids, hashes or fingerprints |
| `prev_hash` | The previous row's `hash` (32 zero bytes for row 1) |
| `hash` | SHA-256 over the encoding below |

The table has no foreign keys, because history must outlive the rows it describes. Triggers reject `UPDATE` and `DELETE`, so accidental changes fail loudly. Deliberate tampering with the database file is caught by the hash chain.

## Seeing a screen
`screen.ask` is written before the computer hears of it, `screen.end` when it is over, both with the computer as the subject. The detail of `screen.end` has `asked` (whether the person there was asked; if not, and it was shown, they had allowed this control machine for good), `shown` (whether it was allowed), `control` and `seconds`. What was seen, clicked and typed is not recorded. If Spawn Control stops during a view, there is no `screen.end`.

## Files
`file.list`, `file.send` and `file.fetch` are written before the computer hears of it, with the folder or path. `file.end` follows for each file, also when it was given up: `what` (`send` or `fetch`), `path`, `size`, `moved` (bytes), `whole` and `sha256`. What is in a file is not recorded.

## Hash encoding (`spawn-audit-v1`)
```
hash = SHA-256(
  "spawn-audit-v1" 0x00
  prev_hash                      32 bytes
  seq                            i64 big-endian
  at                             i64 big-endian
  field(actor)
  field(action)
  field(subject)
  optional(node_id)
  optional(reason)
  field(detail)                  the stored JSON text, byte for byte
)
field(s)    = u32 big-endian byte length ‖ UTF-8 bytes of s
optional(s) = 0x00 if absent | 0x01 ‖ field(s)
```
Length prefixes make field boundaries unambiguous, and the absent/present tag tells a missing reason apart from an empty one. A unit test pins one hash, and that value was cross-checked against an independent implementation. **Never change this encoding.** A new encoding needs a new domain string (`spawn-audit-v2`), and verification must accept both.

## Concurrency
All writes share the kernel's single writer connection (DECISIONS 2026-12-07, store layout), so reading the last hash and inserting the next row never interleave with another append.

## Verification (S10)
`spawn audit --verify` walks the chain from `GENESIS` and recomputes every hash with `spawn_orch_audit::row_hash`. Guard G4 proves that any modification, deletion, reordering or insertion is detected.
