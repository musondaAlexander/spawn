//! Orchestrator assistant module: people chat with a model that works on
//! their computers (sprint "Assistant", PLAN.md). HUMAN-EYES PATH (AGENT.md
//! §3.3).
//!
//! - [`Model`]: anything that answers a conversation and can ask for tools.
//!   [`ChatApi`] is the one for the OpenAI-style API, which llama.cpp,
//!   Ollama, LM Studio and most providers offer.
//! - [`Models`]: which models there are. Data, not code: a name, an
//!   [`Address`], the model's own name and perhaps a key.

mod address;
mod chat_api;
mod model;
mod models;

pub use address::{Address, AddressError};
pub use chat_api::ChatApi;
pub use model::{Answer, Call, Key, Message, Model, ModelError, Request, Tool};
pub use models::{Models, ModelsError, NewModel, Saved, migrator};
