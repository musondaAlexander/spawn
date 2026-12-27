//! Who may do what with tickets, their states, and what is recorded.
//!
//! Draft for the user's review: the ticket part of guard G8 (invalid
//! transitions are rejected).

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{sync::Arc, time::Duration};

use spawn_orch_kernel::{Db, EventBus, ManualClock, Timestamp};
use spawn_orch_registry::{Adoption, IssueApiToken, Principal, Registry, Role, Scope};
use spawn_orch_tickets::{MAX_TEXT, Status, TicketError, Tickets};

struct World {
    _dir: tempfile::TempDir,
    db: Db,
    clock: ManualClock,
    registry: Registry,
    tickets: Tickets,
    nodes: [String; 2],
}

impl World {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
        db.migrate([
            spawn_orch_audit::migrator(),
            spawn_orch_registry::migrator(),
            spawn_orch_tickets::migrator(),
        ])
        .await
        .unwrap();
        let clock = ManualClock::new(Timestamp(1_800_000_000));
        let events = EventBus::new();
        let registry = Registry::new(db.clone(), Arc::new(clock.clone()), events.clone());
        let tickets = Tickets::new(db.clone(), Arc::new(clock.clone()), events);
        let admin = user(&registry, "alex", Role::Admin, Some(Scope::ALL.to_vec())).await;
        let mut nodes = [String::new(), String::new()];
        for (key, node) in (1_u8..).zip(nodes.iter_mut()) {
            let computer = Adoption {
                public_key: [key; 32],
                hw_fp: [0; 32],
                hostname: format!("PC-{key}"),
                os: "windows".into(),
                arch: "x86_64".into(),
                agent_ver: "0".into(),
            };
            *node = registry.adopt(&admin, computer).await.unwrap().node_id;
        }
        Self {
            _dir: dir,
            db,
            clock,
            registry,
            tickets,
            nodes,
        }
    }

    async fn tech(&self, name: &str) -> Principal {
        user(&self.registry, name, Role::Technician, None).await
    }

    async fn audited(&self) -> Vec<(String, String)> {
        sqlx::query_as("SELECT action, detail FROM audit WHERE action LIKE 'ticket.%' ORDER BY seq")
            .fetch_all(self.db.reader())
            .await
            .unwrap()
    }
}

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

#[tokio::test]
async fn a_conversation_from_asking_to_solved() {
    let world = World::new().await;
    let (one, two) = (&world.nodes[0], &world.nodes[1]);
    let grace = world.tech("grace").await;
    world
        .tickets
        .say(one, " Nothing prints \r\n at all ")
        .await
        .unwrap();
    world.tickets.say(two, "No sound").await.unwrap();

    let list = world.tickets.list(&grace).await.unwrap();
    assert_eq!(list.len(), 2);
    let ticket = &list[0];
    assert_eq!((ticket.number, &ticket.node_id), (1, one));
    assert_eq!((ticket.status, ticket.waiting), (Status::Open, true));
    assert_eq!(ticket.about, "Nothing prints \n at all");
    assert_eq!(world.tickets.open_count(&grace).await.unwrap(), Some(2));

    // Whoever answers first takes it; more from the person joins it.
    let id = ticket.ticket_id.clone();
    world.tickets.reply(&grace, &id, "Is it on?").await.unwrap();
    world.tickets.say(one, "Yes").await.unwrap();
    let (ticket, messages) = world.tickets.get(&grace, &id).await.unwrap();
    assert_eq!(ticket.status, Status::InProgress);
    assert_eq!(ticket.taken_by.as_deref(), Some(grace.user_id()));
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[1].user_id.as_deref(), Some(grace.user_id()));
    // A colleague can take it over.
    let james = world.tech("james").await;
    world.tickets.take(&james, &id).await.unwrap();
    let ticket = world.tickets.get(&james, &id).await.unwrap().0;
    assert_eq!(ticket.taken_by.as_deref(), Some(james.user_id()));

    // Each computer sees its own, and only its own.
    let mine = world.tickets.of_node(one).await.unwrap();
    assert_eq!((mine.len(), mine[0].1.len()), (1, 3));
    assert_eq!(
        world.tickets.of_node(two).await.unwrap()[0].1[0].text,
        "No sound"
    );

    // Solved by the person; what they write next is a new ticket.
    world.tickets.solved(one).await.unwrap();
    assert!(matches!(
        world.tickets.solved(one).await,
        Err(TicketError::Closed)
    ));
    let closed = world.tickets.get(&grace, &id).await.unwrap().0;
    assert_eq!(
        (closed.status, closed.closed_by),
        (Status::Closed, Some(one.clone()))
    );
    world.tickets.say(one, "Again").await.unwrap();
    assert_eq!(world.tickets.of_node(one).await.unwrap()[0].0.number, 3);

    // Everything is on record, without what people wrote.
    let audit = world.audited().await;
    let actions: Vec<&str> = audit.iter().map(|(action, _)| action.as_str()).collect();
    assert_eq!(
        actions,
        [
            "ticket.open",
            "ticket.open",
            "ticket.take",
            "ticket.reply",
            "ticket.reply",
            "ticket.take",
            "ticket.close",
            "ticket.open",
        ]
    );
    assert!(audit.iter().all(|(_, detail)| !detail.contains("print")));
}

#[tokio::test]
async fn closed_is_final_in_the_code_and_in_the_database() {
    for from in Status::ALL {
        for to in Status::ALL {
            let allowed = matches!(
                (from, to),
                (Status::Open, Status::InProgress | Status::Closed)
                    | (Status::InProgress, Status::Closed)
            );
            assert_eq!(from.may_become(to), allowed, "{from:?} to {to:?}");
        }
    }
    let world = World::new().await;
    let grace = world.tech("grace").await;
    world.tickets.say(&world.nodes[0], "Help").await.unwrap();
    let id = world.tickets.list(&grace).await.unwrap()[0]
        .ticket_id
        .clone();
    world.tickets.close(&grace, &id).await.unwrap();
    for result in [
        world.tickets.close(&grace, &id).await.map(drop),
        world.tickets.take(&grace, &id).await,
        world.tickets.reply(&grace, &id, "Hello?").await.map(drop),
    ] {
        assert!(matches!(result, Err(TicketError::Closed)));
    }
    assert!(matches!(
        world.tickets.take(&grace, "k_nothing").await,
        Err(TicketError::NotFound)
    ));
    for status in ["open", "in_progress"] {
        let forced = sqlx::query(
            "UPDATE tickets SET status = ?, closed_at = NULL, closed_by = NULL, taken_by = \
             (SELECT user_id FROM users LIMIT 1)",
        )
        .bind(status)
        .execute(world.db.writer())
        .await;
        assert!(forced.is_err(), "{status}");
    }
}

#[tokio::test]
async fn viewers_see_nothing_and_change_nothing() {
    let world = World::new().await;
    world
        .tickets
        .say(&world.nodes[0], "My password is x")
        .await
        .unwrap();
    let grace = world.tech("grace").await;
    let id = world.tickets.list(&grace).await.unwrap()[0]
        .ticket_id
        .clone();
    let viewer = user(&world.registry, "viewer", Role::Viewer, None).await;
    let reader = Some(vec![Scope::JobRead]);
    let reader = user(&world.registry, "reader", Role::Technician, reader).await;
    assert_eq!(world.tickets.open_count(&viewer).await.unwrap(), None);
    assert!(matches!(
        world.tickets.list(&viewer).await,
        Err(TicketError::Forbidden(_))
    ));
    assert!(matches!(
        world.tickets.get(&viewer, &id).await,
        Err(TicketError::Forbidden(_))
    ));
    for by in [&viewer, &reader] {
        for result in [
            world.tickets.take(by, &id).await,
            world.tickets.reply(by, &id, "x").await.map(drop),
            world.tickets.close(by, &id).await.map(drop),
        ] {
            assert!(matches!(
                result,
                Err(TicketError::Forbidden(Scope::NodeExec))
            ));
        }
    }
    assert_eq!(world.audited().await.len(), 1, "only the opening");
}

#[tokio::test]
async fn messages_have_limits() {
    let world = World::new().await;
    let node = &world.nodes[0];
    for bad in [
        "",
        " \n\t ",
        "\u{202E}\u{200B}\u{7}",
        &"x".repeat(MAX_TEXT + 1),
    ] {
        assert!(matches!(
            world.tickets.say(node, bad).await,
            Err(TicketError::Text)
        ));
    }
    world.tickets.say(node, "abc\u{202E}gpj.exe").await.unwrap();
    assert_eq!(
        world.tickets.of_node(node).await.unwrap()[0].1[0].text,
        "abcgpj.exe"
    );
    for _ in 1..10 {
        world
            .tickets
            .say(node, &"é".repeat(MAX_TEXT))
            .await
            .unwrap();
    }
    assert!(matches!(
        world.tickets.say(node, "more").await,
        Err(TicketError::TooMany)
    ));
    // Another computer is not held back, and a minute later nor is this one.
    world.tickets.say(&world.nodes[1], "hello").await.unwrap();
    world.clock.advance(Duration::from_secs(61));
    world.tickets.say(node, "more").await.unwrap();
}

#[tokio::test]
async fn a_ticket_is_found_by_its_number_and_by_nothing_like_it() {
    let world = World::new().await;
    let grace = world.tech("grace").await;
    for node in &world.nodes {
        world.tickets.say(node, "Help").await.unwrap();
    }
    for name in ["2", "#2"] {
        let (ticket, _) = world.tickets.get(&grace, name).await.unwrap();
        assert_eq!((ticket.number, &ticket.node_id), (2, &world.nodes[1]));
    }
    for name in ["", "0", "3", "2x", "2 ", "-2", "k_2"] {
        assert!(
            matches!(
                world.tickets.get(&grace, name).await,
                Err(TicketError::NotFound)
            ),
            "{name:?}"
        );
    }
    let closed = world.tickets.close(&grace, "2").await.unwrap();
    assert_eq!((closed.number, closed.status), (2, Status::Closed));
    let still = world.tickets.get(&grace, "1").await.unwrap().0;
    assert_eq!(still.status, Status::Open);
}
