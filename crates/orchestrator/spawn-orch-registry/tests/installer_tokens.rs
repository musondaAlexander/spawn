//! Multi-use installer tokens (node setup files): limits, pending-only
//! enrolment, authorisation, and the database's own checks.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{sync::Arc, time::Duration};

use spawn_orch_kernel::{Db, EventBus, ManualClock, Timestamp};
use spawn_orch_registry::{
    EnrollRefused, Enrolment, IssueApiToken, NewInstallerToken, NodeStatus, Principal, Registry,
    RegistryError, Role, Scope, Secret,
};

struct Fixture {
    _dir: tempfile::TempDir,
    db: Db,
    clock: ManualClock,
    registry: Registry,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
    db.migrate([
        spawn_orch_audit::migrator(),
        spawn_orch_registry::migrator(),
    ])
    .await
    .unwrap();
    let clock = ManualClock::new(Timestamp(1_765_065_600));
    let registry = Registry::new(db.clone(), Arc::new(clock.clone()), EventBus::new());
    Fixture {
        _dir: dir,
        db,
        clock,
        registry,
    }
}

async fn principal(registry: &Registry, user: &str, role: Role) -> Principal {
    let issued = registry
        .issue_api_token(IssueApiToken {
            user: user.into(),
            role,
            scopes: None,
            ttl: None,
        })
        .await
        .unwrap();
    registry.authenticate(issued.secret.expose()).await.unwrap()
}

fn enrolment(token: &str, key: u8) -> Enrolment {
    Enrolment {
        token: Secret::new(token.to_owned()),
        public_key: [key; 32],
        hw_fp: [0; 32],
        hostname: format!("node-{key}"),
        os: "windows".into(),
        arch: "x86_64".into(),
        agent_ver: "0.1.0".into(),
    }
}

#[tokio::test]
async fn an_installer_token_enrols_up_to_its_limit_and_only_as_pending() {
    let f = fixture().await;
    let tech = principal(&f.registry, "tech", Role::Technician).await;
    let issued = f
        .registry
        .create_installer_token(
            &tech,
            NewInstallerToken {
                ttl: Duration::from_secs(3600),
                max_uses: 2,
                reason: Some("node setup file".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(issued.max_uses, 2);
    assert!(!issued.prefilled);
    let token = issued.secret.expose().to_owned();

    for key in [1, 2] {
        let enrolled = f.registry.enroll(enrolment(&token, key)).await.unwrap();
        assert_eq!(enrolled.status, NodeStatus::Pending);
    }
    assert_eq!(
        f.registry.enroll(enrolment(&token, 3)).await,
        Err(EnrollRefused::Token),
        "a third node must be refused"
    );

    let (uses, max): (i64, i64) =
        sqlx::query_as("SELECT uses, max_uses FROM enroll_tokens WHERE token_id = ?")
            .bind(&issued.token_id)
            .fetch_one(f.db.reader())
            .await
            .unwrap();
    assert_eq!((uses, max), (2, 2));
}

#[tokio::test]
async fn installer_tokens_expire_and_need_node_enroll() {
    let f = fixture().await;
    let tech = principal(&f.registry, "tech", Role::Technician).await;
    let viewer = principal(&f.registry, "viewer", Role::Viewer).await;
    let request = |max_uses, ttl| NewInstallerToken {
        ttl: Duration::from_secs(ttl),
        max_uses,
        reason: None,
    };

    assert!(matches!(
        f.registry
            .create_installer_token(&viewer, request(5, 3600))
            .await,
        Err(RegistryError::Forbidden(Scope::NodeEnroll))
    ));
    for (uses, ttl) in [(0, 3600), (1001, 3600), (5, 10), (5, 31 * 24 * 3600)] {
        assert!(
            matches!(
                f.registry
                    .create_installer_token(&tech, request(uses, ttl))
                    .await,
                Err(RegistryError::Validation(_))
            ),
            "max_uses {uses}, ttl {ttl}"
        );
    }

    let issued = f
        .registry
        .create_installer_token(&tech, request(5, 3600))
        .await
        .unwrap();
    f.clock.advance(Duration::from_secs(3601));
    assert_eq!(
        f.registry
            .enroll(enrolment(issued.secret.expose(), 9))
            .await,
        Err(EnrollRefused::Token)
    );
}

#[tokio::test]
async fn the_database_refuses_bad_limits() {
    let f = fixture().await;
    let tech = principal(&f.registry, "tech", Role::Technician).await;
    let issued = f
        .registry
        .create_installer_token(
            &tech,
            NewInstallerToken {
                ttl: Duration::from_secs(3600),
                max_uses: 3,
                reason: None,
            },
        )
        .await
        .unwrap();
    for sql in [
        "UPDATE enroll_tokens SET max_uses = 100 WHERE token_id = ?",
        "UPDATE enroll_tokens SET uses = 4 WHERE token_id = ?",
    ] {
        let result = sqlx::query(sql)
            .bind(&issued.token_id)
            .execute(f.db.writer())
            .await;
        assert!(result.is_err(), "{sql}");
    }
    // A multi-use token can never carry a pre-fill (which would skip approval).
    let insert = sqlx::query(
        "INSERT INTO enroll_tokens (token_id, token_hash, created_by, created_at, expires_at, \
         prefill_display_name, prefill_device_type, prefill_purpose, max_uses) \
         VALUES ('e_x', zeroblob(32), ?, 0, 1, 'X', 'laptop', 'dev', 2)",
    )
    .bind(tech.user_id())
    .execute(f.db.writer())
    .await;
    assert!(insert.is_err());
}
