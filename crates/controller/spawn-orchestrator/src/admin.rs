//! `spawn-orchestrator admin …`: actions taken on the orchestrator host
//! itself, before any API token exists (bootstrap) or to recover from a lost
//! one. Whoever can run these can read the database and the key anyway, so
//! they need no token; every action is still audited, with actor `system`.

use std::{fmt::Write as _, time::Duration};

use serde::Serialize;
use spawn_api::{
    ApiError, ErrorCode,
    controller::{ControllerChanged, ControllerInfo, ControllerList},
    node::{ApiTokenIssued, ApiTokenRevoked, SiteAdded},
};
use spawn_core::time::format_utc;
use spawn_orch_registry::{Decider, IssueApiToken, Registry, RegistryError, Role, Scope};

/// One admin action.
#[derive(Debug, Clone)]
pub enum AdminAction {
    /// Issue an API token, creating the user if needed.
    CreateToken {
        /// User name.
        user: String,
        /// The user's role.
        role: Role,
        /// Scopes; empty means the role's defaults (never human-only ones).
        scopes: Vec<Scope>,
        /// Lifetime; `None` never expires.
        ttl: Option<Duration>,
    },
    /// Revoke an API token.
    RevokeToken {
        /// Token id (`t_…`).
        token_id: String,
        /// Why (mandatory, audited).
        reason: String,
    },
    /// Add a site to the managed list.
    AddSite {
        /// Site id (`a-z`, `0-9`, `-`).
        site_id: String,
        /// Display name.
        name: String,
    },
    /// List the controllers that asked to join this server.
    Controllers,
    /// Let a controller work through this server.
    ApproveController {
        /// Controller id (`c_…`).
        controller_id: String,
        /// Why (mandatory, audited).
        reason: String,
    },
    /// Refuse a controller, or take its access.
    RemoveController {
        /// Controller id (`c_…`).
        controller_id: String,
        /// Why (mandatory, audited).
        reason: String,
    },
}

/// What an admin action prints: a JSON document and the same for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminOutput {
    /// The `--json` document.
    pub json: serde_json::Value,
    /// Human-readable lines.
    pub text: String,
}

fn output<T: Serialize>(value: &T, text: String) -> AdminOutput {
    AdminOutput {
        json: serde_json::to_value(value).unwrap_or(serde_json::Value::Null),
        text,
    }
}

/// The error envelope for a registry error. Internal causes stay out of it.
#[must_use]
pub fn api_error(err: &RegistryError) -> ApiError {
    let (code, message) = match err {
        RegistryError::Forbidden(scope) => (
            ErrorCode::Forbidden,
            format!("this token lacks the {scope} scope"),
        ),
        RegistryError::Validation(message) => (ErrorCode::ValidationFailed, message.clone()),
        RegistryError::NotFound => (ErrorCode::NotFound, "not found".to_owned()),
        RegistryError::Ambiguous(_) => (
            ErrorCode::AmbiguousSelector,
            "several nodes match".to_owned(),
        ),
        RegistryError::InvalidTransition(transition) => {
            (ErrorCode::Conflict, transition.to_string())
        }
        RegistryError::Conflict(message) => (ErrorCode::Conflict, message.clone()),
        RegistryError::Store(_) | RegistryError::Audit(_) => (
            ErrorCode::Internal,
            "the database operation failed".to_owned(),
        ),
    };
    ApiError::new(code, message)
}

/// Runs one admin action against the registry.
///
/// # Errors
/// The registry's error, as an envelope (see [`api_error`]).
pub async fn run(registry: &Registry, action: AdminAction) -> Result<AdminOutput, ApiError> {
    match action {
        AdminAction::CreateToken {
            user,
            role,
            scopes,
            ttl,
        } => {
            let issued = registry
                .issue_api_token(IssueApiToken {
                    user: user.clone(),
                    role,
                    scopes: (!scopes.is_empty()).then_some(scopes),
                    ttl,
                })
                .await
                .map_err(|err| api_error(&err))?;
            let scopes: Vec<String> = issued
                .scopes
                .iter()
                .map(|scope| scope.as_str().to_owned())
                .collect();
            let expires = issued
                .expires_at
                .map_or_else(|| "never".to_owned(), |at| format_utc(at.0));
            let text = format!(
                "token:    {}\n\
                 token id: {}\n\
                 user:     {} ({}, {})\n\
                 scopes:   {}\n\
                 expires:  {expires}\n\n\
                 The token is shown only once. Store it now (e.g. SPAWN_TOKEN).",
                issued.secret.expose(),
                issued.token_id,
                user,
                issued.user_id,
                role.as_str(),
                scopes.join(", "),
            );
            let json = ApiTokenIssued {
                token_id: issued.token_id.clone(),
                token: issued.secret.expose().to_owned(),
                user_id: issued.user_id.clone(),
                user,
                role: role.as_str().to_owned(),
                scopes,
                expires_at: issued.expires_at.map(|at| at.0),
            };
            Ok(output(&json, text))
        }
        AdminAction::RevokeToken { token_id, reason } => {
            registry
                .revoke_api_token(&token_id, &reason)
                .await
                .map_err(|err| api_error(&err))?;
            let text = format!("revoked {token_id}");
            Ok(output(&ApiTokenRevoked { token_id }, text))
        }
        AdminAction::AddSite { site_id, name } => {
            registry
                .add_site(&site_id, &name)
                .await
                .map_err(|err| api_error(&err))?;
            let text = format!("added site {site_id} ({name})");
            Ok(output(&SiteAdded { site_id, name }, text))
        }
        AdminAction::Controllers => {
            let all = registry
                .controllers(Decider::Console)
                .await
                .map_err(|err| api_error(&err))?;
            let controllers: Vec<_> = all
                .iter()
                .map(|one| ControllerInfo {
                    controller_id: one.controller_id.clone(),
                    who: one.who.clone(),
                    machine: one.machine.clone(),
                    status: one.status.as_str().to_owned(),
                    code: one.code.clone(),
                    created_at: one.created_at.0,
                })
                .collect();
            let mut text = String::new();
            for one in &controllers {
                let _ = writeln!(
                    text,
                    "{}  {:<8}  {}  {} on {}",
                    one.controller_id, one.status, one.code, one.who, one.machine
                );
            }
            if text.is_empty() {
                text.push_str("No controller has asked to join.");
            }
            Ok(output(
                &ControllerList { controllers },
                text.trim_end().to_owned(),
            ))
        }
        AdminAction::ApproveController {
            controller_id,
            reason,
        } => {
            registry
                .approve_controller(Decider::Console, &controller_id, &reason)
                .await
                .map_err(|err| api_error(&err))?;
            let text = format!("approved {controller_id}");
            let status = "active".to_owned();
            Ok(output(
                &ControllerChanged {
                    controller_id,
                    status,
                },
                text,
            ))
        }
        AdminAction::RemoveController {
            controller_id,
            reason,
        } => {
            registry
                .remove_controller(Decider::Console, &controller_id, &reason)
                .await
                .map_err(|err| api_error(&err))?;
            let text = format!("removed {controller_id}");
            let status = "removed".to_owned();
            Ok(output(
                &ControllerChanged {
                    controller_id,
                    status,
                },
                text,
            ))
        }
    }
}
