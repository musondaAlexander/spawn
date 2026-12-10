//! Registry errors. Messages name fields and never echo submitted values,
//! so they are safe to return to API clients (guard G3).

use spawn_orch_audit::AuditError;

use crate::{
    model::{InvalidTransition, Scope},
    resolve::Candidate,
};

/// A registry operation failed.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    /// The caller's token lacks the scope.
    #[error("this action needs the {0} scope")]
    Forbidden(Scope),
    /// The request is malformed. The message names the field, never its value.
    #[error("{0}")]
    Validation(String),
    /// No such node, token or user.
    #[error("not found")]
    NotFound,
    /// A node selector matched several nodes; it never guesses.
    #[error("several nodes match; use one of their ids or aliases")]
    Ambiguous(Vec<Candidate>),
    /// The node's state does not allow this action (guard G5).
    #[error(transparent)]
    InvalidTransition(#[from] InvalidTransition),
    /// The request conflicts with existing data (e.g. an alias in use).
    #[error("{0}")]
    Conflict(String),
    /// Storage failed. Details go to the log, not to clients.
    #[error("storage error")]
    Store(#[source] sqlx::Error),
    /// Writing the audit row failed, so the action was rolled back.
    #[error("audit error")]
    Audit(#[source] AuditError),
}

impl From<sqlx::Error> for RegistryError {
    fn from(err: sqlx::Error) -> Self {
        Self::Store(err)
    }
}

impl From<AuditError> for RegistryError {
    fn from(err: AuditError) -> Self {
        match err {
            AuditError::ReasonRequired { .. } => Self::Validation("reason is required".into()),
            AuditError::Query(err) => Self::Store(err),
            other => Self::Audit(other),
        }
    }
}

pub(crate) fn invalid(message: impl Into<String>) -> RegistryError {
    RegistryError::Validation(message.into())
}

/// Authentication failed. Deliberately says nothing about why.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// Missing, malformed, unknown, expired or revoked token.
    #[error("missing or invalid credentials")]
    Invalid,
    /// Storage failed.
    #[error("storage error")]
    Store(#[source] sqlx::Error),
}

/// Why an enrolment was refused. The agent learns only "refused" or
/// "unavailable"; which check failed is logged on the orchestrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EnrollRefused {
    /// The token is malformed, unknown, expired or already used.
    #[error("enrolment token is not valid")]
    Token,
    /// The public key already belongs to a node (revoked ones included).
    #[error("this key is already enrolled")]
    KeyInUse,
    /// The agent's details are malformed.
    #[error("enrolment details are not valid")]
    Invalid,
    /// Storage failed; retry later.
    #[error("enrolment is unavailable")]
    Unavailable,
}

/// Why a connecting key was not admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// Unknown key, or a node still waiting for approval.
    #[error("not enrolled or not yet approved")]
    NotEnrolled,
    /// The node was denied or revoked. Terminal.
    #[error("revoked")]
    Revoked,
    /// Storage failed; retry later.
    #[error("unavailable")]
    Unavailable,
}
