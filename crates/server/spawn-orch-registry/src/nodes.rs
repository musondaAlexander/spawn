//! Node admission and lifecycle: approve, deny, revoke (guard G5).
//! HUMAN-EYES PATH.

use std::{collections::BTreeMap, fmt::Write as _};

use serde_json::json;
use sha2::{Digest as _, Sha256};
use spawn_orch_audit::{Action, Entry, append};
use spawn_orch_kernel::Timestamp;
use sqlx::SqliteConnection;

use crate::{
    Registry,
    error::{Refusal, RegistryError},
    model::{NodeEvent, NodeStatus, Scope},
    tokens::Principal,
    validate,
};

const NODE_APPROVE: Action = Action::requiring_reason("node.approve");
const NODE_DENY: Action = Action::requiring_reason("node.deny");
const NODE_RENAME: Action = Action::requiring_reason("node.rename");
const NODE_REVOKE: Action = Action::requiring_reason("node.revoke");
const NODE_IDENTITY_CHANGED: Action = Action::new("node.identity_changed");

/// `SHA256:<hex>` of a public key, the same form as `spawn-core`'s
/// `Fingerprint` (what the agent prints and admins compare).
#[must_use]
pub fn fingerprint(public_key: &[u8; 32]) -> String {
    let digest = Sha256::digest(public_key);
    let mut out = String::from("SHA256:");
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// How many digits a connect code has.
pub const CONNECT_CODE_DIGITS: usize = 9;

/// The connect code of a public key, e.g. `813 542 116`: what the person at
/// a machine reads out so support can pick it from the machines waiting for
/// approval. The same derivation as `spawn-core`'s `connect_code` (what the
/// agent shows), so support and the machine agree without a server.
///
/// It comes from the public key, so it is not a secret and grants nothing:
/// it only finds a machine, which an admin then approves.
#[must_use]
pub fn connect_code(public_key: &[u8; 32]) -> String {
    let digest = Sha256::new()
        .chain_update(b"spawn connect code v1")
        .chain_update(public_key)
        .finalize();
    let number = digest
        .iter()
        .take(8)
        .fold(0_u64, |number, byte| (number << 8) | u64::from(*byte))
        % 1_000_000_000;
    let digits = format!("{number:09}");
    format!("{} {} {}", &digits[..3], &digits[3..6], &digits[6..])
}

/// What a connecting agent reports in `Hello`.
#[derive(Debug, Clone)]
pub struct Connect {
    /// Hardware fingerprint (all zeros if unknown).
    pub hw_fp: [u8; 32],
    /// OS.
    pub os: String,
    /// Architecture.
    pub arch: String,
    /// Agent version.
    pub agent_ver: String,
}

/// An admitted node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admitted {
    /// Node id.
    pub node_id: String,
    /// Display name for `Welcome`.
    pub display_name: String,
}

/// A node waiting for approval.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PendingNode {
    /// Node id.
    pub node_id: String,
    /// Host name the agent reported.
    pub hostname: String,
    /// Key fingerprint, to compare with what the agent printed.
    #[sqlx(skip)]
    pub fingerprint: String,
    /// The code the machine shows its user ([`connect_code`]).
    #[sqlx(skip)]
    pub connect_code: String,
    /// OS.
    pub os: String,
    /// Architecture.
    pub arch: String,
    /// Agent version.
    pub agent_ver: String,
    /// When it enrolled.
    #[sqlx(rename = "created_at")]
    pub enrolled_at: Timestamp,
    /// Last connection attempt seen.
    pub last_seen: Option<Timestamp>,
}

/// An admin's decision to approve a pending node.
#[derive(Debug, Clone)]
pub struct Approval {
    /// Display name.
    pub display_name: String,
    /// Alias; derived from the display name if absent.
    pub alias: Option<String>,
    /// Owner.
    pub owner: Option<String>,
    /// Role.
    pub role: Option<String>,
    /// Site.
    pub site_id: Option<String>,
    /// Device type.
    pub device_type: String,
    /// Purpose.
    pub purpose: String,
    /// Free tags (replace any set earlier; `os`/`arch` are kept).
    pub tags: BTreeMap<String, String>,
    /// Why (mandatory, audited).
    pub reason: String,
}

/// A node as the registry knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// Node id.
    pub node_id: String,
    /// Display name.
    pub display_name: String,
    /// Alias.
    pub alias: String,
    /// Owner.
    pub owner: Option<String>,
    /// Role.
    pub role: Option<String>,
    /// Site.
    pub site_id: Option<String>,
    /// Device type.
    pub device_type: Option<String>,
    /// Purpose.
    pub purpose: Option<String>,
    /// Host name.
    pub hostname: String,
    /// OS.
    pub os: String,
    /// Architecture.
    pub arch: String,
    /// Agent version.
    pub agent_ver: String,
    /// Lifecycle state.
    pub status: NodeStatus,
    /// Key fingerprint.
    pub fingerprint: String,
    /// The code the machine shows its user ([`connect_code`]).
    pub connect_code: String,
    /// The hardware fingerprint changed since enrolment ("verify identity").
    pub identity_flag: bool,
    /// Enrolment time.
    pub created_at: Timestamp,
    /// Approval time.
    pub approved_at: Option<Timestamp>,
    /// Last heartbeat.
    pub last_seen: Option<Timestamp>,
    /// Tags, including `os` and `arch`.
    pub tags: BTreeMap<String, String>,
}

#[derive(sqlx::FromRow)]
struct NodeRow {
    node_id: String,
    display_name: String,
    alias: String,
    owner: Option<String>,
    role: Option<String>,
    site_id: Option<String>,
    device_type: Option<String>,
    purpose: Option<String>,
    hostname: String,
    os: String,
    arch: String,
    agent_ver: String,
    pubkey: Vec<u8>,
    status: String,
    identity_flag: i64,
    created_at: Timestamp,
    approved_at: Option<Timestamp>,
    last_seen: Option<Timestamp>,
}

#[derive(sqlx::FromRow)]
struct AdmitRow {
    node_id: String,
    display_name: String,
    status: String,
    hw_fp: Option<Vec<u8>>,
    identity_flag: i64,
}

fn key_of(bytes: &[u8]) -> [u8; 32] {
    <[u8; 32]>::try_from(bytes).unwrap_or([0; 32])
}

/// Replaces a node's tags.
pub(crate) async fn write_tags(
    conn: &mut SqliteConnection,
    node_id: &str,
    tags: &BTreeMap<String, String>,
) -> Result<(), RegistryError> {
    sqlx::query("DELETE FROM node_tags WHERE node_id = ?")
        .bind(node_id)
        .execute(&mut *conn)
        .await?;
    for (key, value) in tags {
        sqlx::query("INSERT INTO node_tags (node_id, key, value) VALUES (?, ?, ?)")
            .bind(node_id)
            .bind(key)
            .bind(value)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

const NODE_COLUMNS: &str = "node_id, display_name, alias, owner, role, site_id, device_type,      purpose, hostname, os, arch, agent_ver, pubkey, status, identity_flag, created_at,      approved_at, last_seen";

fn node_from(row: NodeRow, tags: BTreeMap<String, String>) -> Result<Node, RegistryError> {
    let status = row
        .status
        .parse()
        .map_err(|_| RegistryError::Conflict("stored node status is unknown".into()))?;
    Ok(Node {
        fingerprint: fingerprint(&key_of(&row.pubkey)),
        connect_code: connect_code(&key_of(&row.pubkey)),
        node_id: row.node_id,
        display_name: row.display_name,
        alias: row.alias,
        owner: row.owner,
        role: row.role,
        site_id: row.site_id,
        device_type: row.device_type,
        purpose: row.purpose,
        hostname: row.hostname,
        os: row.os,
        arch: row.arch,
        agent_ver: row.agent_ver,
        status,
        identity_flag: row.identity_flag != 0,
        created_at: row.created_at,
        approved_at: row.approved_at,
        last_seen: row.last_seen,
        tags,
    })
}

pub(crate) async fn load(
    conn: &mut SqliteConnection,
    node_id: &str,
) -> Result<Node, RegistryError> {
    let row: NodeRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {NODE_COLUMNS} FROM nodes WHERE node_id = ?"
    )))
    .bind(node_id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RegistryError::NotFound)?;
    let tags: Vec<(String, String)> =
        sqlx::query_as("SELECT key, value FROM node_tags WHERE node_id = ? ORDER BY key")
            .bind(node_id)
            .fetch_all(&mut *conn)
            .await?;
    node_from(row, tags.into_iter().collect())
}

/// Every node with its tags, ordered by display name.
pub(crate) async fn load_all(conn: &mut SqliteConnection) -> Result<Vec<Node>, RegistryError> {
    let rows: Vec<NodeRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {NODE_COLUMNS} FROM nodes ORDER BY display_name, node_id"
    )))
    .fetch_all(&mut *conn)
    .await?;
    let tag_rows: Vec<(String, String, String)> =
        sqlx::query_as("SELECT node_id, key, value FROM node_tags ORDER BY node_id, key")
            .fetch_all(&mut *conn)
            .await?;
    let mut tags: std::collections::HashMap<String, BTreeMap<String, String>> =
        std::collections::HashMap::new();
    for (node_id, key, value) in tag_rows {
        tags.entry(node_id).or_default().insert(key, value);
    }
    rows.into_iter()
        .map(|row| {
            let node_tags = tags.remove(&row.node_id).unwrap_or_default();
            node_from(row, node_tags)
        })
        .collect()
}

/// Checks that `event` is legal for the node's current state.
pub(crate) async fn transition(
    conn: &mut SqliteConnection,
    node_id: &str,
    event: NodeEvent,
) -> Result<(NodeStatus, NodeStatus), RegistryError> {
    let stored: String = sqlx::query_scalar("SELECT status FROM nodes WHERE node_id = ?")
        .bind(node_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(RegistryError::NotFound)?;
    let from: NodeStatus = stored
        .parse()
        .map_err(|_| RegistryError::Conflict("stored node status is unknown".into()))?;
    Ok((from, from.apply(event)?))
}

impl Registry {
    /// Decides whether a connecting key may use the node channel. Active
    /// nodes are admitted and their reported details refreshed; a changed
    /// hardware fingerprint raises the identity flag (and is audited) but
    /// does not block the connection.
    ///
    /// # Errors
    /// [`Refusal`]: not enrolled or pending, revoked, or storage unavailable.
    pub async fn admit(
        &self,
        public_key: &[u8; 32],
        connect: &Connect,
    ) -> Result<Admitted, Refusal> {
        match self.try_admit(public_key, connect).await {
            Ok(result) => result,
            Err(err) => {
                tracing::error!(node = %fingerprint(public_key), %err, "admission failed");
                Err(Refusal::Unavailable)
            }
        }
    }

    async fn try_admit(
        &self,
        public_key: &[u8; 32],
        connect: &Connect,
    ) -> Result<Result<Admitted, Refusal>, RegistryError> {
        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        let row: Option<AdmitRow> = sqlx::query_as(
            "SELECT node_id, display_name, status, hw_fp, identity_flag FROM nodes WHERE pubkey = ?",
        )
        .bind(&public_key[..])
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            return Ok(Err(Refusal::NotEnrolled));
        };
        match row.status.parse::<NodeStatus>() {
            Ok(NodeStatus::Active) => {}
            Ok(NodeStatus::Pending) => {
                // Lets admins see that a pending machine is alive.
                sqlx::query("UPDATE nodes SET last_seen = ? WHERE node_id = ?")
                    .bind(now)
                    .bind(&row.node_id)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                return Ok(Err(Refusal::NotEnrolled));
            }
            Ok(NodeStatus::Revoked) | Err(_) => return Ok(Err(Refusal::Revoked)),
        }

        let reported = (connect.hw_fp != [0; 32]).then_some(connect.hw_fp);
        let stored = row.hw_fp.as_deref().map(key_of);
        let changed = matches!((stored, reported), (Some(old), Some(new)) if old != new);
        let hw_fp = match (stored, reported) {
            (None, Some(new)) => Some(new),
            (stored, _) => stored,
        };
        sqlx::query(
            "UPDATE nodes SET os = ?, arch = ?, agent_ver = ?, last_seen = ?, hw_fp = ?, \
             identity_flag = MAX(identity_flag, ?) WHERE node_id = ?",
        )
        .bind(&connect.os)
        .bind(&connect.arch)
        .bind(&connect.agent_ver)
        .bind(now)
        .bind(hw_fp.as_ref().map(|fp| &fp[..]))
        .bind(i64::from(changed))
        .bind(&row.node_id)
        .execute(&mut *tx)
        .await?;
        let flagged = changed && row.identity_flag == 0;
        if flagged {
            append(
                &mut tx,
                now,
                &Entry {
                    action: NODE_IDENTITY_CHANGED,
                    actor: crate::LOCAL_ADMIN,
                    subject: &row.node_id,
                    node_id: Some(&row.node_id),
                    reason: None,
                    detail: json!({ "fingerprint": fingerprint(public_key) }),
                },
            )
            .await?;
        }
        tx.commit().await?;
        if flagged {
            tracing::warn!(node = %row.node_id, "hardware fingerprint changed: verify identity");
            self.publish(
                "node.identity_flagged",
                &row.node_id,
                crate::LOCAL_ADMIN,
                now,
            );
        }
        Ok(Ok(Admitted {
            node_id: row.node_id,
            display_name: row.display_name,
        }))
    }

    /// Persists the relay's in-memory `last_seen` times.
    ///
    /// # Errors
    /// [`RegistryError::Store`].
    pub async fn record_seen(&self, seen: &[(String, Timestamp)]) -> Result<(), RegistryError> {
        if seen.is_empty() {
            return Ok(());
        }
        let mut tx = self.db.writer().begin().await?;
        for (node_id, at) in seen {
            sqlx::query(
                "UPDATE nodes SET last_seen = MAX(COALESCE(last_seen, 0), ?) WHERE node_id = ?",
            )
            .bind(at)
            .bind(node_id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Nodes waiting for approval, oldest first.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:read`.
    pub async fn pending_nodes(&self, by: &Principal) -> Result<Vec<PendingNode>, RegistryError> {
        by.require(Scope::NodeRead)?;
        let rows: Vec<(PendingNode, Vec<u8>)> = sqlx::query_as::<_, PendingNodeRow>(
            "SELECT node_id, hostname, os, arch, agent_ver, created_at, last_seen, pubkey \
             FROM nodes WHERE status = 'pending' ORDER BY created_at, node_id",
        )
        .fetch_all(self.db.reader())
        .await?
        .into_iter()
        .map(|row| (row.node, row.pubkey))
        .collect();
        Ok(rows
            .into_iter()
            .map(|(mut node, key)| {
                let key = key_of(&key);
                node.fingerprint = fingerprint(&key);
                node.connect_code = connect_code(&key);
                node
            })
            .collect())
    }

    /// One node.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:read`, or `NotFound`.
    pub async fn node(&self, by: &Principal, node_id: &str) -> Result<Node, RegistryError> {
        by.require(Scope::NodeRead)?;
        let mut conn = self.db.reader().acquire().await?;
        load(&mut conn, node_id).await
    }

    /// The machine whose connect code is `code` (spaces and dashes are
    /// ignored). A machine that is waiting or approved comes before one
    /// that was removed; check the status of the result.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:read`, `Validation` if it
    /// is not a code, `NotFound`, or `Conflict` if two machines share the
    /// code (then neither is chosen).
    pub async fn node_by_code(&self, by: &Principal, code: &str) -> Result<Node, RegistryError> {
        by.require(Scope::NodeRead)?;
        let digits = crate::ask::code_digits(code)?;
        let mut conn = self.db.reader().acquire().await?;
        let matching: Vec<Node> = load_all(&mut conn)
            .await?
            .into_iter()
            .filter(|node| node.connect_code.replace(' ', "") == digits)
            .collect();
        let (removed, mut live): (Vec<Node>, Vec<Node>) = matching
            .into_iter()
            .partition(|node| node.status == NodeStatus::Revoked);
        match live.len() {
            0 => removed.into_iter().next().ok_or(RegistryError::NotFound),
            1 => live.pop().ok_or(RegistryError::NotFound),
            _ => {
                tracing::warn!("two live nodes share a connect code; refusing to choose");
                Err(RegistryError::Conflict(
                    "two computers have this code; approve by node id instead".into(),
                ))
            }
        }
    }

    /// Approves a pending node: names it and makes it active.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:approve`, `Validation`,
    /// `NotFound`, `InvalidTransition` if the node is not pending, or
    /// `Conflict` if the requested alias is taken.
    pub async fn approve(
        &self,
        by: &Principal,
        node_id: &str,
        approval: Approval,
    ) -> Result<Node, RegistryError> {
        by.require(Scope::NodeApprove)?;
        let display_name = validate::text("display_name", &approval.display_name)?;
        let alias = approval.alias.as_deref().map(validate::alias).transpose()?;
        let owner = validate::optional_text("owner", approval.owner.as_deref())?;
        let role = validate::optional_text("role", approval.role.as_deref())?;
        let mut tags = validate::tags(&approval.tags)?;
        let reason = validate::text("reason", &approval.reason)?;

        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        let (from, to) = transition(&mut tx, node_id, NodeEvent::Approve).await?;
        let site_id = validate::site(&mut tx, approval.site_id.as_deref()).await?;
        let device_type = validate::device_type(&mut tx, &approval.device_type).await?;
        let purpose = validate::purpose(&mut tx, &approval.purpose).await?;
        let alias = match alias {
            Some(alias) => {
                let owner_of: Option<String> =
                    sqlx::query_scalar("SELECT node_id FROM nodes WHERE alias = ?")
                        .bind(&alias)
                        .fetch_optional(&mut *tx)
                        .await?;
                if owner_of.as_deref().is_some_and(|id| id != node_id) {
                    return Err(RegistryError::Conflict("alias is already in use".into()));
                }
                alias
            }
            None => {
                let current: String =
                    sqlx::query_scalar("SELECT alias FROM nodes WHERE node_id = ?")
                        .bind(node_id)
                        .fetch_one(&mut *tx)
                        .await?;
                let wanted = validate::slug(&display_name);
                if current == wanted {
                    current
                } else {
                    validate::free_alias(&mut tx, &wanted).await?
                }
            }
        };

        sqlx::query(
            "UPDATE nodes SET display_name = ?, alias = ?, owner = ?, role = ?, site_id = ?, \
             device_type = ?, purpose = ?, status = ?, approved_at = ? \
             WHERE node_id = ? AND status = ?",
        )
        .bind(&display_name)
        .bind(&alias)
        .bind(&owner)
        .bind(&role)
        .bind(&site_id)
        .bind(&device_type)
        .bind(&purpose)
        .bind(to.as_str())
        .bind(now)
        .bind(node_id)
        .bind(from.as_str())
        .execute(&mut *tx)
        .await?;
        let automatic: Vec<(String, String)> = sqlx::query_as(
            "SELECT key, value FROM node_tags WHERE node_id = ? AND key IN ('os', 'arch')",
        )
        .bind(node_id)
        .fetch_all(&mut *tx)
        .await?;
        tags.extend(automatic);
        write_tags(&mut tx, node_id, &tags).await?;
        append(
            &mut tx,
            now,
            &Entry {
                action: NODE_APPROVE,
                actor: by.user_id(),
                subject: node_id,
                node_id: Some(node_id),
                reason: Some(&reason),
                detail: json!({
                    "api_token": by.token_id(),
                    "display_name": display_name,
                    "alias": alias,
                    "device_type": device_type,
                    "purpose": purpose,
                    "site_id": site_id,
                    "owner": owner,
                }),
            },
        )
        .await?;
        let node = load(&mut tx, node_id).await?;
        tx.commit().await?;
        self.publish("node.approved", node_id, by.user_id(), now);
        Ok(node)
    }

    /// Gives an active node another name, and with it another alias; `owner`
    /// is who uses it, and blank clears that.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:approve` (naming is part of
    /// approving), `Validation`, `NotFound`, or `Conflict` if the node is not
    /// active.
    pub async fn rename(
        &self,
        by: &Principal,
        node_id: &str,
        display_name: &str,
        owner: Option<&str>,
        reason: &str,
    ) -> Result<Node, RegistryError> {
        by.require(Scope::NodeApprove)?;
        let display_name = validate::text("name", display_name)?;
        let owner = validate::optional_text("owner", owner)?;
        let reason = validate::text("reason", reason)?;
        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        let before = load(&mut tx, node_id).await?;
        if before.status != NodeStatus::Active {
            return Err(RegistryError::Conflict(
                "only a connected computer can be renamed".into(),
            ));
        }
        let wanted = validate::slug(&display_name);
        // The same name again, or only its spelling: the alias stays.
        let alias = if validate::slug(&before.display_name) == wanted {
            before.alias.clone()
        } else {
            validate::free_alias(&mut tx, &wanted).await?
        };
        sqlx::query("UPDATE nodes SET display_name = ?, alias = ?, owner = ? WHERE node_id = ?")
            .bind(&display_name)
            .bind(&alias)
            .bind(&owner)
            .bind(node_id)
            .execute(&mut *tx)
            .await?;
        append(
            &mut tx,
            now,
            &Entry {
                action: NODE_RENAME,
                actor: by.user_id(),
                subject: node_id,
                node_id: Some(node_id),
                reason: Some(&reason),
                detail: json!({
                    "api_token": by.token_id(),
                    "from": before.display_name,
                    "display_name": display_name,
                    "alias": alias,
                    "owner": owner,
                }),
            },
        )
        .await?;
        let node = load(&mut tx, node_id).await?;
        tx.commit().await?;
        self.publish("node.renamed", node_id, by.user_id(), now);
        Ok(node)
    }

    /// Turns a pending node away (pending → revoked).
    ///
    /// # Errors
    /// As [`Registry::approve`].
    pub async fn deny(
        &self,
        by: &Principal,
        node_id: &str,
        reason: &str,
    ) -> Result<(), RegistryError> {
        by.require(Scope::NodeApprove)?;
        self.retire(
            by,
            node_id,
            reason,
            NodeEvent::Deny,
            NODE_DENY,
            "node.denied",
        )
        .await
    }

    /// Revokes an active node (active → revoked). Its key can never connect
    /// or enrol again.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:revoke`, otherwise as
    /// [`Registry::approve`].
    pub async fn revoke(
        &self,
        by: &Principal,
        node_id: &str,
        reason: &str,
    ) -> Result<(), RegistryError> {
        by.require(Scope::NodeRevoke)?;
        self.retire(
            by,
            node_id,
            reason,
            NodeEvent::Revoke,
            NODE_REVOKE,
            "node.revoked",
        )
        .await
    }

    async fn retire(
        &self,
        by: &Principal,
        node_id: &str,
        reason: &str,
        event: NodeEvent,
        action: Action,
        kind: &'static str,
    ) -> Result<(), RegistryError> {
        let reason = validate::text("reason", reason)?;
        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        let (from, to) = transition(&mut tx, node_id, event).await?;
        sqlx::query("UPDATE nodes SET status = ?, revoked_at = ? WHERE node_id = ? AND status = ?")
            .bind(to.as_str())
            .bind(now)
            .bind(node_id)
            .bind(from.as_str())
            .execute(&mut *tx)
            .await?;
        append(
            &mut tx,
            now,
            &Entry {
                action,
                actor: by.user_id(),
                subject: node_id,
                node_id: Some(node_id),
                reason: Some(&reason),
                detail: json!({ "api_token": by.token_id(), "from": from.as_str() }),
            },
        )
        .await?;
        tx.commit().await?;
        self.publish(kind, node_id, by.user_id(), now);
        Ok(())
    }
}

#[derive(sqlx::FromRow)]
struct PendingNodeRow {
    #[sqlx(flatten)]
    node: PendingNode,
    pubkey: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same vectors are tested in `spawn-core`: what the machine shows
    /// must be what support finds.
    #[test]
    fn connect_codes_match_the_agent() {
        assert_eq!(connect_code(&[7; 32]), "813 542 116");
        let mut counting = [0_u8; 32];
        for (value, byte) in (0_u8..).zip(counting.iter_mut()) {
            *byte = value;
        }
        assert_eq!(connect_code(&counting), "747 336 624");
    }
}
