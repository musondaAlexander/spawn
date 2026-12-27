//! GUARD G5: node state machine (SPAWN.md §5, §7; PLAN.md §7).
//!
//! RELEASE-BLOCKING and OWNED BY THE USER (AGENT.md §3.1). Do not modify this
//! file, or loosen any rule in it, without the user's explicit sign-off.
//!
//! Exactly three transitions exist:
//!
//! ```text
//!   pending --approve--> active
//!   pending --deny-----> revoked
//!   active  --revoke---> revoked
//! ```
//!
//! Revoked is terminal. A revoked key is never admitted and never enrols
//! again. Re-enrolment needs a new key, which becomes a new pending node.
//! The rules hold in three layers: the pure transition function, the
//! registry service, and the database itself (a trigger).

#![allow(
    clippy::unwrap_used,
    reason = "guard test; a panic is the desired failure mode"
)]

use std::{sync::Arc, time::Duration};

use spawn_orch_kernel::{Db, EventBus, ManualClock, Timestamp};
use spawn_orch_registry::{
    Approval, Connect, EnrollRefused, Enrolment, IssueApiToken, NewEnrollToken, NodeEvent,
    NodeStatus, Prefill, Principal, Refusal, Registry, RegistryError, Role, Scope, Secret,
};

/// The complete set of legal transitions. Anything not listed is illegal.
const ALLOWED: &[(NodeStatus, NodeEvent, NodeStatus)] = &[
    (NodeStatus::Pending, NodeEvent::Approve, NodeStatus::Active),
    (NodeStatus::Pending, NodeEvent::Deny, NodeStatus::Revoked),
    (NodeStatus::Active, NodeEvent::Revoke, NodeStatus::Revoked),
];

struct Fixture {
    _dir: tempfile::TempDir,
    db: Db,
    registry: Registry,
    admin: Principal,
    next_key: u8,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
        db.migrate([
            spawn_orch_audit::migrator(),
            spawn_orch_registry::migrator(),
        ])
        .await
        .unwrap();
        let clock = Arc::new(ManualClock::new(Timestamp(1_765_065_600)));
        let registry = Registry::new(db.clone(), clock, EventBus::new());
        let issued = registry
            .issue_api_token(IssueApiToken {
                user: "g5-admin".into(),
                role: Role::Admin,
                scopes: Some(vec![
                    Scope::NodeRead,
                    Scope::NodeEnroll,
                    Scope::NodeApprove,
                    Scope::NodeRevoke,
                ]),
                ttl: None,
            })
            .await
            .unwrap();
        let admin = registry.authenticate(issued.secret.expose()).await.unwrap();
        Self {
            _dir: dir,
            db,
            registry,
            admin,
            next_key: 1,
        }
    }

    fn new_key(&mut self) -> [u8; 32] {
        self.next_key += 1;
        [self.next_key; 32]
    }

    async fn token(&self, prefilled: bool) -> Secret {
        let prefill = prefilled.then(|| Prefill {
            display_name: "G5 TEST LAPTOP".into(),
            alias: None,
            owner: None,
            role: None,
            site_id: None,
            device_type: "laptop".into(),
            purpose: "dev".into(),
            tags: Default::default(),
        });
        self.registry
            .create_enroll_token(
                &self.admin,
                NewEnrollToken {
                    ttl: Duration::from_secs(3600),
                    prefill,
                    reason: None,
                },
            )
            .await
            .unwrap()
            .secret
    }

    async fn enrol_with(&self, key: [u8; 32], token: Secret) -> Result<String, EnrollRefused> {
        self.registry
            .enroll(Enrolment {
                token,
                public_key: key,
                hw_fp: [0xAA; 32],
                hostname: "g5-host".into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                agent_ver: "0.1.0".into(),
            })
            .await
            .map(|enrolled| enrolled.node_id)
    }

    /// Enrols a fresh key; `prefilled` → active, otherwise pending.
    async fn enrol(&mut self, prefilled: bool) -> (String, [u8; 32]) {
        let key = self.new_key();
        let token = self.token(prefilled).await;
        (self.enrol_with(key, token).await.unwrap(), key)
    }

    async fn status(&self, node_id: &str) -> NodeStatus {
        let status: String = sqlx::query_scalar("SELECT status FROM nodes WHERE node_id = ?")
            .bind(node_id)
            .fetch_one(self.db.reader())
            .await
            .unwrap();
        status.parse().unwrap()
    }

    async fn audit_rows(&self) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM audit")
            .fetch_one(self.db.reader())
            .await
            .unwrap()
    }

    async fn node_rows(&self) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM nodes")
            .fetch_one(self.db.reader())
            .await
            .unwrap()
    }

    async fn apply(&self, node_id: &str, event: NodeEvent) -> Result<(), RegistryError> {
        match event {
            NodeEvent::Approve => self
                .registry
                .approve(
                    &self.admin,
                    node_id,
                    Approval {
                        display_name: "G5 APPROVED".into(),
                        alias: None,
                        owner: None,
                        role: None,
                        site_id: None,
                        device_type: "laptop".into(),
                        purpose: "dev".into(),
                        tags: Default::default(),
                        reason: "g5 test".into(),
                    },
                )
                .await
                .map(drop),
            NodeEvent::Deny => self.registry.deny(&self.admin, node_id, "g5 test").await,
            NodeEvent::Revoke => self.registry.revoke(&self.admin, node_id, "g5 test").await,
        }
    }

    async fn admit(&self, key: [u8; 32]) -> Result<String, Refusal> {
        self.registry
            .admit(
                &key,
                &Connect {
                    hw_fp: [0xAA; 32],
                    os: "linux".into(),
                    arch: "x86_64".into(),
                    agent_ver: "0.1.0".into(),
                },
            )
            .await
            .map(|admitted| admitted.node_id)
    }
}

#[test]
fn the_transition_function_allows_exactly_the_listed_transitions() {
    for from in NodeStatus::ALL {
        for event in NodeEvent::ALL {
            let expected = ALLOWED
                .iter()
                .find(|(f, e, _)| *f == from && *e == event)
                .map(|(_, _, to)| *to);
            assert_eq!(
                from.apply(event).ok(),
                expected,
                "GUARD G5: {from:?} --{event:?}--> must be {expected:?}"
            );
        }
    }
}

#[test]
fn revoked_is_terminal() {
    for event in NodeEvent::ALL {
        assert!(
            NodeStatus::Revoked.apply(event).is_err(),
            "GUARD G5: revoked --{event:?}--> must be impossible"
        );
    }
}

/// Every illegal (status, event) pair is refused by the service, and neither
/// the node nor the audit log changes.
#[tokio::test]
async fn the_registry_refuses_illegal_transitions_without_side_effects() {
    let mut fx = Fixture::new().await;
    for from in NodeStatus::ALL {
        for event in NodeEvent::ALL {
            if ALLOWED.iter().any(|(f, e, _)| *f == from && *e == event) {
                continue;
            }
            let (node, _) = fx.enrol(from == NodeStatus::Active).await;
            if from == NodeStatus::Revoked {
                fx.apply(&node, NodeEvent::Deny).await.unwrap();
            }
            assert_eq!(fx.status(&node).await, from);

            let audit_before = fx.audit_rows().await;
            let result = fx.apply(&node, event).await;
            assert!(
                matches!(result, Err(RegistryError::InvalidTransition(_))),
                "GUARD G5: {from:?} --{event:?}--> was not refused: {result:?}"
            );
            assert_eq!(fx.status(&node).await, from, "GUARD G5: status changed");
            assert_eq!(
                fx.audit_rows().await,
                audit_before,
                "GUARD G5: a refused transition wrote an audit row"
            );
        }
    }
}

/// Every legal transition works through the service and is audited.
#[tokio::test]
async fn the_registry_performs_legal_transitions_and_audits_them() {
    let mut fx = Fixture::new().await;
    for (from, event, to) in ALLOWED {
        let (node, _) = fx.enrol(*from == NodeStatus::Active).await;
        assert_eq!(fx.status(&node).await, *from);
        let audit_before = fx.audit_rows().await;
        fx.apply(&node, *event).await.unwrap();
        assert_eq!(fx.status(&node).await, *to);
        assert_eq!(fx.audit_rows().await, audit_before + 1);
    }
}

/// The database refuses illegal status changes even from raw SQL.
#[tokio::test]
async fn the_database_refuses_illegal_status_changes() {
    let mut fx = Fixture::new().await;
    let (active, _) = fx.enrol(true).await;
    let (revoked, _) = fx.enrol(false).await;
    fx.apply(&revoked, NodeEvent::Deny).await.unwrap();

    for (node, to) in [
        (&revoked, "active"),
        (&revoked, "pending"),
        (&active, "pending"),
        (&active, "unknown"),
    ] {
        let result = sqlx::query("UPDATE nodes SET status = ? WHERE node_id = ?")
            .bind(to)
            .bind(node)
            .execute(fx.db.writer())
            .await;
        assert!(result.is_err(), "GUARD G5: SQL moved {node} to {to}");
    }
}

/// Only active nodes are admitted; revoked ones are told so.
#[tokio::test]
async fn admission_follows_the_node_status() {
    let mut fx = Fixture::new().await;
    let unknown = fx.new_key();
    assert_eq!(fx.admit(unknown).await, Err(Refusal::NotEnrolled));

    let (pending, pending_key) = fx.enrol(false).await;
    assert_eq!(fx.admit(pending_key).await, Err(Refusal::NotEnrolled));

    let (active, active_key) = fx.enrol(true).await;
    assert_eq!(fx.admit(active_key).await, Ok(active.clone()));

    fx.apply(&active, NodeEvent::Revoke).await.unwrap();
    assert_eq!(fx.admit(active_key).await, Err(Refusal::Revoked));

    fx.apply(&pending, NodeEvent::Deny).await.unwrap();
    assert_eq!(fx.admit(pending_key).await, Err(Refusal::Revoked));
}

/// A key that belongs to any node, revoked included, cannot enrol again, and
/// the refused attempt does not consume the token.
#[tokio::test]
async fn a_known_or_revoked_key_never_enrols_again() {
    let mut fx = Fixture::new().await;
    let (active, active_key) = fx.enrol(true).await;
    let (revoked, revoked_key) = fx.enrol(true).await;
    fx.apply(&revoked, NodeEvent::Revoke).await.unwrap();
    let nodes_before = fx.node_rows().await;

    for key in [active_key, revoked_key] {
        let token = fx.token(false).await;
        let retry = Secret::new(token.expose().to_owned());
        assert_eq!(
            fx.enrol_with(key, token).await,
            Err(EnrollRefused::KeyInUse),
            "GUARD G5: an enrolled key enrolled again"
        );
        // The token is still valid for a genuinely new key.
        let fresh = fx.new_key();
        fx.enrol_with(fresh, retry).await.unwrap();
    }
    assert_eq!(fx.node_rows().await, nodes_before + 2);
    assert_eq!(fx.status(&active).await, NodeStatus::Active);
    assert_eq!(fx.status(&revoked).await, NodeStatus::Revoked);
}

/// Re-enrolling after revocation (with a new key) creates a new pending
/// node; the revoked node stays revoked.
#[tokio::test]
async fn re_enrolment_creates_a_new_pending_node() {
    let mut fx = Fixture::new().await;
    let (old, _) = fx.enrol(true).await;
    fx.apply(&old, NodeEvent::Revoke).await.unwrap();

    let (new, _) = fx.enrol(false).await;
    assert_ne!(new, old);
    assert_eq!(fx.status(&new).await, NodeStatus::Pending);
    assert_eq!(fx.status(&old).await, NodeStatus::Revoked);
}
