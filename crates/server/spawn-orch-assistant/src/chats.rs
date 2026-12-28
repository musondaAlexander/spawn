//! Conversations: saved, each of one person, with turns that go on in the
//! background. HUMAN-EYES PATH (AGENT.md §3.3).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use serde::Deserialize;
use serde_json::{Value, json};
use spawn_orch_audit::{Action, AuditError, Entry as AuditEntry, append};
use spawn_orch_kernel::{Clock, Db, Timestamp, ids};
use spawn_orch_registry::{Principal, Scope};
use tokio::sync::mpsc;

use crate::{
    chat_api::ChatApi,
    model::{Call, Message},
    models::{Models, ModelsError, Saved},
    work::{
        Assistant, Decision, Held, News, Outcome, REFUSED, RUN_COMMAND, RunCommand, STOPPED, Stop,
        Turn, WROTE_ON, WorkError, open_call,
    },
};

const CHAT_DELETE: Action = Action::new("assistant.chat_delete");

/// Conversations shown.
const LISTED: i64 = 50;
/// Most messages of one conversation.
const MAX_MESSAGES: usize = 1000;
/// Most turns at the same time, of everybody.
const MAX_WORKING: usize = 8;
const TITLE: usize = 80;

/// Why something was not done.
#[derive(Debug, thiserror::Error)]
pub enum ChatsError {
    /// No such conversation, or it is somebody else's.
    #[error("no such conversation")]
    NotFound,
    /// The assistant still works on it.
    #[error("the assistant is still working on this; wait, or stop it first")]
    Working,
    /// Everybody together asks for too much.
    #[error("the assistant is busy with other conversations; try again in a moment")]
    Busy,
    /// It cannot grow any more.
    #[error("this conversation is full; start a new one")]
    Full,
    /// The model cannot be used.
    #[error(transparent)]
    Model(#[from] ModelsError),
    /// The turn cannot start.
    #[error(transparent)]
    Work(#[from] WorkError),
    /// Storage failed.
    #[error("storage error")]
    Store(#[from] sqlx::Error),
    /// Writing the audit row failed, so nothing was changed.
    #[error("audit error")]
    Audit(#[from] AuditError),
}

/// A conversation, as listed.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Chat {
    /// Its id (`a_…`).
    pub chat_id: String,
    /// How it began.
    pub title: String,
    /// The model that was asked last.
    pub model_id: String,
    /// How the last turn ended, if there is something to say about it.
    pub note: Option<String>,
    /// When something last happened.
    pub updated_at: Timestamp,
}

/// What came of a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Did {
    /// It ran.
    Ran {
        /// The job, for its page.
        job_id: String,
        /// How it ended, by the scheduler's name.
        status: String,
        /// Its exit code.
        exit_code: Option<i64>,
        /// The last it printed.
        output: String,
        /// The last errors it printed.
        errors: String,
    },
    /// It did not run, or nobody knows.
    Not(String),
}

/// One part of a conversation as people see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// The person wrote.
    Person(String),
    /// The model wrote.
    Model(String),
    /// The model looked something up.
    Looked(String),
    /// The model wanted to run a command.
    Command {
        /// Where, as the model named it.
        computer: String,
        /// The command.
        command: String,
        /// What came of it.
        did: Did,
    },
}

/// What the assistant does right now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Working {
    /// What the model has said so far.
    pub words: String,
    /// The command that runs: the computer and the command.
    pub runs: Option<(String, String)>,
    /// The person pressed *Stop*.
    pub stopping: bool,
}

/// One conversation with all that is said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// The conversation.
    pub chat: Chat,
    /// What was said and done, oldest first.
    pub entries: Vec<Entry>,
    /// The assistant works on it.
    pub working: Option<Working>,
    /// A command waits for the person.
    pub held: Option<Held>,
}

struct Live {
    stop: Stop,
    now: Working,
}

struct Inner {
    assistant: Assistant,
    models: Models,
    db: Db,
    clock: Arc<dyn Clock>,
    working: Mutex<HashMap<String, Live>>,
}

/// The conversations. Cheap to clone.
#[derive(Clone)]
pub struct Chats(Arc<Inner>);

/// The one turn a conversation has at a time; ends when dropped.
struct Slot {
    chats: Chats,
    chat_id: String,
    stop: Stop,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.chats.live(|working| working.remove(&self.chat_id));
    }
}

/// What starts a turn.
enum Begin {
    Say(String),
    Decide(String, Decision),
}

impl Chats {
    /// Over the migrated database.
    #[must_use]
    pub fn new(assistant: Assistant, models: Models, db: Db, clock: Arc<dyn Clock>) -> Self {
        Self(Arc::new(Inner {
            assistant,
            models,
            db,
            clock,
            working: Mutex::default(),
        }))
    }

    /// The models that can be asked.
    #[must_use]
    pub fn models(&self) -> &Models {
        &self.0.models
    }

    /// Whether `by` may work with the assistant.
    #[must_use]
    pub fn allows(by: &Principal) -> bool {
        [Scope::NodeRead, Scope::NodeExec, Scope::JobRead]
            .iter()
            .all(|scope| by.has(*scope))
    }

    /// Ends the turns that a stop of the service cut off. Call it once,
    /// before anything else. A command that was open then may have run: it
    /// is never offered again.
    ///
    /// # Errors
    /// Storage.
    pub async fn recover(&self) -> Result<(), ChatsError> {
        let cut: Vec<String> =
            sqlx::query_scalar("SELECT chat_id FROM assistant_chats WHERE working = 1")
                .fetch_all(self.0.db.reader())
                .await?;
        for chat_id in cut {
            let mut talk = self.talk(&chat_id).await?;
            while let Some((_, call)) = open_call(&talk) {
                let message = Message::Result {
                    call_id: call.id.clone(),
                    text: "Spawn was restarted. It is not known whether this ran: look before \
                           you try it again."
                        .into(),
                };
                self.save(&chat_id, talk.len(), &message).await?;
                talk.push(message);
            }
            self.end(
                &chat_id,
                Some("Spawn was restarted while the assistant worked."),
            )
            .await?;
        }
        Ok(())
    }

    /// The person's conversations, the latest first.
    ///
    /// # Errors
    /// [`ChatsError`].
    pub async fn list(&self, by: &Principal) -> Result<Vec<Chat>, ChatsError> {
        require(by)?;
        Ok(sqlx::query_as(
            "SELECT chat_id, title, model_id, note, updated_at FROM assistant_chats \
             WHERE user_id = ? ORDER BY updated_at DESC, chat_id LIMIT ?",
        )
        .bind(by.user_id())
        .bind(LISTED)
        .fetch_all(self.0.db.reader())
        .await?)
    }

    /// One conversation of the person.
    ///
    /// # Errors
    /// [`ChatsError`].
    pub async fn get(&self, by: &Principal, chat_id: &str) -> Result<View, ChatsError> {
        // First, so that a turn that ends meanwhile is shown as working
        // rather than as if it had stopped halfway.
        let working = self.live(|all| all.get(chat_id).map(|live| live.now.clone()));
        let chat = self.one(by, chat_id).await?;
        let talk = self.talk(chat_id).await?;
        let held = match working {
            Some(_) => None,
            None => self.0.assistant.waiting(by, &talk).await?,
        };
        Ok(View {
            chat,
            entries: entries(&talk),
            working,
            held,
        })
    }

    /// Starts a conversation; gives back its id.
    ///
    /// # Errors
    /// [`ChatsError`].
    pub async fn start(
        &self,
        by: &Principal,
        model_id: &str,
        text: &str,
    ) -> Result<String, ChatsError> {
        require(by)?;
        let text = WorkError::check_text(text)?;
        let model = self.0.models.open(by, model_id).await?;
        let chat_id = ids::new_id("a");
        let slot = self.slot(&chat_id)?;
        let first = text.lines().next().unwrap_or_default();
        let mut title: String = first.chars().take(TITLE).collect();
        if title.len() < text.len() {
            title.push('…');
        }
        let now = self.0.clock.now();
        sqlx::query(
            "INSERT INTO assistant_chats \
             (chat_id, user_id, title, model_id, working, created_at, updated_at) \
             VALUES (?, ?, ?, ?, 1, ?, ?)",
        )
        .bind(&chat_id)
        .bind(by.user_id())
        .bind(&title)
        .bind(model_id)
        .bind(now)
        .bind(now)
        .execute(self.0.db.writer())
        .await?;
        self.go(by, slot, model, vec![], Begin::Say(text.to_owned()));
        Ok(chat_id)
    }

    /// The person writes more, perhaps to another model.
    ///
    /// # Errors
    /// [`ChatsError`].
    pub async fn say(
        &self,
        by: &Principal,
        chat_id: &str,
        model_id: &str,
        text: &str,
    ) -> Result<(), ChatsError> {
        self.one(by, chat_id).await?;
        let text = WorkError::check_text(text)?;
        let model = self.0.models.open(by, model_id).await?;
        let slot = self.slot(chat_id)?;
        let talk = self.talk(chat_id).await?;
        if talk.len() >= MAX_MESSAGES {
            return Err(ChatsError::Full);
        }
        self.begin(chat_id, model_id).await?;
        self.go(by, slot, model, talk, Begin::Say(text.to_owned()));
        Ok(())
    }

    /// The person decides about the command that waits.
    ///
    /// # Errors
    /// [`WorkError::NotWaiting`] if that one does not wait any more, or
    /// another [`ChatsError`].
    pub async fn decide(
        &self,
        by: &Principal,
        chat_id: &str,
        held_id: &str,
        decision: Decision,
    ) -> Result<(), ChatsError> {
        let chat = self.one(by, chat_id).await?;
        let model = self.0.models.open(by, &chat.model_id).await?;
        // Of two clicks at once, the second finds the slot taken, or the
        // command decided.
        let slot = self.slot(chat_id)?;
        let talk = self.talk(chat_id).await?;
        let held = self.0.assistant.waiting(by, &talk).await?;
        if held.is_none_or(|held| held.id != held_id) {
            return Err(WorkError::NotWaiting.into());
        }
        self.begin(chat_id, &chat.model_id).await?;
        let begin = Begin::Decide(held_id.to_owned(), decision);
        self.go(by, slot, model, talk, begin);
        Ok(())
    }

    /// Stops what the assistant does in this conversation.
    ///
    /// # Errors
    /// [`ChatsError`].
    pub async fn stop(&self, by: &Principal, chat_id: &str) -> Result<(), ChatsError> {
        self.one(by, chat_id).await?;
        self.live(|all| {
            if let Some(live) = all.get_mut(chat_id) {
                live.now.stopping = true;
                live.stop.press();
            }
        });
        Ok(())
    }

    /// Deletes a conversation for good. What ran stays in the job history
    /// and the audit log.
    ///
    /// # Errors
    /// [`ChatsError`].
    pub async fn delete(&self, by: &Principal, chat_id: &str) -> Result<(), ChatsError> {
        self.one(by, chat_id).await?;
        let _slot = self.slot(chat_id)?;
        let mut tx = self.0.db.writer().begin().await?;
        for table in [
            "DELETE FROM assistant_messages WHERE chat_id = ?",
            "DELETE FROM assistant_chats WHERE chat_id = ?",
        ] {
            sqlx::query(table).bind(chat_id).execute(&mut *tx).await?;
        }
        let entry = AuditEntry {
            action: CHAT_DELETE,
            actor: by.user_id(),
            subject: chat_id,
            node_id: None,
            reason: None,
            detail: json!({ "api_token": by.token_id() }),
        };
        append(&mut tx, self.0.clock.now(), &entry).await?;
        tx.commit().await?;
        Ok(())
    }

    fn live<T>(&self, work: impl FnOnce(&mut HashMap<String, Live>) -> T) -> T {
        work(
            &mut self
                .0
                .working
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    fn slot(&self, chat_id: &str) -> Result<Slot, ChatsError> {
        let stop = Stop::default();
        self.live(|all| {
            if all.contains_key(chat_id) {
                return Err(ChatsError::Working);
            }
            if all.len() >= MAX_WORKING {
                return Err(ChatsError::Busy);
            }
            let live = Live {
                stop: stop.clone(),
                now: Working::default(),
            };
            all.insert(chat_id.to_owned(), live);
            Ok(())
        })?;
        Ok(Slot {
            chats: self.clone(),
            chat_id: chat_id.to_owned(),
            stop,
        })
    }

    async fn one(&self, by: &Principal, chat_id: &str) -> Result<Chat, ChatsError> {
        require(by)?;
        sqlx::query_as(
            "SELECT chat_id, title, model_id, note, updated_at FROM assistant_chats \
             WHERE chat_id = ? AND user_id = ?",
        )
        .bind(chat_id)
        .bind(by.user_id())
        .fetch_optional(self.0.db.reader())
        .await?
        .ok_or(ChatsError::NotFound)
    }

    async fn talk(&self, chat_id: &str) -> Result<Vec<Message>, ChatsError> {
        let bodies: Vec<String> = sqlx::query_scalar(
            "SELECT body FROM assistant_messages WHERE chat_id = ? ORDER BY place",
        )
        .bind(chat_id)
        .fetch_all(self.0.db.reader())
        .await?;
        bodies
            .iter()
            .map(|body| {
                serde_json::from_str(body)
                    .map_err(|err| ChatsError::Store(sqlx::Error::Decode(err.into())))
            })
            .collect()
    }

    async fn save(&self, chat_id: &str, place: usize, message: &Message) -> Result<(), ChatsError> {
        let body = serde_json::to_string(message)
            .map_err(|err| ChatsError::Store(sqlx::Error::Encode(err.into())))?;
        sqlx::query("INSERT INTO assistant_messages (chat_id, place, body) VALUES (?, ?, ?)")
            .bind(chat_id)
            .bind(i64::try_from(place).unwrap_or(i64::MAX))
            .bind(body)
            .execute(self.0.db.writer())
            .await?;
        Ok(())
    }

    async fn begin(&self, chat_id: &str, model_id: &str) -> Result<(), ChatsError> {
        sqlx::query(
            "UPDATE assistant_chats SET working = 1, note = NULL, model_id = ?, updated_at = ? \
             WHERE chat_id = ?",
        )
        .bind(model_id)
        .bind(self.0.clock.now())
        .bind(chat_id)
        .execute(self.0.db.writer())
        .await?;
        Ok(())
    }

    async fn end(&self, chat_id: &str, note: Option<&str>) -> Result<(), ChatsError> {
        sqlx::query(
            "UPDATE assistant_chats SET working = 0, note = ?, updated_at = ? WHERE chat_id = ?",
        )
        .bind(note)
        .bind(self.0.clock.now())
        .bind(chat_id)
        .execute(self.0.db.writer())
        .await?;
        Ok(())
    }

    /// Works in the background: closing the page does not end it.
    fn go(
        &self,
        by: &Principal,
        slot: Slot,
        model: (Saved, ChatApi),
        talk: Vec<Message>,
        begin: Begin,
    ) {
        let (chats, by) = (self.clone(), by.clone());
        tokio::spawn(async move {
            let note = chats.turn(&by, &slot, &model, talk, begin).await;
            if let Err(err) = chats.end(&slot.chat_id, note.as_deref()).await {
                tracing::error!(%err, chat = %slot.chat_id, "cannot save how a turn ended");
            }
        });
    }

    /// One turn; gives back what the person should know about its end.
    async fn turn(
        &self,
        by: &Principal,
        slot: &Slot,
        (saved, model): &(Saved, ChatApi),
        mut talk: Vec<Message>,
        begin: Begin,
    ) -> Option<String> {
        let mut place = talk.len();
        let (news, mut heard) = mpsc::unbounded_channel();
        let work = async move {
            let turn = Turn {
                by,
                model,
                model_name: &saved.name,
                stop: &slot.stop,
                news: &news,
            };
            let assistant = &self.0.assistant;
            match begin {
                Begin::Say(text) => assistant.say(&turn, &mut talk, &text).await,
                Begin::Decide(id, decision) => {
                    assistant.decide(&turn, &mut talk, &id, decision).await
                }
            }
        };
        let hearing = async {
            let mut lost = false;
            while let Some(news) = heard.recv().await {
                lost |= !self.hear(slot, &mut place, news).await;
            }
            lost
        };
        // Side by side, never in turns: both need the database's one writer.
        let (ended, lost) = tokio::join!(work, hearing);
        if lost {
            return Some(
                "Spawn could not save this conversation, so the assistant stopped.".into(),
            );
        }
        match ended {
            Ok(Outcome::Answered | Outcome::Waits(_)) => None,
            Ok(Outcome::Stopped) => Some("You stopped the assistant.".into()),
            Ok(Outcome::TooManySteps) => Some(
                "The assistant took too many steps without an answer. Tell it what to do next."
                    .into(),
            ),
            Err(WorkError::Store(_) | WorkError::Audit(_)) => {
                Some("Spawn had an error, so the assistant stopped.".into())
            }
            Err(err) => Some(sentence(&err.to_string())),
        }
    }

    /// Saves a message and shows the rest; whether that worked. What cannot
    /// be saved must not go on.
    async fn hear(&self, slot: &Slot, place: &mut usize, news: News) -> bool {
        let show = |change: &dyn Fn(&mut Working)| {
            self.live(|all| all.get_mut(&slot.chat_id).map(|live| change(&mut live.now)));
        };
        match news {
            News::Words(words) => show(&|now| now.words.push_str(&words)),
            News::Runs { computer, command } => {
                show(&|now| now.runs = Some((computer.clone(), command.clone())));
            }
            News::Message(message) => {
                if let Err(err) = self.save(&slot.chat_id, *place, &message).await {
                    tracing::error!(%err, chat = %slot.chat_id, "cannot save a message");
                    slot.stop.press();
                    return false;
                }
                *place += 1;
                show(&|now| {
                    now.words.clear();
                    now.runs = None;
                });
            }
        }
        true
    }
}

fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    format!("{}{}.", first.unwrap_or_default(), chars.as_str())
}

fn require(by: &Principal) -> Result<(), ChatsError> {
    crate::work::require(by).map_err(ChatsError::Work)
}

/// A conversation as people see it. A call without a result is left out: it
/// waits or runs, and is shown as that.
fn entries(talk: &[Message]) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut calls: &[Call] = &[];
    for message in talk {
        match message {
            Message::Instructions(_) => {}
            Message::Person(text) => entries.push(Entry::Person(text.clone())),
            Message::Model(answer) => {
                if !answer.text.trim().is_empty() {
                    entries.push(Entry::Model(answer.text.trim().to_owned()));
                }
                calls = &answer.calls;
            }
            Message::Result { text, .. } => {
                if let Some((call, rest)) = calls.split_first() {
                    entries.push(done(call, text));
                    calls = rest;
                }
            }
        }
    }
    entries
}

/// Why something did not run, said to the person rather than the model.
fn to_the_person(result: &str) -> &str {
    match result {
        REFUSED => "You did not allow it.",
        WROTE_ON => "You wrote something else instead.",
        STOPPED => "You stopped the assistant.",
        other => other,
    }
}

#[derive(Deserialize)]
struct Ran {
    job_id: String,
    status: String,
    exit_code: Option<i64>,
    #[serde(default)]
    last_lines: String,
    #[serde(default)]
    last_error_lines: String,
}

fn done(call: &Call, result: &str) -> Entry {
    let given: Value = serde_json::from_str(&call.arguments).unwrap_or_default();
    if call.name == RUN_COMMAND {
        let Ok(RunCommand {
            computer, command, ..
        }) = serde_json::from_str(&call.arguments)
        else {
            return Entry::Looked("Wrote a command that made no sense".into());
        };
        let did = serde_json::from_str(result).map_or_else(
            |_| Did::Not(to_the_person(result).to_owned()),
            |ran: Ran| Did::Ran {
                job_id: ran.job_id,
                status: ran.status,
                exit_code: ran.exit_code,
                output: ran.last_lines,
                errors: ran.last_error_lines,
            },
        );
        return Entry::Command {
            computer,
            command,
            did,
        };
    }
    Entry::Looked(match call.name.as_str() {
        "list_computers" => "Looked at the list of computers".into(),
        "computer_health" => match given["computer"].as_str() {
            Some(name) => format!("Looked at how {name} is doing"),
            None => "Looked at how a computer is doing".into(),
        },
        "read_output" => "Read more of what a command printed".into(),
        "list_tickets" => "Looked at the tickets".into(),
        "read_ticket" => format!("Read ticket {}", given["number"]),
        _ => "Tried something that Spawn does not offer".into(),
    })
}
