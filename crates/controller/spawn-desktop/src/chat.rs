//! The assistant: conversations, what the model ran, and the command that
//! waits for a person. What models write is untrusted and only shown.

use std::{collections::BTreeSet, time::Duration};

use gpui::{
    Context, Div, Entity, Focusable, FontStyle, FontWeight, HighlightStyle, ScrollHandle,
    SharedString, StyledText, Window, div, prelude::*, px, rgb, rgba,
};
use spawn_api::desk;

use crate::{
    Place, Way,
    door::Answer,
    input::{Entered, TextInput},
    look::{Kind, Look, MONO, Select, button, every, link, panel, soft, state, title, work},
};

const IDEAS: [&str; 3] = [
    "Which computers are low on disk space?",
    "Which computers are waiting for a restart?",
    "What do the open tickets ask for?",
];

pub struct Chat {
    way: Way,
    /// `None` for a new conversation.
    id: Option<String>,
    /// A model to offer first.
    prefer: Option<String>,
    now: Option<desk::Chat>,
    chats: Vec<desk::ChatRow>,
    can_set_up: bool,
    has_model: bool,
    read: bool,
    text: Entity<TextInput>,
    model: Entity<Select>,
    wrong: Option<String>,
    sending: bool,
    asking: bool,
    deleting: bool,
    /// Commands that are opened to see what they printed.
    open: BTreeSet<usize>,
    scroll: ScrollHandle,
    fresh: bool,
}

impl Chat {
    pub fn new(
        way: Way,
        id: Option<String>,
        prefer: Option<String>,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let hint = "Ask about your computers, or say what should be done";
        let text = cx.new(|cx| TextInput::new(hint, cx));
        cx.subscribe(&text, |page, _, _: &Entered, cx| page.send(cx))
            .detach();
        let mut page = Self {
            way,
            id,
            prefer,
            now: None,
            chats: Vec::new(),
            can_set_up: false,
            has_model: false,
            read: false,
            text,
            model: cx.new(|_| Select::new(Vec::new())),
            wrong: None,
            sending: false,
            asking: false,
            deleting: false,
            open: BTreeSet::new(),
            scroll: ScrollHandle::new(),
            fresh: true,
        };
        page.look(false, cx);
        every(cx, Duration::from_millis(700), |page, cx| {
            // Quickly while it works, now and then otherwise.
            if page.now.as_ref().is_some_and(|now| now.working.is_some()) {
                page.look(true, cx);
            }
        });
        every(cx, Duration::from_secs(4), |page, cx| {
            if page.id.is_some() {
                page.look(true, cx);
            }
        });
        page
    }

    fn look(&mut self, quiet: bool, cx: &mut Context<'_, Self>) {
        if self.asking {
            return;
        }
        self.asking = true;
        let door = self.way.door.clone();
        if let Some(id) = &self.id {
            let path = format!("/assistant/{id}");
            work(
                cx,
                move || door.page::<desk::Chat>(&path, quiet),
                move |page, answer, cx| {
                    page.asking = false;
                    match answer {
                        Ok(now) => page.set(now, cx),
                        Err(why) if !quiet => page.way.trouble(why, cx),
                        Err(_) => {}
                    }
                },
            );
            return;
        }
        let path = self.prefer.as_ref().map_or_else(
            || "/assistant".to_owned(),
            |model| format!("/assistant?model={model}"),
        );
        work(
            cx,
            move || door.page::<desk::Assistant>(&path, quiet),
            |page, answer, cx| {
                page.asking = false;
                match answer {
                    Ok(now) => page.set_home(now, cx),
                    Err(why) => page.way.trouble(why, cx),
                }
            },
        );
    }

    fn set_models(&mut self, models: &[desk::ModelChoice], cx: &mut Context<'_, Self>) {
        self.has_model = !models.is_empty();
        let first = models.iter().find(|model| model.chosen);
        let first = first.map(|model| model.id.clone());
        let choices = models
            .iter()
            .map(|model| desk::Choice {
                value: model.id.clone(),
                label: model.words.clone(),
            })
            .collect();
        self.model
            .update(cx, |select, _| select.set(choices, first.as_deref()));
    }

    fn set_home(&mut self, now: desk::Assistant, cx: &mut Context<'_, Self>) {
        self.read = true;
        self.set_models(&now.models, cx);
        self.chats = now.chats;
        self.can_set_up = now.can_set_up;
        self.wrong = now.error;
    }

    fn set(&mut self, now: desk::Chat, cx: &mut Context<'_, Self>) {
        self.read = true;
        self.set_models(&now.models, cx);
        self.chats.clone_from(&now.chats);
        self.can_set_up = now.can_set_up;
        // Stays at the end, unless somebody reads further up.
        let end = self.scroll.max_offset().y + self.scroll.offset().y;
        let changed = self.now.as_ref() != Some(&now);
        if changed && (self.now.is_none() || end < px(80.)) {
            self.scroll.scroll_to_bottom();
        }
        self.now = Some(now);
    }

    fn send(&mut self, cx: &mut Context<'_, Self>) {
        let busy = self.now.as_ref().is_some_and(|now| now.working.is_some());
        if self.sending || busy || self.text.read(cx).text().trim().is_empty() {
            return;
        }
        self.sending = true;
        self.wrong = None;
        cx.notify();
        let text = self.text.read(cx).text().to_owned();
        let model = self.model.read(cx).value().to_owned();
        let door = self.way.door.clone();
        if let Some(id) = &self.id {
            let path = format!("/assistant/{id}/say");
            work(
                cx,
                move || door.post::<desk::Chat>(&path, &[("text", &text), ("model", &model)]),
                |page, answer, cx| {
                    page.sending = false;
                    match answer {
                        Ok(Answer::Go(_)) => {
                            page.text.update(cx, TextInput::take);
                            page.scroll.scroll_to_bottom();
                            page.look(false, cx);
                        }
                        Ok(Answer::Page(now)) => {
                            page.wrong.clone_from(&now.error);
                            page.set(now, cx);
                        }
                        Err(why) => page.wrong = Some(why),
                    }
                },
            );
            return;
        }
        work(
            cx,
            move || {
                door.post::<desk::Assistant>("/assistant", &[("text", &text), ("model", &model)])
            },
            |page, answer, cx| {
                page.sending = false;
                match answer {
                    Ok(Answer::Go(to)) => page.way.follow(&to, cx),
                    Ok(Answer::Page(now)) => page.set_home(now, cx),
                    Err(why) => page.wrong = Some(why),
                }
            },
        );
    }

    fn act(&mut self, what: &str, held: Option<String>, cx: &mut Context<'_, Self>) {
        let Some(id) = &self.id else { return };
        let (door, path) = (self.way.door.clone(), format!("/assistant/{id}/{what}"));
        work(
            cx,
            move || match &held {
                Some(held) => door.act(&path, &[("held", held)]),
                None => door.act(&path, &[]),
            },
            |page, done, cx| match done {
                Ok(to) if to == "/assistant" => page.way.follow(&to, cx),
                Ok(_) => page.look(false, cx),
                Err(why) => page.way.trouble(why, cx),
            },
        );
    }

    fn side(&self, look: &Look, cx: &mut Context<'_, Self>) -> Div {
        div()
            .w(px(230.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                button("new", "New conversation", Kind::Plain, look)
                    .justify_center()
                    .on_click(
                        cx.listener(|page, _, _, cx| page.way.go(Place::Assistant(None), cx)),
                    ),
            )
            .child(
                div()
                    .id("chats")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(self.chats.iter().enumerate().map(|(at, chat)| {
                        let id = chat.id.clone();
                        let here = self.id.as_ref() == Some(&chat.id);
                        div()
                            .id(("chat", at))
                            .px(px(11.))
                            .py(px(7.))
                            .rounded(px(9.))
                            .cursor_pointer()
                            .when(here, |d| d.bg(look.sunk))
                            .hover(|s| s.bg(look.sunk))
                            .child(
                                div()
                                    .truncate()
                                    .when(here, |d| d.font_weight(FontWeight::MEDIUM))
                                    .child(chat.title.clone()),
                            )
                            .child(soft(chat.when.clone(), look).text_size(px(12.5)))
                            .on_click(cx.listener(move |page, _, _, cx| {
                                page.way.go(Place::Chat(id.clone()), cx);
                            }))
                    })),
            )
            .when(self.can_set_up, |d| {
                d.child(
                    link("models", "Models", look)
                        .px(px(11.))
                        .on_click(cx.listener(|page, _, _, cx| page.way.go(Place::Models, cx))),
                )
            })
    }

    fn compose(&self, look: &Look, cx: &mut Context<'_, Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(6.))
            .child(
                panel(look)
                    .border_color(look.edge)
                    .rounded(px(18.))
                    .p(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().px(px(8.)).pt(px(6.)).child(self.text.clone()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(div().flex_1().min_w_0().flex().child(self.model.clone()))
                            .child(
                                button(
                                    "send",
                                    if self.sending { "Sending" } else { "Send" },
                                    Kind::Main,
                                    look,
                                )
                                .on_click(cx.listener(|page, _, _, cx| page.send(cx))),
                            ),
                    ),
            )
            .children(
                self.wrong
                    .clone()
                    .map(|why| div().text_color(look.bad).child(why)),
            )
    }

    fn start(&self, look: &Look, cx: &mut Context<'_, Self>) -> Div {
        let page = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(20.))
            .max_w(px(760.))
            .mx_auto()
            .child(title("What do you need?"));
        if !self.read {
            return page.child(soft("Opening the assistant", look));
        }
        if !self.has_model {
            return page
                .child(soft(
                    "The assistant needs a model first: one from a provider, or one that runs on this computer.",
                    look,
                ))
                .when(self.can_set_up, |d| {
                    d.child(
                        div().flex().child(
                            button("add-model", "Add a model", Kind::Main, look).on_click(
                                cx.listener(|page, _, _, cx| page.way.go(Place::Models, cx)),
                            ),
                        ),
                    )
                });
        }
        page.child(self.compose(look, cx))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .children(IDEAS.into_iter().map(|idea| {
                        button(idea, idea, Kind::Plain, look)
                            .font_weight(FontWeight::NORMAL)
                            .text_color(look.soft)
                            .on_click(cx.listener(move |page, _, _, cx| {
                                page.text.update(cx, |text, cx| text.set(idea, cx));
                                page.send(cx);
                            }))
                    })),
            )
            .child(soft(
                "The assistant runs commands by itself. Deletes, restarts and other risky ones wait for you.",
                look,
            ))
    }

    /// A command it ran: one line, which opens.
    fn command(
        &self,
        at: usize,
        part: &desk::Part,
        look: &Look,
        cx: &mut Context<'_, Self>,
    ) -> Option<Div> {
        let desk::Part::Command {
            computer,
            command,
            state: how,
            note,
            output,
            errors,
            ..
        } = part
        else {
            return None;
        };
        let open = self.open.contains(&at);
        let text = |text: &str, colour: u32| {
            div()
                .px(px(14.))
                .py(px(10.))
                .border_t_1()
                .border_color(rgb(0x2a2c2f))
                .bg(rgb(0x17181a))
                .text_color(rgb(colour))
                .font_family(MONO)
                .text_size(px(13.))
                .children(crate::computer::printed(text))
        };
        Some(
            div()
                .child(
                    panel(look)
                        .overflow_hidden()
                        .child(
                            div()
                                .id(("ran", at))
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .px(px(14.))
                                .py(px(8.))
                                .cursor_pointer()
                                .hover(|s| s.bg(look.sunk))
                                .child(
                                    div()
                                        .flex_none()
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(computer.clone()),
                                )
                                .child(
                                    soft(command.replace('\n', " "), look)
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(MONO)
                                        .text_size(px(13.)),
                                )
                                .child(state(how, look).flex_none())
                                .on_click(cx.listener(move |page, _, _, cx| {
                                    if !page.open.remove(&at) {
                                        page.open.insert(at);
                                    }
                                    cx.notify();
                                })),
                        )
                        .when(open, |d| {
                            d.child(text(command, 0xffffff))
                                .when(!output.is_empty(), |d| d.child(text(output, 0xc3c6cb)))
                                .when(!errors.is_empty(), |d| d.child(text(errors, 0xff8f84)))
                        }),
                )
                .when(!note.is_empty(), |d| {
                    d.child(soft(note.clone(), look).pt(px(5.)))
                }),
        )
    }

    fn thread(&self, now: &desk::Chat, look: &Look, cx: &mut Context<'_, Self>) -> Div {
        let parts: Vec<Div> = now
            .parts
            .iter()
            .enumerate()
            .map(|(at, part)| match part {
                desk::Part::Person(text) => div().flex().justify_end().child(
                    div()
                        .max_w(px(580.))
                        .px(px(15.))
                        .py(px(9.))
                        .rounded(px(16.))
                        .bg(rgb(0x26282b))
                        .text_color(rgb(0xf2f3f4))
                        .child(text.clone()),
                ),
                desk::Part::Model(blocks) => prose(blocks, look),
                desk::Part::Looked(text) => soft(text.clone(), look),
                desk::Part::Command { .. } => self.command(at, part, look, cx).unwrap_or_else(div),
            })
            .collect();
        let working =
            now.working.as_ref().map(|working| {
                let words = match (&working.runs, working.stopping) {
                    (_, true) => "Stopping".to_owned(),
                    (Some((computer, _)), _) => format!("Running on {computer}"),
                    (None, _) if working.words.is_empty() => "Thinking".to_owned(),
                    (None, _) => "Writing".to_owned(),
                };
                let busy = desk::State {
                    words,
                    class: "busy".into(),
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .when(!working.words.is_empty(), |d| {
                        d.child(prose(&working.words, look))
                    })
                    .children(working.runs.as_ref().map(|(_, command)| code(command)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(14.))
                            .child(state(&busy, look))
                            .when(!working.stopping, |d| {
                                d.child(button("stop", "Stop", Kind::Plain, look).on_click(
                                    cx.listener(|page, _, _, cx| page.act("stop", None, cx)),
                                ))
                            }),
                    )
            });
        let held = now.held.as_ref().map(|held| {
            let (run, refuse) = (held.id.clone(), held.id.clone());
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .p(px(20.))
                .rounded(px(16.))
                .bg(look.lcd)
                .border_1()
                .border_color(look.edge)
                .text_color(rgb(0xf2f3f4))
                .child(
                    div()
                        .text_size(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Run this on {}?", held.computer)),
                )
                .child(code(&held.command))
                .child(div().text_color(rgb(0xb4b8be)).child(held.why.clone()))
                .child(
                    div()
                        .flex()
                        .gap(px(10.))
                        .child(
                            button("run", "Run", Kind::Plain, look)
                                .bg(rgb(0xf2f3f4))
                                .text_color(rgb(0x17181a))
                                .on_click(cx.listener(move |page, _, _, cx| {
                                    page.act("run", Some(run.clone()), cx);
                                })),
                        )
                        .child(
                            button("refuse", "Do not run", Kind::Plain, look)
                                .bg(rgba(0xffff_ff1c))
                                .border_color(rgba(0xffff_ff3d))
                                .text_color(rgb(0xf2f3f4))
                                .on_click(cx.listener(move |page, _, _, cx| {
                                    page.act("refuse", Some(refuse.clone()), cx);
                                })),
                        ),
                )
        });
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(14.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(now.title.clone()),
                    )
                    .child(
                        link(
                            "delete",
                            if self.deleting { "Keep it" } else { "Delete" },
                            look,
                        )
                        .on_click(cx.listener(|page, _, _, cx| {
                            page.deleting = !page.deleting;
                            cx.notify();
                        })),
                    )
                    .when(self.deleting, |d| {
                        d.child(
                            button("delete-now", "Delete for good", Kind::Danger, look).on_click(
                                cx.listener(|page, _, _, cx| {
                                    page.act("delete", None, cx);
                                }),
                            ),
                        )
                    }),
            )
            .child(
                div()
                    .id("talk")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(16.))
                            .pr(px(10.))
                            .pb(px(10.))
                            .children(parts)
                            .children(working)
                            .children(held)
                            .children(
                                now.note
                                    .clone()
                                    .map(|note| div().text_color(look.bad).child(note)),
                            ),
                    ),
            )
            .child(if self.has_model {
                self.compose(look, cx)
            } else {
                soft(
                    "No model is set up any more, so this conversation cannot go on.",
                    look,
                )
            })
    }
}

fn code(text: &str) -> Div {
    div()
        .px(px(14.))
        .py(px(10.))
        .rounded(px(10.))
        .bg(rgb(0x0d0e0f))
        .border_1()
        .border_color(rgb(0x2a2c2f))
        .text_color(rgb(0xd4d6da))
        .font_family(MONO)
        .text_size(px(13.))
        .children(crate::computer::printed(text))
}

/// A line with its strong words and its code.
fn line(spans: &[desk::Span], look: &Look) -> StyledText {
    let mut text = String::new();
    let mut styles = Vec::new();
    for span in spans {
        let from = text.len();
        text.push_str(&span.text);
        let style = HighlightStyle {
            font_weight: span.strong.then_some(FontWeight::SEMIBOLD),
            font_style: None::<FontStyle>,
            background_color: span.code.then(|| look.sunk.into()),
            ..Default::default()
        };
        if span.strong || span.code {
            styles.push((from..text.len(), style));
        }
    }
    StyledText::new(SharedString::from(text)).with_highlights(styles)
}

/// What a model answered.
fn prose(blocks: &[desk::Block], look: &Look) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(9.))
        .children(blocks.iter().map(|block| {
            match block {
                desk::Block::Text(spans) => div().child(line(spans, look)),
                desk::Block::Heading(spans) => div()
                    .pt(px(4.))
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(line(spans, look)),
                desk::Block::Code(text) => code(text),
                desk::Block::List { first, items } => {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .children(items.iter().zip(0_u32..).map(|(item, at)| {
                            let sign = first
                                .map_or_else(|| "•".to_owned(), |first| format!("{}.", first + at));
                            div()
                                .flex()
                                .gap(px(8.))
                                .child(soft(sign, look).flex_none().w(px(20.)))
                                .child(div().flex_1().min_w_0().child(line(item, look)))
                        }))
                }
                desk::Block::Table { head, rows } => {
                    let row = |cells: &[Vec<desk::Span>], strong: bool, at: usize| {
                        div()
                            .flex()
                            .gap(px(16.))
                            .px(px(14.))
                            .py(px(7.))
                            .when(at > 0, |d| d.border_t_1().border_color(look.rule))
                            .when(strong, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .children(
                                cells
                                    .iter()
                                    .map(|cell| div().flex_1().min_w_0().child(line(cell, look))),
                            )
                    };
                    panel(look)
                        .child(row(head, true, 0))
                        .children(rows.iter().map(|cells| row(cells, false, 1)))
                }
            }
        }))
}

impl Render for Chat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        if std::mem::take(&mut self.fresh) {
            window.focus(&self.text.focus_handle(cx), cx);
        }
        let main = match (&self.id, &self.now) {
            (None, _) => self.start(&look, cx),
            (Some(_), Some(now)) => self.thread(now, &look, cx),
            (Some(_), None) => div()
                .flex_1()
                .child(soft("Opening the conversation", &look)),
        };
        div()
            .size_full()
            .flex()
            .gap(px(24.))
            .px(px(28.))
            .pb(px(18.))
            .child(self.side(&look, cx))
            .child(main)
    }
}
