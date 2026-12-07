//! Spawn wire protocol.
//!
//! Message types for the node ⇄ orchestrator transport and the tray ⇄ agent IPC
//! channel. Every type that crosses a process boundary to or from a node lives
//! here (SPAWN.md §6). Message enums and framing are implemented in S1.

/// Current protocol version, sent by the agent in `Hello`.
///
/// Bump on any breaking change; the orchestrator accepts versions N and N-1.
pub const PROTO_VER: u16 = 1;
