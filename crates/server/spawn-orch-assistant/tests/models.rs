//! Who may set up models, and that their keys stay where they are.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::sync::Arc;

use serde_json::json;
use spawn_orch_assistant::{
    Address, AddressError, Key, ModelError, Models, ModelsError, NewModel, PROVIDERS, migrator,
};
use spawn_orch_audit::rows_after;
use spawn_orch_kernel::{Db, EventBus, ManualClock, Timestamp};
use spawn_orch_registry::{IssueApiToken, Principal, Registry, Role, Scope};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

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

/// A provider that lists `models` to whoever has [`KEY`].
async fn provider(models: serde_json::Value) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
            let head = String::from_utf8(head).unwrap();
            let (status, body) = if !head.starts_with("GET /v1/models HTTP") {
                ("404 Not Found", String::new())
            } else if head.contains(&format!("Bearer {KEY}\r\n")) {
                ("200 OK", models.to_string())
            } else {
                ("401 Unauthorized", String::new())
            };
            let answer = format!("HTTP/1.1 {status}\r\nConnection: close\r\n\r\n{body}");
            stream.write_all(answer.as_bytes()).await.unwrap();
        }
    });
    address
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

#[test]
fn every_known_address_can_be_used() {
    for provider in PROVIDERS {
        for address in provider.addresses {
            let read = Address::parse(address).unwrap();
            assert_eq!(read.to_string(), *address);
            assert_eq!(read.is_here(), !provider.needs_key);
        }
    }
}

/// A key is enough: the provider says which models there are.
#[tokio::test]
async fn a_key_and_a_choice_are_enough() {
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
    let many = provider(json!({"data": [
        {"id": "big-1", "display_name": "Big One"},
        {"id": "maker/small-1"},
        {"id": "text-embedding-3"},
        {"id": "no-hands", "supported_parameters": ["temperature"]},
        {"id": "hands", "name": "Hands", "supported_parameters": ["tools"]},
    ]}))
    .await;

    // Nothing is saved until the provider takes the key.
    let refused = models.connect(&tech, "other", &many, Key::new(KEY)).await;
    assert!(matches!(refused, Err(ModelsError::Forbidden(_))));
    let refused = models.connect(&admin, "anthropic", "", None).await;
    assert!(matches!(refused, Err(ModelsError::NoKey)));
    let refused = models
        .connect(&admin, "other", &many, Key::new("sk-wrong"))
        .await;
    assert!(matches!(
        refused,
        Err(ModelsError::Unusable(ModelError::Key))
    ));
    let nothing = provider(json!({"data": [{"id": "whisper-1"}]})).await;
    let refused = models
        .connect(&admin, "other", &nothing, Key::new(KEY))
        .await;
    assert!(matches!(refused, Err(ModelsError::NoModels)));
    assert!(models.list(&admin).await.unwrap().is_empty());

    // Of several, a person chooses; until then it cannot be used.
    let saved = models
        .connect(&admin, "other", &many, Key::new(KEY))
        .await
        .unwrap();
    let id = saved.model_id;
    assert!(saved.model.is_empty() && saved.has_key);
    assert!(matches!(
        models.open(&tech, &id).await,
        Err(ModelsError::Unchosen)
    ));
    let (_, offers) = models.offers(&admin, &id).await.unwrap();
    let offers: Vec<_> = offers
        .iter()
        .map(|offer| (offer.id.as_str(), offer.name.as_str()))
        .collect();
    assert_eq!(
        offers,
        [
            ("big-1", "Big One"),
            ("maker/small-1", "small-1"),
            ("hands", "Hands"),
        ]
    );
    assert!(matches!(
        models.choose(&tech, &id, "big-1").await,
        Err(ModelsError::Forbidden(_))
    ));
    assert!(matches!(
        models.choose(&admin, &id, "made-up").await,
        Err(ModelsError::NotFound)
    ));
    models.choose(&admin, &id, "big-1").await.unwrap();
    let (saved, _) = models.open(&tech, &id).await.unwrap();
    assert_eq!((&*saved.name, &*saved.model), ("Big One", "big-1"));

    // The only one is taken at once, and names stay apart.
    let one = provider(json!({"data": [{"id": "D:\\models\\Big One.gguf"}]})).await;
    let saved = models
        .connect(&admin, "other", &one, Key::new(KEY))
        .await
        .unwrap();
    assert_eq!(saved.name, "Big One (2)");
    assert_eq!(saved.model, "D:\\models\\Big One.gguf");

    let rows = rows_after(db.reader(), 0, 100).await.unwrap();
    let ours: Vec<_> = rows
        .iter()
        .map(|row| row.action.as_str())
        .filter(|action| action.starts_with("assistant."))
        .collect();
    assert_eq!(
        ours,
        [
            "assistant.model_add",
            "assistant.model_choose",
            "assistant.model_add"
        ]
    );
    assert!(!format!("{rows:?}").contains(KEY));
}
