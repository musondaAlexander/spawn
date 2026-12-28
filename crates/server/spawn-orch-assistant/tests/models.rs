//! Who may set up models, and that their keys stay where they are.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::sync::Arc;

use spawn_orch_assistant::{AddressError, Key, Models, ModelsError, NewModel, migrator};
use spawn_orch_audit::rows_after;
use spawn_orch_kernel::{Db, EventBus, ManualClock, Timestamp};
use spawn_orch_registry::{IssueApiToken, Principal, Registry, Role, Scope};

const KEY: &str = "sk-very-secret-4711";

async fn user(
    registry: &Registry,
    name: &str,
    role: Role,
    scopes: Option<Vec<Scope>>,
) -> Principal {
    let issued = registry
        .issue_api_token(IssueApiToken {
            user: name.into(),
            role,
            scopes,
            ttl: None,
        })
        .await
        .unwrap();
    registry.authenticate(issued.secret.expose()).await.unwrap()
}

fn local(name: &str) -> NewModel<'_> {
    NewModel {
        name,
        address: "http://127.0.0.1:8080",
        model: "",
        key: None,
    }
}

#[tokio::test]
async fn models_are_set_up_by_administrators_and_keys_stay_hidden() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
    db.migrate([
        spawn_orch_audit::migrator(),
        spawn_orch_registry::migrator(),
        migrator(),
    ])
    .await
    .unwrap();
    let clock = Arc::new(ManualClock::new(Timestamp(1_800_000_000)));
    let registry = Registry::new(db.clone(), clock.clone(), EventBus::new());
    let models = Models::new(db.clone(), clock);
    let admin = user(&registry, "alex", Role::Admin, Some(Scope::ALL.to_vec())).await;
    let tech = user(&registry, "grace", Role::Technician, None).await;
    let viewer = user(&registry, "vera", Role::Viewer, None).await;

    let refused = models.add(&tech, local("Mine")).await;
    assert!(matches!(
        refused,
        Err(ModelsError::Forbidden(Scope::NodeApprove))
    ));
    let qwen = models
        .add(&admin, local(" Qwen on this computer "))
        .await
        .unwrap();
    let far = NewModel {
        name: "Far away",
        address: "https://api.example.com/v1",
        model: "big-1",
        key: Key::new(KEY),
    };
    let far = models.add(&admin, far).await.unwrap();
    assert!(matches!(
        models.add(&admin, local("QWEN on this computer")).await,
        Err(ModelsError::Name)
    ));
    assert!(matches!(
        models.add(&admin, local(" ")).await,
        Err(ModelsError::Name)
    ));
    let open = NewModel {
        address: "http://10.0.0.5:8080",
        ..local("LAN")
    };
    assert!(matches!(
        models.add(&admin, open).await,
        Err(ModelsError::Address(AddressError::Unprotected))
    ));

    // Those who may run commands may use them; viewers may not.
    let list = models.list(&tech).await.unwrap();
    assert_eq!(list, [far.clone(), qwen.clone()]);
    assert!(list[0].has_key && !list[1].has_key);
    assert!(matches!(
        models.list(&viewer).await,
        Err(ModelsError::Forbidden(_))
    ));
    assert!(matches!(
        models.open(&viewer, &far.model_id).await,
        Err(ModelsError::Forbidden(_))
    ));
    let (saved, api) = models.open(&tech, &far.model_id).await.unwrap();
    assert_eq!(saved, far);

    // Removing one takes its key out of the database too.
    assert!(matches!(
        models.remove(&tech, &far.model_id).await,
        Err(ModelsError::Forbidden(_))
    ));
    models.remove(&admin, &far.model_id).await.unwrap();
    assert!(matches!(
        models.remove(&admin, &far.model_id).await,
        Err(ModelsError::NotFound)
    ));
    assert_eq!(models.list(&admin).await.unwrap(), [qwen]);

    let rows = rows_after(db.reader(), 0, 100).await.unwrap();
    let ours: Vec<_> = rows
        .iter()
        .filter(|row| row.action.starts_with("assistant."))
        .map(|row| (row.action.as_str(), row.actor.as_str()))
        .collect();
    let alex = admin.user_id();
    assert_eq!(
        ours,
        [
            ("assistant.model_add", alex),
            ("assistant.model_add", alex),
            ("assistant.model_remove", alex),
        ]
    );
    let everything = format!("{rows:?} {list:?} {saved:?} {api:?}");
    assert!(!everything.contains(KEY), "a key is never shown");
}
