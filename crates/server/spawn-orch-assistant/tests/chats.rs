//! Conversations: saved, private to one person, one turn at a time, and
//! never running a command twice.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use spawn_orch_assistant::{
    Assistant, Chats, ChatsError, Cleared, Computer, Decision, Did, Entry, Hands, Models, NewModel,
    Part, Stop, Trying, View, WorkError,
};
use spawn_orch_kernel::{Db, EventBus, ManualClock, Timestamp};
use spawn_orch_registry::{IssueApiToken, Principal, Registry, Role, Scope};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// One computer, which writes down what ran.
#[derive(Default)]
struct OnePc(Mutex<Vec<String>>);

fn nothing<'a>() -> Trying<'a> {
    Box::pin(async { Ok(json!({})) })
}

impl Hands for OnePc {
    fn computers<'a>(&'a self, _: &'a Principal) -> Trying<'a, Vec<Computer>> {
        Box::pin(async {
            Ok(vec![Computer {
                node_id: "n_1".into(),
                name: "FRONT DESK".into(),
                alias: "front-desk".into(),
                os: "windows".into(),
                online: true,
            }])
        })
    }
    fn health<'a>(&'a self, _: &'a Principal, _: &'a str) -> Trying<'a> {
        nothing()
    }
    fn run<'a>(
        &'a self,
        _: &'a Principal,
        cleared: &'a Cleared,
        _: u32,
        _: &'a Stop,
    ) -> Trying<'a> {
        self.0.lock().unwrap().push(cleared.command().to_owned());
        Box::pin(async {
            Ok(json!({"job_id": "j_1", "status": "ok", "exit_code": 0, "last_lines": "done"}))
        })
    }
    fn output<'a>(&'a self, _: &'a Principal, _: &'a str, _: Part) -> Trying<'a> {
        nothing()
    }
    fn tickets<'a>(&'a self, _: &'a Principal) -> Trying<'a> {
        nothing()
    }
    fn ticket<'a>(&'a self, _: &'a Principal, _: i64) -> Trying<'a> {
        nothing()
    }
}

/// A model server that gives these answers in turn, then never answers.
async fn model(answers: Vec<Value>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let mut answers = answers.into_iter();
        let mut open = vec![];
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut raw = Vec::new();
            loop {
                let mut buffer = [0; 8192];
                let read = stream.read(&mut buffer).await.unwrap();
                raw.extend_from_slice(&buffer[..read]);
                let text = String::from_utf8_lossy(&raw).to_lowercase();
                let Some(end) = text.find("\r\n\r\n") else {
                    continue;
                };
                let length = text.split("content-length:").nth(1).unwrap();
                let length: usize = length.lines().next().unwrap().trim().parse().unwrap();
                if raw.len() >= end + 4 + length {
                    break;
                }
            }
            let Some(delta) = answers.next() else {
                open.push(stream);
                continue;
            };
            let chunk = json!({"choices": [{"delta": delta, "finish_reason": "stop"}]});
            let answer = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\ndata: {chunk}\n\ndata: [DONE]\n\n"
            );
            stream.write_all(answer.as_bytes()).await.unwrap();
        }
    });
    address
}

fn says(text: &str) -> Value {
    json!({ "content": text })
}

fn wants(command: &str) -> Value {
    let given = json!({"computer": "FRONT DESK", "command": command}).to_string();
    json!({"tool_calls": [
        {"index": 0, "id": "c", "function": {"name": "run_command", "arguments": given}}]})
}

struct World {
    _dir: tempfile::TempDir,
    db: Db,
    pc: Arc<OnePc>,
    chats: Chats,
    alex: Principal,
    grace: Principal,
    model: String,
}

fn chats(db: &Db, pc: &Arc<OnePc>) -> Chats {
    let clock = Arc::new(ManualClock::new(Timestamp(1_800_000_000)));
    let assistant = Assistant::new(pc.clone(), db.clone(), clock.clone());
    let models = Models::new(db.clone(), clock.clone());
    Chats::new(assistant, models, db.clone(), clock)
}

impl World {
    async fn new(answers: Vec<Value>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
        db.migrate([
            spawn_orch_audit::migrator(),
            spawn_orch_registry::migrator(),
            spawn_orch_assistant::migrator(),
        ])
        .await
        .unwrap();
        let clock = Arc::new(ManualClock::new(Timestamp(1_800_000_000)));
        let registry = Registry::new(db.clone(), clock, EventBus::new());
        let user = async |name: &str, role, scopes| {
            let new = IssueApiToken {
                user: name.into(),
                role,
                scopes,
                ttl: None,
            };
            let issued = registry.issue_api_token(new).await.unwrap();
            registry.authenticate(issued.secret.expose()).await.unwrap()
        };
        let alex = user("alex", Role::Admin, Some(Scope::ALL.to_vec())).await;
        let grace = user("grace", Role::Technician, None).await;
        let pc = Arc::new(OnePc::default());
        let chats = chats(&db, &pc);
        let address = model(answers).await;
        let new = NewModel {
            name: "Pretend",
            address: &address,
            model: "pretend",
            key: None,
        };
        let model = chats.models().add(&alex, new).await.unwrap().model_id;
        Self {
            _dir: dir,
            db,
            pc,
            chats,
            alex,
            grace,
            model,
        }
    }

    /// Waits until the conversation looks as `check` wants.
    async fn until(&self, chat: &str, check: impl Fn(&View) -> bool) -> View {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let view = self.chats.get(&self.alex, chat).await.unwrap();
            if check(&view) {
                return view;
            }
            assert!(Instant::now() < deadline, "{view:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn settled(&self, chat: &str) -> View {
        self.until(chat, |view| view.working.is_none()).await
    }

    fn ran(&self) -> Vec<String> {
        self.pc.0.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn a_conversation_goes_on_after_a_restart_and_a_delete_runs_once() {
    let delete = "Remove-Item C:\\Temp\\old";
    let w = World::new(vec![wants("hostname"), wants(delete), says("Gone.")]).await;
    let chat = w
        .chats
        .start(&w.alex, &w.model, "Clean up\nplease")
        .await
        .unwrap();
    let view = w.settled(&chat).await;
    assert_eq!(view.chat.title, "Clean up…");
    assert_eq!(w.ran(), ["hostname"]);
    let held = view.held.unwrap();
    assert_eq!(
        (held.command.as_str(), held.computer.name.as_str()),
        (delete, "FRONT DESK")
    );
    assert_eq!(view.entries.len(), 2, "what waits is not shown as done");

    // Another service over the same database: it still waits.
    let after = World {
        chats: chats(&w.db, &w.pc),
        ..w
    };
    after.chats.recover().await.unwrap();
    let again = after.settled(&chat).await;
    assert_eq!(again.held.as_ref(), Some(&held));

    // Two clicks at once: one runs it.
    let click = || {
        after
            .chats
            .decide(&after.alex, &chat, &held.id, Decision::Run)
    };
    let (one, two) = tokio::join!(click(), click());
    assert!(one.is_ok() != two.is_ok(), "{one:?} {two:?}");
    let view = after.settled(&chat).await;
    assert!(matches!(
        click().await,
        Err(ChatsError::Work(WorkError::NotWaiting))
    ));
    assert_eq!(after.ran(), ["hostname", delete]);
    let ran = |command: &str| Entry::Command {
        computer: "FRONT DESK".into(),
        command: command.into(),
        did: Did::Ran {
            job_id: "j_1".into(),
            status: "ok".into(),
            exit_code: Some(0),
            output: "done".into(),
            errors: String::new(),
        },
    };
    assert_eq!(
        view.entries,
        [
            Entry::Person("Clean up\nplease".into()),
            ran("hostname"),
            ran(delete),
            Entry::Model("Gone.".into())
        ]
    );
}

#[tokio::test]
async fn conversations_are_their_persons_alone() {
    let w = World::new(vec![wants("Remove-Item C:\\x")]).await;
    let chat = w
        .chats
        .start(&w.alex, &w.model, "secret things")
        .await
        .unwrap();
    let held = w.settled(&chat).await.held.unwrap();
    assert!(w.chats.list(&w.grace).await.unwrap().is_empty());
    let missing = |result: Result<(), ChatsError>| {
        assert!(matches!(result, Err(ChatsError::NotFound)), "{result:?}");
    };
    missing(w.chats.get(&w.grace, &chat).await.map(drop));
    missing(w.chats.say(&w.grace, &chat, &w.model, "hi").await);
    missing(
        w.chats
            .decide(&w.grace, &chat, &held.id, Decision::Run)
            .await,
    );
    missing(w.chats.stop(&w.grace, &chat).await);
    missing(w.chats.delete(&w.grace, &chat).await);
    assert!(w.ran().is_empty());

    w.chats.delete(&w.alex, &chat).await.unwrap();
    missing(w.chats.get(&w.alex, &chat).await.map(drop));
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM assistant_messages")
        .fetch_one(w.db.reader())
        .await
        .unwrap();
    assert_eq!(left, 0, "nothing of it is kept");
}

#[tokio::test]
async fn one_turn_at_a_time_which_can_be_stopped() {
    // The model never answers.
    let w = World::new(vec![]).await;
    let chat = w.chats.start(&w.alex, &w.model, "hello").await.unwrap();
    w.until(&chat, |view| {
        view.working.is_some() && !view.entries.is_empty()
    })
    .await;
    let more = w.chats.say(&w.alex, &chat, &w.model, "and?").await;
    assert!(matches!(more, Err(ChatsError::Working)));
    assert!(matches!(
        w.chats.delete(&w.alex, &chat).await,
        Err(ChatsError::Working)
    ));
    w.chats.stop(&w.alex, &chat).await.unwrap();
    let view = w.settled(&chat).await;
    assert_eq!(
        view.chat.note.as_deref(),
        Some("You stopped the assistant.")
    );
    assert_eq!(view.entries, [Entry::Person("hello".into())]);
}

#[tokio::test]
async fn what_a_restart_cut_off_is_not_offered_again() {
    let w = World::new(vec![wants("Remove-Item C:\\x")]).await;
    let chat = w.chats.start(&w.alex, &w.model, "go").await.unwrap();
    let held = w.settled(&chat).await.held.unwrap();
    // As if Spawn had ended while the allowed command ran.
    sqlx::query("UPDATE assistant_chats SET working = 1")
        .execute(w.db.writer())
        .await
        .unwrap();
    w.chats.recover().await.unwrap();
    let view = w.settled(&chat).await;
    assert_eq!(view.held, None);
    assert!(view.chat.note.unwrap().contains("restarted"));
    let Some(Entry::Command {
        did: Did::Not(why), ..
    }) = view.entries.last()
    else {
        panic!("{:?}", view.entries);
    };
    assert!(why.contains("not known whether this ran"));
    let late = w
        .chats
        .decide(&w.alex, &chat, &held.id, Decision::Run)
        .await;
    assert!(matches!(late, Err(ChatsError::Work(WorkError::NotWaiting))));
    assert!(w.ran().is_empty());
}
