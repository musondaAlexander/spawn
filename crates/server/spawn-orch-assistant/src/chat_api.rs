//! The OpenAI-style chat API (`/chat/completions`, streamed).

use std::{
    net::{IpAddr, Ipv4Addr},
    sync::Arc,
    time::Duration,
};

use reqwest::{Client, RequestBuilder, Response, StatusCode, redirect::Policy};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::{
    address::Address,
    model::{Answer, Answering, Call, Key, Message, Model, ModelError, Request},
};

const CONNECT: Duration = Duration::from_secs(15);
/// Tries at a secure connection. Some networks cut them, often only over IPv6.
const TRIES: usize = 4;
/// A model on this computer may read for minutes before its first word.
const SILENCE: Duration = Duration::from_secs(300);
/// Most bytes of one answer, with everything around it.
const MAX_ANSWER: usize = 8 * 1024 * 1024;
/// A list of models comes at once, or not at all.
const LISTING: Duration = Duration::from_secs(20);
/// Most tools asked for at once.
const MAX_CALLS: usize = 16;

/// A model behind an OpenAI-style API.
#[derive(Debug, Clone)]
pub struct ChatApi {
    client: Client,
    /// The same, over IPv4 only.
    over_v4: Client,
    address: Address,
    model: String,
    key: Option<Key>,
}

impl ChatApi {
    /// `model` is the provider's name for it; a llama.cpp server ignores it.
    ///
    /// # Errors
    /// [`ModelError::Unreachable`] if no secure connection can be set up.
    pub fn new(address: Address, model: String, key: Option<Key>) -> Result<Self, ModelError> {
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        #[allow(
            deprecated,
            reason = "ring chosen deliberately; PQ migration in BACKLOG"
        )]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| ModelError::Unreachable)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let client = |from: Option<IpAddr>| {
            let mut client = Client::builder()
                .tls_backend_preconfigured(tls.clone())
                .user_agent("spawn")
                // Nobody leads the key and the conversation elsewhere.
                .redirect(Policy::none())
                .local_address(from)
                .connect_timeout(CONNECT)
                .read_timeout(SILENCE);
            if address.is_here() {
                client = client.no_proxy();
            }
            client.build().map_err(|_| ModelError::Unreachable)
        };
        Ok(Self {
            client: client(None)?,
            over_v4: client(Some(Ipv4Addr::UNSPECIFIED.into()))?,
            address,
            model,
            key,
        })
    }

    /// Sends what `ask` makes, with the key. Tries again only if there was no
    /// connection: then nothing was sent, so nothing is asked twice.
    async fn send(&self, ask: impl Fn(&Client) -> RequestBuilder) -> Result<Response, ModelError> {
        let tries = if self.address.is_encrypted() {
            TRIES
        } else {
            1
        };
        for number in 1..=tries {
            let client = if number % 2 == 1 {
                &self.client
            } else {
                &self.over_v4
            };
            let mut request = ask(client);
            if let Some(key) = &self.key {
                request = request.bearer_auth(key.expose());
            }
            match request.send().await {
                Ok(response) => return Ok(response),
                Err(err) => {
                    tracing::info!(%err, number, host = self.address.host(), "the model cannot be reached");
                    if !err.is_connect() {
                        break;
                    }
                }
            }
        }
        Err(ModelError::Unreachable)
    }

    /// The models that can be asked here, as the provider lists them.
    ///
    /// # Errors
    /// [`ModelError`]; `Key` if the provider does not accept the key.
    pub async fn offers(&self) -> Result<Vec<Offer>, ModelError> {
        let listing = async {
            let mut response = self
                .send(|client| client.get(self.address.models()))
                .await?;
            let status = response.status();
            if !status.is_success() {
                tracing::info!(%status, host = self.address.host(), "no list of models");
                return Err(match refusal(status) {
                    // Google's answer to a wrong key.
                    ModelError::Refused if self.key.is_some() => ModelError::Key,
                    other => other,
                });
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| ModelError::Broken)? {
                body.extend_from_slice(&chunk);
                if body.len() > MAX_ANSWER {
                    return Err(ModelError::TooLong);
                }
            }
            let list: Listing = serde_json::from_slice(&body).map_err(|_| ModelError::Broken)?;
            Ok(list.data.into_iter().filter_map(Listed::offer).collect())
        };
        tokio::time::timeout(LISTING, listing)
            .await
            .map_err(|_| ModelError::Unreachable)?
    }

    fn body(&self, request: Request<'_>) -> Value {
        let mut body = json!({
            "model": self.model,
            "stream": true,
            "messages": request.messages.iter().map(message).collect::<Vec<_>>(),
        });
        if !request.tools.is_empty() {
            body["tools"] = request
                .tools
                .iter()
                .map(|tool| {
                    json!({"type": "function", "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    }})
                })
                .collect();
        }
        if self.address.is_here() {
            // Small models think for long before each step. Providers refuse
            // fields they do not know, so only here.
            body["chat_template_kwargs"] = json!({"enable_thinking": false});
        }
        body
    }

    async fn ask(
        &self,
        request: Request<'_>,
        words: &mpsc::UnboundedSender<String>,
    ) -> Result<Answer, ModelError> {
        let body = self.body(request);
        let mut response = self
            .send(|client| client.post(self.address.completions()).json(&body))
            .await?;
        let status = response.status();
        if !status.is_success() {
            tracing::info!(%status, host = self.address.host(), "the model gave no answer");
            return Err(refusal(status));
        }
        let (mut reading, mut line, mut size) = (Reading::default(), Vec::new(), 0);
        while let Some(chunk) = response.chunk().await.map_err(|_| ModelError::Broken)? {
            size += chunk.len();
            if size > MAX_ANSWER {
                return Err(ModelError::TooLong);
            }
            for byte in chunk {
                if byte != b'\n' {
                    line.push(byte);
                    continue;
                }
                if let Some(said) = reading.line(&line)? {
                    let _ = words.send(said);
                }
                line.clear();
            }
        }
        if let Some(said) = reading.line(&line)? {
            let _ = words.send(said);
        }
        reading.finish()
    }
}

impl Model for ChatApi {
    fn answer<'a>(
        &'a self,
        request: Request<'a>,
        words: mpsc::UnboundedSender<String>,
    ) -> Answering<'a> {
        Box::pin(async move { self.ask(request, &words).await })
    }
}

fn message(message: &Message) -> Value {
    match message {
        Message::Instructions(text) => json!({"role": "system", "content": text}),
        Message::Person(text) => json!({"role": "user", "content": text}),
        Message::Result { call_id, text } => {
            json!({"role": "tool", "tool_call_id": call_id, "content": text})
        }
        Message::Model(answer) => {
            let mut said = json!({"role": "assistant", "content": answer.text});
            if !answer.calls.is_empty() {
                said["tool_calls"] = answer
                    .calls
                    .iter()
                    .map(|call| {
                        json!({"id": call.id, "type": "function", "function": {
                            "name": call.name,
                            "arguments": call.arguments,
                        }})
                    })
                    .collect();
            }
            if let Some(thinking) = &answer.thinking {
                said["reasoning_content"] = json!(thinking);
            }
            said
        }
    }
}

fn refusal(status: StatusCode) -> ModelError {
    match status.as_u16() {
        401 | 403 => ModelError::Key,
        404 => ModelError::NotFound,
        402 | 429 => ModelError::Busy,
        400..=499 => ModelError::Refused,
        500..=599 => ModelError::Failed,
        _ => ModelError::Unreachable,
    }
}

/// A model a provider offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// The provider's id for it.
    pub id: String,
    /// Its name for people.
    pub name: String,
}

#[derive(Deserialize)]
struct Listing {
    data: Vec<Listed>,
}

#[derive(Deserialize)]
struct Listed {
    id: String,
    #[serde(alias = "name")]
    display_name: Option<String>,
    supported_parameters: Option<Vec<String>>,
}

/// In the names of models that hear, draw or measure text, but do not chat.
/// Providers list them all together.
const NOT_CHAT: &[&str] = &[
    "embed",
    "whisper",
    "tts",
    "dall-e",
    "image",
    "audio",
    "realtime",
    "moderation",
    "transcribe",
    "ocr",
    "sora",
    "veo",
    "imagen",
    "aqa",
];

impl Listed {
    /// Leaves out what cannot work with tools, as far as that is known.
    fn offer(self) -> Option<Offer> {
        let no_tools = self
            .supported_parameters
            .is_some_and(|all| !all.iter().any(|one| one == "tools"));
        let id = self.id.to_lowercase();
        if no_tools || self.id.is_empty() || NOT_CHAT.iter().any(|word| id.contains(word)) {
            return None;
        }
        let short = self.id.rsplit(['/', '\\']).next().unwrap_or(&self.id);
        let name = self
            .display_name
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| short.trim_end_matches(".gguf").to_owned());
        Some(Offer { id: self.id, name })
    }
}

#[derive(Deserialize)]
struct Chunk {
    #[serde(default)]
    choices: Vec<Choice>,
    error: Option<Value>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    delta: Delta,
    finish_reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct Delta {
    content: Option<String>,
    reasoning_content: Option<String>,
    tool_calls: Option<Vec<CallDelta>>,
}

#[derive(Deserialize)]
struct CallDelta {
    index: Option<usize>,
    id: Option<String>,
    function: Option<FunctionDelta>,
}

#[derive(Deserialize)]
struct FunctionDelta {
    name: Option<String>,
    arguments: Option<String>,
}

/// An answer while it comes in.
#[derive(Default)]
struct Reading {
    answer: Answer,
    finished: Option<String>,
}

impl Reading {
    /// One line of the stream; gives back new words.
    fn line(&mut self, line: &[u8]) -> Result<Option<String>, ModelError> {
        let line = std::str::from_utf8(line).map_err(|_| ModelError::Broken)?;
        // Other lines are comments and names of events.
        let Some(data) = line.trim_end().strip_prefix("data:").map(str::trim) else {
            return Ok(None);
        };
        if data.is_empty() || data == "[DONE]" {
            return Ok(None);
        }
        let chunk: Chunk = serde_json::from_str(data).map_err(|_| ModelError::Broken)?;
        if chunk.error.is_some() {
            return Err(ModelError::Failed);
        }
        let Some(choice) = chunk.choices.into_iter().next() else {
            return Ok(None);
        };
        if choice.finish_reason.is_some() {
            self.finished = choice.finish_reason;
        }
        for (place, delta) in choice.delta.tool_calls.into_iter().flatten().enumerate() {
            self.call(place, delta)?;
        }
        if let Some(thought) = choice.delta.reasoning_content {
            let thinking = self.answer.thinking.get_or_insert_default();
            thinking.push_str(&thought);
        }
        let said = choice.delta.content.filter(|text| !text.is_empty());
        if let Some(said) = &said {
            self.answer.text.push_str(said);
        }
        Ok(said)
    }

    /// A call comes in pieces, joined by their index. Some providers leave
    /// the index out and send each call whole.
    fn call(&mut self, place: usize, delta: CallDelta) -> Result<(), ModelError> {
        let calls = &mut self.answer.calls;
        let at = match delta.index {
            Some(index) => index,
            None if delta.id.is_some() => calls.len(),
            None => place,
        };
        if at > calls.len() || at >= MAX_CALLS {
            return Err(ModelError::Broken);
        }
        if at == calls.len() {
            calls.push(Call {
                id: String::new(),
                name: String::new(),
                arguments: String::new(),
            });
        }
        let call = &mut calls[at];
        if let Some(id) = delta.id.filter(|id| !id.is_empty()) {
            call.id = id;
        }
        if let Some(function) = delta.function {
            call.name.push_str(function.name.as_deref().unwrap_or(""));
            call.arguments
                .push_str(function.arguments.as_deref().unwrap_or(""));
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Answer, ModelError> {
        match self.finished.as_deref() {
            // The connection ended early: half a command must never run.
            None => return Err(ModelError::Broken),
            Some("length") => return Err(ModelError::TooLong),
            Some("stop" | "tool_calls" | "function_call") => {}
            // Cut off by a filter, or because the provider had no room.
            Some(why) => {
                tracing::info!(why, "the model stopped before the end");
                return Err(ModelError::Failed);
            }
        }
        for (at, call) in self.answer.calls.iter_mut().enumerate() {
            if call.name.is_empty() {
                return Err(ModelError::Broken);
            }
            if call.id.is_empty() {
                call.id = format!("call_{at}");
            }
        }
        if self.answer.text.trim().is_empty() && self.answer.calls.is_empty() {
            return Err(ModelError::Broken);
        }
        Ok(self.answer)
    }
}
