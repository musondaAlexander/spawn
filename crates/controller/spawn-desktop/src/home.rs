//! The list of computers, and connecting one: by its code, by calling it,
//! and by confirming one that was set up with your own file.

use std::time::Duration;

use gpui::{
    Context, Div, Entity, FocusHandle, FontWeight, KeyDownEvent, Stateful, Window, div, img,
    prelude::*, px, rgb,
};
use spawn_api::desk;

use crate::{
    Place, Way, art,
    door::Answer,
    input::TextInput,
    look::{
        Kind, Look, Select, button, dot, every, field, heading, panel, ring, soft, state_colour,
        title, work,
    },
    scrolling,
};

#[derive(Clone, Copy, PartialEq)]
enum Show {
    All,
    Online,
    Offline,
}

pub struct Home {
    way: Way,
    now: Option<desk::Home>,
    show: Show,
    find: Entity<TextInput>,
    typed: String,
    wrong: Option<String>,
    calling: bool,
    code: FocusHandle,
    fresh: bool,
}

impl Home {
    pub fn new(way: Way, cx: &mut Context<'_, Self>) -> Self {
        let find = cx.new(|cx| TextInput::new("Find by name, person or code", cx));
        cx.observe(&find, |_, _, cx| cx.notify()).detach();
        Self {
            way,
            now: None,
            show: Show::All,
            find,
            typed: String::new(),
            wrong: None,
            calling: false,
            code: cx.focus_handle(),
            fresh: true,
        }
    }

    pub fn set(&mut self, now: desk::Home, cx: &mut Context<'_, Self>) {
        self.now = Some(now);
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<'_, Self>) {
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

    fn connect(&mut self, cx: &mut Context<'_, Self>) {
        if self.typed.len() != 9 || self.calling {
            return;
        }
        self.calling = true;
        self.wrong = None;
        cx.notify();
        let (door, code) = (self.way.door.clone(), self.typed.clone());
        work(
            cx,
            move || door.post::<desk::Home>("/connect", &[("code", &code)]),
            |home, answer, cx| {
                home.calling = false;
                match answer {
                    Ok(Answer::Go(to)) => {
                        home.typed.clear();
                        home.way.follow(&to, cx);
                    }
                    Ok(Answer::Page(page)) => home.wrong = page.error,
                    Err(why) => home.wrong = Some(why),
                }
            },
        );
    }

    /// Three blocks of three, the missing figures dimmed.
    fn figures(&self, focused: bool, look: &Look) -> Div {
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
                            look.ink
                        } else {
                            look.rule
                        })
                        .text_color(if typed.is_some() { look.ink } else { look.edge })
                        .child(typed.unwrap_or('0').to_string()),
                );
            }
            row = row.child(figures);
        }
        row
    }

    fn display(&self, look: &Look, window: &Window, cx: &mut Context<'_, Self>) -> Div {
        let whole = self.typed.len() == 9 && !self.calling;
        let help = self.wrong.clone().unwrap_or_else(|| {
            "Nine digits, shown in the Spawn window on their computer.".to_owned()
        });
        panel(look)
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(24.))
            .rounded(px(20.))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child("Type the code from their screen"),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap(px(24.))
                    .child(
                        div()
                            .id("code")
                            .track_focus(&self.code)
                            .on_key_down(cx.listener(Self::key))
                            .cursor_text()
                            .on_click(cx.listener(|home, _, window, cx| {
                                window.focus(&home.code, cx);
                                cx.notify();
                            }))
                            .px(px(20.))
                            .py(px(10.))
                            .rounded(px(12.))
                            .bg(look.sunk)
                            .text_size(px(42.))
                            .font_weight(FontWeight::MEDIUM)
                            .line_height(px(52.))
                            .child(self.figures(self.code.is_focused(window), look)),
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
                                d.bg(look.action)
                                    .text_color(look.action_ink)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.86))
                                    .on_click(cx.listener(|home, _, _, cx| home.connect(cx)))
                            })
                            .when(!whole, |d| d.bg(look.sunk).text_color(look.soft))
                            .child(if self.calling { "Looking" } else { "Connect" }),
                    ),
            )
            .child(
                div()
                    .text_color(if self.wrong.is_some() {
                        look.bad
                    } else {
                        look.soft
                    })
                    .child(help),
            )
    }

    fn tile(
        at: usize,
        computer: &desk::Computer,
        look: &Look,
        cx: &mut Context<'_, Self>,
    ) -> Stateful<Div> {
        let id = computer.id.clone();
        let live = computer.state.class == "live";
        let edge = look.edge;
        let machine = div()
            .relative()
            .flex_none()
            .w(px(art::WIDTH))
            .h(px(art::HEIGHT))
            .child(
                img(art::computer(
                    &computer.drawing,
                    &computer.id,
                    &computer.detail,
                    live,
                ))
                .absolute()
                .size_full()
                .when(!live, |d| d.opacity(0.6)),
            )
            .when(computer.asks, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(14.))
                        .right(px(14.))
                        .px(px(9.))
                        .py(px(1.))
                        .rounded_full()
                        .bg(rgb(0xb3261e))
                        .text_color(rgb(0xffffff))
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .child("Asks for help"),
                )
            });
        let colour = state_colour(&computer.state, look);
        let load = computer.load.as_ref();
        panel(look)
            .id(("tile", at))
            .flex()
            .flex_col()
            .min_w_0()
            .p(px(18.))
            .rounded(px(20.))
            .cursor_pointer()
            .hover(move |s| s.border_color(edge).bg(look.shine))
            .child(div().flex().justify_center().pb(px(16.)).child(machine))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(computer.name.clone()),
                    )
                    .child(
                        soft(computer.code.clone(), look)
                            .flex_none()
                            .text_size(px(13.)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(px(13.))
                    .child(dot(colour))
                    .child(
                        div()
                            .text_color(colour)
                            .truncate()
                            .child(computer.state.words.clone()),
                    )
                    // Since when it is offline says more than its system.
                    .when(live, |d| {
                        d.child(
                            soft(computer.detail.clone(), look)
                                .flex_1()
                                .min_w_0()
                                .truncate(),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .pt(px(16.))
                    .when(load.is_none(), |d| d.opacity(0.55))
                    .child(ring(load.map(|load| load.cpu_percent), "Processor", look))
                    .child(ring(load.map(|load| load.memory_percent), "Memory", look))
                    .child(running(load, look)),
            )
            .on_click(cx.listener(move |home, _, _, cx| {
                home.way.go(Place::Computer(id.clone()), cx);
            }))
    }

    fn waiting(&self, now: &desk::Home, look: &Look, cx: &mut Context<'_, Self>) -> Option<Div> {
        if now.waiting.is_empty() {
            return None;
        }
        let rows = now.waiting.iter().enumerate().map(|(at, computer)| {
            let id = computer.id.clone();
            div()
                .flex()
                .items_center()
                .gap(px(20.))
                .px(px(18.))
                .py(px(12.))
                .when(at > 0, |d| d.border_t_1().border_color(look.rule))
                .child(
                    div()
                        .text_size(px(21.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(computer.code.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(computer.name.clone()),
                        )
                        .child(soft(
                            format!("{}, asked {}", computer.detail, computer.since),
                            look,
                        )),
                )
                .when(now.can_connect, |d| {
                    d.child(
                        button(format!("confirm-{at}"), "Connect", Kind::Main, look).on_click(
                            cx.listener(move |home, _, _, cx| {
                                home.way.go(Place::Confirm(id.clone()), cx);
                            }),
                        ),
                    )
                })
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(heading("Waiting to be connected"))
                .child(panel(look).children(rows)),
        )
    }
}

/// How long a computer has been on. Not a gauge, because it has no end.
fn running(load: Option<&desk::Load>, look: &Look) -> Div {
    let words = load.map_or_else(|| "-".to_owned(), |load| on_for(load.uptime_s));
    div()
        .flex()
        .flex_col()
        .flex_1()
        .items_center()
        .gap(px(7.))
        .child(
            div()
                .h(px(58.))
                .flex()
                .items_center()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(words),
        )
        .child(soft("Running", look).text_size(px(12.5)))
}

/// A time in its largest unit.
fn on_for(seconds: u64) -> String {
    match seconds {
        0..3600 => format!("{} min", seconds / 60),
        3600..86_400 => format!("{} h", seconds / 3600),
        _ => format!("{} d", seconds / 86_400),
    }
}

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        if std::mem::take(&mut self.fresh) {
            window.focus(&self.code, cx);
        }
        let Some(now) = &self.now else {
            return scrolling("home").child(soft("Opening Spawn", &look));
        };
        let words = self.find.read(cx).text().trim().to_lowercase();
        let figures = words.replace(' ', "");
        let shown: Vec<&desk::Computer> = now
            .computers
            .iter()
            .filter(|computer| {
                let live = computer.state.class == "live";
                match self.show {
                    Show::All => true,
                    Show::Online => live,
                    Show::Offline => !live,
                }
            })
            .filter(|computer| {
                words.is_empty()
                    || computer.name.to_lowercase().contains(&words)
                    || computer.detail.to_lowercase().contains(&words)
                    || computer.code.replace(' ', "").contains(&figures)
            })
            .collect();
        let online = now
            .computers
            .iter()
            .filter(|computer| computer.state.class == "live")
            .count();
        let nothing = if now.computers.is_empty() {
            Some("None yet. Type the code somebody reads to you, and their computer appears here.")
        } else if shown.is_empty() {
            Some("No computer matches that.")
        } else {
            None
        };
        let choice = |show: Show, name: &'static str, cx: &mut Context<'_, Self>| {
            let here = self.show == show;
            div()
                .id(name)
                .px(px(13.))
                .py(px(4.))
                .rounded_full()
                .cursor_pointer()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if here { look.ink } else { look.soft })
                .when(here, |d| d.bg(look.sunk))
                .child(name)
                .on_click(cx.listener(move |home, _, _, cx| {
                    home.show = show;
                    cx.notify();
                }))
        };
        let columns = if window.viewport_size().width > px(1400.) {
            4
        } else if window.viewport_size().width > px(1090.) {
            3
        } else {
            2
        };
        scrolling("home").child(
            div()
                .flex()
                .flex_col()
                .gap(px(24.))
                .when(now.can_connect, |d| {
                    d.child(self.display(&look, window, cx))
                })
                .children(self.waiting(now, &look, cx))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .items_baseline()
                                .gap(px(10.))
                                .child(heading("Your computers"))
                                .child(soft(
                                    format!("{online} of {} online", now.computers.len()),
                                    &look,
                                )),
                        )
                        .child(
                            panel(&look)
                                .w(px(250.))
                                .px(px(13.))
                                .py(px(6.))
                                .rounded_full()
                                .child(self.find.clone()),
                        )
                        .child(
                            panel(&look)
                                .flex()
                                .p(px(3.))
                                .rounded_full()
                                .child(choice(Show::All, "All", cx))
                                .child(choice(Show::Online, "Online", cx))
                                .child(choice(Show::Offline, "Offline", cx)),
                        ),
                )
                .children(nothing.map(|words| soft(words, &look)))
                .child(
                    div()
                        .grid()
                        .grid_cols(columns)
                        .gap_x(px(18.))
                        .gap_y(px(18.))
                        .children(
                            shown
                                .into_iter()
                                .enumerate()
                                .map(|(at, computer)| Self::tile(at, computer, &look, cx)),
                        ),
                ),
        )
    }
}

// ------------------------------------------------------- calling a computer

pub struct Call {
    way: Way,
    id: String,
    now: Option<desk::Call>,
    asking: bool,
}

impl Call {
    pub fn new(way: Way, id: String, cx: &mut Context<'_, Self>) -> Self {
        let mut call = Self {
            way,
            id,
            now: None,
            asking: false,
        };
        call.look(cx);
        every(cx, Duration::from_millis(900), Self::look);
        call
    }

    fn look(&mut self, cx: &mut Context<'_, Self>) {
        if self.asking || self.now.as_ref().is_some_and(|now| now.finished) {
            return;
        }
        self.asking = true;
        let (door, path) = (self.way.door.clone(), format!("/calls/{}", self.id));
        work(
            cx,
            move || door.get::<desk::Call>(&path, true),
            |call, answer, cx| {
                call.asking = false;
                match answer {
                    Ok(Answer::Page(now)) => call.now = Some(now),
                    Ok(Answer::Go(to)) => call.way.follow(&to, cx),
                    Err(why) => call.way.trouble(why, cx),
                }
            },
        );
    }

    fn cancel(&mut self, cx: &mut Context<'_, Self>) {
        let (door, path) = (self.way.door.clone(), format!("/calls/{}/cancel", self.id));
        work(
            cx,
            move || door.act(&path, &[]),
            |call, _, cx| call.way.go(Place::Home, cx),
        );
    }
}

impl Render for Call {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let Some(now) = &self.now else {
            return scrolling("call").child(soft("Calling their computer", &look));
        };
        scrolling("call").child(
            div()
                .max_w(px(620.))
                .flex()
                .flex_col()
                .items_start()
                .gap(px(14.))
                .p(px(26.))
                .rounded(px(16.))
                .bg(look.lcd)
                .border_1()
                .border_color(look.lcd_edge)
                .text_color(rgb(0xf2f3f4))
                .child(
                    div()
                        .text_color(rgb(0xb4b8be))
                        .child(format!("Code {}", now.code)),
                )
                .child(title(now.heading.clone()))
                .child(now.detail.clone())
                .when(now.ringing, |d| {
                    d.child(div().text_color(rgb(0xb4b8be)).child(
                        "They see this number beside the question. Read it to them, so that they know it is you:",
                    ))
                    .child(
                        div()
                            .text_size(px(42.))
                            .line_height(px(50.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(now.number.clone()),
                    )
                })
                .child(
                    button(
                        "hang-up",
                        if now.finished { "Back" } else { "Cancel" },
                        Kind::Plain,
                        &look,
                    )
                    .on_click(cx.listener(|call, _, _, cx| call.cancel(cx))),
                ),
        )
    }
}

// --------------------------------------------------- confirming a computer

pub struct Confirm {
    way: Way,
    id: String,
    now: Option<desk::Confirm>,
    name: Entity<TextInput>,
    owner: Entity<TextInput>,
    kind: Entity<Select>,
    purpose: Entity<Select>,
    /// Refusing is for good, so it takes a reason and a second click.
    refusing: bool,
    reason: Entity<TextInput>,
}

impl Confirm {
    pub fn new(way: Way, id: String, cx: &mut Context<'_, Self>) -> Self {
        let (door, path) = (way.door.clone(), format!("/connect/{id}"));
        work(
            cx,
            move || door.get::<desk::Confirm>(&path, false),
            |page: &mut Self, answer, cx| page.set(answer, cx),
        );
        Self {
            way,
            id,
            now: None,
            name: cx.new(|cx| TextInput::new("Grace’s laptop", cx)),
            owner: cx.new(|cx| TextInput::new("Optional", cx)),
            kind: cx.new(|_| Select::new(Vec::new())),
            purpose: cx.new(|_| Select::new(Vec::new())),
            refusing: false,
            reason: cx.new(|cx| TextInput::new("For example: nobody knows this computer", cx)),
        }
    }

    fn set(&mut self, answer: Result<Answer<desk::Confirm>, String>, cx: &mut Context<'_, Self>) {
        match answer {
            Ok(Answer::Page(now)) => {
                self.name.update(cx, |name, cx| name.set(&now.name, cx));
                self.kind.update(cx, |select, _| {
                    select.set(now.device_types.clone(), None);
                });
                self.purpose.update(cx, |select, _| {
                    select.set(now.purposes.clone(), None);
                });
                self.now = Some(now);
            }
            Ok(Answer::Go(to)) => self.way.follow(&to, cx),
            Err(why) => self.way.trouble(why, cx),
        }
    }

    fn send(&mut self, cx: &mut Context<'_, Self>) {
        let (door, path) = (self.way.door.clone(), format!("/connect/{}", self.id));
        let name = self.name.read(cx).text().to_owned();
        let owner = self.owner.read(cx).text().to_owned();
        let kind = self.kind.read(cx).value().to_owned();
        let purpose = self.purpose.read(cx).value().to_owned();
        work(
            cx,
            move || {
                let fields = [
                    ("name", name.as_str()),
                    ("owner", &owner),
                    ("device_type", &kind),
                    ("purpose", &purpose),
                ];
                door.post::<desk::Confirm>(&path, &fields)
            },
            |page, answer, cx| page.set(answer, cx),
        );
    }

    fn refuse(&mut self, cx: &mut Context<'_, Self>) {
        let reason = self.reason.read(cx).text().trim().to_owned();
        if reason.is_empty() {
            return;
        }
        let (door, path) = (
            self.way.door.clone(),
            format!("/connect/{}/refuse", self.id),
        );
        work(
            cx,
            move || door.act(&path, &[("reason", &reason)]),
            |page, done, cx| match done {
                Ok(to) => page.way.follow(&to, cx),
                Err(why) => page.way.trouble(why, cx),
            },
        );
    }
}

impl Render for Confirm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let Some(now) = &self.now else {
            return scrolling("confirm").child(soft("Opening the computer", &look));
        };
        let list = |name: &'static str, select: &Entity<Select>| {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(div().font_weight(FontWeight::MEDIUM).child(name))
                .child(select.clone())
        };
        scrolling("confirm").child(
            div()
                .max_w(px(620.))
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(title(format!("Is {} the right computer?", now.hostname)))
                .child(soft(
                    format!(
                        "{}, asked {}. Compare the code with the one on their screen.",
                        now.system, now.since
                    ),
                    &look,
                ))
                .child(
                    div()
                        .text_size(px(42.))
                        .line_height(px(50.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(now.code.clone()),
                )
                .children(
                    now.error
                        .clone()
                        .map(|why| div().text_color(look.bad).child(why)),
                )
                .child(field("Name shown in Spawn", &self.name, &look))
                .child(field("Who uses it", &self.owner, &look))
                .child(
                    div()
                        .flex()
                        .gap(px(16.))
                        .child(list("Kind", &self.kind))
                        .child(list("Used for", &self.purpose)),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(10.))
                        .child(
                            button("connect", "Connect", Kind::Main, &look)
                                .on_click(cx.listener(|page, _, _, cx| page.send(cx))),
                        )
                        .child(
                            button("refuse", "This is not it", Kind::Plain, &look).on_click(
                                cx.listener(|page, _, _, cx| {
                                    page.refusing = !page.refusing;
                                    cx.notify();
                                }),
                            ),
                        ),
                )
                .when(self.refusing, |d| {
                    d.child(
                        panel(&look)
                            .p(px(18.))
                            .flex()
                            .flex_col()
                            .items_start()
                            .gap(px(12.))
                            .child("Refusing turns this computer away for good. To come back, it needs a new code.")
                            .child(field("Why are you refusing it?", &self.reason, &look).w_full())
                            .child(
                                button("refuse-now", "Refuse this computer", Kind::Danger, &look)
                                    .on_click(cx.listener(|page, _, _, cx| page.refuse(cx))),
                            ),
                    )
                })
                .child(
                    soft(format!("Key fingerprint {}", now.fingerprint), &look).text_size(px(12.5)),
                ),
        )
    }
}
