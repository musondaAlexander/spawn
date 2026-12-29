//! Showing this computer's screen to a control machine that has access.
//! HUMAN-EYES PATH (authorization).
//!
//! The [`desk`](crate::desk) asks the person in front of the screen and says
//! what is allowed; this module carries that out. The screen is captured by
//! a program of its own in the person's session ([`helper`]), which also
//! shows the bar that says who is watching: without the bar there is no
//! picture, because both are the same program. The agent sits between the
//! two and **drops mouse and keyboard input unless control was allowed**.
//!
//! It ends when the viewer leaves, the connection or the access ends, or the
//! person presses *Stop*.

use std::{fmt::Write as _, path::PathBuf, time::Duration};

use spawn_core::net::{RecvStream, SendStream};
use spawn_proto::{
    PublicKeyBytes, RequestId, read_frame,
    screen::{FromScreen, Input, MAX_TEXT, ScreenProblem, ToHelper, ToScreen},
    write_frame,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::mpsc,
    time::timeout,
};

use crate::{controls::clean_name, desk::Event};

#[cfg(windows)]
#[path = "screen/windows.rs"]
mod helper;
#[cfg(not(windows))]
#[path = "screen/none.rs"]
mod helper;

/// Time for the viewer's first message.
const GREETING: Duration = Duration::from_secs(10);

/// A question for the desk.
#[derive(Debug)]
pub(crate) struct Ask {
    pub id: RequestId,
    /// The control machine; the key is proven and has access.
    pub from: PublicKeyBytes,
    /// Who sits there (a claim, made safe to show).
    pub who: String,
    pub answer: mpsc::Sender<Verdict>,
}

/// What the desk says to an [`Ask`]: perhaps `Asking`, then one of the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The person is asked, and has this many seconds.
    Asking(u32),
    No(ScreenProblem),
    Yes {
        control: bool,
    },
}

/// What a link needs to serve screens.
#[derive(Debug, Clone)]
pub(crate) struct Screens {
    pub desk: mpsc::Sender<Event>,
    /// The program that captures the screen.
    pub program: PathBuf,
}

fn new_id() -> Option<RequestId> {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes).ok()?;
    let mut id = String::from("s_");
    for byte in bytes {
        let _ = write!(id, "{byte:02x}");
    }
    Some(RequestId(id))
}

/// Tells the desk that a screen is not asked for or shown any more, however
/// that came about.
struct Over {
    id: RequestId,
    desk: mpsc::Sender<Event>,
}

impl Drop for Over {
    fn drop(&mut self) {
        let (id, desk) = (self.id.clone(), self.desk.clone());
        tokio::spawn(async move {
            let _ = desk.send(Event::ScreenOver(id)).await;
        });
    }
}

/// Serves one screen stream of the control machine `from`.
pub(crate) async fn serve(
    mut send: SendStream,
    recv: RecvStream,
    from: PublicKeyBytes,
    screens: Option<Screens>,
) {
    // Reading may not be interrupted halfway, so it has a task.
    let (heard, mut viewer) = mpsc::channel(64);
    let reader = tokio::spawn(hear(recv, heard));
    if let Some(end) = session(&mut send, &mut viewer, from, screens).await {
        let _ = write_frame(&mut send, &end).await;
        let _ = send.finish();
    }
    reader.abort();
}

async fn hear<T: serde::de::DeserializeOwned>(
    mut from: impl AsyncRead + Unpin,
    to: mpsc::Sender<T>,
) {
    while let Ok(Some(message)) = read_frame::<_, T>(&mut from).await {
        if to.send(message).await.is_err() {
            return;
        }
    }
}

/// Returns the last message for the viewer; `None` if they are gone.
async fn session(
    send: &mut SendStream,
    viewer: &mut mpsc::Receiver<ToScreen>,
    from: PublicKeyBytes,
    screens: Option<Screens>,
) -> Option<FromScreen> {
    let Ok(Some(ToScreen::Ask { who })) = timeout(GREETING, viewer.recv()).await else {
        return None;
    };
    let refused = |problem| Some(FromScreen::Refused(problem));
    let Some(screens) = screens.filter(|screens| helper::possible(&screens.program)) else {
        return refused(ScreenProblem::Unsupported);
    };
    let id = new_id()?;
    let who = clean_name(&who);
    let (answer, mut verdicts) = mpsc::channel(2);
    let ask = Ask {
        id: id.clone(),
        from,
        who: who.clone(),
        answer,
    };
    screens.desk.send(Event::Screen(ask)).await.ok()?;
    let _over = Over {
        id,
        desk: screens.desk,
    };
    let control = loop {
        tokio::select! {
            verdict = verdicts.recv() => match verdict {
                Some(Verdict::Asking(seconds)) => {
                    write_frame(send, &FromScreen::Asking { seconds }).await.ok()?;
                }
                Some(Verdict::No(problem)) => return refused(problem),
                Some(Verdict::Yes { control }) => break control,
                None => return refused(ScreenProblem::Failed),
            },
            message = viewer.recv() => {
                // Nothing counts before the answer; `None`: they hung up.
                message?;
            }
        }
    };
    let (_running, stream) = match helper::start(&screens.program).await {
        Ok(started) => started,
        Err(err) => {
            tracing::error!(%err, "the program that captures the screen did not start");
            return refused(ScreenProblem::Failed);
        }
    };
    let (read, mut write) = tokio::io::split(stream);
    let begin = ToHelper::Begin { who, control };
    if write_frame(&mut write, &begin).await.is_err() {
        return refused(ScreenProblem::Failed);
    }
    write_frame(send, &FromScreen::Allowed { control })
        .await
        .ok()?;
    let (heard, mut shown) = mpsc::channel(4);
    let reader = tokio::spawn(hear(read, heard));
    let end = tokio::select! {
        end = show(&mut shown, send) => end,
        end = pass_on(viewer, &mut write, control) => end,
    };
    reader.abort();
    end
}

/// Helper → viewer, until one of them ends it.
async fn show(shown: &mut mpsc::Receiver<FromScreen>, send: &mut SendStream) -> Option<FromScreen> {
    while let Some(message) = shown.recv().await {
        match message {
            // The helper asks nobody and allows nothing.
            FromScreen::Asking { .. } | FromScreen::Refused(_) | FromScreen::Allowed { .. } => {}
            FromScreen::Ended(_) => return Some(message),
            _ => write_frame(send, &message).await.ok()?,
        }
    }
    Some(FromScreen::Ended(ScreenProblem::Failed))
}

/// Viewer → helper, as far as the person allowed it.
async fn pass_on(
    viewer: &mut mpsc::Receiver<ToScreen>,
    helper: &mut (impl AsyncWrite + Unpin),
    control: bool,
) -> Option<FromScreen> {
    while let Some(message) = viewer.recv().await {
        if permitted(&message, control)
            && write_frame(helper, &ToHelper::Viewer(message))
                .await
                .is_err()
        {
            return Some(FromScreen::Ended(ScreenProblem::Failed));
        }
    }
    None
}

/// Whether the helper gets this message.
fn permitted(message: &ToScreen, control: bool) -> bool {
    match message {
        ToScreen::Ask { .. } => false,
        ToScreen::Shown { .. } | ToScreen::Monitor(_) => true,
        ToScreen::Do(Input::Text(text)) => control && text.len() <= MAX_TEXT,
        ToScreen::Do(_) => control,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spawn_proto::screen::Button;

    /// Proposed for the user's guards: whoever was only allowed to look
    /// cannot touch anything.
    #[test]
    fn looking_never_lets_input_through() {
        let input = [
            Input::Move { x: 1, y: 1 },
            Input::Button {
                button: Button::Left,
                down: true,
            },
            Input::Wheel { across: 0, up: 120 },
            Input::Key {
                key: 13,
                down: true,
            },
            Input::Text("a".into()),
            Input::LetGo,
        ];
        for input in input {
            assert!(!permitted(&ToScreen::Do(input.clone()), false), "{input:?}");
            assert!(permitted(&ToScreen::Do(input.clone()), true), "{input:?}");
        }
        for control in [false, true] {
            assert!(permitted(&ToScreen::Shown { seq: 1 }, control));
            assert!(permitted(&ToScreen::Monitor(1), control));
            assert!(!permitted(&ToScreen::Ask { who: "x".into() }, control));
        }
        let long = ToScreen::Do(Input::Text("a".repeat(MAX_TEXT + 1)));
        assert!(!permitted(&long, true));
    }
}
