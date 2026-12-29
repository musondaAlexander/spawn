//! Seeing and controlling a computer's screen. The **control machine opens a
//! stream** on the node's connection (`spawn/1`), as it does for a job, but
//! its first frame is [`OPENING`] instead of a message. Then it sends
//! [`ToScreen`] and the node answers with [`FromScreen`].
//!
//! An agent from before this cannot read the opening as a message, and
//! closes the stream: the control machine then says that the computer needs
//! a newer Spawn. These enums are separate from the control stream's and do
//! not affect [`crate::PROTO_VER`]; they are append-only as well.
//!
//! On the node, the agent asks the person and passes frames on; a program in
//! the person's session ([`ToHelper`]) captures the screen and presses the
//! keys. Everything in here is plain data: who may see what is decided by
//! the agent.

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::{
    files,
    framing::{self, FrameError},
    messages::ServerToNode,
};

/// First frame of a screen stream. As a [`ServerToNode`] it would be variant
/// 115, which does not exist.
pub const OPENING: &[u8] = b"spawn-screen/1";

/// Most bytes in one [`FromScreen::Picture`]; larger pictures are sent in
/// parts.
pub const PICTURE_PART: usize = 256 * 1024;

/// Longest [`Input::Text`], in bytes.
pub const MAX_TEXT: usize = 64;

/// What a stream opened by the control machine is for.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::large_enum_variant,
    reason = "read once for each stream, never kept"
)]
pub enum Opening {
    /// A job; this is its first message.
    Job(ServerToNode),
    /// The screen.
    Screen,
    /// A file, or a list of files.
    Files,
}

/// Writes what the stream is for: [`OPENING`] or [`files::OPENING`].
///
/// # Errors
/// If the stream is gone.
pub async fn write_opening<W: AsyncWrite + Unpin>(
    writer: &mut W,
    opening: &[u8],
) -> Result<(), FrameError> {
    framing::write_body(writer, opening).await
}

/// Reads the first frame of a stream the control machine opened; `None` if
/// it closed at once.
///
/// # Errors
/// If it is neither a message nor an opening, or the stream is gone.
pub async fn read_opening<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Option<Opening>, FrameError> {
    let Some(body) = framing::read_body(reader).await? else {
        return Ok(None);
    };
    if body == OPENING {
        return Ok(Some(Opening::Screen));
    }
    if body == files::OPENING {
        return Ok(Some(Opening::Files));
    }
    framing::decode(&body).map(|first| Some(Opening::Job(first)))
}

/// Sent by the control machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToScreen {
    /// First message: somebody would like to see the screen.
    Ask {
        /// Who, as the person at the computer reads it (a claim).
        who: String,
    },
    /// This picture has been shown. The node sends no more than a few that
    /// have not been, so that a slow connection never falls behind.
    Shown {
        /// Its number.
        seq: u32,
    },
    /// Something typed or done with the mouse. Ignored unless the person
    /// allowed control.
    Do(Input),
    /// Show another monitor.
    Monitor(u8),
}

/// A mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Button {
    /// Left.
    Left,
    /// Right.
    Right,
    /// Middle.
    Middle,
}

/// One thing done with the mouse or keyboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Input {
    /// The pointer moved. From the top left (0) to the bottom right (65535)
    /// of the monitor that is shown.
    Move {
        /// Across.
        x: u16,
        /// Down.
        y: u16,
    },
    /// A mouse button went down or up.
    Button {
        /// Which.
        button: Button,
        /// Down.
        down: bool,
    },
    /// The wheel turned; 120 is one notch, positive away from the person.
    Wheel {
        /// Sideways, positive to the right.
        across: i16,
        /// Up and down.
        up: i16,
    },
    /// A key went down or up: a Windows virtual-key code.
    Key {
        /// The key.
        key: u8,
        /// Down.
        down: bool,
    },
    /// Characters typed, whatever the keyboard layouts on both sides.
    Text(String),
    /// Let go of everything held down: the viewer looked away.
    LetGo,
}

/// Sent by the node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromScreen {
    /// The person is being asked.
    Asking {
        /// How long they have.
        seconds: u32,
    },
    /// It will not be shown. Nothing follows.
    Refused(ScreenProblem),
    /// It will be shown now.
    Allowed {
        /// The mouse and keyboard may be used too.
        control: bool,
    },
    /// The monitors there are, and which one the next pictures show. Sent at
    /// the start and when that changes; the next picture is a whole one.
    Monitors {
        /// How many.
        count: u8,
        /// The one shown, from 0.
        shown: u8,
        /// Width of the pictures.
        width: u16,
        /// Height of the pictures.
        height: u16,
    },
    /// A picture: H.264 (Annex B), in parts of at most [`PICTURE_PART`].
    Picture {
        /// Counts up.
        seq: u32,
        /// Can be shown without the ones before.
        whole: bool,
        /// No more parts.
        last: bool,
        /// The bytes.
        bytes: Vec<u8>,
    },
    /// Where the computer's own pointer is; the pictures do not have it.
    Pointer {
        /// Across, as in [`Input::Move`].
        x: u16,
        /// Down.
        y: u16,
        /// It is on this monitor and not hidden.
        visible: bool,
    },
    /// It is over. Nothing follows.
    Ended(ScreenProblem),
}

/// Why a screen is not shown (any more).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenProblem {
    /// The person said no.
    Declined,
    /// They did not answer.
    NoAnswer,
    /// Nobody is there to ask.
    NobodyThere,
    /// Somebody else sees it, or there were too many questions.
    Busy,
    /// This computer cannot show its screen: not Windows, or no screen.
    Unsupported,
    /// Windows' video encoder is missing (the N editions).
    NoEncoder,
    /// The person pressed *Stop*.
    Stopped,
    /// It stopped working there.
    Failed,
}

/// Agent → the program that captures the screen, on a pipe of their own. It
/// answers with [`FromScreen`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToHelper {
    /// First message.
    Begin {
        /// Who sees the screen, for the bar at its top.
        who: String,
        /// They may use the mouse and keyboard.
        control: bool,
    },
    /// What the viewer sent, after the agent let it through.
    Viewer(ToScreen),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{JobId, encode};

    #[tokio::test]
    async fn a_stream_says_what_it_is_for() {
        let mut wire = Vec::new();
        write_opening(&mut wire, OPENING).await.unwrap();
        let read = read_opening(&mut wire.as_slice()).await.unwrap();
        assert_eq!(read, Some(Opening::Screen));

        let mut wire = Vec::new();
        write_opening(&mut wire, files::OPENING).await.unwrap();
        let read = read_opening(&mut wire.as_slice()).await.unwrap();
        assert_eq!(read, Some(Opening::Files));

        let job = ServerToNode::Cancel {
            job_id: JobId::from("j_1"),
        };
        let wire = encode(&job).unwrap();
        let read = read_opening(&mut wire.as_slice()).await.unwrap();
        assert_eq!(read, Some(Opening::Job(job)));
        assert_eq!(read_opening(&mut [].as_slice()).await.unwrap(), None);
    }

    /// What an agent from before this does with the opening: it is not a
    /// message, so it closes the stream and runs nothing.
    #[test]
    fn an_older_agent_takes_the_opening_for_nothing() {
        assert!(framing::decode::<ServerToNode>(OPENING).is_err());
    }

    #[test]
    fn a_part_of_a_picture_fits_in_a_frame() {
        let part = FromScreen::Picture {
            seq: u32::MAX,
            whole: true,
            last: false,
            bytes: vec![0; PICTURE_PART],
        };
        assert!(encode(&part).is_ok());
    }
}
