//! The server edition: computers and controllers that join by the server's
//! number. HUMAN-EYES PATH.
//!
//! Knowing the number only lets someone **ask**. A computer becomes a
//! pending node, approved like any other. A controller waits here until a
//! person with `node:approve` lets it in; it then acts as a technician (never
//! an administrator), so it can work on computers but not decide who joins.

use serde_json::json;
use spawn_orch_audit::{Action, Entry, append};
use spawn_orch_kernel::Timestamp;

use crate::{
    Adoption, LOCAL_ADMIN, Principal, Registry,
    enrol::agent_text,
    error::{AuthError, RegistryError, invalid},
    fresh_id,
    model::{NodeStatus, Role, Scope},
    nodes::{fingerprint, write_tags},
    secret::{API_PREFIX, Secret},
    validate,
};

const NODE_JOIN: Action = Action::new("node.join");
const CONTROLLER_JOIN: Action = Action::new("controller.join");
const CONTROLLER_APPROVE: Action = Action::requiring_reason("controller.approve");
const CONTROLLER_REMOVE: Action = Action::requiring_reason("controller.remove");
const SERVER_JOIN: Action = Action::new("server.join");
const SERVER_LEAVE: Action = Action::new("server.leave");
const SERVER_OPEN: Action = Action::new("server.open");
const CONTROL_UPDATE: Action = Action::new("control.update");

/// Most computers, and most controllers, that may wait for approval at a
/// time: the number is not secret, so anyone may ask.
const MAX_WAITING: i64 = 500;

/// Why somebody may not join.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum JoinRefused {
    /// Removed earlier, or its details are unusable.
    #[error("refused")]
    Refused,
    /// Too many are waiting, or storage failed; try again later.
    #[error("unavailable")]
    Unavailable,
}

impl From<RegistryError> for JoinRefused {
    fn from(err: RegistryError) -> Self {
        tracing::error!(%err, "joining failed");
        Self::Unavailable
    }
}

impl From<sqlx::Error> for JoinRefused {
    fn from(err: sqlx::Error) -> Self {
        RegistryError::from(err).into()
    }
}

/// Where a controller stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControllerStatus {
    /// Waits for a person.
    Pending,
    /// May work through this server.
    Active,
    /// Turned away or removed.
    Removed,
}

impl ControllerStatus {
    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Removed => "removed",
        }
    }

    fn parse(text: &str) -> Self {
        match text {
            "pending" => Self::Pending,
            "active" => Self::Active,
            _ => Self::Removed,
        }
    }
}

/// A controller, as people see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Controller {
    /// Its id (`c_…`).
    pub controller_id: String,
    /// Who asked (a claim).
    pub who: String,
    /// Its machine name (a claim).
    pub machine: String,
    /// Where it stands.
    pub status: ControllerStatus,
    /// Its connect code, from its proven key: the controller shows the same.
    pub code: String,
    /// When it first asked.
    pub created_at: Timestamp,
}

#[derive(sqlx::FromRow)]
struct Row {
    controller_id: String,
    pubkey: Vec<u8>,
    who: String,
    machine: String,
    status: String,
    created_at: Timestamp,
}

impl From<Row> for Controller {
    fn from(row: Row) -> Self {
        Self {
            controller_id: row.controller_id,
            who: row.who,
            machine: row.machine,
            status: ControllerStatus::parse(&row.status),
            code: <[u8; 32]>::try_from(row.pubkey)
                .map(|key| crate::connect_code(&key))
                .unwrap_or_default(),
            created_at: row.created_at,
        }
    }
}

const COLUMNS: &str = "SELECT controller_id, pubkey, who, machine, status, created_at \
                       FROM controllers ORDER BY status = 'removed', created_at";

/// A user's name without the machine and id that an approved controller's
/// user carries (`alex on ALEX-PC (c_1a2b3c4d)` is `alex`).
#[must_use]
pub fn short_name(name: &str) -> &str {
    name.rsplit_once(" (c_")
        .filter(|(_, id)| id.ends_with(')'))
        .and_then(|(name, _)| name.split_once(" on "))
        .map_or(name, |(who, _)| who)
}

/// Who decides about a controller.
#[derive(Debug, Clone, Copy)]
pub enum Decider<'a> {
    /// A signed-in user, who needs `node:approve`.
    User(&'a Principal),
    /// The server's own console (`spawn admin`).
    Console,
}

impl Decider<'_> {
    fn check(&self) -> Result<&str, RegistryError> {
        match self {
            Self::User(by) => {
                by.require(Scope::NodeApprove)?;
                Ok(by.user_id())
            }
            Self::Console => Ok(LOCAL_ADMIN),
        }
    }

    fn detail(&self) -> serde_json::Value {
        match self {
            Self::User(by) => json!({ "api_token": by.token_id() }),
            Self::Console => json!({}),
        }
    }
}

impl Registry {
    /// Registers a computer that joined by the server's number: a new
    /// pending node. One that is known already keeps its id and its status.
    ///
    /// # Errors
    /// [`JoinRefused`].
    pub async fn join_node(&self, computer: Adoption) -> Result<String, JoinRefused> {
        let text = |value: &str| agent_text(value).ok_or(JoinRefused::Refused);
        let hostname = text(&computer.hostname)?;
        let (os, arch) = (text(&computer.os)?, text(&computer.arch)?);
        let agent_ver = text(&computer.agent_ver)?;

        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        let known: Option<(String, String)> =
            sqlx::query_as("SELECT node_id, status FROM nodes WHERE pubkey = ?")
                .bind(&computer.public_key[..])
                .fetch_optional(&mut *tx)
                .await?;
        match known {
            Some((_, status)) if status == NodeStatus::Revoked.as_str() => {
                return Err(JoinRefused::Refused);
            }
            Some((node_id, _)) => return Ok(node_id),
            None => {}
        }
        let waiting: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM nodes WHERE status = 'pending'")
                .fetch_one(&mut *tx)
                .await?;
        if waiting >= MAX_WAITING {
            tracing::warn!("too many computers are waiting for approval; one was turned away");
            return Err(JoinRefused::Unavailable);
        }
        let node_id = fresh_id(&mut tx, "n", "SELECT 1 FROM nodes WHERE node_id = ?").await?;
        let alias = validate::free_alias(&mut tx, &validate::slug(&hostname)).await?;
        sqlx::query(
            "INSERT INTO nodes (node_id, display_name, alias, hostname, os, arch, agent_ver, \
             pubkey, hw_fp, status, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', ?)",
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
        .bind(now)
        .execute(&mut *tx)
        .await?;
        let tags = [("os".to_owned(), os), ("arch".to_owned(), arch)].into();
        write_tags(&mut tx, &node_id, &tags).await?;
        append(
            &mut tx,
            now,
            &Entry {
                action: NODE_JOIN,
                actor: &node_id,
                subject: &node_id,
                node_id: Some(&node_id),
                reason: None,
                detail: json!({
                    "fingerprint": fingerprint(&computer.public_key),
                    "hostname": hostname,
                    "agent_ver": agent_ver,
                }),
            },
        )
        .await
        .map_err(RegistryError::from)?;
        tx.commit().await?;
        self.publish("node.enrolled", &node_id, &node_id, now);
        Ok(node_id)
    }

    /// Registers a controller that joined by the server's number, or finds
    /// the one with this key. A waiting one may correct its names.
    ///
    /// # Errors
    /// [`JoinRefused`]; a removed controller is refused.
    pub async fn join_controller(
        &self,
        public_key: &[u8; 32],
        who: &str,
        machine: &str,
    ) -> Result<ControllerStatus, JoinRefused> {
        let who = validate::text("who", who).map_err(|_| JoinRefused::Refused)?;
        let machine = validate::text("machine", machine).map_err(|_| JoinRefused::Refused)?;
        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        let known: Option<(String, String)> =
            sqlx::query_as("SELECT controller_id, status FROM controllers WHERE pubkey = ?")
                .bind(&public_key[..])
                .fetch_optional(&mut *tx)
                .await?;
        if let Some((id, status)) = known {
            let status = ControllerStatus::parse(&status);
            if status == ControllerStatus::Pending {
                sqlx::query("UPDATE controllers SET who = ?, machine = ? WHERE controller_id = ?")
                    .bind(&who)
                    .bind(&machine)
                    .bind(&id)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
            }
            return match status {
                ControllerStatus::Removed => Err(JoinRefused::Refused),
                status => Ok(status),
            };
        }
        let waiting: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM controllers WHERE status = 'pending'")
                .fetch_one(&mut *tx)
                .await?;
        if waiting >= MAX_WAITING {
            tracing::warn!("too many controllers are waiting for approval; one was turned away");
            return Err(JoinRefused::Unavailable);
        }
        let id = fresh_id(
            &mut tx,
            "c",
            "SELECT 1 FROM controllers WHERE controller_id = ?",
        )
        .await?;
        sqlx::query(
            "INSERT INTO controllers (controller_id, pubkey, who, machine, status, created_at) \
             VALUES (?, ?, ?, ?, 'pending', ?)",
        )
        .bind(&id)
        .bind(&public_key[..])
        .bind(&who)
        .bind(&machine)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        append(
            &mut tx,
            now,
            &Entry {
                action: CONTROLLER_JOIN,
                actor: &id,
                subject: &id,
                node_id: None,
                reason: None,
                detail: json!({
                    "fingerprint": fingerprint(public_key),
                    "who": who,
                    "machine": machine,
                }),
            },
        )
        .await
        .map_err(RegistryError::from)?;
        tx.commit().await?;
        self.publish("controller.joined", &id, &id, now);
        Ok(ControllerStatus::Pending)
    }

    /// Where the controller with this key stands, if it ever asked.
    ///
    /// # Errors
    /// [`RegistryError::Store`].
    pub async fn controller_status(
        &self,
        public_key: &[u8; 32],
    ) -> Result<Option<ControllerStatus>, RegistryError> {
        let status: Option<String> =
            sqlx::query_scalar("SELECT status FROM controllers WHERE pubkey = ?")
                .bind(&public_key[..])
                .fetch_optional(self.db.reader())
                .await?;
        Ok(status.as_deref().map(ControllerStatus::parse))
    }

    /// Every controller that asked to join, removed ones last.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:approve`.
    pub async fn controllers(&self, by: Decider<'_>) -> Result<Vec<Controller>, RegistryError> {
        by.check()?;
        let rows: Vec<Row> = sqlx::query_as(COLUMNS).fetch_all(self.db.reader()).await?;
        Ok(rows.into_iter().map(Controller::from).collect())
    }

    /// Lets a waiting or removed controller work through this server, as a
    /// technician of its own.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:approve`, `Validation`
    /// without a reason, `NotFound`, or `Conflict` if it is approved already.
    pub async fn approve_controller(
        &self,
        by: Decider<'_>,
        controller_id: &str,
        reason: &str,
    ) -> Result<(), RegistryError> {
        let actor = by.check()?;
        let reason = validate::text("reason", reason)?;
        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        let row: Option<(String, String, String, Option<String>)> = sqlx::query_as(
            "SELECT status, who, machine, user_id FROM controllers WHERE controller_id = ?",
        )
        .bind(controller_id)
        .fetch_optional(&mut *tx)
        .await?;
        let (status, who, machine, user_id) = row.ok_or(RegistryError::NotFound)?;
        if ControllerStatus::parse(&status) == ControllerStatus::Active {
            return Err(RegistryError::Conflict(
                "this controller is approved already".into(),
            ));
        }
        let user_id = if let Some(user_id) = user_id {
            user_id
        } else {
            let user_id = fresh_id(&mut tx, "u", "SELECT 1 FROM users WHERE user_id = ?").await?;
            // The id keeps the name unique: a controller that calls itself
            // like somebody else must not become them.
            let name = format!("{who} on {machine} ({controller_id})");
            sqlx::query("INSERT INTO users (user_id, name, role, created_at) VALUES (?, ?, ?, ?)")
                .bind(&user_id)
                .bind(&name)
                .bind(Role::Technician.as_str())
                .bind(now)
                .execute(&mut *tx)
                .await?;
            user_id
        };
        let scopes: Vec<&str> = Role::Technician
            .default_scopes()
            .into_iter()
            .map(Scope::as_str)
            .collect();
        let token_id =
            fresh_id(&mut tx, "t", "SELECT 1 FROM api_tokens WHERE token_id = ?").await?;
        sqlx::query(
            "INSERT INTO api_tokens (token_id, token_hash, user_id, scopes, created_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&token_id)
        // Nobody ever learns this secret: the controller's key stands in.
        .bind(&Secret::generate(API_PREFIX).hash()[..])
        .bind(&user_id)
        .bind(json!(scopes).to_string())
        .bind(now)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE controllers SET status = 'active', user_id = ?, token_id = ?, decided_at = ? \
             WHERE controller_id = ?",
        )
        .bind(&user_id)
        .bind(&token_id)
        .bind(now)
        .bind(controller_id)
        .execute(&mut *tx)
        .await?;
        let mut detail = by.detail();
        detail["from"] = json!(status);
        detail["user_id"] = json!(user_id);
        detail["scopes"] = json!(scopes);
        append(
            &mut tx,
            now,
            &Entry {
                action: CONTROLLER_APPROVE,
                actor,
                subject: controller_id,
                node_id: None,
                reason: Some(&reason),
                detail,
            },
        )
        .await?;
        tx.commit().await?;
        self.publish("controller.changed", controller_id, actor, now);
        Ok(())
    }

    /// Turns a waiting controller away, or takes an approved one's access:
    /// its token is revoked, so its open dashboard pages stop working too.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:approve`, `Validation`
    /// without a reason, `NotFound`, or `Conflict` if it is removed already.
    pub async fn remove_controller(
        &self,
        by: Decider<'_>,
        controller_id: &str,
        reason: &str,
    ) -> Result<(), RegistryError> {
        let actor = by.check()?;
        let reason = validate::text("reason", reason)?;
        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        let row: Option<(String, Option<String>)> =
            sqlx::query_as("SELECT status, token_id FROM controllers WHERE controller_id = ?")
                .bind(controller_id)
                .fetch_optional(&mut *tx)
                .await?;
        let (status, token_id) = row.ok_or(RegistryError::NotFound)?;
        if ControllerStatus::parse(&status) == ControllerStatus::Removed {
            return Err(RegistryError::Conflict(
                "this controller is removed already".into(),
            ));
        }
        sqlx::query(
            "UPDATE controllers SET status = 'removed', token_id = NULL, decided_at = ? \
             WHERE controller_id = ?",
        )
        .bind(now)
        .bind(controller_id)
        .execute(&mut *tx)
        .await?;
        if let Some(token_id) = token_id {
            sqlx::query("UPDATE api_tokens SET revoked_at = ? WHERE token_id = ?")
                .bind(now)
                .bind(token_id)
                .execute(&mut *tx)
                .await?;
        }
        let mut detail = by.detail();
        detail["from"] = json!(status);
        append(
            &mut tx,
            now,
            &Entry {
                action: CONTROLLER_REMOVE,
                actor,
                subject: controller_id,
                node_id: None,
                reason: Some(&reason),
                detail,
            },
        )
        .await?;
        tx.commit().await?;
        self.publish("controller.changed", controller_id, actor, now);
        Ok(())
    }

    /// The user an approved controller acts as. The caller must have proven
    /// `public_key` with a connection.
    ///
    /// # Errors
    /// [`AuthError::Invalid`] unless it is approved.
    pub async fn controller_principal(
        &self,
        public_key: &[u8; 32],
    ) -> Result<Principal, AuthError> {
        let token: Option<(String, String)> = sqlx::query_as(
            "SELECT token_id, user_id FROM controllers WHERE pubkey = ? AND status = 'active'",
        )
        .bind(&public_key[..])
        .fetch_optional(self.db.reader())
        .await
        .map_err(AuthError::Store)?;
        let (token_id, user_id) = token.ok_or(AuthError::Invalid)?;
        self.token_principal(&token_id, &user_id).await
    }

    /// Records that `by` installs `version` of Spawn on this control machine;
    /// call it before doing so.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:approve`.
    pub async fn record_update(&self, by: &Principal, version: &str) -> Result<(), RegistryError> {
        by.require(Scope::NodeApprove)?;
        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        append(
            &mut tx,
            now,
            &Entry {
                action: CONTROL_UPDATE,
                actor: by.user_id(),
                subject: version,
                node_id: None,
                reason: None,
                detail: json!({ "api_token": by.token_id(), "from": env!("CARGO_PKG_VERSION") }),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Records that `by` changed or used this controller's own membership of
    /// a server; call it before doing so.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:approve`: joining hands
    /// this controller's work to somebody else's server, and opening it uses
    /// the access that server gave.
    pub async fn record_server(
        &self,
        by: &Principal,
        what: ServerAction,
        server: &str,
    ) -> Result<(), RegistryError> {
        by.require(Scope::NodeApprove)?;
        if server.is_empty() || server.len() > 253 {
            return Err(invalid("that is not a server"));
        }
        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        append(
            &mut tx,
            now,
            &Entry {
                action: match what {
                    ServerAction::Join => SERVER_JOIN,
                    ServerAction::Leave => SERVER_LEAVE,
                    ServerAction::Open => SERVER_OPEN,
                },
                actor: by.user_id(),
                subject: server,
                node_id: None,
                reason: None,
                detail: json!({ "api_token": by.token_id() }),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

/// What a person does with this controller's server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerAction {
    /// Ask to join it.
    Join,
    /// Leave it.
    Leave,
    /// Open its dashboard.
    Open,
}
