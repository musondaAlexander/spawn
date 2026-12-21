//! Enrolment tokens and enrolment (SPAWN.md §5). HUMAN-EYES PATH.
//!
//! A pre-filled token names the node, so the node is active at once. That is
//! a pre-approval, so creating one also needs the `node:approve` scope. A
//! generic token creates a pending node that an admin must approve.
//!
//! An *installer* token (carried by a node setup file) is a generic token
//! that may be used up to `max_uses` times. It never pre-fills, so every
//! node it enrols still waits for approval.

use std::{collections::BTreeMap, time::Duration};

use serde_json::json;
use spawn_orch_audit::{Action, Entry, append};
use spawn_orch_kernel::Timestamp;

use crate::{
    Registry,
    error::{EnrollRefused, RegistryError, invalid},
    fresh_id,
    model::{NodeStatus, Scope},
    nodes::{fingerprint, write_tags},
    secret::{ENROLL_PREFIX, Secret},
    tokens::Principal,
    validate,
};

const MIN_TTL: Duration = Duration::from_secs(60);
const MAX_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
/// Most nodes one installer token may enrol.
pub const MAX_INSTALLER_USES: u32 = 1000;

const ENROLL_TOKEN_CREATE: Action = Action::new("enroll_token.create");
const NODE_ENROLL: Action = Action::new("node.enroll");

/// What a pre-filled token says about the node.
#[derive(Debug, Clone, Default)]
pub struct Prefill {
    /// Display name, e.g. `JAMES LAWLESS FRONT DESK LAPTOP`.
    pub display_name: String,
    /// Alias; derived from the display name if absent.
    pub alias: Option<String>,
    /// Owner (person).
    pub owner: Option<String>,
    /// Role, e.g. `Front Desk`.
    pub role: Option<String>,
    /// Site from the managed list.
    pub site_id: Option<String>,
    /// Device type from the `device_types` table.
    pub device_type: String,
    /// Purpose from the `purposes` table.
    pub purpose: String,
    /// Free `key=value` tags.
    pub tags: BTreeMap<String, String>,
}

/// A request to create an enrolment token.
#[derive(Debug, Clone)]
pub struct NewEnrollToken {
    /// Lifetime, 1 minute to 30 days.
    pub ttl: Duration,
    /// Node details for a pre-filled token; `None` for a generic one.
    pub prefill: Option<Prefill>,
    /// Optional note for the audit log.
    pub reason: Option<String>,
}

/// A new enrolment token. The secret is shown once and never stored.
#[derive(Debug)]
pub struct IssuedEnrollToken {
    /// Token id (for audit).
    pub token_id: String,
    /// The one-time token for the installer.
    pub secret: Secret,
    /// Expiry.
    pub expires_at: Timestamp,
    /// Whether the node will be active at once.
    pub prefilled: bool,
    /// How many nodes it may enrol.
    pub max_uses: u32,
}

/// A request for a multi-use installer token (node setup files).
#[derive(Debug, Clone)]
pub struct NewInstallerToken {
    /// Lifetime, 1 minute to 30 days.
    pub ttl: Duration,
    /// How many nodes it may enrol, 1 to [`MAX_INSTALLER_USES`].
    pub max_uses: u32,
    /// Optional note for the audit log.
    pub reason: Option<String>,
}

/// An agent asks to enrol.
#[derive(Debug)]
pub struct Enrolment {
    /// The one-time token.
    pub token: Secret,
    /// The node's ed25519 public key (from its TLS certificate).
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

/// The enrolled node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrolled {
    /// New node id.
    pub node_id: String,
    /// Display name (the host name while pending).
    pub display_name: String,
    /// `Active` for a pre-filled token, `Pending` otherwise.
    pub status: NodeStatus,
}

#[derive(sqlx::FromRow)]
struct TokenRow {
    token_id: String,
    created_by: String,
    expires_at: Timestamp,
    uses: i64,
    max_uses: i64,
    prefill_display_name: Option<String>,
    prefill_alias: Option<String>,
    prefill_owner: Option<String>,
    prefill_role: Option<String>,
    prefill_site_id: Option<String>,
    prefill_device_type: Option<String>,
    prefill_purpose: Option<String>,
    prefill_tags: String,
}

enum Failure {
    Refused(EnrollRefused),
    Store(RegistryError),
}

impl From<RegistryError> for Failure {
    fn from(err: RegistryError) -> Self {
        Self::Store(err)
    }
}

impl From<sqlx::Error> for Failure {
    fn from(err: sqlx::Error) -> Self {
        Self::Store(err.into())
    }
}

impl From<spawn_orch_audit::AuditError> for Failure {
    fn from(err: spawn_orch_audit::AuditError) -> Self {
        Self::Store(err.into())
    }
}

/// Agent-reported text: 1–253 printable characters.
pub(crate) fn agent_text(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && value.len() <= 253 && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

impl Registry {
    /// Creates a one-time enrolment token.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:enroll` (and `node:approve`
    /// for a pre-filled token), [`RegistryError::Validation`] for bad input.
    pub async fn create_enroll_token(
        &self,
        by: &Principal,
        request: NewEnrollToken,
    ) -> Result<IssuedEnrollToken, RegistryError> {
        by.require(Scope::NodeEnroll)?;
        if request.prefill.is_some() {
            by.require(Scope::NodeApprove)?;
        }
        self.issue_enroll_token(by, request.ttl, request.prefill.as_ref(), 1, request.reason)
            .await
    }

    /// Creates a multi-use installer token for node setup files. Nodes it
    /// enrols are always pending.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:enroll`,
    /// [`RegistryError::Validation`] for bad input.
    pub async fn create_installer_token(
        &self,
        by: &Principal,
        request: NewInstallerToken,
    ) -> Result<IssuedEnrollToken, RegistryError> {
        by.require(Scope::NodeEnroll)?;
        if !(1..=MAX_INSTALLER_USES).contains(&request.max_uses) {
            return Err(invalid(format!(
                "max_uses must be between 1 and {MAX_INSTALLER_USES}"
            )));
        }
        self.issue_enroll_token(by, request.ttl, None, request.max_uses, request.reason)
            .await
    }

    async fn issue_enroll_token(
        &self,
        by: &Principal,
        ttl: Duration,
        given_prefill: Option<&Prefill>,
        max_uses: u32,
        reason: Option<String>,
    ) -> Result<IssuedEnrollToken, RegistryError> {
        if !(MIN_TTL..=MAX_TTL).contains(&ttl) {
            return Err(invalid("ttl must be between 1 minute and 30 days"));
        }
        let reason = validate::optional_text("reason", reason.as_deref())?;

        let now = self.now();
        let expires_at = now.saturating_add(ttl);
        let mut tx = self.db.writer().begin().await?;

        let mut prefill = Prefill::default();
        let prefilled = given_prefill.is_some();
        if let Some(given) = given_prefill {
            prefill = Prefill {
                display_name: validate::text("display_name", &given.display_name)?,
                alias: given.alias.as_deref().map(validate::alias).transpose()?,
                owner: validate::optional_text("owner", given.owner.as_deref())?,
                role: validate::optional_text("role", given.role.as_deref())?,
                site_id: validate::site(&mut tx, given.site_id.as_deref()).await?,
                device_type: validate::device_type(&mut tx, &given.device_type).await?,
                purpose: validate::purpose(&mut tx, &given.purpose).await?,
                tags: validate::tags(&given.tags)?,
            };
        }

        let secret = Secret::generate(ENROLL_PREFIX);
        let token_id = fresh_id(
            &mut tx,
            "e",
            "SELECT 1 FROM enroll_tokens WHERE token_id = ?",
        )
        .await?;
        let some = |value: &str| prefilled.then(|| value.to_owned());
        sqlx::query(
            "INSERT INTO enroll_tokens (token_id, token_hash, created_by, created_at, expires_at, \
             prefill_display_name, prefill_alias, prefill_owner, prefill_role, prefill_site_id, \
             prefill_device_type, prefill_purpose, prefill_tags, max_uses) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&token_id)
        .bind(&secret.hash()[..])
        .bind(by.user_id())
        .bind(now)
        .bind(expires_at)
        .bind(some(&prefill.display_name))
        .bind(&prefill.alias)
        .bind(&prefill.owner)
        .bind(&prefill.role)
        .bind(&prefill.site_id)
        .bind(some(&prefill.device_type))
        .bind(some(&prefill.purpose))
        .bind(json!(prefill.tags).to_string())
        .bind(i64::from(max_uses))
        .execute(&mut *tx)
        .await?;
        append(
            &mut tx,
            now,
            &Entry {
                action: ENROLL_TOKEN_CREATE,
                actor: by.user_id(),
                subject: &token_id,
                node_id: None,
                reason: reason.as_deref(),
                detail: json!({
                    "api_token": by.token_id(),
                    "prefilled": prefilled,
                    "max_uses": max_uses,
                    "expires_at": expires_at.0,
                    "display_name": some(&prefill.display_name),
                    "device_type": some(&prefill.device_type),
                    "purpose": some(&prefill.purpose),
                    "site_id": prefill.site_id,
                }),
            },
        )
        .await?;
        tx.commit().await?;
        self.publish("enroll_token.created", &token_id, by.user_id(), now);
        Ok(IssuedEnrollToken {
            token_id,
            secret,
            expires_at,
            prefilled,
            max_uses,
        })
    }

    /// Enrols a node with a one-time token. A refused attempt changes
    /// nothing, and in particular does not use up the token.
    ///
    /// # Errors
    /// [`EnrollRefused`]; the specific reason is logged, not returned to the
    /// agent beyond refused/unavailable.
    pub async fn enroll(&self, request: Enrolment) -> Result<Enrolled, EnrollRefused> {
        let node = fingerprint(&request.public_key);
        if !request.token.has_shape(ENROLL_PREFIX) {
            tracing::info!(%node, "enrolment refused: malformed token");
            return Err(EnrollRefused::Token);
        }
        match self.try_enroll(&request).await {
            Ok(enrolled) => Ok(enrolled),
            Err(Failure::Refused(refused)) => {
                tracing::info!(%node, reason = %refused, "enrolment refused");
                Err(refused)
            }
            Err(Failure::Store(err)) => {
                tracing::error!(%node, %err, "enrolment failed");
                Err(EnrollRefused::Unavailable)
            }
        }
    }

    async fn try_enroll(&self, request: &Enrolment) -> Result<Enrolled, Failure> {
        let invalid_details = || Failure::Refused(EnrollRefused::Invalid);
        let hostname = agent_text(&request.hostname).ok_or_else(invalid_details)?;
        let os = agent_text(&request.os).ok_or_else(invalid_details)?;
        let arch = agent_text(&request.arch).ok_or_else(invalid_details)?;
        let agent_ver = agent_text(&request.agent_ver).ok_or_else(invalid_details)?;

        let now = self.now();
        let mut tx = self.db.writer().begin().await?;

        let known: Option<String> =
            sqlx::query_scalar("SELECT node_id FROM nodes WHERE pubkey = ?")
                .bind(&request.public_key[..])
                .fetch_optional(&mut *tx)
                .await?;
        if known.is_some() {
            return Err(Failure::Refused(EnrollRefused::KeyInUse));
        }

        let token: Option<TokenRow> = sqlx::query_as(
            "SELECT token_id, created_by, expires_at, uses, max_uses, prefill_display_name, prefill_alias, \
             prefill_owner, prefill_role, prefill_site_id, prefill_device_type, prefill_purpose, \
             prefill_tags FROM enroll_tokens WHERE token_hash = ?",
        )
        .bind(&request.token.hash()[..])
        .fetch_optional(&mut *tx)
        .await?;
        let token = match token {
            Some(token) if token.uses < token.max_uses && token.expires_at > now => token,
            _ => return Err(Failure::Refused(EnrollRefused::Token)),
        };

        let node_id = fresh_id(&mut tx, "n", "SELECT 1 FROM nodes WHERE node_id = ?").await?;
        let prefilled = match (
            &token.prefill_display_name,
            &token.prefill_device_type,
            &token.prefill_purpose,
        ) {
            (Some(name), Some(device_type), Some(purpose)) => Some((name, device_type, purpose)),
            _ => None,
        };
        let (status, display_name, alias_base) = match prefilled {
            Some((name, _, _)) => (
                NodeStatus::Active,
                name.clone(),
                token
                    .prefill_alias
                    .clone()
                    .unwrap_or_else(|| validate::slug(name)),
            ),
            None => (
                NodeStatus::Pending,
                hostname.clone(),
                validate::slug(&hostname),
            ),
        };
        let alias = validate::free_alias(&mut tx, &alias_base).await?;
        let hw_fp = (request.hw_fp != [0; 32]).then_some(&request.hw_fp[..]);

        sqlx::query(
            "INSERT INTO nodes (node_id, display_name, alias, owner, role, site_id, device_type, \
             purpose, hostname, os, arch, agent_ver, pubkey, hw_fp, status, created_at, approved_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&node_id)
        .bind(&display_name)
        .bind(&alias)
        .bind(&token.prefill_owner)
        .bind(&token.prefill_role)
        .bind(&token.prefill_site_id)
        .bind(prefilled.map(|(_, device_type, _)| device_type))
        .bind(prefilled.map(|(_, _, purpose)| purpose))
        .bind(&hostname)
        .bind(&os)
        .bind(&arch)
        .bind(&agent_ver)
        .bind(&request.public_key[..])
        .bind(hw_fp)
        .bind(status.as_str())
        .bind(now)
        .bind((status == NodeStatus::Active).then_some(now))
        .execute(&mut *tx)
        .await?;

        let mut tags: BTreeMap<String, String> =
            serde_json::from_str(&token.prefill_tags).unwrap_or_default();
        tags.insert("os".into(), os.clone());
        tags.insert("arch".into(), arch.clone());
        write_tags(&mut tx, &node_id, &tags).await?;

        sqlx::query(
            "UPDATE enroll_tokens SET used_at = ?, used_by = ?, uses = uses + 1 WHERE token_id = ?",
        )
        .bind(now)
        .bind(&node_id)
        .bind(&token.token_id)
        .execute(&mut *tx)
        .await?;
        append(
            &mut tx,
            now,
            &Entry {
                action: NODE_ENROLL,
                actor: &node_id,
                subject: &node_id,
                node_id: Some(&node_id),
                reason: None,
                detail: json!({
                    "enroll_token": token.token_id,
                    "token_created_by": token.created_by,
                    "token_use": token.uses + 1,
                    "token_max_uses": token.max_uses,
                    "status": status.as_str(),
                    "fingerprint": fingerprint(&request.public_key),
                    "display_name": display_name,
                    "alias": alias,
                    "hostname": hostname,
                    "os": os,
                    "arch": arch,
                    "agent_ver": agent_ver,
                }),
            },
        )
        .await?;
        tx.commit().await?;
        self.publish("node.enrolled", &node_id, &node_id, now);
        Ok(Enrolled {
            node_id,
            display_name,
            status,
        })
    }
}
