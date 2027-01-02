//! Another computer's screen, live, with its mouse and keyboard. The person
//! there is asked first and can stop it at any time; that is decided on
//! their computer, not here. Pictures are shown and forgotten.

use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};

use futures::{StreamExt, channel::mpsc::UnboundedSender};
use gpui::{
    Bounds, Context, Div, Entity, ExternalPaths, FocusHandle, FontWeight, KeyDownEvent, KeyUpEvent,
    Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ObjectFit, Pixels, Point, RenderImage, ScrollDelta, ScrollEvent, Window, canvas, div, img,
    prelude::*, px, rgb,
};
use serde::{Deserialize, Serialize};
use spawn_api::desk;
use tungstenite::Message;

use crate::{
    Place, Way,
    door::{Shared, Socket},
    look::{Chosen, Kind, Look, Select, button, dot, every, icon, link},
};

// ------------------------------------------------------- the conversation

/// What the service says, besides pictures (`dashboard/screen.rs` there).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Said {
    Asking {
        seconds: u32,
    },
    Allowed {
        control: bool,
    },
    Monitors {
        count: u8,
        shown: u8,
        width: u16,
        height: u16,
    },
    Pointer {
        x: u16,
        y: u16,
        visible: bool,
    },
    Over {
        title: String,
        text: String,
    },
}

/// What is sent: the same words as the page in the browser.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Say {
    Shown(u32),
    Monitor(u8),
    Move(u16, u16),
    Press(&'static str, bool),
    Wheel(i16, i16),
    Key(u8, bool),
    Text(String),
    LetGo,
}

/// What the window hears.
enum Heard {
    Said(Said),
    /// A new picture waits in the [`Slot`].
    Picture,
}

/// The newest picture; older ones that were not shown in time are dropped.
type Slot = Arc<Mutex<Option<Arc<RenderImage>>>>;

/// Reads the connection until it ends. Decodes, and asks for the next
/// picture as soon as one is ready.
fn hear(
    mut socket: Socket,
    say: &mpsc::Sender<Say>,
    slot: &Slot,
    tell: &UnboundedSender<Heard>,
) -> Result<(), String> {
    let mut decoder = {
        crate::video::prepare().map_err(|err| err.to_string())?;
        crate::video::Decoder::new().map_err(|err| {
            format!("Windows has no video decoder here ({err}). An N edition needs the Media Feature Pack.")
        })?
    };
    let mut size = (0, 0);
    loop {
        match socket.read() {
            Ok(Message::Text(text)) => {
                // Words this version does not know are left out.
                let Ok(said) = serde_json::from_str::<Said>(&text) else {
                    continue;
                };
                if let Said::Monitors { width, height, .. } = said {
                    size = (usize::from(width), usize::from(height));
                }
                if tell.unbounded_send(Heard::Said(said)).is_err() {
                    return Ok(());
                }
            }
            // 1 for a whole picture, its number, then the picture.
            Ok(Message::Binary(bytes)) if bytes.len() > 5 => {
                let number = u32::from_le_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
                let picture = decoder
                    .decode(&bytes[5..], size.0, size.1)
                    .map_err(|err| format!("The picture could not be shown ({err})."))?;
                if let Some(picture) = picture
                    && let Some(image) = image(picture)
                {
                    let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
                    if slot.replace(image).is_none() && tell.unbounded_send(Heard::Picture).is_err()
                    {
                        return Ok(());
                    }
                }
                if say.send(Say::Shown(number)).is_err() {
                    return Ok(());
                }
            }
            Ok(Message::Close(_)) | Err(_) => return Ok(()),
            Ok(_) => {}
        }
    }
}

fn image(picture: crate::video::Picture) -> Option<Arc<RenderImage>> {
    let (width, height) = (picture.width, picture.height);
    // GPUI takes blue first, as the decoder gives it, in this container.
    let pixels = image::RgbaImage::from_raw(
        u32::try_from(width).ok()?,
        u32::try_from(height).ok()?,
        picture.bytes,
    )?;
    Some(Arc::new(RenderImage::new(smallvec::smallvec![
        image::Frame::new(pixels)
    ])))
}

/// Opens the connection and the two threads that serve it.
fn open(
    door: &Shared,
    id: &str,
    hear_say: mpsc::Receiver<Say>,
    say: mpsc::Sender<Say>,
    slot: &Slot,
    tell: &UnboundedSender<Heard>,
) -> Result<(), String> {
    let (read, mut write) = door.screen(id)?;
    thread::spawn(move || {
        while let Ok(said) = hear_say.recv() {
            let Ok(text) = serde_json::to_string(&said) else {
                continue;
            };
            if write.send(Message::text(text)).is_err() {
                break;
            }
        }
        // The page is closed: the other side hears it at once.
        let _ = write.close(None);
        let _ = write.flush();
        let _ = write.get_ref().shutdown(std::net::Shutdown::Both);
    });
    hear(read, &say, slot, tell)
}

// ---------------------------------------------------------------- the page

enum Stage {
    Connecting,
    Asking(Instant),
    Live,
    Over { title: String, text: String },
}

pub struct Screen {
    way: Way,
    id: String,
    name: String,
    stage: Stage,
    /// What they allowed.
    allowed: bool,
    /// Mouse and keyboard go there now.
    control: bool,
    say: Option<mpsc::Sender<Say>>,
    slot: Slot,
    picture: Option<Arc<RenderImage>>,
    /// Shown before; their memory on the graphics card is given back.
    old: Vec<Arc<RenderImage>>,
    size: (f32, f32),
    /// Where the other computer's pointer is, while only looking.
    pointer: Option<(f32, f32)>,
    monitors: Entity<Select>,
    many: bool,
    /// Where the picture's part of the window is.
    area: Rc<Cell<Bounds<Pixels>>>,
    held: Modifiers,
    focus: FocusHandle,
    fresh: bool,
    /// Pictures in the last second, for whoever asks for numbers.
    counted: (Instant, u32, u32),
}

impl Screen {
    pub fn new(way: Way, id: String, cx: &mut Context<'_, Self>) -> Self {
        let monitors = cx.new(|_| Select::new(Vec::new()));
        cx.subscribe(&monitors, |page, select, _: &Chosen, cx| {
            if let Ok(monitor) = select.read(cx).value().parse() {
                page.tell(Say::Monitor(monitor));
            }
        })
        .detach();
        let (door, path) = (way.door.clone(), format!("/computers/{id}"));
        crate::look::work(
            cx,
            move || door.page::<desk::ComputerPage>(&path, true),
            |page: &mut Self, answer, _| {
                if let Ok(computer) = answer {
                    page.name = computer.name;
                }
            },
        );
        let mut page = Self {
            way,
            id,
            name: "the computer".to_owned(),
            stage: Stage::Connecting,
            allowed: false,
            control: false,
            say: None,
            slot: Slot::default(),
            picture: None,
            old: Vec::new(),
            size: (1., 1.),
            pointer: None,
            monitors,
            many: false,
            area: Rc::default(),
            held: Modifiers::default(),
            focus: cx.focus_handle(),
            fresh: true,
            counted: (Instant::now(), 0, 0),
        };
        page.ask(cx);
        // The seconds they have left.
        every(cx, Duration::from_secs(1), |page, cx| {
            if matches!(page.stage, Stage::Asking(_)) {
                cx.notify();
            }
        });
        page
    }

    /// Asks to see it, from the start.
    fn ask(&mut self, cx: &mut Context<'_, Self>) {
        self.stage = Stage::Connecting;
        self.allowed = false;
        self.control = false;
        self.slot = Slot::default();
        let (say, hear_say) = mpsc::channel();
        self.say = Some(say.clone());
        let (tell, mut told) = futures::channel::mpsc::unbounded();
        let (door, id, slot) = (self.way.door.clone(), self.id.clone(), self.slot.clone());
        thread::spawn(move || {
            let why = open(&door, &id, hear_say, say, &slot, &tell).err();
            let _ = tell.unbounded_send(Heard::Said(Said::Over {
                title: "The connection ended".to_owned(),
                text: why.unwrap_or_else(|| "Ask again to go on.".to_owned()),
            }));
        });
        cx.spawn(async move |page, cx| {
            while let Some(heard) = told.next().await {
                let shown = page.update(cx, |page, cx| {
                    page.heard(heard, cx);
                    cx.notify();
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn heard(&mut self, heard: Heard, cx: &mut Context<'_, Self>) {
        match heard {
            Heard::Picture => {
                let new = self
                    .slot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                if let Some(new) = new {
                    self.old.extend(self.picture.replace(new));
                    self.counted.1 += 1;
                    if self.counted.0.elapsed() >= Duration::from_secs(1) {
                        self.counted = (Instant::now(), 0, self.counted.1);
                        if std::env::var_os("SPAWN_SHOW_PACE").is_some() {
                            eprintln!("{} pictures in a second", self.counted.2);
                        }
                    }
                }
            }
            Heard::Said(Said::Asking { seconds }) => {
                self.stage = Stage::Asking(Instant::now() + Duration::from_secs(seconds.into()));
            }
            Heard::Said(Said::Allowed { control }) => {
                self.stage = Stage::Live;
                self.allowed = control;
                // Trying it with this computer's own screen: the mouse would
                // chase itself.
                self.control = control
                    && crate::prefs::now().control
                    && std::env::var_os("SPAWN_ONLY_LOOK").is_none();
                self.fresh = true;
            }
            Heard::Said(Said::Monitors {
                count,
                shown,
                width,
                height,
            }) => {
                self.size = (f32::from(width.max(1)), f32::from(height.max(1)));
                self.many = count > 1;
                let choices = (0..count)
                    .map(|at| desk::Choice {
                        value: at.to_string(),
                        label: format!("Monitor {}", at + 1),
                    })
                    .collect();
                self.monitors.update(cx, |select, _| {
                    select.set(choices, None);
                    select.at = shown.into();
                });
            }
            Heard::Said(Said::Pointer { x, y, visible }) => {
                let part = |at: u16| f32::from(at) / 65535.;
                self.pointer = visible.then(|| (part(x), part(y)));
            }
            // The first reason is the real one.
            Heard::Said(Said::Over { title, text }) => {
                if !matches!(self.stage, Stage::Over { .. }) {
                    self.stage = Stage::Over { title, text };
                    self.control = false;
                    self.say = None;
                    self.old.extend(self.picture.take());
                }
            }
        }
    }

    fn tell(&self, say: Say) {
        if let Some(to) = &self.say {
            let _ = to.send(say);
        }
    }

    /// Where the picture is in the window: it keeps its shape.
    fn frame(&self) -> Bounds<Pixels> {
        let area = self.area.get();
        let (width, height) = self.size;
        let scale = (area.size.width / px(width)).min(area.size.height / px(height));
        let size = gpui::size(px(width * scale), px(height * scale));
        let left = area.left() + (area.size.width - size.width) / 2.;
        let top = area.top() + (area.size.height - size.height) / 2.;
        Bounds::new(gpui::point(left, top), size)
    }

    fn move_to(&self, at: Point<Pixels>) {
        let frame = self.frame();
        let part = |at: Pixels, from: Pixels, whole: Pixels| place((at - from) / whole);
        self.tell(Say::Move(
            part(at.x, frame.left(), frame.size.width),
            part(at.y, frame.top(), frame.size.height),
        ));
    }

    fn press(&self, button: MouseButton, down: bool, at: Point<Pixels>) {
        let name = match button {
            MouseButton::Left => "left",
            MouseButton::Right => "right",
            MouseButton::Middle => "middle",
            MouseButton::Navigate(_) => return,
        };
        // A click is where the pointer is.
        self.move_to(at);
        self.tell(Say::Press(name, down));
    }

    fn let_go(&mut self) {
        self.held = Modifiers::default();
        self.tell(Say::LetGo);
    }

    fn set_control(&mut self, on: bool, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.let_go();
        self.control = on && self.allowed;
        if self.control {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<'_, Self>) {
        if !self.control {
            return;
        }
        cx.stop_propagation();
        let held = event.keystroke.modifiers;
        if event.keystroke.key == "home" && held.control && held.alt {
            self.set_control(false, window, cx);
            return;
        }
        for say in key(&event.keystroke, true) {
            self.tell(say);
        }
    }

    fn key_up(&mut self, event: &KeyUpEvent, _: &mut Window, cx: &mut Context<'_, Self>) {
        if self.control {
            cx.stop_propagation();
            for say in key(&event.keystroke, false) {
                self.tell(say);
            }
        }
    }

    fn modifiers(
        &mut self,
        event: &ModifiersChangedEvent,
        _: &mut Window,
        _: &mut Context<'_, Self>,
    ) {
        if !self.control {
            return;
        }
        for (key, down) in changed(self.held, event.modifiers) {
            self.tell(Say::Key(key, down));
        }
        self.held = event.modifiers;
    }

    fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<'_, Self>) {
        if !self.control {
            return;
        }
        cx.stop_propagation();
        // A notch is three lines here, and 120 there.
        let (across, up) = match event.delta {
            ScrollDelta::Lines(lines) => (lines.x * 40., lines.y * 40.),
            ScrollDelta::Pixels(moved) => (f32::from(moved.x) * 1.2, f32::from(moved.y) * 1.2),
        };
        let turn = |by: f32| {
            #[allow(clippy::cast_possible_truncation, reason = "kept in bounds")]
            let by = by.round().clamp(-1200., 1200.) as i16;
            by
        };
        if turn(across) != 0 || turn(up) != 0 {
            self.tell(Say::Wheel(-turn(across), turn(up)));
        }
    }

    fn drop_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<'_, Self>) {
        let (door, id, name) = (self.way.door.clone(), self.id.clone(), self.name.clone());
        self.way.transfers.update(cx, |transfers, cx| {
            transfers.send(&door, &id, &name, "", paths, cx);
        });
    }

    fn leave(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        if window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        self.say = None;
        self.way.go(Place::Computer(self.id.clone()), cx);
    }

    fn bar(&self, look: &Look, full: bool, cx: &mut Context<'_, Self>) -> Div {
        let live = matches!(self.stage, Stage::Live);
        let (words, colour) = match &self.stage {
            Stage::Connecting => ("Connecting", look.busy),
            Stage::Asking(_) => ("Asking", look.busy),
            Stage::Live if self.allowed => ("Live", rgb(0x52c98a)),
            Stage::Live => ("Live, looking only", rgb(0x52c98a)),
            Stage::Over { .. } => ("Ended", look.soft),
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(14.))
            .px(px(16.))
            .py(px(8.))
            .bg(rgb(0x1b1d1f))
            .text_color(rgb(0xf2f3f4))
            .child(
                link("back", "Back", look)
                    .text_color(rgb(0xb4b8be))
                    .on_click(cx.listener(|page, _, window, cx| page.leave(window, cx))),
            )
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.name.clone()),
            )
            .child(dot(colour))
            .child(words)
            .child(div().flex_1())
            .when(live && self.many, |d| d.child(self.monitors.clone()))
            .when(live && self.allowed, |d| {
                let control = self.control;
                d.child(
                    div()
                        .id("control")
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        .child(
                            div()
                                .size(px(17.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(5.))
                                .border_1()
                                .border_color(rgb(0xf2f3f4))
                                .when(control, |d| {
                                    d.bg(rgb(0xf2f3f4))
                                        .child(div().size(px(8.)).rounded(px(2.)).bg(rgb(0x17181a)))
                                }),
                        )
                        .child("Use mouse and keyboard")
                        .on_click(cx.listener(move |page, _, window, cx| {
                            page.set_control(!control, window, cx);
                        })),
                )
            })
            .when(live, |d| {
                d.child(
                    button(
                        "full",
                        if full {
                            "Leave full screen"
                        } else {
                            "Full screen"
                        },
                        Kind::Plain,
                        look,
                    )
                    .on_click(cx.listener(|page, _, window, cx| {
                        window.toggle_fullscreen();
                        if page.control {
                            window.focus(&page.focus, cx);
                        }
                    })),
                )
            })
            .when(!matches!(self.stage, Stage::Over { .. }), |d| {
                d.child(
                    button("end", "End", Kind::Main, look)
                        .bg(rgb(0xf2f3f4))
                        .text_color(rgb(0x17181a))
                        .on_click(cx.listener(|page, _, window, cx| page.leave(window, cx))),
                )
            })
    }

    /// In front of the picture: what is happening while there is none.
    fn curtain(&self, look: &Look, cx: &mut Context<'_, Self>) -> Option<Div> {
        let (title, text, again) = match &self.stage {
            Stage::Live if self.picture.is_some() => return None,
            Stage::Live => (
                "They allowed it".to_owned(),
                "The picture is on its way.".to_owned(),
                false,
            ),
            Stage::Connecting => (format!("Connecting to {}", self.name), String::new(), false),
            Stage::Asking(until) => {
                let left = until.saturating_duration_since(Instant::now()).as_secs();
                (
                    format!("Asking the person at {}", self.name),
                    format!(
                        "Their screen shows a question from you. They have {left} seconds to allow it."
                    ),
                    false,
                )
            }
            Stage::Over { title, text } => (title.clone(), text.clone(), true),
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(12.))
                .px(px(40.))
                .text_color(rgb(0xe9eaec))
                .child(
                    div()
                        .text_size(px(22.))
                        .line_height(px(30.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(div().text_color(rgb(0xa3a7ad)).child(text))
                .when(again, |d| {
                    d.child(
                        button("again", "Ask again", Kind::Main, look)
                            .bg(rgb(0xf2f3f4))
                            .text_color(rgb(0x17181a))
                            .on_click(cx.listener(|page, _, _, cx| {
                                page.ask(cx);
                                cx.notify();
                            })),
                    )
                }),
        )
    }
}

/// A part of the picture's width or height as the other side counts it.
fn place(part: f32) -> u16 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "kept in bounds"
    )]
    let at = (part.clamp(0., 1.) * 65535.).round() as u16;
    at
}

/// Modifier keys that went down or up, as Windows numbers them.
fn changed(before: Modifiers, now: Modifiers) -> Vec<(u8, bool)> {
    [
        (0x11, before.control, now.control),
        (0x12, before.alt, now.alt),
        (0x10, before.shift, now.shift),
        (0x5b, before.platform, now.platform),
    ]
    .into_iter()
    .filter(|(_, before, now)| before != now)
    .map(|(key, _, now)| (key, now))
    .collect()
}

/// What a key says. Letters and signs are sent as such, so both sides may
/// have other keyboards; everything else is a key that goes down and up.
fn key(stroke: &gpui::Keystroke, down: bool) -> Vec<Say> {
    let held = stroke.modifiers;
    let typed = stroke
        .key_char
        .as_deref()
        .filter(|text| !text.is_empty() && *text != " " && !text.chars().any(char::is_control));
    let alt_gr = held.control && held.alt;
    if let Some(text) = typed
        && (alt_gr || !(held.control || held.alt || held.platform))
    {
        if !down {
            return Vec::new();
        }
        // AltGr counts as Ctrl and Alt there, which would be a shortcut.
        let before = alt_gr.then_some(Say::LetGo);
        return before
            .into_iter()
            .chain([Say::Text(text.to_owned())])
            .collect();
    }
    number(&stroke.key)
        .map(|key| Say::Key(key, down))
        .into_iter()
        .collect()
}

/// Windows' number of a key.
fn number(key: &str) -> Option<u8> {
    if let [letter @ (b'a'..=b'z' | b'0'..=b'9')] = key.as_bytes() {
        return Some(letter.to_ascii_uppercase());
    }
    if let Some(at) = key.strip_prefix('f').and_then(|at| at.parse::<u8>().ok()) {
        return (1..=24).contains(&at).then(|| 0x6f + at);
    }
    Some(match key {
        "backspace" => 0x08,
        "tab" => 0x09,
        "enter" => 0x0d,
        "escape" => 0x1b,
        "space" => 0x20,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "insert" => 0x2d,
        "delete" => 0x2e,
        "menu" => 0x5d,
        ";" => 0xba,
        "=" => 0xbb,
        "," => 0xbc,
        "-" => 0xbd,
        "." => 0xbe,
        "/" => 0xbf,
        "`" => 0xc0,
        "[" => 0xdb,
        "\\" => 0xdc,
        "]" => 0xdd,
        "'" => 0xde,
        _ => return None,
    })
}

impl Render for Screen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        // Around another screen it is always dark.
        let look = Look::new(true);
        for old in self.old.drain(..) {
            let _ = window.drop_image(old);
        }
        if std::mem::take(&mut self.fresh) {
            window.focus(&self.focus, cx);
            cx.on_blur(&self.focus, window, |page, _, _| page.let_go())
                .detach();
        }
        // Nothing stays held down when another window is used.
        if !window.is_window_active() && self.held != Modifiers::default() {
            self.let_go();
        }
        let area = Rc::clone(&self.area);
        let pointer = self
            .pointer
            .filter(|_| !self.control && self.picture.is_some())
            .map(|(x, y)| {
                let (frame, area) = (self.frame(), self.area.get());
                div()
                    .absolute()
                    .left(frame.left() - area.left() + frame.size.width * x)
                    .top(frame.top() - area.top() + frame.size.height * y)
                    .child(icon("pointer", rgb(0xffffff)).size(px(20.)))
            });
        let stage = div()
            .id("picture")
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(rgb(0x08090a))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            .on_modifiers_changed(cx.listener(Self::modifiers))
            .on_scroll(cx.listener(Self::wheel))
            .on_mouse_move(cx.listener(|page, event: &MouseMoveEvent, _, _| {
                if page.control {
                    page.move_to(event.position);
                }
            }))
            .on_any_mouse_down(cx.listener(|page, event: &MouseDownEvent, window, cx| {
                window.focus(&page.focus, cx);
                if page.control {
                    page.press(event.button, true, event.position);
                }
            }))
            .children(
                [MouseButton::Left, MouseButton::Right, MouseButton::Middle]
                    .into_iter()
                    .map(|button| {
                        // A button let go outside of the picture counts too.
                        div()
                            .absolute()
                            .inset_0()
                            .on_mouse_up(
                                button,
                                cx.listener(move |page, event: &MouseUpEvent, _, _| {
                                    if page.control {
                                        page.press(button, false, event.position);
                                    }
                                }),
                            )
                            .on_mouse_up_out(
                                button,
                                cx.listener(move |page, event: &MouseUpEvent, _, _| {
                                    if page.control {
                                        page.press(button, false, event.position);
                                    }
                                }),
                            )
                    }),
            )
            .child(
                canvas(move |bounds, _, _| area.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .size_full(),
            )
            .children(self.picture.clone().map(|picture| {
                img(picture)
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Contain)
            }))
            .children(pointer)
            .children(self.curtain(&look, cx))
            .drag_over::<ExternalPaths>(|style, _, _, _| {
                style.border_2().border_color(rgb(0x52c98a))
            })
            .on_drop(cx.listener(|page, paths: &ExternalPaths, _, cx| {
                page.drop_files(paths.paths().to_vec(), cx);
            }));
        let full = window.is_fullscreen();
        let help = self.control.then(|| {
            div()
                .flex_none()
                .px(px(16.))
                .py(px(6.))
                .bg(rgb(0x08090a))
                .text_color(rgb(0xa3a7ad))
                .text_size(px(13.))
                .child("Ctrl+Alt+Home gives you the keyboard back. Drop files on the picture to send them.")
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.bar(&look, full, cx))
            .child(stage)
            .children(help)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(key: &str, typed: Option<&str>, held: Modifiers) -> gpui::Keystroke {
        gpui::Keystroke {
            modifiers: held,
            key: key.to_owned(),
            key_char: typed.map(str::to_owned),
        }
    }

    #[test]
    fn letters_go_as_letters_and_shortcuts_as_keys() {
        let plain = Modifiers::default();
        let control = Modifiers {
            control: true,
            ..plain
        };
        let alt_gr = Modifiers {
            control: true,
            alt: true,
            ..plain
        };
        let text = |text: &str| Say::Text(text.to_owned());
        assert_eq!(key(&stroke("a", Some("a"), plain), true), [text("a")]);
        assert_eq!(key(&stroke("a", Some("a"), plain), false), []);
        assert_eq!(key(&stroke("c", None, control), true), [Say::Key(67, true)]);
        assert_eq!(
            key(&stroke("c", Some("c"), control), true),
            [Say::Key(67, true)]
        );
        assert_eq!(
            key(&stroke("q", Some("@"), alt_gr), true),
            [Say::LetGo, text("@")]
        );
        for (name, number) in [("enter", 13), ("f5", 116), ("space", 32), ("delete", 46)] {
            let typed = (name == "space").then_some(" ");
            assert_eq!(
                key(&stroke(name, typed, plain), true),
                [Say::Key(number, true)],
                "{name}"
            );
        }
    }

    /// The service reads exactly these words (`dashboard/screen.rs`).
    #[test]
    fn the_service_is_told_in_its_words() {
        for (say, text) in [
            (Say::Shown(7), r#"{"shown":7}"#),
            (Say::Move(0, 65535), r#"{"move":[0,65535]}"#),
            (Say::Press("right", true), r#"{"press":["right",true]}"#),
            (Say::Wheel(0, -120), r#"{"wheel":[0,-120]}"#),
            (Say::Key(13, false), r#"{"key":[13,false]}"#),
            (Say::LetGo, r#""let_go""#),
        ] {
            assert_eq!(serde_json::to_string(&say).unwrap(), text);
        }
    }

    #[test]
    fn places_stay_in_the_picture() {
        assert_eq!((place(-0.2), place(0.5), place(1.7)), (0, 32768, 65535));
    }
}
