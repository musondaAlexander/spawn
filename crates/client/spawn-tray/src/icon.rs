//! The icon near the clock. It runs for as long as someone is signed in and
//! shows whether anyone is connected. When someone asks to connect and no
//! window is open, it opens one. A person has one icon: a second one leaves
//! the first be.

use std::{
    fs::{self, File, OpenOptions},
    os::windows::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use spawn_core::ipc::Address;
use spawn_proto::{
    RequestId,
    ipc::{ClientKind, DeskState, LinkState},
};
use tray_icon::{
    MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};
use winit::{
    application::ApplicationHandler,
    event::{StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    window::WindowId,
};

use crate::{
    agent::{Link, View},
    look,
};

/// What wakes the icon.
#[derive(Debug, Clone, Copy)]
enum Wake {
    /// The agent's state changed.
    Changed,
    /// The person clicked the icon or its menu.
    Open,
}

/// How long a new icon waits for an older one of the same person to end
/// (it may be on its way out, starting this one) before leaving it be.
const OTHER_ICON_WAIT: Duration = Duration::from_secs(10);

/// Who has the file that makes an icon the person's only one.
#[derive(Debug)]
enum OneIcon {
    /// This icon. Windows lets go of the file when the program ends,
    /// however it ends.
    Mine(#[allow(dead_code, reason = "held, never read: closing it lets the file go")] File),
    /// Another icon of the same person.
    Other,
    /// The file cannot be used (no profile folder, say): the icon runs
    /// anyway, and the agent still closes all but the newest it can reach.
    Unknown,
}

/// The file, in the person's own local profile folder.
fn one_icon_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|dir| !dir.is_empty())
        .map(|dir| PathBuf::from(dir).join("Spawn").join("icon.lock"))
}

/// Takes the file, waiting up to `wait` for another icon to let it go.
fn one_icon(path: &Path, wait: Duration) -> OneIcon {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    if let Some(dir) = path.parent()
        && fs::create_dir_all(dir).is_err()
    {
        return OneIcon::Unknown;
    }
    let deadline = Instant::now() + wait;
    loop {
        // Nobody else may open it while this is open.
        let opened = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(path);
        match opened {
            Ok(file) => return OneIcon::Mine(file),
            Err(err) if err.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => {
                if Instant::now() >= deadline {
                    return OneIcon::Other;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(_) => return OneIcon::Unknown,
        }
    }
}

/// Shows the icon until the agent says another one took over; returns the
/// exit code. Ends at once if the person already has an icon.
pub(crate) fn run(address: Address) -> i32 {
    // Held for as long as the icon runs.
    let _only = match one_icon_file().map(|file| one_icon(&file, OTHER_ICON_WAIT)) {
        Some(OneIcon::Other) => return 0,
        held => held,
    };
    let Ok(events) = EventLoop::<Wake>::with_user_event().build() else {
        return 1;
    };
    events.set_control_flow(ControlFlow::Wait);
    let waker = events.create_proxy();
    let clicks = waker.clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            let _ = clicks.send_event(Wake::Open);
        }
    }));
    let choices = waker.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |_| {
        let _ = choices.send_event(Wake::Open);
    })));
    let changed = move || {
        let _ = waker.send_event(Wake::Changed);
    };
    let Ok(link) = Link::start(address.clone(), ClientKind::Icon, changed) else {
        return 1;
    };
    let mut icon = Icon {
        address,
        link,
        tray: None,
        shown: None,
        opened_for: None,
    };
    i32::from(events.run_app(&mut icon).is_err())
}

/// What the icon shows: whether someone is connected, and the words.
type Shown = (bool, String);

struct Icon {
    address: Address,
    link: Link,
    tray: Option<TrayIcon>,
    shown: Option<Shown>,
    /// The question a window was already opened for: closing that window
    /// must not bring it straight back.
    opened_for: Option<RequestId>,
}

impl ApplicationHandler<Wake> for Icon {
    fn new_events(&mut self, _events: &ActiveEventLoop, cause: StartCause) {
        // The icon belongs to the event loop, so it is made once that runs.
        if cause == StartCause::Init {
            self.tray = tray();
            self.update();
        }
    }

    fn resumed(&mut self, _events: &ActiveEventLoop) {}

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

    fn user_event(&mut self, events: &ActiveEventLoop, wake: Wake) {
        match wake {
            Wake::Open => self.open_window(),
            Wake::Changed => match self.link.view() {
                View::Replaced => events.exit(),
                View::Outdated(version) => {
                    let mut args = vec!["--background"];
                    args.extend(crate::agent::hello_again(version.as_deref()));
                    crate::window::start_installed(&args);
                    events.exit();
                }
                View::State(state, _) => {
                    let ask = crate::window::asked(&state);
                    if ask.is_some() && ask != self.opened_for.as_ref() && state.windows == 0 {
                        self.open_window();
                    }
                    self.opened_for = ask.cloned();
                    self.update();
                }
                View::Waiting | View::NotRunning => self.update(),
            },
        }
    }
}

fn tray() -> Option<TrayIcon> {
    let menu = Menu::new();
    menu.append(&MenuItem::new("Open Spawn", true, None)).ok()?;
    TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .ok()
}

/// The words under the pointer.
fn words(view: &View) -> Shown {
    let View::State(state, _) = view else {
        return (false, "Spawn is not running".into());
    };
    let connected = connected(state);
    let words = match connected.as_slice() {
        _ if !state.online => "Spawn: no internet connection".into(),
        [] => "Spawn: nobody is connected".into(),
        [""] => "Spawn: your support team is connected".into(),
        // Windows shows 127 characters at most.
        [one] => format!("Spawn: {one} is connected"),
        many => format!("Spawn: {} people are connected", many.len()),
    };
    (!connected.is_empty(), words)
}

fn connected(state: &DeskState) -> Vec<&str> {
    state
        .controls
        .iter()
        .filter(|control| control.link == LinkState::Connected)
        .map(|control| control.who.as_str())
        .collect()
}

impl Icon {
    fn update(&mut self) {
        let now = words(&self.link.view());
        if self.shown.as_ref() == Some(&now) {
            return;
        }
        if let Some(tray) = &self.tray {
            let image = look::icon(32, now.0);
            let icon = tray_icon::Icon::from_rgba(image.rgba, image.width, image.height).ok();
            let _ = tray.set_icon(icon);
            let _ = tray.set_tooltip(Some(&now.1));
        }
        self.shown = Some(now);
    }

    /// Opens the window. One that is open already closes when the new one
    /// has connected, so this also brings it to the front.
    fn open_window(&self) {
        let Ok(program) = std::env::current_exe() else {
            return;
        };
        let mut command = std::process::Command::new(program);
        if self.address != Address::installed() {
            command.arg("--channel").arg(self.address.path());
        }
        let _ = command.spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spawn_proto::{PublicKeyBytes, ipc::ControlState};

    #[test]
    fn a_person_has_one_icon() {
        let dir = std::env::temp_dir().join(format!("spawn-icon-{}", std::process::id()));
        let path = dir.join("icon.lock");
        let OneIcon::Mine(first) = one_icon(&path, Duration::ZERO) else {
            panic!("the first icon did not get the file");
        };
        let started = Instant::now();
        assert!(matches!(
            one_icon(&path, Duration::from_millis(500)),
            OneIcon::Other
        ));
        assert!(started.elapsed() >= Duration::from_millis(500));
        // An older icon ending while a new one waits: the new one takes over.
        let ending = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(first);
        });
        assert!(matches!(
            one_icon(&path, Duration::from_secs(5)),
            OneIcon::Mine(_)
        ));
        ending.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_icon_says_who_is_connected() {
        let show = |whos: &[&str], online: bool| {
            let controls = whos.iter().map(|who| ControlState {
                key: PublicKeyBytes::from([1; 32]),
                who: (*who).to_owned(),
                machine: String::new(),
                home: who.is_empty(),
                server: false,
                link: LinkState::Connected,
                running: 0,
                always: false,
            });
            let state = DeskState {
                online,
                controls: controls.collect(),
                ..DeskState::default()
            };
            words(&View::State(Box::new(state), Instant::now()))
        };
        assert_eq!(
            show(&[], true),
            (false, "Spawn: nobody is connected".into())
        );
        assert_eq!(
            show(&[""], true),
            (true, "Spawn: your support team is connected".into())
        );
        assert_eq!(show(&["alex"], true).1, "Spawn: alex is connected");
        assert_eq!(show(&["alex", ""], true).1, "Spawn: 2 people are connected");
        assert!(show(&[], false).1.contains("no internet"));
        assert_eq!(
            words(&View::NotRunning),
            (false, "Spawn is not running".into())
        );
    }
}
