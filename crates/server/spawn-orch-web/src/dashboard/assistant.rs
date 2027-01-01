//! The assistant's pages: conversations, the command that waits for a
//! person, and the models. HUMAN-EYES PATH (AGENT.md §3.3): *Run* is here.
//! The rules are the assistant module's; what models write and computers
//! print is untrusted and only ever shown as text.

use askama::Template;
use axum::{
    Extension,
    extract::{Path, Query, State as Shared},
    http::StatusCode,
    response::Response,
};
use serde::Deserialize;
use spawn_api::desk;
use spawn_orch_assistant::{
    Chat, Chats, ChatsError, Decision, Did, Entry, Key, ModelsError, Offer, PROVIDERS, Provider,
    Saved, View, WorkError, Working,
};
use spawn_orch_registry::Scope;
use spawn_orch_scheduler::JobStatus;

use super::{
    Checked, Dashboard, Nothing, Signed,
    pages::{Data, Frame, Problem, all, now, page, see_other},
    prose::{self, Block, Span},
    view::{self, State},
};

const NO_ACCESS: &str = "Your account cannot run commands, so it cannot use the assistant. Ask an administrator for \
     access.";

impl From<ModelsError> for Problem {
    fn from(err: ModelsError) -> Self {
        match err {
            ModelsError::Forbidden(Scope::NodeApprove) => {
                Self::forbidden("Only an administrator can set up models.")
            }
            ModelsError::Forbidden(_) => Self::forbidden(NO_ACCESS),
            ModelsError::NotFound => Self::not_found("model"),
            ModelsError::Store(_) | ModelsError::Audit(_) => {
                tracing::error!(%err, "dashboard: a model could not be read or changed");
                Self::internal()
            }
            _ => Self::invalid(words(&err)),
        }
    }
}

impl From<ChatsError> for Problem {
    fn from(err: ChatsError) -> Self {
        match err {
            ChatsError::NotFound => Self::not_found("conversation"),
            ChatsError::Model(err) => err.into(),
            ChatsError::Work(WorkError::Forbidden(_)) => Self::forbidden(NO_ACCESS),
            ChatsError::Store(_)
            | ChatsError::Audit(_)
            | ChatsError::Work(WorkError::Store(_) | WorkError::Audit(_)) => {
                tracing::error!(%err, "dashboard: a conversation could not be read or changed");
                Self::internal()
            }
            _ => Self::invalid(words(&err)),
        }
    }
}

/// An error as a sentence.
fn words(err: &impl std::fmt::Display) -> String {
    let text = err.to_string();
    let mut chars = text.chars();
    let first: String = chars
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .collect();
    format!("{first}{}.", chars.as_str())
}

/// What the person can put right on the page they are on.
fn on_the_page(err: ChatsError) -> Result<String, Problem> {
    match err {
        ChatsError::Working
        | ChatsError::Busy
        | ChatsError::Full
        | ChatsError::Work(WorkError::Text)
        | ChatsError::Model(ModelsError::NotFound) => Ok(words(&err)),
        other => Err(other.into()),
    }
}

fn service(dashboard: &Dashboard) -> Result<&Chats, Problem> {
    let chats = dashboard.0.chats.as_ref();
    chats.ok_or_else(|| Problem::not_found("page"))
}

/// A model to choose, with where the conversation goes.
struct Choice {
    id: String,
    words: String,
    chosen: bool,
}

async fn choices(
    chats: &Chats,
    signed: &Signed,
    chosen: Option<&str>,
) -> Result<Vec<Choice>, Problem> {
    let place = signed.place.as_deref().unwrap_or("this computer");
    let models = chats.models().list(&signed.principal).await?;
    Ok(models
        .into_iter()
        .filter(|model| !model.model.is_empty())
        .map(|model| Choice {
            words: if model.address.is_here() {
                format!("{}, on {place}", model.name)
            } else {
                format!("{}, sent to {}", model.name, model.address.host())
            },
            chosen: chosen == Some(model.model_id.as_str()),
            id: model.model_id,
        })
        .collect())
}

/// The person's conversations, newest first; `open` is the one shown.
fn rows(list: Vec<Chat>, open: &str) -> Vec<Row> {
    let now = now();
    list.into_iter()
        .map(|chat| Row {
            open: chat.chat_id == open,
            id: chat.chat_id,
            title: chat.title,
            when: view::ago(chat.updated_at.0, now),
            at: chat.updated_at.0,
        })
        .collect()
}

struct Row {
    id: String,
    open: bool,
    title: String,
    when: String,
    at: i64,
}

#[derive(Template)]
#[template(path = "assistant.html")]
struct HomePage {
    frame: Frame,
    models: Vec<Choice>,
    chats: Vec<Row>,
    can_set_up: bool,
    text: String,
    error: Option<String>,
}

impl From<&Choice> for desk::ModelChoice {
    fn from(choice: &Choice) -> Self {
        Self {
            id: choice.id.clone(),
            words: choice.words.clone(),
            chosen: choice.chosen,
        }
    }
}

impl From<&Row> for desk::ChatRow {
    fn from(row: &Row) -> Self {
        Self {
            id: row.id.clone(),
            title: row.title.clone(),
            when: row.when.clone(),
        }
    }
}

impl Data for HomePage {
    type Page = desk::Assistant;
    fn data(&self) -> Self::Page {
        desk::Assistant {
            frame: (&self.frame).into(),
            models: all(&self.models),
            chats: all(&self.chats),
            can_set_up: self.can_set_up,
            error: self.error.clone(),
        }
    }
}

async fn home_page(
    dashboard: &Dashboard,
    signed: &Signed,
    model: Option<&str>,
    text: String,
    error: Option<String>,
) -> Result<Response, Problem> {
    let chats = service(dashboard)?;
    let list = chats.list(&signed.principal).await?;
    let last = model.or_else(|| list.first().map(|chat| chat.model_id.as_str()));
    let models = choices(chats, signed, last).await?;
    let status = if error.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    page(
        status,
        &HomePage {
            frame: Frame::new("Assistant", "assistant", signed),
            models,
            chats: rows(list, ""),
            can_set_up: signed.principal.has(Scope::NodeApprove),
            text,
            error,
        },
    )
}

/// A model to offer first: the one just added.
#[derive(Deserialize)]
pub(super) struct Asked {
    model: Option<String>,
}

pub(super) async fn home(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Query(asked): Query<Asked>,
) -> Result<Response, Problem> {
    home_page(
        &dashboard,
        &signed,
        asked.model.as_deref(),
        String::new(),
        None,
    )
    .await
}

#[derive(Deserialize)]
pub(super) struct SayForm {
    #[serde(default)]
    text: String,
    #[serde(default)]
    model: String,
}

pub(super) async fn start(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Checked(form): Checked<SayForm>,
) -> Result<Response, Problem> {
    let chats = service(&dashboard)?;
    match chats
        .start(&signed.principal, &form.model, &form.text)
        .await
    {
        Ok(id) => Ok(see_other(&format!("/assistant/{id}"))),
        Err(err) => {
            let error = Some(on_the_page(err)?);
            home_page(&dashboard, &signed, Some(&form.model), form.text, error).await
        }
    }
}

enum Part {
    Person(String),
    Model(Vec<Block>),
    Looked(String),
    Command {
        computer: String,
        command: String,
        state: State,
        note: String,
        job: Option<String>,
        output: String,
        errors: String,
    },
}

impl From<Entry> for Part {
    fn from(entry: Entry) -> Self {
        let (computer, command, did) = match entry {
            Entry::Person(text) => return Self::Person(text),
            Entry::Model(text) => return Self::Model(prose::read(&text)),
            Entry::Looked(text) => return Self::Looked(text),
            Entry::Command {
                computer,
                command,
                did,
            } => (computer, command, did),
        };
        match did {
            Did::Ran {
                job_id,
                status,
                exit_code,
                output,
                errors,
            } => Self::Command {
                computer,
                command,
                state: JobStatus::parse(&status).map_or_else(
                    || State {
                        words: "It is not known how it ended".into(),
                        class: "bad",
                    },
                    |status| view::ended(status, exit_code.and_then(|code| code.try_into().ok())),
                ),
                note: String::new(),
                job: Some(job_id),
                output: output.trim_end().to_owned(),
                errors: errors.trim_end().to_owned(),
            },
            Did::Not(why) => Self::Command {
                computer,
                command,
                state: State {
                    words: "Not run".into(),
                    class: "off",
                },
                note: why,
                job: None,
                output: String::new(),
                errors: String::new(),
            },
        }
    }
}

/// What happens now, from [`Working`].
struct Now {
    words: Vec<Block>,
    runs: Option<(String, String)>,
    stopping: bool,
}

struct Waits {
    id: String,
    computer: String,
    command: String,
    why: String,
}

#[derive(Template)]
#[template(path = "chat.html")]
struct ChatPage {
    frame: Frame,
    id: String,
    chats: Vec<Row>,
    can_set_up: bool,
    title: String,
    parts: Vec<Part>,
    working: Option<Now>,
    held: Option<Waits>,
    note: Option<String>,
    models: Vec<Choice>,
    text: String,
    error: Option<String>,
}

impl From<&Part> for desk::Part {
    fn from(part: &Part) -> Self {
        match part {
            Part::Person(text) => Self::Person(text.clone()),
            Part::Model(blocks) => Self::Model(all(blocks)),
            Part::Looked(text) => Self::Looked(text.clone()),
            Part::Command {
                computer,
                command,
                state,
                note,
                job,
                output,
                errors,
            } => Self::Command {
                computer: computer.clone(),
                command: command.clone(),
                state: state.into(),
                note: note.clone(),
                job: job.clone(),
                output: output.clone(),
                errors: errors.clone(),
            },
        }
    }
}

impl Data for ChatPage {
    type Page = desk::Chat;
    fn data(&self) -> Self::Page {
        desk::Chat {
            frame: (&self.frame).into(),
            id: self.id.clone(),
            title: self.title.clone(),
            parts: all(&self.parts),
            working: self.working.as_ref().map(|now| desk::ChatNow {
                words: all(&now.words),
                runs: now.runs.clone(),
                stopping: now.stopping,
            }),
            held: self.held.as_ref().map(|held| desk::Held {
                id: held.id.clone(),
                computer: held.computer.clone(),
                command: held.command.clone(),
                why: held.why.clone(),
            }),
            note: self.note.clone(),
            chats: all(&self.chats),
            models: all(&self.models),
            can_set_up: self.can_set_up,
            error: self.error.clone(),
        }
    }
}

async fn chat_page(
    dashboard: &Dashboard,
    signed: &Signed,
    id: &str,
    model: Option<&str>,
    text: String,
    error: Option<String>,
) -> Result<Response, Problem> {
    let chats = service(dashboard)?;
    let View {
        chat,
        entries,
        working,
        held,
    } = chats.get(&signed.principal, id).await?;
    let list = chats.list(&signed.principal).await?;
    let models = choices(chats, signed, model.or(Some(&chat.model_id))).await?;
    let status = if error.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    page(
        status,
        &ChatPage {
            frame: Frame::new(chat.title.clone(), "assistant", signed),
            chats: rows(list, &chat.chat_id),
            id: chat.chat_id,
            can_set_up: signed.principal.has(Scope::NodeApprove),
            title: chat.title,
            parts: entries.into_iter().map(Part::from).collect(),
            note: chat.note.filter(|_| working.is_none()),
            working: working.map(|now: Working| Now {
                words: prose::read(&now.words),
                runs: now.runs,
                stopping: now.stopping,
            }),
            held: held.map(|held| Waits {
                id: held.id,
                computer: held.computer.name,
                command: held.command,
                why: held.why.to_string(),
            }),
            models,
            text,
            error,
        },
    )
}

pub(super) async fn chat(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
) -> Result<Response, Problem> {
    chat_page(&dashboard, &signed, &id, None, String::new(), None).await
}

pub(super) async fn say(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(form): Checked<SayForm>,
) -> Result<Response, Problem> {
    let said = service(&dashboard)?
        .say(&signed.principal, &id, &form.model, &form.text)
        .await;
    match said {
        Ok(()) => Ok(see_other(&format!("/assistant/{id}"))),
        Err(err) => {
            let error = Some(on_the_page(err)?);
            chat_page(
                &dashboard,
                &signed,
                &id,
                Some(&form.model),
                form.text,
                error,
            )
            .await
        }
    }
}

/// Names the command that was on the page, so no other is decided.
#[derive(Deserialize)]
pub(super) struct HeldForm {
    held: String,
}

async fn decide(
    dashboard: &Dashboard,
    signed: &Signed,
    id: &str,
    held: &str,
    decision: Decision,
) -> Result<Response, Problem> {
    service(dashboard)?
        .decide(&signed.principal, id, held, decision)
        .await?;
    Ok(see_other(&format!("/assistant/{id}")))
}

pub(super) async fn run(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(form): Checked<HeldForm>,
) -> Result<Response, Problem> {
    decide(&dashboard, &signed, &id, &form.held, Decision::Run).await
}

pub(super) async fn refuse(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(form): Checked<HeldForm>,
) -> Result<Response, Problem> {
    decide(&dashboard, &signed, &id, &form.held, Decision::DoNotRun).await
}

pub(super) async fn stop(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(Nothing {}): Checked<Nothing>,
) -> Result<Response, Problem> {
    service(&dashboard)?.stop(&signed.principal, &id).await?;
    Ok(see_other(&format!("/assistant/{id}")))
}

pub(super) async fn delete(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(Nothing {}): Checked<Nothing>,
) -> Result<Response, Problem> {
    service(&dashboard)?.delete(&signed.principal, &id).await?;
    Ok(see_other("/assistant"))
}

struct ModelRow {
    id: String,
    name: String,
    address: String,
    model: String,
    has_key: bool,
}

impl From<Saved> for ModelRow {
    fn from(model: Saved) -> Self {
        Self {
            id: model.model_id,
            name: model.name,
            address: model.address.to_string(),
            model: model.model,
            has_key: model.has_key,
        }
    }
}

#[derive(Template)]
#[template(path = "models.html")]
struct ModelsPage {
    frame: Frame,
    models: Vec<ModelRow>,
    providers: &'static [Provider],
    provider: String,
    address: String,
    error: Option<String>,
}

impl Data for ModelsPage {
    type Page = desk::Models;
    fn data(&self) -> Self::Page {
        let other = desk::Choice {
            value: "other".to_owned(),
            label: "Another address".to_owned(),
        };
        desk::Models {
            frame: (&self.frame).into(),
            models: self
                .models
                .iter()
                .map(|model| desk::Model {
                    id: model.id.clone(),
                    name: model.name.clone(),
                    address: model.address.clone(),
                    model: model.model.clone(),
                    has_key: model.has_key,
                })
                .collect(),
            providers: self
                .providers
                .iter()
                .map(|one| desk::Choice {
                    value: one.id.to_owned(),
                    label: one.name.to_owned(),
                })
                .chain([other])
                .collect(),
            error: self.error.clone(),
        }
    }
}

/// No `Debug`: it holds a key.
#[derive(Default, Deserialize)]
pub(super) struct ModelForm {
    #[serde(default)]
    provider: String,
    #[serde(default)]
    address: String,
    #[serde(default)]
    key: String,
}

fn administrators(signed: &Signed) -> Result<(), Problem> {
    if signed.principal.has(Scope::NodeApprove) {
        Ok(())
    } else {
        Err(ModelsError::Forbidden(Scope::NodeApprove).into())
    }
}

async fn models_page(
    dashboard: &Dashboard,
    signed: &Signed,
    form: ModelForm,
    error: Option<String>,
) -> Result<Response, Problem> {
    administrators(signed)?;
    let models = service(dashboard)?.models().list(&signed.principal).await?;
    let status = if error.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    page(
        status,
        &ModelsPage {
            frame: Frame::new("Models", "assistant", signed),
            models: models.into_iter().map(ModelRow::from).collect(),
            providers: PROVIDERS,
            provider: form.provider,
            address: form.address,
            error,
        },
    )
}

pub(super) async fn models(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
) -> Result<Response, Problem> {
    models_page(&dashboard, &signed, ModelForm::default(), None).await
}

pub(super) async fn add_model(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Checked(form): Checked<ModelForm>,
) -> Result<Response, Problem> {
    let models = service(&dashboard)?.models();
    let key = Key::new(&form.key);
    if key.is_none() && !form.key.trim().is_empty() {
        let error = "That is no API key: it has spaces or unusual characters in it.".to_owned();
        return models_page(&dashboard, &signed, form, Some(error)).await;
    }
    let added = models
        .connect(&signed.principal, &form.provider, &form.address, key)
        .await;
    match added {
        Ok(saved) if saved.model.is_empty() => {
            Ok(see_other(&format!("/assistant/models/{}", saved.model_id)))
        }
        Ok(saved) => Ok(see_other(&format!("/assistant?model={}", saved.model_id))),
        Err(err @ (ModelsError::Forbidden(_) | ModelsError::Store(_) | ModelsError::Audit(_))) => {
            Err(err.into())
        }
        Err(err) => models_page(&dashboard, &signed, form, Some(words(&err))).await,
    }
}

#[derive(Template)]
#[template(path = "choose.html")]
struct ChoosePage {
    frame: Frame,
    id: String,
    host: String,
    chosen: String,
    offers: Vec<Offer>,
}

impl Data for ChoosePage {
    type Page = desk::Offers;
    fn data(&self) -> Self::Page {
        desk::Offers {
            frame: (&self.frame).into(),
            id: self.id.clone(),
            host: self.host.clone(),
            chosen: self.chosen.clone(),
            offers: self
                .offers
                .iter()
                .map(|offer| desk::Choice {
                    value: offer.id.clone(),
                    label: offer.name.clone(),
                })
                .collect(),
        }
    }
}

pub(super) async fn offers(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
) -> Result<Response, Problem> {
    administrators(&signed)?;
    let models = service(&dashboard)?.models();
    let (saved, mut offers) = models.offers(&signed.principal, &id).await?;
    // A short list keeps the provider's order, often newest first.
    if offers.len() > 20 {
        offers.sort_by_cached_key(|offer| offer.name.to_lowercase());
    }
    page(
        StatusCode::OK,
        &ChoosePage {
            frame: Frame::new("Choose a model", "assistant", &signed),
            id: saved.model_id,
            host: saved.address.host().to_owned(),
            chosen: saved.model,
            offers,
        },
    )
}

#[derive(Deserialize)]
pub(super) struct ChooseForm {
    #[serde(default)]
    model: String,
}

pub(super) async fn choose(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(form): Checked<ChooseForm>,
) -> Result<Response, Problem> {
    let models = service(&dashboard)?.models();
    models.choose(&signed.principal, &id, &form.model).await?;
    Ok(see_other(&format!("/assistant?model={id}")))
}

pub(super) async fn remove_model(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Checked(Nothing {}): Checked<Nothing>,
) -> Result<Response, Problem> {
    let models = service(&dashboard)?.models();
    models.remove(&signed.principal, &id).await?;
    Ok(see_other("/assistant/models"))
}
