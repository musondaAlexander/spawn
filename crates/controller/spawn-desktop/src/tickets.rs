//! People who ask for help. What they write is shown, never acted on.

use std::time::Duration;

use gpui::{Context, Entity, Focusable, FontWeight, Window, div, prelude::*, px, rgb};
use spawn_api::desk;

use crate::{
    Place, Way,
    input::{Entered, TextInput},
    look::{Kind, Look, button, every, heading, link, panel, soft, state, title, work},
    scrolling,
};

pub struct Tickets {
    way: Way,
    now: Option<desk::Tickets>,
}

impl Tickets {
    pub fn new(way: Way, cx: &mut Context<'_, Self>) -> Self {
        let door = way.door.clone();
        work(
            cx,
            move || door.page::<desk::Tickets>("/tickets", false),
            |page: &mut Self, answer, cx| match answer {
                Ok(now) => page.now = Some(now),
                Err(why) => page.way.trouble(why, cx),
            },
        );
        Self { way, now: None }
    }
}

impl Render for Tickets {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let Some(now) = &self.now else {
            return scrolling("tickets").child(soft("Looking for tickets", &look));
        };
        let list = |name: &'static str, tickets: &[desk::Ticket], cx: &mut Context<'_, Self>| {
            panel(&look).children(tickets.iter().enumerate().map(|(at, ticket)| {
                let id = ticket.id.clone();
                div()
                    .id((name, at))
                    .flex()
                    .items_center()
                    .gap(px(20.))
                    .px(px(18.))
                    .py(px(12.))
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
                                soft(
                                    format!(
                                        "{}, ticket {}, {}",
                                        ticket.computer, ticket.number, ticket.when
                                    ),
                                    &look,
                                )
                                .text_size(px(13.)),
                            ),
                    )
                    .child(state(&ticket.state, &look).flex_none())
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.way.go(Place::Ticket(id.clone()), cx);
                    }))
            }))
        };
        scrolling("tickets").child(
            div()
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(title("Tickets"))
                .when(now.open.is_empty(), |d| {
                    d.child(soft(
                        "Nobody is waiting. People ask for help from the Spawn window on their computer, and it shows here.",
                        &look,
                    ))
                })
                .when(!now.open.is_empty(), |d| {
                    d.child(list("open", &now.open, cx))
                })
                .when(!now.closed.is_empty(), |d| {
                    d.child(heading("Closed"))
                        .child(list("closed", &now.closed, cx))
                }),
        )
    }
}

pub struct Ticket {
    way: Way,
    id: String,
    now: Option<desk::TicketPage>,
    answer: Entity<TextInput>,
    sending: bool,
    fresh: bool,
}

impl Ticket {
    pub fn new(way: Way, id: String, cx: &mut Context<'_, Self>) -> Self {
        let answer = cx.new(|cx| TextInput::new("Write an answer", cx));
        cx.subscribe(&answer, |page, _, _: &Entered, cx| page.send(cx))
            .detach();
        let mut page = Self {
            way,
            id,
            now: None,
            answer,
            sending: false,
            fresh: true,
        };
        page.look(false, cx);
        every(cx, Duration::from_secs(5), |page, cx| page.look(true, cx));
        page
    }

    fn look(&mut self, quiet: bool, cx: &mut Context<'_, Self>) {
        let (door, path) = (self.way.door.clone(), format!("/tickets/{}", self.id));
        work(
            cx,
            move || door.page::<desk::TicketPage>(&path, quiet),
            move |page, answer, cx| match answer {
                Ok(now) => page.now = Some(now),
                Err(why) if !quiet => page.way.trouble(why, cx),
                Err(_) => {}
            },
        );
    }

    fn act(&mut self, what: &str, fields: Vec<(&'static str, String)>, cx: &mut Context<'_, Self>) {
        let door = self.way.door.clone();
        let path = format!("/tickets/{}/{what}", self.id);
        work(
            cx,
            move || {
                let fields: Vec<(&str, &str)> = fields
                    .iter()
                    .map(|(name, value)| (*name, value.as_str()))
                    .collect();
                door.act(&path, &fields)
            },
            |page, done, cx| {
                page.sending = false;
                match done {
                    Ok(to) if to == "/tickets" => page.way.go(Place::Tickets, cx),
                    Ok(_) => page.look(false, cx),
                    Err(why) => page.way.trouble(why, cx),
                }
            },
        );
    }

    fn send(&mut self, cx: &mut Context<'_, Self>) {
        if self.sending || self.answer.read(cx).text().trim().is_empty() {
            return;
        }
        self.sending = true;
        let text = self.answer.update(cx, TextInput::take);
        self.act("reply", vec![("text", text)], cx);
    }
}

impl Render for Ticket {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        if std::mem::take(&mut self.fresh) {
            window.focus(&self.answer.focus_handle(cx), cx);
        }
        let Some(now) = &self.now else {
            return scrolling("ticket").child(soft("Opening the ticket", &look));
        };
        let there = now.computer_id.clone();
        let said = now.said.iter().map(|said| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .when(!said.person, |d| d.items_end())
                .child(soft(format!("{}, {}", said.who, said.when), &look).text_size(px(13.)))
                .child(
                    div()
                        .max_w(px(560.))
                        .px(px(15.))
                        .py(px(9.))
                        .rounded(px(14.))
                        .border_1()
                        .map(|d| {
                            if said.person {
                                d.bg(look.glass).border_color(look.rule)
                            } else {
                                d.bg(rgb(0x26282b))
                                    .border_color(rgb(0x26282b))
                                    .text_color(rgb(0xf2f3f4))
                            }
                        })
                        .child(said.text.clone()),
                )
        });
        scrolling("ticket").child(
            div()
                .max_w(px(760.))
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(
                    div().flex().child(
                        link("all", "All tickets", &look).on_click(
                            cx.listener(|page, _, _, cx| page.way.go(Place::Tickets, cx)),
                        ),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(16.))
                        .child(
                            div()
                                .min_w_0()
                                .child(title(now.computer.clone()).truncate())
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(12.))
                                        .child(soft(format!("Ticket {}", now.number), &look))
                                        .child(state(&now.state, &look)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .gap(px(8.))
                                .when_some(there, |d, there| {
                                    d.child(
                                        button("there", "Open this computer", Kind::Plain, &look)
                                            .on_click(cx.listener(move |page, _, _, cx| {
                                                page.way.go(Place::Computer(there.clone()), cx);
                                            })),
                                    )
                                })
                                .when(now.can_take, |d| {
                                    d.child(
                                        button("take", "I am working on this", Kind::Plain, &look)
                                            .on_click(cx.listener(|page, _, _, cx| {
                                                page.act("take", Vec::new(), cx);
                                            })),
                                    )
                                })
                                .when(now.can_answer, |d| {
                                    d.child(
                                        button("close", "Close ticket", Kind::Plain, &look)
                                            .on_click(cx.listener(|page, _, _, cx| {
                                                page.act("close", Vec::new(), cx);
                                            })),
                                    )
                                }),
                        ),
                )
                .children(said)
                .when(now.can_answer, |d| {
                    d.child(
                        panel(&look)
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .pl(px(18.))
                            .pr(px(7.))
                            .py(px(7.))
                            .rounded(px(24.))
                            .border_color(look.edge)
                            .child(div().flex_1().min_w_0().child(self.answer.clone()))
                            .child(
                                button(
                                    "send",
                                    if self.sending { "Sending" } else { "Send" },
                                    Kind::Main,
                                    &look,
                                )
                                .on_click(cx.listener(|page, _, _, cx| page.send(cx))),
                            ),
                    )
                    .child(
                        soft("They read it in the Spawn window on their computer.", &look)
                            .text_size(px(13.)),
                    )
                }),
        )
    }
}
