//! One computer: how it is doing, what can be done with it, and a console
//! for commands.

use std::{io::Read, thread, time::Duration};

use futures::{
    StreamExt,
    channel::mpsc::{UnboundedSender, unbounded},
};
use gpui::{
    Context, Div, Entity, Focusable, FontWeight, ScrollHandle, SharedString, Window, div,
    prelude::*, px, rgb,
};
use spawn_api::desk;

use crate::{
    Place, Way,
    door::{Answer, Shared},
    input::{Entered, TextInput},
    look::{Kind, Look, MONO, Select, button, every, field, icon, link, panel, soft, state, work},
};

/// The most of one command's output that stays in the window; Spawn keeps
/// all of it.
const KEPT: usize = 200_000;
/// The most lines drawn for one command.
const LINES: usize = 400;

/// One command run from this window.
struct Run {
    line: String,
    printed: String,
    job: Option<String>,
    /// How it ended.
    ended: Option<desk::State>,
}

enum Event {
    Started(String),
    Printed(String),
    Ended(desk::State),
}

pub struct Computer {
    way: Way,
    id: String,
    now: Option<desk::ComputerPage>,
    asking: bool,
    /// On the screen: only then it looks again by itself.
    shown: bool,
    runs: Vec<Run>,
    line: Entity<TextInput>,
    shell: Entity<Select>,
    limit: Entity<Select>,
    console: ScrollHandle,
    more: bool,
    name: Entity<TextInput>,
    owner: Entity<TextInput>,
    reason: Entity<TextInput>,
}

fn choice(value: &str, label: &str) -> desk::Choice {
    desk::Choice {
        value: value.to_owned(),
        label: label.to_owned(),
    }
}

impl Computer {
    pub fn new(way: Way, id: String, cx: &mut Context<'_, Self>) -> Self {
        let line = cx.new(|cx| TextInput::new("Run a command on this computer", cx));
        cx.subscribe(&line, |page, _, _: &Entered, cx| page.run(cx))
            .detach();
        every(cx, Duration::from_secs(3), |page, cx| {
            if std::mem::take(&mut page.shown) {
                page.look(true, cx);
            }
        });
        let limits = vec![
            choice("300", "Stop after 5 minutes"),
            choice("3600", "Stop after 1 hour"),
            choice("86400", "Stop after 1 day"),
        ];
        Self {
            way,
            id,
            now: None,
            asking: false,
            shown: false,
            runs: Vec::new(),
            line,
            shell: cx.new(|_| Select::new(Vec::new())),
            limit: cx.new(|_| Select::new(limits)),
            console: ScrollHandle::new(),
            more: false,
            name: cx.new(|cx| TextInput::new("Grace’s laptop", cx)),
            owner: cx.new(|cx| TextInput::new("Optional", cx)),
            reason: cx.new(|cx| TextInput::new("For example: given back", cx)),
        }
    }

    /// It is shown again.
    pub fn opened(&mut self, cx: &mut Context<'_, Self>) {
        self.more = false;
        self.console.scroll_to_bottom();
        self.look(false, cx);
        let focus = self.line.focus_handle(cx);
        cx.defer(move |cx| {
            if let Some(window) = cx.active_window() {
                let _ = window.update(cx, |_, window, cx| window.focus(&focus, cx));
            }
        });
    }

    fn look(&mut self, quiet: bool, cx: &mut Context<'_, Self>) {
        if self.asking {
            return;
        }
        self.asking = true;
        let (door, path) = (self.way.door.clone(), format!("/computers/{}", self.id));
        work(
            cx,
            move || door.get::<desk::ComputerPage>(&path, quiet),
            move |page, answer, cx| {
                page.asking = false;
                match answer {
                    Ok(Answer::Page(now)) => page.set(now, cx),
                    Ok(Answer::Go(to)) => page.way.follow(&to, cx),
                    Err(why) if !quiet => page.way.trouble(why, cx),
                    Err(_) => {}
                }
            },
        );
    }

    fn set(&mut self, now: desk::ComputerPage, cx: &mut Context<'_, Self>) {
        if self.now.is_none() {
            self.name.update(cx, |name, cx| name.set(&now.name, cx));
            self.owner.update(cx, |owner, cx| owner.set(&now.owner, cx));
            self.console.scroll_to_bottom();
        }
        self.shell
            .update(cx, |shell, _| shell.set(now.shells.clone(), None));
        self.now = Some(now);
    }

    /// Runs what is typed.
    fn run(&mut self, cx: &mut Context<'_, Self>) {
        if self.line.read(cx).text().trim().is_empty() {
            return;
        }
        let line = self.line.update(cx, TextInput::take);
        self.start(line, cx);
    }

    fn start(&mut self, line: String, cx: &mut Context<'_, Self>) {
        let at = self.runs.len();
        self.runs.push(Run {
            line: line.clone(),
            printed: String::new(),
            job: None,
            ended: None,
        });
        self.console.scroll_to_bottom();
        cx.notify();
        let (tell, mut told) = unbounded();
        let (door, id) = (self.way.door.clone(), self.id.clone());
        let shell = self.shell.read(cx).value().to_owned();
        let limit = self.limit.read(cx).value().to_owned();
        // A thread of its own: it blocks for as long as the command runs.
        thread::spawn(move || {
            let fields = [
                ("command", line.as_str()),
                ("shell", &shell),
                ("limit", &limit),
            ];
            let ended = run(&door, &id, &fields, &tell).unwrap_or_else(|why| desk::State {
                words: why,
                class: "bad".into(),
            });
            let _ = tell.unbounded_send(Event::Ended(ended));
        });
        cx.spawn(async move |page, cx| {
            while let Some(event) = told.next().await {
                let shown = page.update(cx, |page, cx| {
                    let Some(run) = page.runs.get_mut(at) else {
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
                    page.console.scroll_to_bottom();
                    cx.notify();
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn stop(&mut self, job: &str, cx: &mut Context<'_, Self>) {
        let (door, path) = (self.way.door.clone(), format!("/activity/{job}/stop"));
        work(
            cx,
            move || door.act(&path, &[]),
            |page, done, cx| {
                if let Err(why) = done {
                    page.way.trouble(why, cx);
                }
            },
        );
    }

    /// Sends one of the page's forms and goes where it leads.
    fn act(&mut self, what: &str, fields: Vec<(&'static str, String)>, cx: &mut Context<'_, Self>) {
        let door = self.way.door.clone();
        let path = format!("/computers/{}/{what}", self.id);
        work(
            cx,
            move || {
                let fields: Vec<(&str, &str)> = fields
                    .iter()
                    .map(|(name, value)| (*name, value.as_str()))
                    .collect();
                door.act(&path, &fields)
            },
            |page, done, cx| match done {
                Ok(to) => {
                    page.now = None;
                    page.way.follow(&to, cx);
                }
                Err(why) => page.way.trouble(why, cx),
            },
        );
    }

    fn head(&self, now: &desk::ComputerPage, look: &Look, cx: &mut Context<'_, Self>) -> Div {
        let to = |place: Place| {
            cx.listener(move |page: &mut Self, _: &gpui::ClickEvent, _, cx| {
                page.way.go(place.clone(), cx);
            })
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .child(
                div()
                    .min_w_0()
                    .child(crate::look::title(now.name.clone()).truncate())
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(state(&now.state, look))
                            .when(!now.owner.is_empty(), |d| {
                                d.child(soft(format!("used by {}", now.owner), look))
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(8.))
                    .child(
                        button("more", "More", Kind::Plain, look).on_click(cx.listener(
                            |page, _, _, cx| {
                                page.more = !page.more;
                                cx.notify();
                            },
                        )),
                    )
                    .when(now.can_call, |d| {
                        d.child(button("call", "Ask to connect", Kind::Main, look).on_click(
                            cx.listener(|page, _, _, cx| {
                                page.act("call", Vec::new(), cx);
                            }),
                        ))
                    })
                    .when(now.can_move, |d| {
                        d.child(
                            button("files", "Files", Kind::Plain, look)
                                .child(icon("files", look.ink))
                                .on_click(to(Place::Files(self.id.clone()))),
                        )
                    })
                    .when(now.can_see, |d| {
                        d.child(
                            button("screen", "View screen", Kind::Main, look)
                                .child(icon("screen", look.action_ink))
                                .on_click(to(Place::Screen(self.id.clone()))),
                        )
                    }),
            )
    }

    fn vitals(now: &desk::ComputerPage, look: &Look) -> Div {
        let fact = |name: &'static str, value: Option<&String>, first: bool| {
            div()
                .flex_1()
                .px(px(16.))
                .py(px(12.))
                .when(!first, |d| d.border_l_1().border_color(look.rule))
                .child(soft(name, look).text_size(px(13.)))
                .child(
                    div()
                        .text_size(px(19.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(value.cloned().unwrap_or_else(|| "–".to_owned())),
                )
        };
        let vitals = now.vitals.as_ref();
        panel(look)
            .flex()
            .flex_none()
            .child(fact("Processor", vitals.map(|v| &v.cpu), true))
            .child(fact("Memory in use", vitals.map(|v| &v.memory), false))
            .child(fact("Switched on for", vitals.map(|v| &v.uptime), false))
    }

    /// Its name, what is known about it, and removing it.
    fn details(&self, now: &desk::ComputerPage, look: &Look, cx: &mut Context<'_, Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .when(now.can_rename, |d| {
                d.child(
                    panel(look)
                        .p(px(18.))
                        .flex()
                        .items_end()
                        .gap(px(14.))
                        .child(field("Name shown in Spawn", &self.name, look).flex_1())
                        .child(field("Who uses it", &self.owner, look).flex_1())
                        .child(button("rename", "Save", Kind::Plain, look).on_click(
                            cx.listener(|page, _, _, cx| {
                                let name = page.name.read(cx).text().to_owned();
                                let owner = page.owner.read(cx).text().to_owned();
                                page.act("rename", vec![("name", name), ("owner", owner)], cx);
                            }),
                        )),
                )
            })
            .child(
                panel(look).children(now.facts.iter().enumerate().map(|(at, fact)| {
                    div()
                        .flex()
                        .gap(px(20.))
                        .px(px(18.))
                        .py(px(9.))
                        .when(at > 0, |d| d.border_t_1().border_color(look.rule))
                        .child(soft(fact.name.clone(), look).w(px(210.)).flex_none())
                        .child(div().flex_1().min_w_0().child(fact.value.clone()))
                })),
            )
            .when(now.can_remove, |d| {
                d.child(
                    panel(look)
                        .p(px(18.))
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(12.))
                        .child(soft(
                            "Removing disconnects it at once, and nobody can run commands on it any more. To add it again later, they choose Get a new code in Spawn there and read you the new one.",
                            look,
                        ))
                        .child(field("Why are you removing it?", &self.reason, look).w_full())
                        .child(
                            button("remove", "Remove this computer", Kind::Danger, look).on_click(
                                cx.listener(|page, _, _, cx| {
                                    let reason = page.reason.read(cx).text().trim().to_owned();
                                    if !reason.is_empty() {
                                        page.act("remove", vec![("reason", reason)], cx);
                                    }
                                }),
                            ),
                        ),
                )
            })
    }

    fn console(&self, now: &desk::ComputerPage, look: &Look, cx: &mut Context<'_, Self>) -> Div {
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
        let earlier = now
            .recent
            .iter()
            .flatten()
            .rev()
            .filter(|_| self.runs.is_empty())
            .enumerate()
            .map(|(at, job)| {
                let id = job.id.clone();
                row()
                    .id(("earlier", at))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0x1f2123)))
                    .child(
                        head(&job.command, 0xa3a7ad, 0x5d6167).child(
                            div()
                                .flex_none()
                                .text_color(rgb(0x8b9097))
                                .child(format!("{}, {}, {}", job.state.words, job.who, job.when)),
                        ),
                    )
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.way.go(Place::Job(id.clone()), cx);
                    }))
            });
        let runs = self.runs.iter().enumerate().map(|(at, run)| {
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
                                    .on_click(
                                        cx.listener(move |page, _, _, cx| page.stop(&job, cx)),
                                    ),
                            )
                        }),
                )
                .children(printed(&run.printed))
                .when_some(
                    run.ended.as_ref().filter(|how| how.class != "live"),
                    |d, how| d.child(div().text_color(rgb(0xff8f84)).child(how.words.clone())),
                )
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
                    .children(runs),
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
                            .text_color(rgb(if now.can_run { 0x52c98a } else { 0x5d6167 }))
                            .child(">"),
                    )
                    .child(if now.can_run {
                        div().flex_1().min_w_0().child(self.line.clone())
                    } else {
                        div()
                            .flex_1()
                            .text_color(rgb(0x8b9097))
                            .child("Your account cannot run commands on it")
                    }),
            )
    }
}

/// What a command printed, as lines.
pub fn printed(text: &str) -> Vec<Div> {
    // PowerShell puts empty lines around its tables.
    let text = text.trim_start_matches(['\r', '\n']).trim_end();
    let lines: Vec<&str> = text.lines().collect();
    let hidden = lines.len().saturating_sub(LINES);
    let note = (hidden > 0).then(|| {
        div()
            .text_color(rgb(0x8b9097))
            .child(format!("{hidden} lines above this are not shown"))
    });
    note.into_iter()
        .chain(lines.into_iter().skip(hidden).map(|line| {
            let line = line.replace('\t', "    ").replace(' ', "\u{a0}");
            div()
                .min_h(px(21.))
                .text_color(rgb(0xc3c6cb))
                .child(SharedString::from(line))
        }))
        .collect()
}

/// Reads text as it comes, in whole letters.
pub fn read_text(mut from: impl Read, mut each: impl FnMut(String) -> bool) {
    let mut bytes = [0; 8192];
    let mut kept = Vec::new();
    while let Ok(read @ 1..) = from.read(&mut bytes) {
        kept.extend_from_slice(&bytes[..read]);
        let whole = whole_letters(&kept);
        let text = String::from_utf8_lossy(&kept[..whole]).into_owned();
        kept.drain(..whole);
        if !text.is_empty() && !each(text) {
            return;
        }
    }
}

/// How many bytes end with a whole UTF-8 letter.
fn whole_letters(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Err(err) if err.error_len().is_none() => err.valid_up_to(),
        _ => bytes.len(),
    }
}

/// Runs a command and tells everything it prints, until it ends.
fn run(
    door: &Shared,
    id: &str,
    fields: &[(&str, &str)],
    tell: &UnboundedSender<Event>,
) -> Result<desk::State, String> {
    let started = door.post::<desk::ComputerPage>(&format!("/computers/{id}/run"), fields)?;
    let to = match started {
        Answer::Go(to) => to,
        Answer::Page(page) => return Err(page.error.unwrap_or_else(|| "It did not start.".into())),
    };
    let Some(job) = to.strip_prefix("/activity/") else {
        return Err("It runs, but your account cannot see what it prints.".into());
    };
    let _ = tell.unbounded_send(Event::Started(job.to_owned()));
    thread::scope(|scope| {
        for stream in ["stdout", "stderr"] {
            scope.spawn(move || {
                let path = format!("/activity/{job}/output?computer={id}&stream={stream}");
                if let Ok((_, from)) = door.stream(&path) {
                    read_text(from, |text| {
                        tell.unbounded_send(Event::Printed(text)).is_ok()
                    });
                }
            });
        }
    });
    // Its end is known a moment after its last words.
    for _ in 0..50 {
        let page: desk::JobPage = door.page(&format!("/activity/{job}"), true)?;
        if let Some(part) = page.parts.into_iter().next()
            && !part.running
        {
            return Ok(part.state);
        }
        thread::sleep(Duration::from_millis(200));
    }
    Err("It still runs, but what it prints stopped coming. See Activity.".into())
}

impl Render for Computer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        self.shown = true;
        let Some(now) = &self.now else {
            return div()
                .id("computer")
                .px(px(28.))
                .child(soft("Opening the computer", &look));
        };
        let warned = now.identity_flag.then(|| {
            div().flex_none().text_color(look.bad).child(
                "The hardware of this computer changed since it was added. Check that it is still the same machine before you run anything on it.",
            )
        });
        let asks = now.asks.as_ref().map(|asks| {
            let ticket = asks.ticket.clone();
            panel(&look)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(14.))
                .px(px(16.))
                .py(px(9.))
                .child(div().font_weight(FontWeight::MEDIUM).child("Asks for help"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(asks.about.replace('\n', " ")),
                )
                .child(
                    link("ticket", "Open the ticket", &look).on_click(cx.listener(
                        move |page, _, _, cx| page.way.go(Place::Ticket(ticket.clone()), cx),
                    )),
                )
        });
        let old = now.old_spawn.as_ref().map(|old| {
            let command = old.command.clone();
            let words = if command.is_some() {
                format!(
                    "Its Spawn is version {}. Updating takes about a minute, and nobody has to be there.",
                    now.agent_ver
                )
            } else {
                format!(
                    "Its Spawn is version {}, which cannot update itself yet. Run the newest client setup there once.",
                    now.agent_ver
                )
            };
            panel(&look)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(14.))
                .px(px(16.))
                .py(px(9.))
                .child(div().flex_1().min_w_0().child(words))
                .when_some(command, |d, command| {
                    d.child(
                        button("update-it", "Update its Spawn", Kind::Plain, &look).on_click(
                            cx.listener(move |page, _, _, cx| page.start(command.clone(), cx)),
                        ),
                    )
                })
        });
        let page = div()
            .id("computer")
            .size_full()
            .flex()
            .flex_col()
            .gap(px(16.))
            .px(px(28.))
            .pb(px(18.))
            .child(self.head(now, &look, cx))
            .children(warned)
            .children(asks)
            .children(old);
        if self.more {
            return page.overflow_y_scroll().child(self.details(now, &look, cx));
        }
        page.child(Self::vitals(now, &look))
            .child(self.console(now, &look, cx))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(10.))
                    .child(soft(
                        "Commands run with full administrator rights, without asking the person there. Each is recorded with your name.",
                        &look,
                    ).text_size(px(13.)).flex_1().min_w_0())
                    .child(self.shell.clone())
                    .child(self.limit.clone()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_cut_in_two_waits_for_its_rest() {
        let text = "né".as_bytes();
        assert_eq!(whole_letters(text), 3);
        assert_eq!(whole_letters(&text[..2]), 1);
        assert_eq!(whole_letters(b"\xff\xfe"), 2, "what is never text goes on");
    }
}
