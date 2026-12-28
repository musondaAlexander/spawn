//! Orchestrator assistant module: people chat with a model that works on
//! their computers (sprint "Assistant", PLAN.md). HUMAN-EYES PATH (AGENT.md
//! §3.3).
//!
//! - [`Model`]: anything that answers a conversation and can ask for tools.
//!   [`ChatApi`] is the one for the OpenAI-style API, which llama.cpp,
//!   Ollama, LM Studio and most providers offer.
//! - [`Models`]: which models there are. Data, not code: a name, an
//!   [`Address`], the model's own name and perhaps a key.
//! - [`Assistant`]: the loop between a person, a model and the tools. A
//!   command reaches a computer only as [`Cleared`]: the check let it run, or
//!   a person did.
//! - [`Chats`]: saved conversations, each of one person, and the turns that
//!   work on them in the background.
//! - [`Hands`]: what the tools do. [`SpawnHands`] works through the scheduler
//!   and the tickets, with the rights of the person who asks.

mod address;
mod chat_api;
mod chats;
mod clear;
mod hands;
mod model;
mod models;
mod providers;
mod work;

pub use address::{Address, AddressError};
pub use chat_api::{ChatApi, Offer};
pub use chats::{Chat, Chats, ChatsError, Did, Entry, View, Working};
pub use clear::{Cleared, Computer};
pub use hands::{Hands, Part, SpawnHands, Trying};
pub use model::{Answer, Answering, Call, Key, Message, Model, ModelError, Request, Tool};
pub use models::{Models, ModelsError, NewModel, Saved, migrator};
pub use providers::{PROVIDERS, Provider};
pub use work::{Assistant, Decision, Held, News, Outcome, Stop, Turn, WorkError};
