//! Where models come from, so that nobody has to know an address.

/// A provider of models with an OpenAI-style API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Provider {
    /// Names it in forms.
    pub id: &'static str,
    /// Its name.
    pub name: &'static str,
    /// Where it may be; the first that answers is taken.
    pub addresses: &'static [&'static str],
    /// It needs a key.
    pub needs_key: bool,
}

const fn online(id: &'static str, name: &'static str, at: &'static [&'static str]) -> Provider {
    Provider {
        id,
        name,
        addresses: at,
        needs_key: true,
    }
}

/// The providers Spawn knows. Any other can be used by its address.
pub const PROVIDERS: &[Provider] = &[
    online(
        "anthropic",
        "Anthropic (Claude)",
        &["https://api.anthropic.com/v1"],
    ),
    online("deepseek", "DeepSeek", &["https://api.deepseek.com/v1"]),
    online("openai", "OpenAI", &["https://api.openai.com/v1"]),
    online(
        "google",
        "Google Gemini",
        &["https://generativelanguage.googleapis.com/v1beta/openai"],
    ),
    online("mistral", "Mistral", &["https://api.mistral.ai/v1"]),
    online(
        "openrouter",
        "OpenRouter",
        &["https://openrouter.ai/api/v1"],
    ),
    Provider {
        id: "here",
        name: "On this computer (llama.cpp, Ollama, LM Studio)",
        // Their usual ports, in that order.
        addresses: &[
            "http://127.0.0.1:8080/v1",
            "http://127.0.0.1:11434/v1",
            "http://127.0.0.1:1234/v1",
        ],
        needs_key: false,
    },
];
