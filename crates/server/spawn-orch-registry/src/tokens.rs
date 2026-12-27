//! Users, scoped API tokens, authentication and sites. HUMAN-EYES PATH.

use std::time::Duration;

use serde_json::json;
use spawn_orch_audit::{Action, Entry, append};
use spawn_orch_kernel::Timestamp;

use crate::{
    LOCAL_ADMIN, Registry,
    error::{AuthError, RegistryError, invalid},
    fresh_id,
    model::{Role, Scope},
    secret::{API_PREFIX, Secret},
    validate,
};

const USER_CREATE: Action = Action::new("user.create");
const API_TOKEN_ISSUE: Action = Action::new("api_token.issue");
const API_TOKEN_REVOKE: Action = Action::requiring_reason("api_token.revoke");
const SITE_CREATE: Action = Action::new("site.create");
const DASHBOARD_OPEN: Action = Action::new("dashboard.open");

/// An authenticated caller: a user acting through one API token.
/// Only [`Registry::authenticate`] creates one (and, for a controller that
/// proved its key, [`Registry::controller_principal`]), and
/// [`Registry::renew`] checks one again.
#[derive(Debug, Clone)]
pub struct Principal {
    user_id: String,
    user: String,
    role: Role,
    scopes: Vec<Scope>,
    token_id: String,
    expires_at: Option<Timestamp>,
}

impl Principal {
    /// The user's id (the audit `actor`).
    #[must_use]
    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    /// The user's name.
    #[must_use]
    pub fn user(&self) -> &str {
        &self.user
    }

    /// The user's current role.
    #[must_use]
    pub fn role(&self) -> Role {
        self.role
    }

    /// Effective scopes: the token's scopes that the user's role still allows.
    #[must_use]
    pub fn scopes(&self) -> &[Scope] {
        &self.scopes
    }

    /// The token used.
    #[must_use]
    pub fn token_id(&self) -> &str {
        &self.token_id
    }

    /// When the token expires, if it does.
    #[must_use]
    pub fn expires_at(&self) -> Option<Timestamp> {
        self.expires_at
    }

    /// Whether the caller holds `scope`.
    #[must_use]
    pub fn has(&self, scope: Scope) -> bool {
        self.scopes.contains(&scope)
    }

    pub(crate) fn require(&self, scope: Scope) -> Result<(), RegistryError> {
        if self.has(scope) {
            Ok(())
        } else {
            tracing::info!(user = %self.user_id, token = %self.token_id, %scope, "forbidden");
            Err(RegistryError::Forbidden(scope))
        }
    }
}

/// A request to issue an API token (local admin console).
#[derive(Debug, Clone)]
pub struct IssueApiToken {
    /// User name; the user is created with `role` if it does not exist.
    pub user: String,
    /// The user's role. Must match an existing user's role.
    pub role: Role,
    /// Requested scopes. `None` means the role's defaults, which never
    /// include human-only scopes.
    pub scopes: Option<Vec<Scope>>,
    /// Lifetime; `None` means the token does not expire.
    pub ttl: Option<Duration>,
}

/// A newly issued API token. The secret is shown once and never stored.
#[derive(Debug)]
pub struct IssuedApiToken {
    /// Token id (for revocation and audit).
    pub token_id: String,
    /// The user it belongs to.
    pub user_id: String,
    /// The bearer token.
    pub secret: Secret,
    /// Scopes granted.
    pub scopes: Vec<Scope>,
    /// Expiry.
    pub expires_at: Option<Timestamp>,
}

#[derive(sqlx::FromRow)]
struct TokenRow {
    token_id: String,
    scopes: String,
    expires_at: Option<Timestamp>,
    revoked_at: Option<Timestamp>,
    user_id: String,
    name: String,
    role: String,
}

impl Registry {
    /// Issues an API token, creating the user if needed. Used by the local
    /// admin console; the audit actor is [`LOCAL_ADMIN`].
    ///
    /// # Errors
    /// [`RegistryError::Validation`] for a bad name, zero TTL, or a scope the
    /// role does not allow; [`RegistryError::Conflict`] if the user exists
    /// with another role.
    pub async fn issue_api_token(
        &self,
        request: IssueApiToken,
    ) -> Result<IssuedApiToken, RegistryError> {
        let user = validate::text("user", &request.user)?;
        let mut scopes = request
            .scopes
            .unwrap_or_else(|| request.role.default_scopes());
        scopes.sort();
        scopes.dedup();
        if let Some(scope) = scopes.iter().find(|scope| !request.role.allows(**scope)) {
            return Err(invalid(format!(
                "the {} role cannot hold the {scope} scope",
                request.role
            )));
        }
        if request.ttl.is_some_and(|ttl| ttl.as_secs() == 0) {
            return Err(invalid("ttl must be at least one second"));
        }

        let now = self.now();
        let expires_at = request.ttl.map(|ttl| now.saturating_add(ttl));
        let mut tx = self.db.writer().begin().await?;

        let existing: Option<(String, String)> =
            sqlx::query_as("SELECT user_id, role FROM users WHERE name = ?")
                .bind(&user)
                .fetch_optional(&mut *tx)
                .await?;
        let (user_id, created) = match existing {
            Some((user_id, role)) if role == request.role.as_str() => (user_id, false),
            Some(_) => {
                return Err(RegistryError::Conflict(
                    "a user with this name exists with a different role".into(),
                ));
            }
            None => {
                let user_id =
                    fresh_id(&mut tx, "u", "SELECT 1 FROM users WHERE user_id = ?").await?;
                sqlx::query(
                    "INSERT INTO users (user_id, name, role, created_at) VALUES (?, ?, ?, ?)",
                )
                .bind(&user_id)
                .bind(&user)
                .bind(request.role.as_str())
                .bind(now)
                .execute(&mut *tx)
                .await?;
                append(
                    &mut tx,
                    now,
                    &Entry {
                        action: USER_CREATE,
                        actor: LOCAL_ADMIN,
                        subject: &user_id,
                        node_id: None,
                        reason: None,
                        detail: json!({ "name": user, "role": request.role.as_str() }),
                    },
                )
                .await?;
                (user_id, true)
            }
        };

        let secret = Secret::generate(API_PREFIX);
        let token_id =
            fresh_id(&mut tx, "t", "SELECT 1 FROM api_tokens WHERE token_id = ?").await?;
        let scope_names: Vec<&str> = scopes.iter().map(|scope| scope.as_str()).collect();
        sqlx::query(
            "INSERT INTO api_tokens (token_id, token_hash, user_id, scopes, created_at, expires_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&token_id)
        .bind(&secret.hash()[..])
        .bind(&user_id)
        .bind(json!(scope_names).to_string())
        .bind(now)
        .bind(expires_at)
        .execute(&mut *tx)
        .await?;
        append(
            &mut tx,
            now,
            &Entry {
                action: API_TOKEN_ISSUE,
                actor: LOCAL_ADMIN,
                subject: &token_id,
                node_id: None,
                reason: None,
                detail: json!({
                    "user_id": user_id,
                    "user": user,
                    "scopes": scope_names,
                    "expires_at": expires_at.map(|at| at.0),
                }),
            },
        )
        .await?;
        tx.commit().await?;

        if created {
            self.publish("user.created", &user_id, LOCAL_ADMIN, now);
        }
        self.publish("api_token.issued", &token_id, LOCAL_ADMIN, now);
        Ok(IssuedApiToken {
            token_id,
            user_id,
            secret,
            scopes,
            expires_at,
        })
    }

    /// Revokes an API token (local admin console).
    ///
    /// # Errors
    /// [`RegistryError::NotFound`], [`RegistryError::Conflict`] if already
    /// revoked, or [`RegistryError::Validation`] without a reason.
    pub async fn revoke_api_token(
        &self,
        token_id: &str,
        reason: &str,
    ) -> Result<(), RegistryError> {
        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        let revoked: Option<Option<Timestamp>> =
            sqlx::query_scalar("SELECT revoked_at FROM api_tokens WHERE token_id = ?")
                .bind(token_id)
                .fetch_optional(&mut *tx)
                .await?;
        match revoked {
            None => return Err(RegistryError::NotFound),
            Some(Some(_)) => {
                return Err(RegistryError::Conflict("token is already revoked".into()));
            }
            Some(None) => {}
        }
        sqlx::query("UPDATE api_tokens SET revoked_at = ? WHERE token_id = ?")
            .bind(now)
            .bind(token_id)
            .execute(&mut *tx)
            .await?;
        append(
            &mut tx,
            now,
            &Entry {
                action: API_TOKEN_REVOKE,
                actor: LOCAL_ADMIN,
                subject: token_id,
                node_id: None,
                reason: Some(reason),
                detail: json!({}),
            },
        )
        .await?;
        tx.commit().await?;
        self.publish("api_token.revoked", token_id, LOCAL_ADMIN, now);
        Ok(())
    }

    /// Resolves a bearer token to a [`Principal`]. Malformed tokens are
    /// refused before any lookup; the reason for a refusal is logged at
    /// debug level and never returned.
    ///
    /// # Errors
    /// [`AuthError::Invalid`] for any bad token, [`AuthError::Store`] if the
    /// database fails.
    pub async fn authenticate(&self, bearer: &str) -> Result<Principal, AuthError> {
        let secret = Secret::new(bearer.to_owned());
        if !secret.has_shape(API_PREFIX) {
            tracing::debug!("authentication failed: malformed token");
            return Err(AuthError::Invalid);
        }
        let row: Option<TokenRow> = sqlx::query_as(
            "SELECT t.token_id, t.scopes, t.expires_at, t.revoked_at, u.user_id, u.name, u.role \
             FROM api_tokens t JOIN users u ON u.user_id = t.user_id WHERE t.token_hash = ?",
        )
        .bind(&secret.hash()[..])
        .fetch_optional(self.db.reader())
        .await
        .map_err(AuthError::Store)?;
        let Some(row) = row else {
            tracing::debug!("authentication failed: unknown token");
            return Err(AuthError::Invalid);
        };
        self.principal(row)
    }

    /// Checks an earlier [`Principal`]'s token again, so a dashboard session
    /// ends when its token is revoked or expires, and shrinks with the
    /// user's role. Takes a principal, never a bare id: it cannot be used to
    /// become someone else.
    ///
    /// # Errors
    /// As [`Registry::authenticate`].
    pub async fn renew(&self, principal: &Principal) -> Result<Principal, AuthError> {
        self.token_principal(&principal.token_id, &principal.user_id)
            .await
    }

    /// The principal of a token this registry names itself. Not public: a
    /// bare id proves nothing.
    pub(crate) async fn token_principal(
        &self,
        token_id: &str,
        user_id: &str,
    ) -> Result<Principal, AuthError> {
        let row: Option<TokenRow> = sqlx::query_as(
            "SELECT t.token_id, t.scopes, t.expires_at, t.revoked_at, u.user_id, u.name, u.role \
             FROM api_tokens t JOIN users u ON u.user_id = t.user_id \
             WHERE t.token_id = ? AND t.user_id = ?",
        )
        .bind(token_id)
        .bind(user_id)
        .fetch_optional(self.db.reader())
        .await
        .map_err(AuthError::Store)?;
        self.principal(row.ok_or(AuthError::Invalid)?)
    }

    /// Records that `by` opened the dashboard: what is done there is then
    /// audited as this user.
    ///
    /// # Errors
    /// [`RegistryError::Store`] or [`RegistryError::Audit`].
    pub async fn record_dashboard_opened(&self, by: &Principal) -> Result<(), RegistryError> {
        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        append(
            &mut tx,
            now,
            &Entry {
                action: DASHBOARD_OPEN,
                actor: by.user_id(),
                subject: by.user_id(),
                node_id: None,
                reason: None,
                detail: json!({ "api_token": by.token_id() }),
            },
        )
        .await?;
        tx.commit().await?;
        self.publish("dashboard.opened", by.user_id(), by.user_id(), now);
        Ok(())
    }

    /// User names by user id, for showing who did something.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:read`.
    pub async fn user_names(
        &self,
        by: &Principal,
    ) -> Result<std::collections::BTreeMap<String, String>, RegistryError> {
        by.require(Scope::NodeRead)?;
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT user_id, name FROM users")
            .fetch_all(self.db.reader())
            .await?;
        Ok(rows.into_iter().collect())
    }

    /// The name of a user, for the person at a computer that this user
    /// helps. An approved controller's user is called after who runs it.
    ///
    /// # Errors
    /// [`RegistryError::Store`].
    pub async fn helper_name(&self, user_id: &str) -> Result<Option<String>, RegistryError> {
        let name: Option<String> = sqlx::query_scalar("SELECT name FROM users WHERE user_id = ?")
            .bind(user_id)
            .fetch_optional(self.db.reader())
            .await?;
        Ok(name.map(|name| crate::short_name(&name).to_owned()))
    }

    /// A stored token's principal, if the token is still good.
    fn principal(&self, row: TokenRow) -> Result<Principal, AuthError> {
        if row.revoked_at.is_some() {
            tracing::debug!(token = %row.token_id, "authentication failed: revoked token");
            return Err(AuthError::Invalid);
        }
        if row.expires_at.is_some_and(|at| at <= self.now()) {
            tracing::debug!(token = %row.token_id, "authentication failed: expired token");
            return Err(AuthError::Invalid);
        }
        let Ok(role) = row.role.parse::<Role>() else {
            tracing::error!(user = %row.user_id, "user has an unknown role");
            return Err(AuthError::Invalid);
        };
        let Ok(names) = serde_json::from_str::<Vec<String>>(&row.scopes) else {
            tracing::error!(token = %row.token_id, "token has malformed scopes");
            return Err(AuthError::Invalid);
        };
        // The role is the ceiling: a demoted user's tokens shrink at once.
        let scopes = names
            .iter()
            .filter_map(|name| name.parse::<Scope>().ok())
            .filter(|scope| role.allows(*scope))
            .collect();
        Ok(Principal {
            user_id: row.user_id,
            user: row.name,
            role,
            scopes,
            token_id: row.token_id,
            expires_at: row.expires_at,
        })
    }

    /// Adds a site to the managed `sites` list (local admin console).
    ///
    /// # Errors
    /// [`RegistryError::Validation`] for a bad id or name,
    /// [`RegistryError::Conflict`] if either is taken.
    pub async fn add_site(&self, site_id: &str, name: &str) -> Result<(), RegistryError> {
        let site_id = validate::alias(site_id)
            .map_err(|_| invalid("site id must be 1-63 characters of a-z, 0-9 and '-'"))?;
        let name = validate::text("name", name)?;
        let now = self.now();
        let mut tx = self.db.writer().begin().await?;
        let taken: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM sites WHERE site_id = ? OR name = ?")
                .bind(&site_id)
                .bind(&name)
                .fetch_optional(&mut *tx)
                .await?;
        if taken.is_some() {
            return Err(RegistryError::Conflict(
                "a site with this id or name exists".into(),
            ));
        }
        sqlx::query("INSERT INTO sites (site_id, name) VALUES (?, ?)")
            .bind(&site_id)
            .bind(&name)
            .execute(&mut *tx)
            .await?;
        append(
            &mut tx,
            now,
            &Entry {
                action: SITE_CREATE,
                actor: LOCAL_ADMIN,
                subject: &site_id,
                node_id: None,
                reason: None,
                detail: json!({ "name": name }),
            },
        )
        .await?;
        tx.commit().await?;
        self.publish("site.created", &site_id, LOCAL_ADMIN, now);
        Ok(())
    }
}
