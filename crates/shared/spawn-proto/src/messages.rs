//! Node ⇄ orchestrator messages (SPAWN.md §6). Variants are append-only.

use serde::{Deserialize, Serialize};

use crate::{
    bytes::{Digest, PublicKeyBytes, SignatureBytes},
    ids::{JobId, NodeId, RequestId},
    token::EnrollToken,
    types::{Arch, HealthSummary, Os, OutputStream, Shell},
};

/// Messages sent by a node's agent to the orchestrator.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum NodeToServer {
    /// First message on a connection.
    Hello {
        /// Node identity assigned at enrolment.
        node_id: NodeId,
        /// Protocol version the agent speaks.
        proto_ver: u16,
        /// Agent build version.
        agent_ver: String,
        /// Operating system.
        os: Os,
        /// CPU architecture.
        arch: Arch,
        /// Hardware fingerprint: SHA-256(board serial, disk id, primary MAC).
        hw_fp: Digest,
    },
    /// Periodic liveness + health summary (every 30 s).
    Heartbeat {
        /// Current health summary.
        health: HealthSummary,
    },
    /// A chunk of a running job's output.
    JobOutput {
        /// Job the output belongs to.
        job_id: JobId,
        /// Which stream.
        stream: OutputStream,
        /// Raw output bytes (not necessarily UTF-8).
        bytes: Vec<u8>,
    },
    /// A job finished.
    JobExit {
        /// Job that finished.
        job_id: JobId,
        /// Process exit code (`-1` if killed or the code is unavailable).
        code: i32,
        /// Wall-clock duration.
        duration_ms: u64,
    },
    /// A user raised a help request from the tray.
    Ticket {
        /// The user's description. Untrusted data.
        text: String,
        /// The user ticked "Let Claude fix this automatically".
        auto_fix: bool,
    },
    /// The user's answer to a [`ServerToNode::ConsentRequest`].
    ConsentReply {
        /// Request being answered.
        request_id: RequestId,
        /// Whether the user allowed it.
        allow: bool,
    },
    /// Normal key rotation: the new public key signed by the old key.
    KeyRotate {
        /// New ed25519 public key.
        new_pub: PublicKeyBytes,
        /// Signature over `new_pub` by the current key.
        sig_by_old: SignatureBytes,
    },
    /// First message of an enrolment connection, instead of `Hello` (S3).
    /// The node's public key is the one in its TLS client certificate.
    Enroll {
        /// Protocol version the agent speaks.
        proto_ver: u16,
        /// One-time enrolment token. Secret: never logged.
        token: EnrollToken,
        /// Agent build version.
        agent_ver: String,
        /// Operating system.
        os: Os,
        /// CPU architecture.
        arch: Arch,
        /// Hardware fingerprint (see `Hello`).
        hw_fp: Digest,
        /// The machine's host name, shown while the node is pending.
        hostname: String,
    },
}

/// Messages sent by the orchestrator to a node's agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ServerToNode {
    /// Reply to `Hello`.
    Welcome {
        /// Admin-controlled display name (read-only on the node).
        display_name: String,
        /// SHA-256 of the active policy, so the tray can show which policy applies.
        policy_digest: Digest,
    },
    /// Run a command.
    Exec {
        /// Job id for output and exit messages.
        job_id: JobId,
        /// Command line, interpreted by `shell`.
        cmd: String,
        /// Shell to run it with.
        shell: Shell,
        /// Working directory (agent default if absent).
        cwd: Option<String>,
        /// Extra environment variables.
        env: Vec<(String, String)>,
        /// Kill the process after this many seconds.
        timeout_s: u32,
    },
    /// Open an interactive PTY.
    PtyOpen {
        /// Job id for the session.
        job_id: JobId,
        /// Terminal columns.
        cols: u16,
        /// Terminal rows.
        rows: u16,
    },
    /// Receive a file (content follows on the job's stream).
    FilePut {
        /// Job id for the transfer.
        job_id: JobId,
        /// Destination path on the node.
        dest: String,
        /// Expected SHA-256 of the content.
        sha256: Digest,
        /// Content size in bytes.
        size: u64,
    },
    /// Send a file back.
    FileGet {
        /// Job id for the transfer.
        job_id: JobId,
        /// Source path on the node.
        path: String,
    },
    /// Collect health data.
    Health {
        /// Full report instead of the summary.
        full: bool,
    },
    /// Ask the logged-in user for consent via the tray.
    ConsentRequest {
        /// Request id for the reply.
        request_id: RequestId,
        /// Who is asking (technician name or `claude`).
        who: String,
        /// Why.
        reason: String,
    },
    /// Cancel a running job.
    Cancel {
        /// Job to cancel.
        job_id: JobId,
    },
    /// The node has been revoked: stop and forget credentials.
    Revoke,
    /// Self-update to a signed release.
    Update {
        /// Download URL.
        url: String,
        /// Expected SHA-256 of the binary.
        sha256: Digest,
        /// Release-key signature over `sha256`.
        sig: SignatureBytes,
    },
    /// Reply to `Enroll`: the node exists. The orchestrator then closes the
    /// connection; the agent reconnects with `Hello`.
    Enrolled {
        /// The permanent node id.
        node_id: NodeId,
        /// Display name (the host name while pending).
        display_name: String,
        /// `true` if an admin must approve the node before it is admitted.
        pending: bool,
    },
}
