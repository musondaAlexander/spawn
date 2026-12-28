//! What every model is to the assistant.

use std::{fmt, future::Future, pin::Pin};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use zeroize::Zeroizing;

/// A provider's API key. Never shown, not even in debug output.
#[derive(Clone)]
pub struct Key(Zeroizing<String>);

impl Key {
    /// A key as people paste it; `None` if there is nothing, or something no
    /// key contains.
    #[must_use]
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        let fits = (1..=1024).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_graphic());
        fits.then(|| Self(Zeroizing::new(text.to_owned())))
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(hidden)")
    }
}

/// One part of a conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// Spawn's instructions.
    Instructions(String),
    /// What the person wrote.
    Person(String),
    /// What the model answered.
    Model(Answer),
    /// What a tool gave back.
    Result {
        /// The [`Call`] it belongs to.
        call_id: String,
        /// What the model reads.
        text: String,
    },
}

/// A tool the model may ask for.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    /// Its name.
    pub name: &'static str,
    /// What it does, for the model.
    pub description: &'static str,
    /// JSON schema of what it takes.
    pub parameters: serde_json::Value,
}

/// The model asks for a tool. Nothing has been checked yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    /// Names it in the conversation.
    pub id: String,
    /// The tool.
    pub name: String,
    /// What it is given: JSON, if the model wrote it well.
    pub arguments: String,
}

/// What a model answers: words, tools it asks for, or both.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    /// Its words.
    pub text: String,
    /// The tools it asks for, in order.
    pub calls: Vec<Call>,
    /// What it thought before, if the provider says so. People do not see it;
    /// some providers (DeepSeek) refuse to go on without getting it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
}

/// What a model is asked.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    /// The conversation so far.
    pub messages: &'a [Message],
    /// What it may ask for.
    pub tools: &'a [Tool],
}

/// Why there is no answer. The words are for people.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ModelError {
    /// Nothing answers at the address.
    #[error("the model cannot be reached; is it running, and is the address right?")]
    Unreachable,
    /// It wants a key, or another one.
    #[error("the model's provider did not accept the key")]
    Key,
    /// No such model or address there.
    #[error("there is no such model at this address")]
    NotFound,
    /// Too many requests, or no credit left.
    #[error("the model's provider takes no more requests now: too many, or the credit is used up")]
    Busy,
    /// The request was refused, often because the conversation is too long or
    /// the model knows no tools.
    #[error(
        "the model refused the request; the conversation may be too long for it, or it cannot use tools"
    )]
    Refused,
    /// Something failed there.
    #[error("the model's server had an error")]
    Failed,
    /// The answer made no sense, or stopped in the middle.
    #[error("the model's answer broke off")]
    Broken,
    /// The answer was cut because it became too long.
    #[error("the model's answer became too long")]
    TooLong,
}

/// The future of [`Model::answer`].
pub type Answering<'a> = Pin<Box<dyn Future<Output = Result<Answer, ModelError>> + Send + 'a>>;

/// Something that answers a conversation.
pub trait Model: Send + Sync {
    /// Answers. Words are also sent to `words` as they come; nobody has to
    /// listen. Dropping the future stops the model.
    fn answer<'a>(
        &'a self,
        request: Request<'a>,
        words: mpsc::UnboundedSender<String>,
    ) -> Answering<'a>;
}
