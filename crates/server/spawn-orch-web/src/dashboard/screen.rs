//! A computer's screen in the browser. HUMAN-EYES PATH.
//!
//! The page opens a WebSocket, which carries pictures one way and what the
//! viewer does the other way. Browsers let any website open WebSockets to
//! this machine, so this one **must name our own page as its `Origin`**, on
//! top of the session cookie, which other sites cannot send. Whether the
//! person may still see screens is looked at again every few seconds.

use std::time::{Duration, Instant};

use askama::Template;
use axum::{
    Extension,
    extract::{
        Path, State as Shared,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde::{Deserialize, Serialize};
use spawn_orch_relay::{Button, FromScreen, Input, ScreenProblem, ToScreen};
use spawn_orch_scheduler::{ScreenView, may_see_screens};
use tokio::time::{MissedTickBehavior, interval};

use super::{
    Dashboard, Signed, cookie,
    pages::{Frame, Problem, page},
    view,
};

/// How often it is checked that the viewer is still signed in and allowed.
const CHECK: Duration = Duration::from_secs(5);
/// The largest message a page sends.
const MAX_MESSAGE: usize = 1024;

#[derive(Template)]
#[template(path = "screen.html")]
struct ScreenPage {
    frame: Frame,
    id: String,
    name: String,
}

/// `GET /computers/{id}/screen`
pub(super) async fn screen(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
) -> Result<Response, Problem> {
    let node = dashboard.0.registry.node(&signed.principal, &id).await?;
    if !may_see_screens(&signed.principal) {
        return Err(forbidden());
    }
    let name = view::name_of(&node);
    page(
        StatusCode::OK,
        &ScreenPage {
            frame: Frame::new(format!("Screen of {name}"), "computers", &signed),
            id: node.node_id,
            name,
        },
    )
}

fn forbidden() -> Problem {
    Problem::forbidden(
        "Your account cannot see the screens of computers. Ask an administrator for access.",
    )
}

/// `GET /computers/{id}/screen/live`: the WebSocket.
pub(super) async fn live(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    headers: HeaderMap,
    socket: WebSocketUpgrade,
) -> Result<Response, Problem> {
    // The guard has refused a foreign origin; here there has to be one.
    let session = cookie(&headers).map(str::to_owned);
    let (Some(session), true) = (session, headers.contains_key(header::ORIGIN)) else {
        return Err(forbidden());
    };
    if !may_see_screens(&signed.principal) {
        return Err(forbidden());
    }
    Ok(socket
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .on_upgrade(move |socket| watch(dashboard, signed, session, id, socket)))
}

/// What the page is told, besides pictures.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum ToPage {
    /// The person is being asked.
    Asking { seconds: u32 },
    /// It is shown from now on.
    Allowed { control: bool },
    /// The monitors, and the size of the pictures that follow.
    Monitors {
        count: u8,
        shown: u8,
        width: u16,
        height: u16,
    },
    /// Where the computer's own pointer is.
    Pointer { x: u16, y: u16, visible: bool },
    /// It is over: why, in words.
    Over { title: String, text: &'static str },
}

/// What the page sends.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FromPage {
    Shown(u32),
    Monitor(u8),
    Move(u16, u16),
    Press(Which, bool),
    Wheel(i16, i16),
    Key(u8, bool),
    Text(String),
    LetGo,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Which {
    Left,
    Right,
    Middle,
}

impl From<FromPage> for ToScreen {
    fn from(message: FromPage) -> Self {
        Self::Do(match message {
            FromPage::Shown(seq) => return Self::Shown { seq },
            FromPage::Monitor(monitor) => return Self::Monitor(monitor),
            FromPage::Move(x, y) => Input::Move { x, y },
            FromPage::Press(which, down) => Input::Button {
                button: match which {
                    Which::Left => Button::Left,
                    Which::Right => Button::Right,
                    Which::Middle => Button::Middle,
                },
                down,
            },
            FromPage::Wheel(across, up) => Input::Wheel { across, up },
            FromPage::Key(key, down) => Input::Key { key, down },
            FromPage::Text(text) => Input::Text(text),
            FromPage::LetGo => Input::LetGo,
        })
    }
}

/// Why it is over.
enum Over {
    /// The page was closed.
    Left,
    /// The computer's side ended it, perhaps without a word.
    There(Option<ScreenProblem>),
    /// The viewer is signed out, or may not see it any more.
    NotAllowed,
    /// It never started.
    Offline,
}

impl Over {
    fn words(&self, name: &str, heard: bool) -> (String, &'static str) {
        let there = |title: &str| title.replace("{}", name);
        match self {
            Self::Left => (String::new(), ""),
            Self::NotAllowed => (
                "You are signed out".into(),
                "Open Spawn Dashboard again, then come back to this computer.",
            ),
            Self::Offline => (
                there("{} is offline"),
                "Check that it is on and has internet access, then try again.",
            ),
            Self::There(None) if !heard => (
                there("{} needs a newer Spawn"),
                "Its version cannot show the screen yet. Update it from its page, then try again.",
            ),
            Self::There(None) => (
                there("The connection to {} was lost"),
                "It may have gone offline, or the person ended your access.",
            ),
            Self::There(Some(problem)) => match problem {
                ScreenProblem::Declined => (
                    "The person said no".into(),
                    "Talk to them first, then ask again.",
                ),
                ScreenProblem::NoAnswer => (
                    "Nobody answered".into(),
                    "The question on their screen closed by itself. Ask again when they are there.",
                ),
                ScreenProblem::NobodyThere => (
                    there("Nobody is at {}"),
                    "Somebody has to be signed in there to allow it. An administrator of that \
                     computer can also turn the question off, in its Spawn window.",
                ),
                ScreenProblem::Busy => (
                    "Not now".into(),
                    "Somebody else sees this screen, or it was asked for too often. Try again in \
                     a few minutes.",
                ),
                ScreenProblem::Unsupported => (
                    there("{} cannot show its screen"),
                    "Spawn shows the screens of Windows computers only so far.",
                ),
                ScreenProblem::NoEncoder => (
                    there("{} cannot send video"),
                    "Its Windows is an N edition. Install the Media Feature Pack there, then try \
                     again.",
                ),
                ScreenProblem::Stopped => (
                    "The person pressed Stop".into(),
                    "They can see that you were watching. Ask again if you still need to.",
                ),
                ScreenProblem::Failed => (
                    "The screen stopped".into(),
                    "Its monitor may be off or its session has changed. Try again.",
                ),
            },
        }
    }
}

async fn tell(socket: &mut WebSocket, message: &ToPage) -> Result<(), Over> {
    let text = serde_json::to_string(message).map_err(|_| Over::Left)?;
    let sent = socket.send(Message::Text(text.into())).await;
    sent.map_err(|_| Over::Left)
}

async fn watch(
    dashboard: Dashboard,
    signed: Signed,
    session: String,
    id: String,
    mut socket: WebSocket,
) {
    let name = match dashboard.0.registry.node(&signed.principal, &id).await {
        Ok(node) => view::name_of(&node),
        Err(_) => "This computer".to_owned(),
    };
    let mut heard = false;
    let seen = dashboard.0.scheduler.see_screen(&signed.principal, &id);
    let over = match seen.await {
        Ok(mut view) => {
            let over = carry(
                &dashboard,
                &signed,
                &session,
                &mut view,
                &mut socket,
                &mut heard,
            );
            let over = over.await;
            view.end().await;
            over
        }
        Err(err) => {
            tracing::info!(%err, "a screen was not shown");
            Over::Offline
        }
    };
    if !matches!(over, Over::Left) {
        let (title, text) = over.words(&name, heard);
        let _ = tell(&mut socket, &ToPage::Over { title, text }).await;
        let _ = socket.send(Message::Close(None)).await;
    }
}

/// Carries messages both ways until one side ends it.
async fn carry(
    dashboard: &Dashboard,
    signed: &Signed,
    session: &str,
    view: &mut ScreenView,
    socket: &mut WebSocket,
    heard: &mut bool,
) -> Over {
    let mut check = interval(CHECK);
    check.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut picture = Vec::new();
    // Used since the last check: only that keeps the session from idling out.
    let mut active = true;
    loop {
        tokio::select! {
            message = view.next() => {
                let Some(message) = message else {
                    return Over::There(None);
                };
                *heard = true;
                if let Err(over) = show(message, &mut picture, socket).await {
                    return over;
                }
            }
            message = socket.recv() => {
                let text = match message {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    _ => return Over::Left,
                };
                let Ok(message) = serde_json::from_str::<FromPage>(&text) else {
                    tracing::warn!("a screen page sent something that makes no sense");
                    return Over::Left;
                };
                active |= !matches!(message, FromPage::Shown(_));
                if view.say(&message.into()).await.is_err() {
                    return Over::There(None);
                }
            }
            _ = check.tick() => {
                let now = Instant::now();
                let open = dashboard.store(|store| store.session(session, active, now));
                active = false;
                if open.is_none() {
                    return Over::NotAllowed;
                }
                match dashboard.0.registry.renew(&signed.principal).await {
                    Ok(principal) if may_see_screens(&principal) => {}
                    _ => return Over::NotAllowed,
                }
            }
        }
    }
}

/// Passes one message on to the page. Pictures go as bytes: 1 for a whole
/// one (else 0), the number (four bytes, smallest first), then the picture.
async fn show(
    message: FromScreen,
    picture: &mut Vec<u8>,
    socket: &mut WebSocket,
) -> Result<(), Over> {
    /// Far more than an encoder makes; a broken one must not fill the memory.
    const LARGEST: usize = 16 * 1024 * 1024;
    let message = match message {
        FromScreen::Picture {
            seq,
            whole,
            last,
            bytes,
        } => {
            if picture.is_empty() {
                picture.push(u8::from(whole));
                picture.extend(seq.to_le_bytes());
            }
            if picture.len() + bytes.len() > LARGEST {
                return Err(Over::There(Some(ScreenProblem::Failed)));
            }
            picture.extend(bytes);
            if last {
                let whole = Message::Binary(std::mem::take(picture).into());
                socket.send(whole).await.map_err(|_| Over::Left)?;
            }
            return Ok(());
        }
        FromScreen::Asking { seconds } => ToPage::Asking { seconds },
        FromScreen::Allowed { control } => ToPage::Allowed { control },
        FromScreen::Monitors {
            count,
            shown,
            width,
            height,
        } => ToPage::Monitors {
            count,
            shown,
            width,
            height,
        },
        FromScreen::Pointer { x, y, visible } => ToPage::Pointer { x, y, visible },
        FromScreen::Refused(problem) | FromScreen::Ended(problem) => {
            return Err(Over::There(Some(problem)));
        }
    };
    tell(socket, &message).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_and_the_service_speak_the_same_words() {
        for (text, expected) in [
            (r#"{"shown":7}"#, ToScreen::Shown { seq: 7 }),
            (r#"{"monitor":1}"#, ToScreen::Monitor(1)),
            (
                r#"{"move":[0,65535]}"#,
                ToScreen::Do(Input::Move { x: 0, y: 65535 }),
            ),
            (
                r#"{"press":["right",true]}"#,
                ToScreen::Do(Input::Button {
                    button: Button::Right,
                    down: true,
                }),
            ),
            (
                r#"{"wheel":[0,-120]}"#,
                ToScreen::Do(Input::Wheel {
                    across: 0,
                    up: -120,
                }),
            ),
            (
                r#"{"key":[13,false]}"#,
                ToScreen::Do(Input::Key {
                    key: 13,
                    down: false,
                }),
            ),
            (r#"{"text":"é"}"#, ToScreen::Do(Input::Text("é".into()))),
            (r#""let_go""#, ToScreen::Do(Input::LetGo)),
        ] {
            let message: FromPage = serde_json::from_str(text).unwrap();
            assert_eq!(ToScreen::from(message), expected, "{text}");
        }
        let words = serde_json::to_string(&ToPage::Allowed { control: true }).unwrap();
        assert_eq!(words, r#"{"allowed":{"control":true}}"#);
    }
}
