//! The settings of the app itself: how it looks, and how work on a computer
//! starts. They apply at once, so there is nothing to save.

use gpui::{
    App, Context, Div, Entity, FontWeight, ObjectFit, SharedString, Stateful, Window,
    WindowBackgroundAppearance, div, img, prelude::*, px,
};
use spawn_api::desk;

use crate::{
    Way, art,
    look::{Chosen, Look, Select, heading, panel, soft, title},
    prefs::{self, Prefs, Shade, Start},
    scrolling,
};

/// What is behind the window: the blurred desktop, or nothing.
pub fn backdrop() -> WindowBackgroundAppearance {
    if prefs::now().see_through {
        WindowBackgroundAppearance::Blurred
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

fn change(way: &Way, cx: &mut App, what: impl FnOnce(&mut Prefs)) {
    if let Err(why) = prefs::change(what) {
        way.trouble(why, cx);
    }
    cx.refresh_windows();
}

/// One setting: what it is, what it does, and what sets it.
fn setting(name: &'static str, about: &'static str, control: impl IntoElement, look: &Look) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(22.))
        .px(px(18.))
        .py(px(14.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().font_weight(FontWeight::MEDIUM).child(name))
                .child(soft(about, look).text_size(px(13.))),
        )
        .child(div().flex_none().child(control))
}

/// On or off. Not green: that means connected.
fn switch(id: &'static str, on: bool, look: &Look) -> Stateful<Div> {
    let (ground, line, knob) = if on {
        (look.action, look.action, look.action_ink)
    } else {
        (look.glass, look.soft, look.soft)
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .w(px(42.))
        .h(px(24.))
        .px(px(4.))
        .rounded_full()
        .bg(ground)
        .border_1()
        .border_color(line)
        .cursor_pointer()
        .when(on, Styled::justify_end)
        .child(div().size(px(14.)).rounded_full().bg(knob))
}

fn page(id: &'static str, name: &'static str) -> (Stateful<Div>, Div) {
    let inside = div()
        .max_w(px(680.))
        .flex()
        .flex_col()
        .gap(px(18.))
        .child(title(name));
    (scrolling(id), inside)
}

// -------------------------------------------------------------- appearance

pub struct Appearance {
    way: Way,
}

impl Appearance {
    pub const fn new(way: Way) -> Self {
        Self { way }
    }
}

impl Render for Appearance {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let now = prefs::now();
        let shades = [
            (Shade::System, "Same as Windows"),
            (Shade::Light, "Light"),
            (Shade::Dark, "Dark"),
        ]
        .map(|(shade, name)| {
            let here = shade == now.shade;
            let ink = if here { look.ink } else { look.soft };
            div()
                .id(name)
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(9.))
                .cursor_pointer()
                .child(
                    div()
                        .w_full()
                        .p(px(3.))
                        .rounded(px(14.))
                        .border_2()
                        .border_color(if here { look.ink } else { look.rule })
                        .when(!here, |d| d.hover(|s| s.border_color(look.edge)))
                        .child(
                            div().relative().w_full().aspect_ratio(art::WINDOW).child(
                                img(SharedString::from(art::window(shade)))
                                    .absolute()
                                    .size_full()
                                    .rounded(px(9.))
                                    .object_fit(ObjectFit::Fill),
                            ),
                        ),
                )
                .child(
                    div()
                        .text_center()
                        .truncate()
                        .text_color(ink)
                        .when(here, |d| d.font_weight(FontWeight::MEDIUM))
                        .child(name),
                )
                .on_click(cx.listener(move |page, _, _, cx| {
                    change(&page.way, cx, |prefs| prefs.shade = shade);
                }))
        });
        let (outer, inside) = page("appearance", "Appearance");
        outer.child(
            inside
                .child(heading("Light or dark"))
                .child(div().flex().gap(px(16.)).children(shades))
                .child(panel(&look).child(setting(
                    "See-through window",
                    "Your desktop shines through a little, blurred.",
                    switch("see-through", now.see_through, &look).on_click(cx.listener(
                        |page, _, window, cx| {
                            change(&page.way, cx, |prefs| {
                                prefs.see_through = !prefs.see_through;
                            });
                            window.set_background_appearance(backdrop());
                        },
                    )),
                    &look,
                ))),
        )
    }
}

// -------------------------------------------------------- screen and files

pub struct Work {
    way: Way,
    start: Entity<Select>,
}

impl Work {
    pub fn new(way: Way, cx: &mut Context<'_, Self>) -> Self {
        let choices = Start::ALL.map(|(_, name)| desk::Choice {
            value: name.into(),
            label: name.into(),
        });
        let start = cx.new(|_| {
            let mut select = Select::new(choices.into());
            let now = prefs::now().start;
            select.at = Start::ALL
                .iter()
                .position(|(one, _)| *one == now)
                .unwrap_or(0);
            select
        });
        cx.subscribe(&start, |page, select, _: &Chosen, cx| {
            if let Some((start, _)) = Start::ALL.get(select.read(cx).at) {
                change(&page.way, cx, |prefs| prefs.start = *start);
            }
        })
        .detach();
        Self { way, start }
    }
}

impl Render for Work {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let (outer, inside) = page("work", "Screen and files");
        outer.child(
            inside
                .child(
                    panel(&look).child(setting(
                        "Use mouse and keyboard at once",
                        "When somebody allows control of their screen. If this is off, you only look until you tick it above the picture.",
                        switch("control", prefs::now().control, &look).on_click(cx.listener(
                            |page, _, _, cx| {
                                change(&page.way, cx, |prefs| prefs.control = !prefs.control);
                            },
                        )),
                        &look,
                    )),
                )
                .child(
                    panel(&look).child(setting(
                        "Folder to start in",
                        "The folder on the left when you open a computer’s files.",
                        div().w(px(170.)).child(self.start.clone()),
                        &look,
                    )),
                ),
        )
    }
}
