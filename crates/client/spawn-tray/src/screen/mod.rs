//! `--screen <pipe>`: captures this session's screen for the agent, which
//! started this program after the person allowed it (or an administrator
//! had). HUMAN-EYES PATH: installed, it runs as the system, so that it can
//! also show administrator prompts and the lock screen.
//!
//! It decides nothing and reaches nobody but the agent, over the pipe it was
//! given. The [`bar`] comes first; without it nothing is captured. When the
//! pipe closes or the person presses *Stop*, it lets go of all keys and ends.
#![allow(
    unsafe_code,
    reason = "capture, video and input are Windows functions without a safe API"
)]

mod bar;
mod capture;
mod colour;
mod desktop;
mod encode;
mod input;
mod pace;

use std::{
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU8, Ordering},
        mpsc as std_mpsc,
    },
    time::{Duration, Instant},
};

use spawn_core::ipc::{self, Address};
use spawn_proto::{
    read_frame,
    screen::{FromScreen, PICTURE_PART, ScreenProblem, ToHelper, ToScreen},
    write_frame,
};
use tokio::sync::mpsc;
use windows::Win32::{
    Foundation::RECT,
    UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
};

use capture::Screen;
use desktop::Desktop;
use encode::Encoder;
use pace::Pace;

/// Pictures sent after the last change: they add the detail that a fast
/// change left out, so that text gets sharp once it stands still.
const POLISH: u32 = 8;
const POLISH_EVERY: u32 = 80;
/// How long a screen may be gone (a prompt that may not be shown, a monitor
/// that is off) before giving up.
const GONE: Duration = Duration::from_secs(60);

/// What the threads share.
struct Shared {
    pace: Mutex<Pace>,
    shown: Condvar,
    /// The monitor the viewer wants.
    monitor: AtomicU8,
    /// Where the one that is shown is on the desktop.
    place: Mutex<RECT>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn place(&self) -> RECT {
        *lock(&self.place)
    }

    /// Waits a moment for room for another picture.
    fn room(&self) -> bool {
        let pace = lock(&self.pace);
        let (pace, _) = self
            .shown
            .wait_timeout_while(pace, Duration::from_millis(200), |pace| !pace.room())
            .unwrap_or_else(PoisonError::into_inner);
        pace.room()
    }
}

/// Runs until the agent or the person ends it; returns the exit code.
pub(crate) fn run(pipe: &str) -> i32 {
    // SAFETY: takes a constant; before any window or size is asked for, so
    // that all of them are in real pixels.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let served = runtime.map(|runtime| runtime.block_on(serve(pipe)));
    i32::from(!matches!(served, Ok(Some(()))))
}

async fn serve(pipe: &str) -> Option<()> {
    let stream = ipc::connect(&Address::custom(pipe)).await.ok()?;
    let (mut read, mut write) = tokio::io::split(stream);
    let Ok(Some(ToHelper::Begin { who, control })) = read_frame(&mut read).await else {
        return None;
    };
    let (out, mut outbox) = mpsc::channel::<FromScreen>(4);

    let (stop, mut stopped) = mpsc::channel::<()>(1);
    if !bar::show(bar::words(&who, control), move || {
        let _ = stop.blocking_send(());
    }) {
        let _ = write_frame(&mut write, &FromScreen::Ended(ScreenProblem::Failed)).await;
        return None;
    }

    let shared = Arc::new(Shared {
        pace: Mutex::default(),
        shown: Condvar::new(),
        monitor: AtomicU8::new(0),
        place: Mutex::default(),
    });
    let capturing = Arc::clone(&shared);
    std::thread::spawn(move || {
        if let Err(problem) = pictures(&capturing, &out) {
            let _ = out.blocking_send(FromScreen::Ended(problem));
        }
    });
    let (inputs, to_do) = std_mpsc::channel();
    let acting = Arc::clone(&shared);
    let hands = std::thread::spawn(move || input::run(&to_do, &acting));

    // Reading may not be interrupted halfway, so it has a task; it ends
    // when the agent closes the pipe.
    let (still, mut reading) = mpsc::channel::<()>(1);
    let reader = tokio::spawn(async move {
        let _still = still;
        while let Ok(Some(message)) = read_frame::<_, ToHelper>(&mut read).await {
            match message {
                ToHelper::Viewer(ToScreen::Shown { seq }) => {
                    lock(&shared.pace).shown(seq, Instant::now());
                    shared.shown.notify_all();
                }
                ToHelper::Viewer(ToScreen::Monitor(monitor)) => {
                    shared.monitor.store(monitor, Ordering::Relaxed);
                }
                ToHelper::Viewer(ToScreen::Do(input)) if control => {
                    let _ = inputs.send(input);
                }
                ToHelper::Viewer(_) | ToHelper::Begin { .. } => {}
            }
        }
    });
    loop {
        let message = tokio::select! {
            _ = reading.recv() => break,
            _ = stopped.recv() => FromScreen::Ended(ScreenProblem::Stopped),
            message = outbox.recv() => {
                message.unwrap_or(FromScreen::Ended(ScreenProblem::Failed))
            }
        };
        let over = matches!(message, FromScreen::Ended(_));
        if write_frame(&mut write, &message).await.is_err() || over {
            break;
        }
    }
    // Dropping the reader drops the sender of the input: the keys go up.
    reader.abort();
    let _ = reader.await;
    let _ = tokio::task::spawn_blocking(move || hands.join()).await;
    Some(())
}

/// The viewer is gone.
struct Gone;

fn send(out: &mpsc::Sender<FromScreen>, message: FromScreen) -> Result<(), Gone> {
    out.blocking_send(message).map_err(|_| Gone)
}

/// Captures and sends pictures for as long as somebody takes them.
fn pictures(shared: &Shared, out: &mpsc::Sender<FromScreen>) -> Result<(), ScreenProblem> {
    encode::prepare().map_err(|_| ScreenProblem::NoEncoder)?;
    let mut desktop = Desktop::default();
    let begun = Instant::now();
    let mut seq = 0;
    let mut gone_since: Option<Instant> = None;
    loop {
        desktop.follow();
        let wanted = shared.monitor.load(Ordering::Relaxed);
        let Ok(screen) = Screen::open(wanted) else {
            if out.is_closed() {
                return Ok(());
            }
            if gone_since.get_or_insert_with(Instant::now).elapsed() > GONE {
                return Err(ScreenProblem::Failed);
            }
            std::thread::sleep(Duration::from_millis(150));
            continue;
        };
        gone_since = None;
        *lock(&shared.place) = screen.place;
        let detail = lock(&shared.pace).detail();
        let encoder = Encoder::new(screen.width, screen.height, detail)
            .map_err(|_| ScreenProblem::NoEncoder)?;
        if follow(shared, out, screen, encoder, wanted, begun, &mut seq).is_err() {
            return Ok(());
        }
    }
}

/// One monitor, until it or the desktop changes.
fn follow(
    shared: &Shared,
    out: &mpsc::Sender<FromScreen>,
    mut screen: Screen,
    mut encoder: Encoder,
    wanted: u8,
    begun: Instant,
    seq: &mut u32,
) -> Result<(), Gone> {
    let small = |side: u32| u16::try_from(side).unwrap_or(u16::MAX);
    send(
        out,
        FromScreen::Monitors {
            count: screen.count,
            shown: screen.shown,
            width: small(screen.width),
            height: small(screen.height),
        },
    )?;
    let mut nv12 = Vec::new();
    let mut polish = 0;
    let mut last: Option<Instant> = None;
    while shared.monitor.load(Ordering::Relaxed) == wanted {
        if out.is_closed() {
            return Err(Gone);
        }
        // Wait first and look then: what is sent is always the newest.
        if !shared.room() {
            continue;
        }
        if let Some(last) = last {
            std::thread::sleep(pace::INTERVAL.saturating_sub(last.elapsed()));
        }
        let Ok(change) = screen.next(if polish > 0 { POLISH_EVERY } else { 250 }) else {
            return Ok(());
        };
        if let Some((x, y, visible)) = change.pointer {
            send(out, FromScreen::Pointer { x, y, visible })?;
        }
        if change.picture {
            polish = POLISH;
        } else if polish > 0 && change.pointer.is_none() {
            polish -= 1;
        } else {
            continue;
        }
        last = Some(Instant::now());
        encoder.set_detail(lock(&shared.pace).detail());
        let at = i64::try_from(begun.elapsed().as_micros() * 10).unwrap_or(0);
        let Ok(encoded) = screen
            .read(&mut nv12)
            .and_then(|()| encoder.encode(&nv12, at))
        else {
            return Ok(());
        };
        if encoded.is_empty() {
            continue;
        }
        *seq = seq.wrapping_add(1);
        lock(&shared.pace).sent(*seq, Instant::now());
        let whole = encode::is_whole(&encoded);
        let parts = encoded.len().div_ceil(PICTURE_PART);
        for (number, part) in encoded.chunks(PICTURE_PART).enumerate() {
            send(
                out,
                FromScreen::Picture {
                    seq: *seq,
                    whole,
                    last: number + 1 == parts,
                    bytes: part.to_vec(),
                },
            )?;
        }
    }
    Ok(())
}
