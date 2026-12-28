//! The connector against a pretend server that answers as real ones do, and
//! (when asked) against a real llama.cpp server.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::time::Duration;

use serde_json::{Value, json};
use spawn_orch_assistant::{
    Address, AddressError, Answer, Call, ChatApi, Key, Message, Model, ModelError, Request, Tool,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{mpsc, oneshot},
};

const KEY: &str = "sk-very-secret-4711";

struct Asked {
    head: String,
    body: Value,
}

/// Answers one request with `status` and `body`, in small pieces.
async fn pretend(status: &'static str, body: String) -> (Address, oneshot::Receiver<Asked>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (tell, asked) = oneshot::channel();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut raw = Vec::new();
        let (head, length) = loop {
            let mut buffer = [0; 4096];
            let read = stream.read(&mut buffer).await.unwrap();
            raw.extend_from_slice(&buffer[..read]);
            let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8(raw[..end].to_vec()).unwrap();
            let length: usize = head
                .lines()
                .find_map(|line| {
                    line.to_lowercase()
                        .strip_prefix("content-length:")?
                        .trim()
                        .parse()
                        .ok()
                })
                .unwrap();
            raw.drain(..end + 4);
            break (head, length);
        };
        while raw.len() < length {
            let mut buffer = [0; 4096];
            let read = stream.read(&mut buffer).await.unwrap();
            raw.extend_from_slice(&buffer[..read]);
        }
        let body_sent = serde_json::from_slice(&raw).unwrap();
        let _ = tell.send(Asked {
            head,
            body: body_sent,
        });
        let start = format!(
            "HTTP/1.1 {status}\r\nLocation: http://127.0.0.1:1/\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(start.as_bytes()).await.unwrap();
        // Pieces that split lines and letters.
        for piece in body.as_bytes().chunks(7) {
            if stream.write_all(piece).await.is_err() {
                return;
            }
            stream.flush().await.unwrap();
        }
    });
    (Address::parse(&address).unwrap(), asked)
}

fn stream(chunks: &[Value]) -> String {
    let mut out = String::from(": a comment\n\n");
    for chunk in chunks {
        out.push_str(&format!("data: {chunk}\r\n\r\n"));
    }
    out + "data: [DONE]\n\n"
}

fn said(text: &str) -> Value {
    json!({"choices": [{"delta": {"content": text}, "finish_reason": null}]})
}

fn finished(why: &str) -> Value {
    json!({"choices": [{"delta": {}, "finish_reason": why}]})
}

fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "list_computers",
            description: "List the computers and whether each is online",
            parameters: json!({"type": "object", "properties": {}}),
        },
        Tool {
            name: "run_command",
            description: "Run a PowerShell command on a computer and return its output",
            parameters: json!({"type": "object", "properties": {
                "computer": {"type": "string"}, "command": {"type": "string"}},
                "required": ["computer", "command"]}),
        },
    ]
}

async fn ask(model: &ChatApi, messages: &[Message]) -> (Result<Answer, ModelError>, String) {
    let (words, mut heard) = mpsc::unbounded_channel();
    let tools = tools();
    let request = Request {
        messages,
        tools: &tools,
    };
    let answer = tokio::time::timeout(Duration::from_secs(90), model.answer(request, words))
        .await
        .unwrap();
    let mut all = String::new();
    while let Ok(word) = heard.try_recv() {
        all.push_str(&word);
    }
    (answer, all)
}

async fn answers(chunks: &[Value]) -> Result<Answer, ModelError> {
    let (address, _asked) = pretend("200 OK", stream(chunks)).await;
    let model = ChatApi::new(address, "m".into(), None).unwrap();
    ask(&model, &[Message::Person("hi".into())]).await.0
}

#[tokio::test]
async fn words_come_as_they_are_said_and_the_request_is_as_the_api_wants() {
    let chunks = [
        said("Grüße, "),
        said("Zoë 👋"),
        finished("stop"),
        json!({"choices": [], "usage": {}}),
    ];
    let (address, asked) = pretend("200 OK", stream(&chunks)).await;
    let model = ChatApi::new(address, "qwen".into(), Key::new(KEY)).unwrap();
    let call = Call {
        id: "c1".into(),
        name: "list_computers".into(),
        arguments: "{}".into(),
    };
    let before = [
        Message::Instructions("rules".into()),
        Message::Person("who is there?".into()),
        Message::Model(Answer {
            text: String::new(),
            calls: vec![call],
            thinking: Some("I should look.".into()),
        }),
        Message::Result {
            call_id: "c1".into(),
            text: "FRONT DESK".into(),
        },
    ];
    let (answer, heard) = ask(&model, &before).await;
    assert_eq!(answer.unwrap().text, "Grüße, Zoë 👋");
    assert_eq!(heard, "Grüße, Zoë 👋");
    let asked = asked.await.unwrap();
    assert!(
        asked.head.starts_with("POST /v1/chat/completions "),
        "{}",
        asked.head
    );
    assert!(
        asked.head.contains(&format!("Bearer {KEY}")),
        "the key is sent"
    );
    assert_eq!(asked.body["model"], "qwen");
    assert_eq!(asked.body["stream"], true);
    assert_eq!(asked.body["tools"][1]["function"]["name"], "run_command");
    assert_eq!(
        asked.body["messages"],
        json!([
            {"role": "system", "content": "rules"},
            {"role": "user", "content": "who is there?"},
            {"role": "assistant", "content": "", "tool_calls": [
                {"id": "c1", "type": "function", "function": {"name": "list_computers", "arguments": "{}"}}],
                "reasoning_content": "I should look."},
            {"role": "tool", "tool_call_id": "c1", "content": "FRONT DESK"},
        ])
    );
}

#[tokio::test]
async fn calls_are_joined_from_their_pieces() {
    let piece = |index: usize, id: Option<&str>, name: Option<&str>, arguments: &str| {
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": index, "id": id, "function": {"name": name, "arguments": arguments}}]}}]})
    };
    let answer = answers(&[
        piece(0, Some("a"), Some("run_command"), ""),
        piece(0, None, None, "{\"computer\":\"FRONT DESK\","),
        piece(0, None, None, "\"command\":\"ver\"}"),
        piece(1, Some("b"), Some("list_computers"), "{}"),
        finished("tool_calls"),
    ])
    .await
    .unwrap();
    assert_eq!(answer.calls.len(), 2);
    assert_eq!(answer.calls[0].id, "a");
    assert_eq!(
        answer.calls[0].arguments,
        "{\"computer\":\"FRONT DESK\",\"command\":\"ver\"}"
    );
    assert_eq!(answer.calls[1].name, "list_computers");

    // Whole calls without an index, one of them without an id.
    let whole = |id: &str| {
        json!({"choices": [{"delta": {"tool_calls": [
            {"id": id, "function": {"name": "list_computers", "arguments": "{}"}}]}}]})
    };
    let answer = answers(&[whole("x"), whole(""), finished("stop")])
        .await
        .unwrap();
    let ids: Vec<_> = answer.calls.iter().map(|call| call.id.as_str()).collect();
    assert_eq!(ids, ["x", "call_1"]);
}

/// DeepSeek refuses the next request if it does not get its thinking back.
#[tokio::test]
async fn thinking_is_kept_and_not_taken_for_words() {
    let thinks =
        |text: Value| json!({"choices": [{"delta": {"content": null, "reasoning_content": text}}]});
    let chunks = [
        thinks(json!("Who ")),
        thinks(json!("asks?")),
        said("You."),
        finished("stop"),
    ];
    let (address, _asked) = pretend("200 OK", stream(&chunks)).await;
    let model = ChatApi::new(address, "m".into(), None).unwrap();
    let (answer, heard) = ask(&model, &[Message::Person("hi".into())]).await;
    let answer = answer.unwrap();
    assert_eq!(answer.thinking.as_deref(), Some("Who asks?"));
    assert_eq!((&*answer.text, &*heard), ("You.", "You."));
    // Conversations saved without it can still be read.
    let old: Answer = serde_json::from_value(json!({"text": "a", "calls": []})).unwrap();
    assert_eq!(old.thinking, None);
}

#[tokio::test]
async fn an_answer_that_is_not_whole_is_no_answer() {
    let half = json!({"choices": [{"delta": {"tool_calls": [
        {"index": 0, "id": "a", "function": {"name": "run_command", "arguments": "{\"comm"}}]}}]});
    assert_eq!(
        answers(std::slice::from_ref(&half)).await,
        Err(ModelError::Broken)
    );
    assert_eq!(
        answers(&[half, finished("length")]).await,
        Err(ModelError::TooLong)
    );
    assert_eq!(answers(&[finished("stop")]).await, Err(ModelError::Broken));
    for why in ["insufficient_system_resource", "content_filter", "aborted"] {
        assert_eq!(
            answers(&[said("a"), finished(why)]).await,
            Err(ModelError::Failed)
        );
    }
    assert_eq!(
        answers(&[said("a"), json!("nonsense")]).await,
        Err(ModelError::Broken)
    );
    assert_eq!(
        answers(&[said("a"), json!({"error": {"message": "out of memory"}})]).await,
        Err(ModelError::Failed)
    );
}

#[tokio::test]
async fn refusals_say_what_is_wrong_and_nobody_is_followed_elsewhere() {
    for (status, want) in [
        ("401 Unauthorized", ModelError::Key),
        ("404 Not Found", ModelError::NotFound),
        ("429 Too Many Requests", ModelError::Busy),
        ("400 Bad Request", ModelError::Refused),
        ("503 Service Unavailable", ModelError::Failed),
        ("307 Temporary Redirect", ModelError::Unreachable),
    ] {
        let (address, _asked) = pretend(status, "{}".into()).await;
        let model = ChatApi::new(address, "m".into(), Key::new(KEY)).unwrap();
        let (answer, _) = ask(&model, &[Message::Person("hi".into())]).await;
        assert_eq!(answer, Err(want), "{status}");
    }
    let nobody = Address::parse("http://127.0.0.1:9").unwrap();
    let model = ChatApi::new(nobody, "m".into(), Key::new(KEY)).unwrap();
    let (answer, _) = ask(&model, &[Message::Person("hi".into())]).await;
    assert_eq!(answer, Err(ModelError::Unreachable));
    assert!(
        !format!("{model:?}").contains(KEY),
        "a key is never printed"
    );
}

/// Some networks cut secure connections while they are set up.
#[tokio::test]
async fn a_connection_that_is_cut_is_tried_again() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("https://{}", listener.local_addr().unwrap());
    let cut = tokio::spawn(async move {
        for _ in 0..4 {
            drop(listener.accept().await.unwrap());
        }
    });
    let address = Address::parse(&address).unwrap();
    let model = ChatApi::new(address, "m".into(), Key::new(KEY)).unwrap();
    let (answer, _) = ask(&model, &[Message::Person("hi".into())]).await;
    assert_eq!(answer, Err(ModelError::Unreachable));
    let four = tokio::time::timeout(Duration::from_secs(5), cut).await;
    assert!(four.is_ok(), "it was tried four times");
}

#[test]
fn only_this_computer_is_reached_without_https() {
    let shown = |text: &str| Address::parse(text).map(|a| (a.to_string(), a.is_here()));
    for (typed, address, here) in [
        ("http://127.0.0.1:8080", "http://127.0.0.1:8080/v1", true),
        (
            " http://localhost:11434/v1/ ",
            "http://localhost:11434/v1",
            true,
        ),
        ("http://[::1]:8080", "http://[::1]:8080/v1", true),
        (
            "https://api.example.com/v1",
            "https://api.example.com/v1",
            false,
        ),
        (
            "https://example.com/v1beta/openai/",
            "https://example.com/v1beta/openai",
            false,
        ),
    ] {
        assert_eq!(shown(typed), Ok((address.to_owned(), here)));
    }
    for typed in [
        "http://192.168.1.5:8080",
        "http://api.example.com/v1",
        "http://localhost.example.com",
    ] {
        assert_eq!(shown(typed), Err(AddressError::Unprotected), "{typed}");
    }
    for typed in [
        "",
        "127.0.0.1:8080",
        "file:///C:/x",
        "https://me:pw@example.com",
        "https://example.com/v1?key=1",
    ] {
        assert_eq!(shown(typed), Err(AddressError::Unreadable), "{typed}");
    }
}

/// With a llama.cpp server and a real model:
///
/// ```text
/// llama-server -m Qwen3-4B-Q4_K_M.gguf --jinja -ngl 99 -fa on -c 8192 --port 8080
/// SPAWN_TEST_MODEL=http://127.0.0.1:8080 cargo test -p spawn-orch-assistant --test chat_api real -- --ignored
/// ```
///
/// A provider's model needs `SPAWN_TEST_NAME` and `SPAWN_TEST_KEY` too.
#[tokio::test]
#[ignore = "needs a llama.cpp server"]
async fn a_real_model_uses_the_tools() {
    let given = |name| std::env::var(name).unwrap_or_default();
    let address = Address::parse(&given("SPAWN_TEST_MODEL")).unwrap();
    let key = Key::new(&given("SPAWN_TEST_KEY"));
    let model = ChatApi::new(address, given("SPAWN_TEST_NAME"), key).unwrap();
    let mut talk = vec![
        Message::Instructions("You look after computers with the tools.".into()),
        Message::Person("Is the print service running on FRONT DESK?".into()),
    ];
    let answer = ask(&model, &talk).await.0.unwrap();
    println!("{answer:?}");
    assert_eq!(answer.calls[0].name, "run_command");
    let given: Value = serde_json::from_str(&answer.calls[0].arguments).unwrap();
    assert_eq!(given["computer"], "FRONT DESK");
    let call_id = answer.calls[0].id.clone();
    talk.push(Message::Model(answer));
    talk.push(Message::Result {
        call_id,
        text: "Status: Running  Name: Spooler".into(),
    });
    let (answer, heard) = ask(&model, &talk).await;
    let answer = answer.unwrap();
    println!("{answer:?}");
    assert!(answer.calls.is_empty() && answer.text.to_lowercase().contains("running"));
    assert_eq!(heard, answer.text);
}
