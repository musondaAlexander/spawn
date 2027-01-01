//! Spawn Control as a desktop app, drawn with GPUI.
//!
//! It shows the computers of the Spawn Control installed here and runs
//! commands on them, all through the `spawn` command (`spawn.rs`). What is not
//! built yet opens the dashboard.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod input;
mod look;
mod spawn;

use std::{
    borrow::Cow,
    collections::HashMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use futures::StreamExt;

use gpui::{
    AnyElement, App, AssetSource, Bounds, ClickEvent, ClipboardItem, Context, Div, Entity,
    FocusHandle, Focusable, FontWeight, KeyDownEvent, Result, ScrollHandle, SharedString, Stateful,
    TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowOptions, div,
    linear_color_stop, linear_gradient, prelude::*, px, rgb, size, svg,
};
use gpui_platform::application;
use input::{Entered, TextInput};
use look::{Look, MONO, SANS};
use spawn::{Computer, Event, Info, Past, Talk, Ticket};

macro_rules! icons {
    ($($name:literal),*) => {
        fn icon_file(path: &str) -> Option<&'static [u8]> {
            match path {
                $($name => Some(include_bytes!(concat!("../assets/icons/", $name, ".svg"))),)*
                _ => None,
            }
        }
    };
}
icons!(
    "computers",
    "tickets",
    "assistant",
    "activity",
    "back",
    "min",
    "max",
    "close",
    "screen",
    "files"
);

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(icon_file(path).map(Cow::Borrowed))
    }
    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Show {
    All,
    Online,
    Offline,
}

#[derive(Clone, PartialEq)]
enum Place {
    Home,
    Tickets,
    Ticket(i64),
    Computer(String),
}

/// One command run from this window.
struct Run {
    line: String,
    printed: String,
    job: Option<String>,
    /// Ended, and why if not well.
    ended: Option<Option<String>>,
}

/// The most of one command's output that stays in the window; Spawn keeps
/// all of it.
const KEPT: usize = 200_000;
/// The most lines drawn for one command.
const LINES: usize = 400;
/// How often the computers are looked at.
const PACE: Duration = Duration::from_secs(3);

struct Desk {
    /// `None` until the first answer.
    computers: Option<Vec<Computer>>,
    tickets: Option<Vec<Ticket>>,
    trouble: Option<String>,
    place: Place,
    info: Option<(String, Info)>,
    past: Option<(String, Vec<Past>)>,
    runs: HashMap<String, Vec<Run>>,
    line: Entity<TextInput>,
    talk: Option<Talk>,
    answer: Entity<TextInput>,
    /// An answer is on its way.
    sending: bool,
    console: ScrollHandle,
    show: Show,
    typed: String,
    code: FocusHandle,
}

/// "3 minutes ago", for a time in Unix seconds.
fn ago(at: i64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let past = now.saturating_sub(u64::try_from(at).unwrap_or(0));
    format!("{} ago", span(past))
}

fn span(seconds: u64) -> String {
    let (count, unit) = match seconds {
        0..60 => return "under a minute".to_owned(),
        60..3600 => (seconds / 60, "minute"),
        3600..86400 => (seconds / 3600, "hour"),
        _ => (seconds / 86400, "day"),
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

#[allow(clippy::cast_precision_loss, reason = "shown with one decimal")]
fn gigabytes(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1_073_741_824.0)
}

fn icon(name: &'static str, colour: gpui::Rgba) -> gpui::Svg {
    svg()
        .path(name)
        .size(px(17.))
        .flex_none()
        .text_color(colour)
}

fn dot(colour: gpui::Rgba) -> Div {
    div().size(px(7.)).flex_none().rounded_full().bg(colour)
}

impl Desk {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let code = cx.focus_handle();
        window.focus(&code, cx);
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        let line = cx.new(|cx| TextInput::new("Run a command on this computer", cx));
        cx.subscribe_in(&line, window, |desk, _, _: &Entered, window, cx| {
            desk.run(window, cx);
        })
        .detach();
        let answer = cx.new(|cx| TextInput::new("Write an answer", cx));
        cx.subscribe_in(&answer, window, |desk, _, _: &Entered, window, cx| {
            desk.send(window, cx);
        })
        .detach();
        Self::watch(cx);
        let mut desk = Self {
            computers: None,
            tickets: None,
            trouble: None,
            place: Place::Home,
            info: None,
            past: None,
            runs: HashMap::new(),
            line,
            talk: None,
            answer,
            sending: false,
            console: ScrollHandle::new(),
            show: Show::All,
            typed: String::new(),
            code,
        };
        desk.read_tickets(cx);
        desk
    }

    /// Looks at the computers, and closer at the open one, until the window
    /// closes.
    fn watch(cx: &mut Context<Self>) {
        cx.spawn(async move |desk, cx| {
            while let Ok(open) = desk.read_with(cx, |desk, _| desk.open_id()) {
                let (list, info) = cx
                    .background_executor()
                    .spawn(async move {
                        let info = open.and_then(|id| Some((id.clone(), spawn::info(&id).ok()?)));
                        (spawn::computers(), info)
                    })
                    .await;
                let shown = desk.update(cx, |desk, cx| {
                    match list {
                        Ok(list) => {
                            desk.computers = Some(list);
                            desk.trouble = None;
                        }
                        Err(why) => desk.trouble = Some(why),
                    }
                    if info.is_some() {
                        desk.info = info;
                    }
                    cx.notify();
                });
                if shown.is_err() {
                    break;
                }
                cx.background_executor().timer(PACE).await;
            }
        })
        .detach();
    }

    fn open_id(&self) -> Option<String> {
        match &self.place {
            Place::Computer(id) => Some(id.clone()),
            _ => None,
        }
    }

    /// Spawn records who read the tickets, so only when somebody wants to.
    fn read_tickets(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |desk, cx| {
            let read = cx
                .background_executor()
                .spawn(async { spawn::tickets() })
                .await;
            let _ = desk.update(cx, |desk, cx| {
                if let Ok(tickets) = read {
                    desk.tickets = Some(tickets);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.place = Place::Computer(id.clone());
        window.focus(&self.line.focus_handle(cx), cx);
        self.console.scroll_to_bottom();
        cx.notify();
        cx.spawn(async move |desk, cx| {
            let asked = id.clone();
            let (info, past) = cx
                .background_executor()
                .spawn(async move { (spawn::info(&asked), spawn::history(&asked)) })
                .await;
            let _ = desk.update(cx, |desk, cx| {
                if let Ok(info) = info {
                    desk.info = Some((id.clone(), info));
                }
                if let Ok(past) = past {
                    desk.past = Some((id, past));
                }
                desk.console.scroll_to_bottom();
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs what is typed on the open computer.
    fn run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let line = self.line.read(cx).text().trim().to_owned();
        let Some(id) = self.open_id() else { return };
        if line.is_empty()
            || !self
                .computer_of(&id)
                .is_some_and(|computer| computer.online)
        {
            return;
        }
        self.line.update(cx, |field, cx| field.reset(window, cx));
        let runs = self.runs.entry(id.clone()).or_default();
        let at = runs.len();
        runs.push(Run {
            line: line.clone(),
            printed: String::new(),
            job: None,
            ended: None,
        });
        self.console.scroll_to_bottom();
        cx.notify();
        let (tell, mut told) = futures::channel::mpsc::unbounded();
        let there = id.clone();
        // A thread of its own: it blocks for as long as the command runs.
        std::thread::spawn(move || spawn::run(&there, &line, &tell));
        cx.spawn(async move |desk, cx| {
            while let Some(event) = told.next().await {
                let shown = desk.update(cx, |desk, cx| {
                    let Some(run) = desk.runs.get_mut(&id).and_then(|runs| runs.get_mut(at)) else {
                        return;
                    };
                    match event {
                        Event::Started(job) => run.job = Some(job),
                        Event::Printed(text) => {
                            run.printed.push_str(&text);
                            if run.printed.len() > KEPT {
                                let from = run.printed.len() - KEPT;
                                let from = run.printed.ceil_char_boundary(from);
                                run.printed.drain(..from);
                            }
                        }
                        Event::Ended(how) => run.ended = Some(how),
                    }
                    desk.console.scroll_to_bottom();
                    cx.notify();
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn open_ticket(&mut self, number: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.place = Place::Ticket(number);
        self.talk = None;
        self.answer.update(cx, |field, cx| field.reset(window, cx));
        window.focus(&self.answer.focus_handle(cx), cx);
        self.talking(cx, move || spawn::talk(number));
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.answer.read(cx).text().trim().to_owned();
        let Place::Ticket(number) = self.place else {
            return;
        };
        if text.is_empty() || self.sending || self.talk.is_none() {
            return;
        }
        self.sending = true;
        self.answer.update(cx, |field, cx| field.reset(window, cx));
        self.talking(cx, move || spawn::answer(number, &text));
    }

    /// Does something with the open ticket and shows the conversation after.
    fn talking(
        &mut self,
        cx: &mut Context<Self>,
        act: impl FnOnce() -> std::result::Result<Talk, String> + Send + 'static,
    ) {
        cx.notify();
        cx.spawn(async move |desk, cx| {
            let talk = cx.background_executor().spawn(async move { act() }).await;
            let _ = desk.update(cx, |desk, cx| {
                desk.sending = false;
                match talk {
                    Ok(talk) => {
                        for ticket in desk.tickets.iter_mut().flatten() {
                            if ticket.number == talk.ticket.number {
                                *ticket = talk.ticket.clone();
                            }
                        }
                        if desk.place == Place::Ticket(talk.ticket.number) {
                            desk.talk = Some(talk);
                        }
                    }
                    Err(why) => desk.trouble = Some(why),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn computer_of(&self, id: &str) -> Option<&Computer> {
        self.computers
            .iter()
            .flatten()
            .find(|computer| computer.node_id == id)
    }

    /// What this app does not do yet, the dashboard does.
    fn dashboard(cx: &mut Context<Self>) {
        cx.spawn(async move |desk, cx| {
            let opened = cx
                .background_executor()
                .spawn(async { spawn::dashboard() })
                .await;
            let _ = desk.update(cx, |desk, cx| {
                desk.trouble = opened.err();
                cx.notify();
            });
        })
        .detach();
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        if self.typed.len() == 9 {
            cx.write_to_clipboard(ClipboardItem::new_string(self.typed.clone()));
            Self::dashboard(cx);
        }
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if key == "enter" {
            self.connect(cx);
        } else if key == "backspace" {
            self.typed.pop();
        } else if event.keystroke.modifiers.control && key == "v" {
            let text = cx.read_from_clipboard().and_then(|item| item.text());
            self.typed = text
                .unwrap_or_default()
                .chars()
                .filter(char::is_ascii_digit)
                .take(9)
                .collect();
        } else if key.len() == 1 && self.typed.len() < 9 {
            self.typed.extend(key.chars().filter(char::is_ascii_digit));
        }
        cx.notify();
    }

    /// Three blocks of three, the missing figures dimmed.
    fn figures(&self, focused: bool) -> Div {
        let mut row = div().flex().items_center().gap(px(20.));
        for block in 0..3 {
            let mut figures = div().flex();
            for at in block * 3..block * 3 + 3 {
                let typed = self.typed.as_bytes().get(at).map(|d| char::from(*d));
                figures = figures.child(
                    div()
                        .w(px(28.))
                        .flex()
                        .justify_center()
                        .border_b_2()
                        .border_color(if focused && at == self.typed.len() {
                            rgb(0xf2f3f4)
                        } else {
                            rgb(0x0026_282b)
                        })
                        .text_color(rgb(if typed.is_some() { 0xf2f3f4 } else { 0x4d5056 }))
                        .child(typed.unwrap_or('0').to_string()),
                );
            }
            row = row.child(figures);
        }
        row
    }

    fn title_bar(look: &Look) -> Div {
        let control = |name: &'static str, area: WindowControlArea| {
            let over = if name == "close" {
                rgb(0xc42b1c)
            } else {
                look.sunk
            };
            div()
                .id(name)
                .w(px(46.))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .hover(move |s| s.bg(over))
                .window_control_area(area)
                .child(icon(name, look.soft).size(px(15.)))
        };
        div()
            .h(px(40.))
            .flex_none()
            .flex()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(control("min", WindowControlArea::Min))
            .child(control("max", WindowControlArea::Max))
            .child(control("close", WindowControlArea::Close))
    }

    fn side(&self, look: &Look, cx: &mut Context<Self>) -> Div {
        let waiting = self
            .tickets
            .iter()
            .flatten()
            .filter(|ticket| ticket.status != "closed")
            .count();
        let waiting = (waiting > 0).then_some(waiting);
        let item = |name: &'static str, words: &'static str, here: bool, count: Option<usize>| {
            let ink = if here { look.ink } else { look.soft };
            div()
                .id(name)
                .flex()
                .items_center()
                .gap(px(11.))
                .h(px(34.))
                .px(px(10.))
                .rounded(px(8.))
                .text_color(ink)
                .when(here, |d| d.bg(look.sunk).font_weight(FontWeight::MEDIUM))
                .hover(|s| s.bg(look.sunk))
                .child(icon(name, ink))
                .child(words)
                .when_some(count, |d, count| {
                    d.child(div().flex_1()).child(
                        div()
                            .px(px(7.))
                            .rounded_full()
                            .bg(look.action)
                            .text_color(look.action_ink)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(count.to_string()),
                    )
                })
        };
        let mark = div()
            .size(px(24.))
            .rounded(px(5.5))
            .bg(rgb(0x17181a))
            .border_1()
            .border_color(rgb(0x3a3d41))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(17.))
                    .h(px(11.))
                    .rounded(px(1.5))
                    .bg(rgb(0xf2f3f4))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(1.5))
                    .children((0..3).map(|_| div().w(px(3.)).h(px(5.5)).bg(rgb(0x17181a)))),
            );
        div()
            .w(px(236.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(12.))
            .bg(look.paper)
            .border_r_1()
            .border_color(look.rule)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(8.))
                    .pt(px(2.))
                    .pb(px(18.))
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .window_control_area(WindowControlArea::Drag)
                    .child(mark)
                    .child("Spawn"),
            )
            .child(
                item("computers", "Computers", self.place == Place::Home, None).on_click(
                    cx.listener(|desk, _: &ClickEvent, _, cx| {
                        desk.place = Place::Home;
                        cx.notify();
                    }),
                ),
            )
            .child(
                item(
                    "tickets",
                    "Tickets",
                    matches!(self.place, Place::Tickets | Place::Ticket(_)),
                    waiting,
                )
                .on_click(cx.listener(|desk, _: &ClickEvent, _, cx| {
                    desk.place = Place::Tickets;
                    desk.read_tickets(cx);
                    cx.notify();
                })),
            )
            .child(
                item("assistant", "Assistant", false, None)
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| Self::dashboard(cx))),
            )
            .child(
                item("activity", "Activity", false, None)
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| Self::dashboard(cx))),
            )
            .child(
                div()
                    .px(px(10.))
                    .pt(px(22.))
                    .pb(px(6.))
                    .text_size(px(12.5))
                    .text_color(look.soft)
                    .child("Online now"),
            )
            .children(
                self.computers
                    .iter()
                    .flatten()
                    .filter(|computer| computer.online)
                    .enumerate()
                    .map(|(at, computer)| {
                        let id = computer.node_id.clone();
                        div()
                            .id(("side", at))
                            .flex()
                            .items_center()
                            .gap(px(11.))
                            .h(px(32.))
                            .pl(px(15.))
                            .pr(px(10.))
                            .rounded(px(8.))
                            .when(self.open_id().as_ref() == Some(&id), |d| {
                                d.bg(look.sunk).font_weight(FontWeight::MEDIUM)
                            })
                            .hover(|s| s.bg(look.sunk))
                            .child(dot(look.live))
                            .child(div().truncate().child(computer.display_name.clone()))
                            .on_click(cx.listener(move |desk, _: &ClickEvent, window, cx| {
                                desk.open(id.clone(), window, cx);
                            }))
                    }),
            )
            .child(div().flex_1())
            .child(
                div()
                    .px(px(10.))
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(look.rule)
                    .text_color(look.soft)
                    .text_size(px(12.5))
                    .child("An early version of the app"),
            )
    }

    fn display(&self, look: &Look, window: &Window, cx: &mut Context<Self>) -> Div {
        let whole = self.typed.len() == 9;
        div()
            .flex()
            .items_end()
            .justify_between()
            .gap(px(24.))
            .p(px(24.))
            .rounded(px(16.))
            .bg(look.lcd)
            .border_1()
            .border_color(look.lcd_edge)
            .text_color(rgb(0xf2f3f4))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child("Type the code from their screen"),
                    )
                    .child(
                        div()
                            .id("code")
                            .track_focus(&self.code)
                            .on_key_down(cx.listener(Self::key))
                            .cursor_text()
                            .on_click(cx.listener(|desk, _: &ClickEvent, window, cx| {
                                window.focus(&desk.code, cx);
                                cx.notify();
                            }))
                            .px(px(20.))
                            .py(px(10.))
                            .rounded(px(12.))
                            .bg(rgb(0x26282b))
                            .text_size(px(42.))
                            .font_weight(FontWeight::MEDIUM)
                            .line_height(px(52.))
                            .child(self.figures(self.code.is_focused(window))),
                    ),
            )
            .child(
                div()
                    .id("connect")
                    .px(px(28.))
                    .h(px(74.))
                    .flex()
                    .items_center()
                    .rounded(px(12.))
                    .text_size(px(17.))
                    .font_weight(FontWeight::MEDIUM)
                    .when(whole, |d| {
                        d.bg(rgb(0xf2f3f4))
                            .text_color(rgb(0x17181a))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0xffffff)))
                            .on_click(cx.listener(|desk, _: &ClickEvent, _, cx| desk.connect(cx)))
                    })
                    .when(!whole, |d| d.bg(rgb(0x26282b)).text_color(rgb(0x8b9097)))
                    .child("Connect"),
            )
    }

    fn tile(
        at: usize,
        computer: &Computer,
        asks: bool,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = computer.node_id.clone();
        let glass = if computer.online {
            linear_gradient(
                160.,
                linear_color_stop(rgb(0xffffff), 0.),
                linear_color_stop(rgb(0xd3d7dc), 1.),
            )
        } else {
            rgb(0x121314).into()
        };
        let ink = look.ink;
        div()
            .id(("tile", at))
            .group("tile")
            .flex()
            .flex_col()
            .cursor_pointer()
            .child(
                div()
                    .relative()
                    .h(px(148.))
                    .flex()
                    .flex_col()
                    .p(px(8.))
                    .rounded(px(14.))
                    .bg(rgb(0x1f2123))
                    .border_1()
                    .border_color(rgb(0x3a3d41))
                    .group_hover("tile", move |s| s.border_color(ink))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(7.))
                            .bg(glass)
                            .text_size(px(25.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if computer.online { 0x17181a } else { 0x7d8188 }))
                            .child(computer.system()),
                    )
                    .child(
                        div().h(px(10.)).pt(px(7.)).flex().justify_center().child(
                            div()
                                .w(px(28.))
                                .h(px(3.))
                                .rounded_full()
                                .bg(if computer.online {
                                    rgb(0x52c98a)
                                } else {
                                    rgb(0x5d6167)
                                }),
                        ),
                    )
                    .when(asks, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(15.))
                                .right(px(15.))
                                .px(px(9.))
                                .py(px(2.))
                                .rounded_full()
                                .bg(rgb(0xb3261e))
                                .text_color(rgb(0xffffff))
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .child("Asks for help"),
                        )
                    }),
            )
            .child(
                div()
                    .pt(px(10.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(computer.display_name.clone()),
            )
            .child(
                div()
                    .text_color(look.soft)
                    .text_size(px(13.))
                    .truncate()
                    .child(if computer.online {
                        "Connected".to_owned()
                    } else {
                        computer
                            .last_seen
                            .map_or_else(|| "Offline".to_owned(), |at| format!("Seen {}", ago(at)))
                    }),
            )
            .on_click(cx.listener(move |desk, _: &ClickEvent, window, cx| {
                desk.open(id.clone(), window, cx);
            }))
    }

    fn home(&self, look: &Look, window: &Window, cx: &mut Context<Self>) -> Div {
        let all = self.computers.as_deref().unwrap_or_default();
        let online = all.iter().filter(|c| c.online).count();
        let choice = |show: Show, words: &'static str, cx: &mut Context<Self>| {
            let here = self.show == show;
            div()
                .id(words)
                .px(px(13.))
                .py(px(4.))
                .rounded_full()
                .cursor_pointer()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if here { look.ink } else { look.soft })
                .when(here, |d| d.bg(look.sunk))
                .child(words)
                .on_click(cx.listener(move |desk, _: &ClickEvent, _, cx| {
                    desk.show = show;
                    cx.notify();
                }))
        };
        let shown: Vec<&Computer> = all
            .iter()
            .filter(|computer| match self.show {
                Show::All => true,
                Show::Online => computer.online,
                Show::Offline => !computer.online,
            })
            .collect();
        let nothing = match (&self.computers, shown.is_empty()) {
            (None, _) if self.trouble.is_none() => Some("Looking for your computers"),
            (Some(list), _) if list.is_empty() => {
                Some("None yet. Type the code somebody reads to you, and they appear here.")
            }
            (Some(_), true) => Some("No computer is in this list right now."),
            _ => None,
        };
        let columns = if window.viewport_size().width > px(1160.) {
            4
        } else {
            3
        };
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(self.display(look, window, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(10.))
                            .child(
                                div()
                                    .text_size(px(19.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Your computers"),
                            )
                            .child(
                                div()
                                    .text_color(look.soft)
                                    .child(format!("{online} of {} online", all.len())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .p(px(3.))
                            .rounded_full()
                            .bg(look.paper)
                            .border_1()
                            .border_color(look.rule)
                            .child(choice(Show::All, "All", cx))
                            .child(choice(Show::Online, "Online", cx))
                            .child(choice(Show::Offline, "Offline", cx)),
                    ),
            )
            .children(nothing.map(|words| div().text_color(look.soft).child(words)))
            .child(
                div()
                    .grid()
                    .grid_cols(columns)
                    .gap_x(px(18.))
                    .gap_y(px(24.))
                    .children(shown.into_iter().enumerate().map(|(at, computer)| {
                        let asks = self.tickets.iter().flatten().any(|ticket| {
                            ticket.node_id == computer.node_id && ticket.status != "closed"
                        });
                        Self::tile(at, computer, asks, look, cx)
                    })),
            )
    }

    fn computer(&self, id: &str, look: &Look, cx: &mut Context<Self>) -> Div {
        let Some(computer) = self.computer_of(id) else {
            return div()
                .text_color(look.soft)
                .child("This computer is no longer in your list.");
        };
        let info = self.info.as_ref().filter(|(of, _)| of == id);
        let health = info
            .and_then(|(_, info)| info.health.as_ref())
            .filter(|_| computer.online);
        let action = |name: &'static str, words: &'static str, main: bool| {
            let (ground, ink) = if main {
                (look.action, look.action_ink)
            } else {
                (look.paper, look.ink)
            };
            div()
                .id(words)
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(36.))
                .px(px(16.))
                .rounded_full()
                .bg(ground)
                .border_1()
                .border_color(if main { look.action } else { look.edge })
                .text_color(ink)
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .hover(|s| s.opacity(0.88))
                .child(icon(name, ink))
                .child(words)
                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| Self::dashboard(cx)))
        };
        let fact = |label: &'static str, value: Option<String>, first: bool| {
            div()
                .flex_1()
                .p(px(16.))
                .when(!first, |d| d.border_l_1().border_color(look.rule))
                .child(div().text_color(look.soft).text_size(px(13.)).child(label))
                .child(
                    div()
                        .text_size(px(21.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(value.unwrap_or_else(|| "–".to_owned())),
                )
        };
        let warned = info.is_some_and(|(_, info)| info.identity_flag);
        let windows = computer.os == "windows";
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                div()
                                    .id("back")
                                    .size(px(34.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(look.sunk))
                                    .child(icon("back", look.ink))
                                    .on_click(cx.listener(|desk, _: &ClickEvent, _, cx| {
                                        desk.place = Place::Home;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(25.))
                                            .line_height(px(30.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(computer.display_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .text_color(look.soft)
                                            .child(dot(if computer.online {
                                                look.live
                                            } else {
                                                look.edge
                                            }))
                                            .child(if computer.online {
                                                "Connected"
                                            } else {
                                                "Offline"
                                            })
                                            .child(computer.system()),
                                    ),
                            ),
                    )
                    .when(computer.online, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_none()
                                .gap(px(8.))
                                .child(action("files", "Files", false))
                                .when(windows, |d| {
                                    d.child(action("screen", "View screen", true))
                                }),
                        )
                    }),
            )
            .when(warned, |d| {
                d.child(div().text_color(look.bad).child(
                    "The hardware of this computer changed since it was added. Check that it is still the same machine before you run anything on it.",
                ))
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .bg(look.paper)
                    .border_1()
                    .border_color(look.rule)
                    .rounded(px(14.))
                    .child(fact(
                        "Processor",
                        health.map(|health| format!("{:.0}%", health.cpu_percent)),
                        true,
                    ))
                    .child(fact(
                        "Memory in use",
                        health.map(|health| {
                            format!(
                                "{} of {} GB",
                                gigabytes(health.mem_used_bytes),
                                gigabytes(health.mem_total_bytes)
                            )
                        }),
                        false,
                    ))
                    .child(fact(
                        "Switched on for",
                        health.map(|health| span(health.uptime_s)),
                        false,
                    )),
            )
            .child(self.console(id, computer.online, look, cx))
            .child(div().flex_none().text_size(px(13.)).text_color(look.soft).child(
                "Commands run with full administrator rights, without asking the person there. Each one is recorded with your name.",
            ))
    }

    fn console(&self, id: &str, online: bool, look: &Look, cx: &mut Context<Self>) -> Div {
        let row = || {
            div()
                .px(px(18.))
                .py(px(12.))
                .border_b_1()
                .border_color(rgb(0x2a2c2f))
        };
        let head = |line: &str, ink: u32, sign: u32| {
            div()
                .flex()
                .gap(px(10.))
                .text_color(rgb(ink))
                .child(div().flex_none().text_color(rgb(sign)).child(">"))
                .child(div().min_w_0().flex_1().child(line.to_owned()))
        };
        let past = self
            .past
            .as_ref()
            .filter(|(of, _)| of == id && !self.runs.contains_key(id));
        let earlier = past
            .into_iter()
            .flat_map(|(_, past)| past.iter().rev())
            .map(|past| {
                let status = past
                    .results
                    .iter()
                    .find(|result| result.node_id == id)
                    .map_or("", |result| match result.status.as_str() {
                        "ok" => "Finished",
                        "running" => "Running",
                        "cancelled" => "Stopped",
                        "timeout" => "Took too long",
                        "offline" | "lost" => "Connection lost",
                        _ => "Failed",
                    });
                row().child(
                    head(&past.command, 0xa3a7ad, 0x5d6167).child(
                        div()
                            .flex_none()
                            .text_color(rgb(0x8b9097))
                            .child(format!("{status}, {}", ago(past.created_at))),
                    ),
                )
            });
        let runs = self.runs.get(id).into_iter().flatten().enumerate();
        let now = runs.map(|(at, run)| {
            // PowerShell puts empty lines around its tables.
            let text = run.printed.trim_start_matches(['\r', '\n']).trim_end();
            let lines: Vec<&str> = text.lines().collect();
            let hidden = lines.len().saturating_sub(LINES);
            let job = run.job.clone().filter(|_| run.ended.is_none());
            row()
                .child(
                    head(&run.line, 0xffffff, 0x52c98a)
                        .when(run.ended.is_none(), |d| {
                            d.child(div().flex_none().text_color(rgb(0xe0b154)).child("Running"))
                        })
                        .when_some(job, |d, job| {
                            d.child(
                                div()
                                    .id(("stop", at))
                                    .flex_none()
                                    .underline()
                                    .cursor_pointer()
                                    .child("Stop")
                                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                        let job = job.clone();
                                        cx.background_executor()
                                            .spawn(async move { spawn::stop(&job) })
                                            .detach();
                                    })),
                            )
                        }),
                )
                .when(hidden > 0, |d| {
                    d.child(div().text_color(rgb(0x8b9097)).child(format!(
                        "{hidden} lines above this are in the dashboard, under Activity"
                    )))
                })
                .children(lines.into_iter().skip(hidden).map(|line| {
                    let line = line.replace('\t', "    ").replace(' ', "\u{a0}");
                    div()
                        .min_h(px(21.))
                        .text_color(rgb(0xc3c6cb))
                        .child(SharedString::from(line))
                }))
                .when_some(run.ended.clone().flatten(), |d, why| {
                    d.child(div().text_color(rgb(0xff8f84)).child(why))
                })
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .rounded(px(14.))
            .overflow_hidden()
            .bg(rgb(0x17181a))
            .border_1()
            .border_color(look.lcd_edge)
            .font_family(MONO)
            .text_size(px(13.))
            .line_height(px(21.))
            .child(
                div()
                    .id("console")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.console)
                    .children(earlier)
                    .children(now),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(10.))
                    .px(px(18.))
                    .py(px(14.))
                    .border_t_1()
                    .border_color(rgb(0x2a2c2f))
                    .text_color(rgb(0xf2f3f4))
                    .child(
                        div()
                            .text_color(rgb(if online { 0x52c98a } else { 0x5d6167 }))
                            .child(">"),
                    )
                    .child(if online {
                        div().flex_1().child(self.line.clone())
                    } else {
                        div()
                            .flex_1()
                            .text_color(rgb(0x8b9097))
                            .child("It has to be online before you can run anything")
                    }),
            )
    }

    fn ticket(&self, look: &Look, cx: &mut Context<Self>) -> Div {
        let Some(talk) = &self.talk else {
            return div().text_color(look.soft).child("Opening the ticket");
        };
        let ticket = &talk.ticket;
        let (number, there) = (ticket.number, ticket.node_id.clone());
        let closed = ticket.status == "closed";
        let name = ticket
            .computer
            .clone()
            .unwrap_or_else(|| "A removed computer".to_owned());
        let button = |id: &'static str, words: &'static str| {
            div()
                .id(id)
                .flex_none()
                .px(px(16.))
                .py(px(7.))
                .rounded_full()
                .border_1()
                .border_color(look.edge)
                .bg(look.paper)
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .hover(|s| s.opacity(0.88))
                .child(words)
        };
        div()
            .max_w(px(760.))
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(25.))
                                    .line_height(px(34.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name.clone()),
                            )
                            .child(div().text_color(look.soft).child(format!(
                                "Ticket {number}, {}",
                                match (&ticket.taken_by, closed) {
                                    (_, true) => "closed".to_owned(),
                                    (Some(who), _) => format!("{who} is working on it"),
                                    (None, _) => "nobody is working on it yet".to_owned(),
                                }
                            ))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .gap(px(8.))
                            .when(ticket.computer.is_some(), |d| {
                                d.child(button("there", "Open this computer").on_click(
                                    cx.listener(move |desk, _: &ClickEvent, window, cx| {
                                        desk.open(there.clone(), window, cx);
                                    }),
                                ))
                            })
                            .when(!closed, |d| {
                                d.child(button("close-ticket", "Close ticket").on_click(
                                    cx.listener(move |desk, _: &ClickEvent, _, cx| {
                                        desk.talking(cx, move || spawn::close(number));
                                    }),
                                ))
                            }),
                    ),
            )
            .children(talk.messages.iter().map(|message| {
                let ours = message.from.is_some();
                let who = message.from.clone().unwrap_or_else(|| name.clone());
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .when(ours, |d| d.items_end())
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(look.soft)
                            .child(format!("{who}, {}", ago(message.at))),
                    )
                    .child(
                        div()
                            .max_w(px(560.))
                            .px(px(15.))
                            .py(px(9.))
                            .rounded(px(14.))
                            .border_1()
                            .map(|d| {
                                if ours {
                                    d.bg(rgb(0x26282b))
                                        .border_color(rgb(0x26282b))
                                        .text_color(rgb(0xf2f3f4))
                                } else {
                                    d.bg(look.paper).border_color(look.rule)
                                }
                            })
                            .child(message.text.clone()),
                    )
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .pl(px(18.))
                    .pr(px(7.))
                    .py(px(7.))
                    .rounded(px(24.))
                    .bg(rgb(0x17181a))
                    .text_color(rgb(0xf2f3f4))
                    .border_1()
                    .border_color(look.edge)
                    .child(div().flex_1().min_w_0().child(self.answer.clone()))
                    .child(
                        div()
                            .id("send")
                            .flex_none()
                            .px(px(18.))
                            .py(px(6.))
                            .rounded_full()
                            .bg(rgb(0xf2f3f4))
                            .text_color(rgb(0x17181a))
                            .font_weight(FontWeight::MEDIUM)
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0xffffff)))
                            .child(if self.sending { "Sending" } else { "Send" })
                            .on_click(cx.listener(|desk, _: &ClickEvent, window, cx| {
                                desk.send(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(look.soft)
                    .child("They read it in the Spawn window on their computer."),
            )
    }

    fn tickets(&self, look: &Look, cx: &mut Context<Self>) -> Div {
        let tickets = self.tickets.as_deref().unwrap_or_default();
        let nothing = match &self.tickets {
            None => Some("Looking for tickets"),
            Some(list) if list.is_empty() => Some(
                "No tickets. People ask for help from the Spawn window on their computer, and it shows here.",
            ),
            Some(_) => None,
        };
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .text_size(px(25.))
                    .line_height(px(34.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Tickets"),
            )
            .children(nothing.map(|words| div().text_color(look.soft).child(words)))
            .when(!tickets.is_empty(), |d| {
                d.child(
                    div()
                        .bg(look.paper)
                        .border_1()
                        .border_color(look.rule)
                        .rounded(px(14.))
                        .children(tickets.iter().enumerate().map(|(at, ticket)| {
                            let number = ticket.number;
                            let (words, colour) = match ticket.status.as_str() {
                                "closed" => ("Closed".to_owned(), look.soft),
                                _ if ticket.waiting => {
                                    ("Waiting for an answer".to_owned(), look.bad)
                                }
                                _ => (
                                    ticket.taken_by.as_ref().map_or_else(
                                        || "Open".to_owned(),
                                        |who| format!("With {who}"),
                                    ),
                                    look.soft,
                                ),
                            };
                            div()
                                .id(("ticket", at))
                                .flex()
                                .items_center()
                                .gap(px(20.))
                                .px(px(18.))
                                .py(px(13.))
                                .cursor_pointer()
                                .when(at > 0, |d| d.border_t_1().border_color(look.rule))
                                .hover(|s| s.opacity(0.8))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .truncate()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(ticket.about.replace('\n', " ")),
                                        )
                                        .child(
                                            div().text_color(look.soft).text_size(px(13.)).child(
                                                format!(
                                                    "{}, ticket {}, {}",
                                                    ticket
                                                        .computer
                                                        .as_deref()
                                                        .unwrap_or("A removed computer"),
                                                    ticket.number,
                                                    ago(ticket.updated_at)
                                                ),
                                            ),
                                        ),
                                )
                                .child(div().flex_none().text_color(colour).child(words))
                                .on_click(cx.listener(move |desk, _: &ClickEvent, window, cx| {
                                    desk.open_ticket(number, window, cx);
                                }))
                        })),
                )
            })
    }
}

impl Render for Desk {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let fills = matches!(self.place, Place::Computer(_));
        let page: AnyElement = match &self.place {
            Place::Home => self.home(&look, window, cx).into_any_element(),
            Place::Tickets => self.tickets(&look, cx).into_any_element(),
            Place::Ticket(_) => self.ticket(&look, cx).into_any_element(),
            Place::Computer(id) => self.computer(id, &look, cx).into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .bg(look.ground)
            .text_color(look.ink)
            .font_family(SANS)
            .text_size(px(14.))
            .line_height(px(21.))
            .child(self.side(&look, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(Self::title_bar(&look))
                    .children(self.trouble.clone().map(|why| {
                        div()
                            .flex_none()
                            .mx(px(28.))
                            .mb(px(16.))
                            .px(px(16.))
                            .py(px(10.))
                            .rounded(px(10.))
                            .border_1()
                            .border_color(look.bad)
                            .child(why)
                    }))
                    .child(
                        div()
                            .id("page")
                            .flex_1()
                            .min_h_0()
                            .when(!fills, |d| d.overflow_y_scroll())
                            .px(px(28.))
                            .pb(px(if fills { 18. } else { 32. }))
                            .child(page),
                    ),
            )
    }
}

fn main() {
    application().with_assets(Assets).run(|cx: &mut App| {
        let fonts: [&'static [u8]; 4] = [
            include_bytes!("../assets/Geist-Regular.ttf"),
            include_bytes!("../assets/Geist-Medium.ttf"),
            include_bytes!("../assets/Geist-SemiBold.ttf"),
            include_bytes!("../assets/GeistMono-Regular.ttf"),
        ];
        if let Err(err) = cx
            .text_system()
            .add_fonts(fonts.into_iter().map(Cow::Borrowed).collect())
        {
            eprintln!("the fonts did not load: {err}");
        }
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1240.), px(800.)),
                cx,
            ))),
            window_min_size: Some(size(px(860.), px(560.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Spawn".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        input::bind_keys(cx);
        let opened = cx.open_window(options, |window, cx| cx.new(|cx| Desk::new(window, cx)));
        opened.detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}
