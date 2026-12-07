//! Orchestrator audit module: the append-only, hash-chained `audit` table
//! (SPAWN.md §7, §10). HUMAN-EYES PATH (AGENT.md §3.3).
//!
//! Every privileged action, and every action that touches a node, writes one
//! row: actor, action, subject, reason and time (AGENT.md §1.3), plus a JSON
//! `detail` object that must never contain secrets (guard G3).
//!
//! **Write the row in the same transaction as the action.** [`append`] takes
//! the caller's write transaction, so the action and its audit row commit or
//! roll back together. Because all writes share the kernel's single writer
//! connection, reading the previous hash and inserting the next row cannot
//! interleave with another append.
//!
//! Each row's `hash` covers the previous row's hash and every column, using
//! the encoding in `docs/audit.md` ([`row_hash`]). `spawn audit --verify` and
//! guard G4 check the chain from S10.

use sha2::{Digest as _, Sha256};
use spawn_orch_kernel::{Migrator, Timestamp};
use sqlx::{FromRow, SqliteConnection, SqlitePool};

/// The hash chain's starting value: the `prev_hash` of the first row.
pub const GENESIS: [u8; 32] = [0; 32];

/// Domain separator, versioned with the encoding in `docs/audit.md`.
const HASH_DOMAIN: &[u8] = b"spawn-audit-v1\0";

/// This module's migrations (the `audit` table).
#[must_use]
pub fn migrator() -> Migrator {
    sqlx::migrate!("./migrations")
}

/// Whether an action must carry a reason (AGENT.md §1.3: approve, deny,
/// revoke, kill and rename always do).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReasonRule {
    Optional,
    Required,
}

/// An auditable action. Each module declares its own as constants, e.g.
/// `const NODE_APPROVE: Action = Action::requiring_reason("node.approve");`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Action {
    name: &'static str,
    reason: ReasonRule,
}

impl Action {
    /// An action whose reason is optional.
    #[must_use]
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            reason: ReasonRule::Optional,
        }
    }

    /// An action that is refused without a non-blank reason.
    #[must_use]
    pub const fn requiring_reason(name: &'static str) -> Self {
        Self {
            name,
            reason: ReasonRule::Required,
        }
    }

    /// The name stored in the `action` column.
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.name
    }

    /// `true` if [`append`] refuses this action without a reason.
    #[must_use]
    pub const fn requires_reason(self) -> bool {
        matches!(self.reason, ReasonRule::Required)
    }
}

/// One audit record to append.
#[derive(Debug, Clone)]
pub struct Entry<'a> {
    /// What was done.
    pub action: Action,
    /// Who did it: a user id, a node id, or `system`.
    pub actor: &'a str,
    /// What it was done to: a node, token or user id.
    pub subject: &'a str,
    /// The node concerned, if any (for `spawn audit --node`).
    pub node_id: Option<&'a str>,
    /// Why. Mandatory for actions declared with [`Action::requiring_reason`].
    pub reason: Option<&'a str>,
    /// Structured context: a JSON object of ids, names and flags. **Never
    /// secrets** (tokens, keys): only hashes, fingerprints and ids.
    pub detail: serde_json::Value,
}

/// A stored audit row.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Row {
    /// Position in the chain, from 1.
    pub seq: i64,
    /// When it was written.
    pub at: Timestamp,
    /// Who.
    pub actor: String,
    /// What.
    pub action: String,
    /// To what.
    pub subject: String,
    /// Node concerned, if any.
    pub node_id: Option<String>,
    /// Why.
    pub reason: Option<String>,
    /// JSON object, exactly as stored and hashed.
    pub detail: String,
    /// Hash of the previous row ([`GENESIS`] for the first).
    pub prev_hash: Vec<u8>,
    /// This row's hash.
    pub hash: Vec<u8>,
}

/// Audit write errors. The caller's transaction must be rolled back.
#[derive(Debug, thiserror::Error)]
pub enum AuditError {
    /// The action requires a reason and none (or a blank one) was given.
    #[error("{action} requires a reason")]
    ReasonRequired {
        /// The action.
        action: &'static str,
    },
    /// `actor` or `subject` was empty.
    #[error("audit {field} must not be empty")]
    Empty {
        /// Which field.
        field: &'static str,
    },
    /// `detail` was not a JSON object.
    #[error("audit detail must be a JSON object")]
    DetailNotObject,
    /// The stored chain is malformed (a hash is not 32 bytes).
    #[error("audit chain is corrupt at seq {seq}")]
    Corrupt {
        /// The offending row.
        seq: i64,
    },
    /// The database failed.
    #[error(transparent)]
    Query(#[from] sqlx::Error),
}

/// Appends `entry` at time `at`, chained to the last row, inside the caller's
/// write transaction (pass `&mut *tx` from `db.writer().begin()`).
///
/// # Errors
/// [`AuditError`] if the entry is invalid or the database fails; the caller
/// must then roll back, so the action does not happen unaudited.
pub async fn append(
    conn: &mut SqliteConnection,
    at: Timestamp,
    entry: &Entry<'_>,
) -> Result<Row, AuditError> {
    if entry.actor.is_empty() {
        return Err(AuditError::Empty { field: "actor" });
    }
    if entry.subject.is_empty() {
        return Err(AuditError::Empty { field: "subject" });
    }
    let reason = entry.reason.filter(|reason| !reason.trim().is_empty());
    if entry.action.requires_reason() && reason.is_none() {
        return Err(AuditError::ReasonRequired {
            action: entry.action.name(),
        });
    }
    if !entry.detail.is_object() {
        return Err(AuditError::DetailNotObject);
    }

    let last: Option<(i64, Vec<u8>)> =
        sqlx::query_as("SELECT seq, hash FROM audit ORDER BY seq DESC LIMIT 1")
            .fetch_optional(&mut *conn)
            .await?;
    let (seq, prev_hash) = match last {
        None => (1, GENESIS),
        Some((seq, hash)) => (
            seq + 1,
            <[u8; 32]>::try_from(hash.as_slice()).map_err(|_| AuditError::Corrupt { seq })?,
        ),
    };

    let mut row = Row {
        seq,
        at,
        actor: entry.actor.to_owned(),
        action: entry.action.name().to_owned(),
        subject: entry.subject.to_owned(),
        node_id: entry.node_id.map(str::to_owned),
        reason: reason.map(str::to_owned),
        detail: entry.detail.to_string(),
        prev_hash: prev_hash.to_vec(),
        hash: Vec::new(),
    };
    row.hash = row_hash(&prev_hash, &row).to_vec();

    sqlx::query(
        "INSERT INTO audit (seq, at, actor, action, subject, node_id, reason, detail, prev_hash, hash) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(row.seq)
    .bind(row.at)
    .bind(&row.actor)
    .bind(&row.action)
    .bind(&row.subject)
    .bind(&row.node_id)
    .bind(&row.reason)
    .bind(&row.detail)
    .bind(&row.prev_hash)
    .bind(&row.hash)
    .execute(&mut *conn)
    .await?;
    Ok(row)
}

/// Rows with `seq > after`, oldest first, at most `limit`.
///
/// # Errors
/// [`AuditError::Query`] if the database fails.
pub async fn rows_after(pool: &SqlitePool, after: i64, limit: u32) -> Result<Vec<Row>, AuditError> {
    Ok(sqlx::query_as(
        "SELECT seq, at, actor, action, subject, node_id, reason, detail, prev_hash, hash \
         FROM audit WHERE seq > ? ORDER BY seq LIMIT ?",
    )
    .bind(after)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

/// The hash of `row` chained to `prev_hash` (encoding: `docs/audit.md`).
/// `row.prev_hash` and `row.hash` are not read.
#[must_use]
pub fn row_hash(prev_hash: &[u8; 32], row: &Row) -> [u8; 32] {
    fn field(hasher: &mut Sha256, value: &str) {
        let len = u32::try_from(value.len()).unwrap_or(u32::MAX);
        hasher.update(len.to_be_bytes());
        hasher.update(value.as_bytes());
    }
    fn optional(hasher: &mut Sha256, value: Option<&str>) {
        match value {
            None => hasher.update([0]),
            Some(value) => {
                hasher.update([1]);
                field(hasher, value);
            }
        }
    }

    let mut hasher = Sha256::new();
    hasher.update(HASH_DOMAIN);
    hasher.update(prev_hash);
    hasher.update(row.seq.to_be_bytes());
    hasher.update(row.at.0.to_be_bytes());
    field(&mut hasher, &row.actor);
    field(&mut hasher, &row.action);
    field(&mut hasher, &row.subject);
    optional(&mut hasher, row.node_id.as_deref());
    optional(&mut hasher, row.reason.as_deref());
    field(&mut hasher, &row.detail);
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(actor: &str, action: &str) -> Row {
        Row {
            seq: 1,
            at: Timestamp(1_765_065_600),
            actor: actor.into(),
            action: action.into(),
            subject: "n_7f3a9c21".into(),
            node_id: Some("n_7f3a9c21".into()),
            reason: Some("matches the hardware order".into()),
            detail: r#"{"display_name":"FRONT DESK LAPTOP"}"#.into(),
            prev_hash: GENESIS.to_vec(),
            hash: Vec::new(),
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Pins the encoding in docs/audit.md. If this changes, every existing
    /// chain stops verifying: that needs a new `spawn-audit-vN` domain, not an edit.
    #[test]
    fn hash_encoding_is_pinned() {
        assert_eq!(
            hex(&row_hash(&GENESIS, &row("u_admin001", "node.approve"))),
            "8362e24a5ea328d84d57aebf49122d7ddd16ffa8fa3753331170a22cdf4879c2"
        );
    }

    #[test]
    fn field_boundaries_are_unambiguous() {
        assert_ne!(
            row_hash(&GENESIS, &row("ab", "c")),
            row_hash(&GENESIS, &row("a", "bc"))
        );
        let mut absent = row("a", "b");
        absent.reason = None;
        let mut empty = row("a", "b");
        empty.reason = Some(String::new());
        assert_ne!(row_hash(&GENESIS, &absent), row_hash(&GENESIS, &empty));
    }

    #[test]
    fn every_column_and_the_previous_hash_are_covered() {
        let base = row("u_admin001", "node.approve");
        let hash = row_hash(&GENESIS, &base);
        type Change = Box<dyn Fn(&mut Row)>;
        let variants: Vec<Change> = vec![
            Box::new(|r| r.seq = 2),
            Box::new(|r| r.at = Timestamp(1)),
            Box::new(|r| r.actor = "u_other".into()),
            Box::new(|r| r.action = "node.deny".into()),
            Box::new(|r| r.subject = "n_00000000".into()),
            Box::new(|r| r.node_id = None),
            Box::new(|r| r.reason = None),
            Box::new(|r| r.detail = "{}".into()),
        ];
        for change in variants {
            let mut changed = base.clone();
            change(&mut changed);
            assert_ne!(row_hash(&GENESIS, &changed), hash);
        }
        assert_ne!(row_hash(&[1; 32], &base), hash);
    }
}
