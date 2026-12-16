//! Node lifecycle and authorisation vocabulary. These encode behaviour, so
//! they are code, not data (DECISIONS: lookup tables).

use std::{fmt, str::FromStr};

/// A node's lifecycle state (guard G5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeStatus {
    /// Enrolled with a generic token; waits for an admin.
    Pending,
    /// Approved; admitted to connect.
    Active,
    /// Denied or revoked. Terminal.
    Revoked,
}

/// Something done to a node's lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeEvent {
    /// An admin approves a pending node.
    Approve,
    /// An admin turns a pending node away.
    Deny,
    /// An admin revokes an active node.
    Revoke,
}

/// The transition is not allowed from the node's current state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("cannot {event} a {from} node")]
pub struct InvalidTransition {
    /// Current state.
    pub from: NodeStatus,
    /// Refused event.
    pub event: NodeEvent,
}

impl NodeStatus {
    /// Every state.
    pub const ALL: [Self; 3] = [Self::Pending, Self::Active, Self::Revoked];

    /// The state after `event`. Exactly three transitions exist:
    /// pending→active (approve), pending→revoked (deny), active→revoked (revoke).
    ///
    /// # Errors
    /// [`InvalidTransition`] for every other combination.
    pub const fn apply(self, event: NodeEvent) -> Result<Self, InvalidTransition> {
        match (self, event) {
            (Self::Pending, NodeEvent::Approve) => Ok(Self::Active),
            (Self::Pending, NodeEvent::Deny) | (Self::Active, NodeEvent::Revoke) => {
                Ok(Self::Revoked)
            }
            (from, event) => Err(InvalidTransition { from, event }),
        }
    }

    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Revoked => "revoked",
        }
    }
}

impl NodeEvent {
    /// Every event.
    pub const ALL: [Self; 3] = [Self::Approve, Self::Deny, Self::Revoke];
}

impl fmt::Display for NodeStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Display for NodeEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Approve => "approve",
            Self::Deny => "deny",
            Self::Revoke => "revoke",
        })
    }
}

/// An unknown stored name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown value")]
pub struct UnknownValue;

impl FromStr for NodeStatus {
    type Err = UnknownValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == s)
            .ok_or(UnknownValue)
    }
}

/// What an API token may do. The string forms (`node:read`, …) are part of
/// the external contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Scope {
    /// List and inspect nodes.
    NodeRead,
    /// Create enrolment tokens (generic ones; pre-filled also need approve).
    NodeEnroll,
    /// Approve or deny pending nodes. Human-only.
    NodeApprove,
    /// Revoke active nodes. Human-only.
    NodeRevoke,
    /// Run commands on active nodes (S4). Until the policy engine (S9/S10)
    /// any command is allowed, as SYSTEM/root, and every run is audited.
    NodeExec,
    /// Read job history and the full output of jobs (MVP backbone). Commands
    /// and output can contain passwords, so viewers never hold it.
    JobRead,
}

impl Scope {
    /// Every scope.
    pub const ALL: [Self; 6] = [
        Self::NodeRead,
        Self::NodeEnroll,
        Self::NodeApprove,
        Self::NodeRevoke,
        Self::NodeExec,
        Self::JobRead,
    ];

    /// The contract name, e.g. `node:read`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NodeRead => "node:read",
            Self::NodeEnroll => "node:enroll",
            Self::NodeApprove => "node:approve",
            Self::NodeRevoke => "node:revoke",
            Self::NodeExec => "node:exec",
            Self::JobRead => "job:read",
        }
    }

    /// Human-only scopes are never granted by default (PLAN.md C7), so the
    /// credential Claude uses can never hold them unless a human asked.
    #[must_use]
    pub const fn human_only(self) -> bool {
        matches!(self, Self::NodeApprove | Self::NodeRevoke)
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Scope {
    type Err = UnknownValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|scope| scope.as_str() == s)
            .ok_or(UnknownValue)
    }
}

/// A user's role: the ceiling on the scopes their tokens can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// Everything, including the human-only scopes on request.
    Admin,
    /// Day-to-day work (and Claude Code's credential): read nodes, create
    /// generic enrolment tokens, run commands and read their output.
    Technician,
    /// Read only.
    Viewer,
}

impl Role {
    /// Every role.
    pub const ALL: [Self; 3] = [Self::Admin, Self::Technician, Self::Viewer];

    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Technician => "technician",
            Self::Viewer => "viewer",
        }
    }

    /// Whether a token of a user with this role may hold `scope`.
    #[must_use]
    pub const fn allows(self, scope: Scope) -> bool {
        match self {
            Self::Admin => true,
            Self::Technician => matches!(
                scope,
                Scope::NodeRead | Scope::NodeEnroll | Scope::NodeExec | Scope::JobRead
            ),
            Self::Viewer => matches!(scope, Scope::NodeRead),
        }
    }

    /// Scopes a token gets when none are requested: everything the role
    /// allows except the human-only scopes.
    #[must_use]
    pub fn default_scopes(self) -> Vec<Scope> {
        Scope::ALL
            .into_iter()
            .filter(|scope| self.allows(*scope) && !scope.human_only())
            .collect()
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Role {
    type Err = UnknownValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|role| role.as_str() == s)
            .ok_or(UnknownValue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for status in NodeStatus::ALL {
            assert_eq!(status.as_str().parse(), Ok(status));
        }
        for scope in Scope::ALL {
            assert_eq!(scope.as_str().parse(), Ok(scope));
        }
        for role in Role::ALL {
            assert_eq!(role.as_str().parse(), Ok(role));
        }
        assert!("root".parse::<Role>().is_err());
    }

    #[test]
    fn default_scopes_never_include_human_only_ones() {
        assert_eq!(Role::Viewer.default_scopes(), [Scope::NodeRead]);
        let working = [
            Scope::NodeRead,
            Scope::NodeEnroll,
            Scope::NodeExec,
            Scope::JobRead,
        ];
        assert_eq!(Role::Technician.default_scopes(), working);
        assert_eq!(Role::Admin.default_scopes(), working);
        assert!(!Role::Viewer.allows(Scope::JobRead));
    }
}
