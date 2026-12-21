//! Connecting by code: an admin asks the person at a computer for access,
//! and the computer joins the registry when they accept. HUMAN-EYES PATH.
//!
//! The permission is the one for approving a waiting node (`node:approve`):
//! the outcome is the same, an active node. Asking is audited before the
//! computer is contacted, so a question on someone's screen always has a
//! row saying who caused it.

use serde_json::json;
use spawn_orch_audit::{Action, Entry, append};

use crate::{
    Registry,
    enrol::agent_text,
    error::{RegistryError, invalid},
    fresh_id,
    model::{NodeEvent, NodeStatus, Scope},
    nodes::{CONNECT_CODE_DIGITS, connect_code, fingerprint, load, transition, write_tags},
    tokens::Principal,
    validate,
};

const NODE_ASK: Action = Action::new("node.ask");
const NODE_ACCEPTED: Action = Action::requiring_reason("node.accepted");
/// The audited reason of [`Registry::adopt`].
const ACCEPTED_REASON: &str = "accepted by the person at the computer";

/// A computer whose user accepted, as it describes itself.
#[derive(Debug, Clone)]
pub struct Adoption {
    /// Its ed25519 public key, proven by the connection.
    pub public_key: [u8; 32],
    /// Hardware fingerprint (all zeros if unknown).
    pub hw_fp: [u8; 32],
    /// Host name.
    pub hostname: String,
    /// OS (`windows`, `linux`, …).
    pub os: String,
    /// Architecture (`x86_64`, …).
    pub arch: String,
    /// Agent version.
    pub agent_ver: String,
}

impl Registry {
    /// Checks that `by` may ask for access to the computer with this code,
    /// and records that they do. Call it before contacting the computer.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:approve`, `Validation` if
    /// it is not a code.
    pub async fn record_ask(&self, by: &Principal, code: &str) -> Result<(), RegistryError> {
        by.require(Scope::NodeApprove)?;
        let digits = code_digits(code)?;
        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        append(
            &mut tx,
            now,
            &Entry {
                action: NODE_ASK,
                actor: by.user_id(),
                subject: &digits,
                node_id: None,
                reason: None,
                detail: json!({ "api_token": by.token_id() }),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The public key of a node, to dial it.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:approve`, or `NotFound`.
    pub async fn node_key(&self, by: &Principal, node_id: &str) -> Result<[u8; 32], RegistryError> {
        by.require(Scope::NodeApprove)?;
        let key: Vec<u8> = sqlx::query_scalar("SELECT pubkey FROM nodes WHERE node_id = ?")
            .bind(node_id)
            .fetch_optional(self.db.reader())
            .await?
            .ok_or(RegistryError::NotFound)?;
        key.try_into()
            .map_err(|_| RegistryError::Conflict("stored node key is damaged".into()))
    }

    /// Adds a computer whose user accepted: a new active node, or the one
    /// that already has this key (a waiting one becomes active). A removed
    /// computer stays removed (guard G5): it needs a new key.
    ///
    /// Until someone says otherwise it is the first device type and purpose
    /// in the managed lists, as the connect form suggests.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:approve`, `Validation` for
    /// malformed details, `InvalidTransition` for a removed computer.
    pub async fn adopt(
        &self,
        by: &Principal,
        computer: Adoption,
    ) -> Result<crate::Node, RegistryError> {
        by.require(Scope::NodeApprove)?;
        let detail = |value: &str| {
            agent_text(value).ok_or_else(|| invalid("the computer sent unusable details"))
        };
        let hostname = detail(&computer.hostname)?;
        let os = detail(&computer.os)?;
        let arch = detail(&computer.arch)?;
        let agent_ver = detail(&computer.agent_ver)?;

        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        let known: Option<(String, String)> =
            sqlx::query_as("SELECT node_id, status FROM nodes WHERE pubkey = ?")
                .bind(&computer.public_key[..])
                .fetch_optional(&mut *tx)
                .await?;
        let from = known.as_ref().map(|(_, status)| status.clone());
        let node_id = match known {
            Some((node_id, status)) if status == NodeStatus::Active.as_str() => node_id,
            Some((node_id, _)) => {
                let (from, to) = transition(&mut tx, &node_id, NodeEvent::Approve).await?;
                sqlx::query(
                    "UPDATE nodes SET status = ?, approved_at = ?, \
                     device_type = COALESCE(device_type, (SELECT device_type FROM device_types \
                       ORDER BY sort, label LIMIT 1)), \
                     purpose = COALESCE(purpose, (SELECT purpose FROM purposes \
                       ORDER BY rowid LIMIT 1)) \
                     WHERE node_id = ? AND status = ?",
                )
                .bind(to.as_str())
                .bind(now)
                .bind(&node_id)
                .bind(from.as_str())
                .execute(&mut *tx)
                .await?;
                node_id
            }
            None => {
                let node_id =
                    fresh_id(&mut tx, "n", "SELECT 1 FROM nodes WHERE node_id = ?").await?;
                let alias = validate::free_alias(&mut tx, &validate::slug(&hostname)).await?;
                sqlx::query(
                    "INSERT INTO nodes (node_id, display_name, alias, device_type, purpose, \
                     hostname, os, arch, agent_ver, pubkey, hw_fp, status, created_at, approved_at) \
                     VALUES (?, ?, ?, \
                     (SELECT device_type FROM device_types ORDER BY sort, label LIMIT 1), \
                     (SELECT purpose FROM purposes ORDER BY rowid LIMIT 1), \
                     ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&node_id)
                .bind(&hostname)
                .bind(&alias)
                .bind(&hostname)
                .bind(&os)
                .bind(&arch)
                .bind(&agent_ver)
                .bind(&computer.public_key[..])
                .bind((computer.hw_fp != [0; 32]).then_some(&computer.hw_fp[..]))
                .bind(NodeStatus::Active.as_str())
                .bind(now)
                .bind(now)
                .execute(&mut *tx)
                .await?;
                let tags = [("os".to_owned(), os), ("arch".to_owned(), arch)].into();
                write_tags(&mut tx, &node_id, &tags).await?;
                node_id
            }
        };
        append(
            &mut tx,
            now,
            &Entry {
                action: NODE_ACCEPTED,
                actor: by.user_id(),
                subject: &node_id,
                node_id: Some(&node_id),
                reason: Some(ACCEPTED_REASON),
                detail: json!({
                    "api_token": by.token_id(),
                    "from": from,
                    "code": connect_code(&computer.public_key),
                    "fingerprint": fingerprint(&computer.public_key),
                    "hostname": hostname,
                    "agent_ver": agent_ver,
                }),
            },
        )
        .await?;
        let node = load(&mut tx, &node_id).await?;
        tx.commit().await?;
        self.publish("node.approved", &node_id, by.user_id(), now);
        Ok(node)
    }
}

/// The digits of a code as people type it.
pub(crate) fn code_digits(code: &str) -> Result<String, RegistryError> {
    let digits: String = code
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if digits.len() == CONNECT_CODE_DIGITS && digits.bytes().all(|b| b.is_ascii_digit()) {
        Ok(digits)
    } else {
        Err(invalid("a connect code has 9 digits"))
    }
}
