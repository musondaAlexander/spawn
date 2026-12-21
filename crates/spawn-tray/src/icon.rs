//! The icon near the clock. It runs for as long as someone is signed in and
//! shows whether anyone is connected. When someone asks to connect and no
//! window is open, it opens one.

use std::sync::Arc;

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

/// Shows the icon until the agent says another one took over; returns the
/// exit code.
pub(crate) fn run(address: Address) -> i32 {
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
                View::Outdated => {
                    crate::window::start_installed(&["--background"]);
                    events.exit();
                }
                View::State(state, _) => {
                    let ask = state.ask.as_ref().map(|ask| &ask.request_id);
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
    use std::time::Instant;

    #[test]
    fn the_icon_says_who_is_connected() {
        let show = |whos: &[&str], online: bool| {
            let controls = whos.iter().map(|who| ControlState {
                key: PublicKeyBytes::from([1; 32]),
                who: (*who).to_owned(),
                machine: String::new(),
                home: who.is_empty(),
                link: LinkState::Connected,
                running: 0,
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
