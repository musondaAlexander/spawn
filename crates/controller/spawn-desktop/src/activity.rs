//! Every command that was run, by whom, and what it printed.

use std::{thread, time::Duration};

use futures::{StreamExt, channel::mpsc::unbounded};
use gpui::{ClipboardItem, Context, FontWeight, Window, div, prelude::*, px, rgb};
use spawn_api::desk;

use crate::{
    Place, Way,
    computer::{printed, read_text},
    look::{Kind, Look, MONO, button, every, link, panel, soft, state, title, work},
    scrolling,
};

pub struct Activity {
    way: Way,
    jobs: Vec<desk::Job>,
    older: Option<String>,
    read: bool,
}

impl Activity {
    pub fn new(way: Way, cx: &mut Context<'_, Self>) -> Self {
        let mut page = Self {
            way,
            jobs: Vec::new(),
            older: None,
            read: false,
        };
        page.look(None, cx);
        page
    }

    fn look(&mut self, before: Option<String>, cx: &mut Context<'_, Self>) {
        let door = self.way.door.clone();
        let path = before.map_or_else(
            || "/activity".to_owned(),
            |before| format!("/activity?before={before}"),
        );
        work(
            cx,
            move || door.page::<desk::Activity>(&path, false),
            |page, answer, cx| {
                page.read = true;
                match answer {
                    Ok(more) => {
                        page.jobs.extend(more.jobs);
                        page.older = more.older;
                    }
                    Err(why) => page.way.trouble(why, cx),
                }
            },
        );
    }
}

impl Render for Activity {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let nothing = match (self.read, self.jobs.is_empty()) {
            (false, _) => Some("Looking"),
            (true, true) => Some("Nothing has been run yet."),
            _ => None,
        };
        scrolling("activity").child(
            div()
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(title("Activity"))
                .child(soft(
                    "Every command run on your computers, by you, your team or an AI.",
                    &look,
                ))
                .children(nothing.map(|words| soft(words, &look)))
                .when(!self.jobs.is_empty(), |d| {
                    d.child(
                        panel(&look).children(self.jobs.iter().enumerate().map(|(at, job)| {
                            let id = job.id.clone();
                            div()
                                .id(("job", at))
                                .flex()
                                .items_center()
                                .gap(px(20.))
                                .px(px(18.))
                                .py(px(11.))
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
                                                .font_family(MONO)
                                                .text_size(px(13.))
                                                .child(job.command.replace('\n', " ")),
                                        )
                                        .child(
                                            soft(
                                                format!(
                                                    "{}, {}, {}",
                                                    job.computers, job.who, job.when
                                                ),
                                                &look,
                                            )
                                            .text_size(px(13.)),
                                        ),
                                )
                                .child(state(&job.state, &look).flex_none())
                                .on_click(cx.listener(move |page, _, _, cx| {
                                    page.way.go(Place::Job(id.clone()), cx);
                                }))
                        })),
                    )
                })
                .when_some(self.older.clone(), |d, older| {
                    d.child(div().flex().child(
                        button("older", "Show older ones", Kind::Plain, &look).on_click(
                            cx.listener(move |page, _, _, cx| {
                                page.older = None;
                                page.look(Some(older.clone()), cx);
                            }),
                        ),
                    ))
                }),
        )
    }
}

pub struct Job {
    way: Way,
    id: String,
    now: Option<desk::JobPage>,
    /// What each stream printed.
    printed: [String; 2],
    reading: bool,
}

/// Names of the two streams, for the service and for people.
const STREAMS: [(&str, &str); 2] = [("stdout", "Output"), ("stderr", "Errors")];

impl Job {
    pub fn new(way: Way, id: String, cx: &mut Context<'_, Self>) -> Self {
        let mut page = Self {
            way,
            id,
            now: None,
            printed: Default::default(),
            reading: false,
        };
        page.look(cx);
        every(cx, Duration::from_secs(1), |page, cx| {
            if page.now.as_ref().is_some_and(|now| now.can_stop) {
                page.look(cx);
            }
        });
        page
    }

    fn look(&mut self, cx: &mut Context<'_, Self>) {
        let (door, path) = (self.way.door.clone(), format!("/activity/{}", self.id));
        work(
            cx,
            move || door.page::<desk::JobPage>(&path, true),
            |page, answer, cx| match answer {
                Ok(now) => {
                    page.now = Some(now);
                    page.read(cx);
                }
                Err(why) => page.way.trouble(why, cx),
            },
        );
    }

    /// Follows both streams, of the first computer. Once: reading output is
    /// recorded.
    fn read(&mut self, cx: &mut Context<'_, Self>) {
        let first = self.now.as_ref().and_then(|now| now.parts.first());
        let Some(computer) = first.map(|part| part.id.clone()) else {
            return;
        };
        if std::mem::replace(&mut self.reading, true) {
            return;
        }
        for (at, (stream, _)) in STREAMS.into_iter().enumerate() {
            let (tell, mut told) = unbounded();
            let door = self.way.door.clone();
            let path = format!(
                "/activity/{}/output?computer={computer}&stream={stream}",
                self.id
            );
            thread::spawn(move || {
                if let Ok((_, from)) = door.stream(&path) {
                    read_text(from, |text| tell.unbounded_send(text).is_ok());
                }
            });
            cx.spawn(async move |page, cx| {
                while let Some(text) = told.next().await {
                    let shown = page.update(cx, |page, cx| {
                        page.printed[at].push_str(&text);
                        cx.notify();
                    });
                    if shown.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    fn stop(&mut self, cx: &mut Context<'_, Self>) {
        let (door, path) = (self.way.door.clone(), format!("/activity/{}/stop", self.id));
        work(
            cx,
            move || door.act(&path, &[]),
            |page, done, cx| match done {
                Ok(_) => page.look(cx),
                Err(why) => page.way.trouble(why, cx),
            },
        );
    }
}

impl Render for Job {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let Some(now) = &self.now else {
            return scrolling("job").child(soft("Opening the command", &look));
        };
        let parts = now.parts.iter().enumerate().map(|(at, part)| {
            let id = part.id.clone();
            let took = part.took.as_ref().map(|took| format!("after {took}"));
            div()
                .flex()
                .items_center()
                .gap(px(14.))
                .child(
                    link(format!("part-{at}"), part.name.clone(), &look).on_click(cx.listener(
                        move |page, _, _, cx| {
                            page.way.go(Place::Computer(id.clone()), cx);
                        },
                    )),
                )
                .child(state(&part.state, &look))
                .children(took.map(|took| soft(took, &look)))
                .when(part.truncated, |d| {
                    d.child(soft("Only the first 10 MB were kept.", &look))
                })
        });
        let streams = STREAMS
            .into_iter()
            .enumerate()
            .filter_map(|(at, (name, label))| {
                let text = &self.printed[at];
                if text.trim().is_empty() {
                    return None;
                }
                let whole = text.clone();
                Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .justify_between()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                                .child(link(name, "Copy", &look).on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(whole.clone()));
                                })),
                        )
                        .child(
                            div()
                                .px(px(18.))
                                .py(px(14.))
                                .rounded(px(14.))
                                .bg(rgb(0x17181a))
                                .border_1()
                                .border_color(if at == 1 { look.bad } else { look.lcd_edge })
                                .font_family(MONO)
                                .text_size(px(13.))
                                .children(printed(text)),
                        ),
                )
            });
        let silent = !now.can_stop && self.printed.iter().all(|text| text.trim().is_empty());
        scrolling("job").child(
            div()
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(
                    div().flex().child(
                        link("all", "All activity", &look).on_click(
                            cx.listener(|page, _, _, cx| page.way.go(Place::Activity, cx)),
                        ),
                    ),
                )
                .child(
                    div()
                        .font_family(MONO)
                        .text_size(px(17.))
                        .line_height(px(25.))
                        .child(now.command.clone()),
                )
                .child(soft(format!("Run by {}, {}", now.who, now.when), &look))
                .children(parts)
                .when(now.can_stop, |d| {
                    d.child(
                        div().flex().child(
                            button("stop", "Stop this command", Kind::Danger, &look)
                                .on_click(cx.listener(|page, _, _, cx| page.stop(cx))),
                        ),
                    )
                })
                .children(streams)
                .when(silent, |d| d.child(soft("It printed nothing.", &look))),
        )
    }
}
