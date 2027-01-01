//! The dashboard's colours (`spawn-orch-web/assets/app.css`), light and dark.

use gpui::{Rgba, WindowAppearance, rgb};

pub const SANS: &str = "Geist";
pub const MONO: &str = "Geist Mono";

pub struct Look {
    pub ground: Rgba,
    pub paper: Rgba,
    pub sunk: Rgba,
    pub ink: Rgba,
    pub soft: Rgba,
    pub rule: Rgba,
    pub edge: Rgba,
    pub lcd: Rgba,
    pub lcd_edge: Rgba,
    pub action: Rgba,
    pub action_ink: Rgba,
    /// Connected, and nothing else.
    pub live: Rgba,
    pub bad: Rgba,
    pub busy: Rgba,
}

impl Look {
    pub fn of(appearance: WindowAppearance) -> Self {
        // To try the other one without changing Windows' settings.
        let appearance = match std::env::var("SPAWN_LOOK").as_deref() {
            Ok("light") => WindowAppearance::Light,
            Ok("dark") => WindowAppearance::Dark,
            _ => appearance,
        };
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self {
                ground: rgb(0x0d0e0f),
                paper: rgb(0x161719),
                sunk: rgb(0x232528),
                ink: rgb(0xeeeff0),
                soft: rgb(0xa3a7ad),
                rule: rgb(0x2a2c2f),
                edge: rgb(0x45484d),
                lcd: rgb(0x1b1d1f),
                lcd_edge: rgb(0x2a2c2f),
                action: rgb(0xf2f3f4),
                action_ink: rgb(0x17181a),
                live: rgb(0x52c98a),
                bad: rgb(0xff8f84),
                busy: rgb(0xe0b154),
            },
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self {
                ground: rgb(0xf5f5f5),
                paper: rgb(0xffffff),
                sunk: rgb(0xededee),
                ink: rgb(0x17181a),
                soft: rgb(0x55585d),
                rule: rgb(0xdfe0e2),
                edge: rgb(0xc4c6ca),
                lcd: rgb(0x17181a),
                lcd_edge: rgb(0x17181a),
                action: rgb(0x17181a),
                action_ink: rgb(0xffffff),
                live: rgb(0x137a45),
                bad: rgb(0xb3261e),
                busy: rgb(0x8a5a00),
            },
        }
    }
}

// ------------------------------------------------------------------ parts

use std::time::Duration;

use gpui::{
    Context, Div, Entity, FontWeight, SharedString, Stateful, Svg, anchored, deferred, div,
    prelude::*, px, svg,
};
use spawn_api::desk;

use crate::input::TextInput;

pub fn icon(name: &'static str, colour: Rgba) -> Svg {
    svg()
        .path(name)
        .size(px(17.))
        .flex_none()
        .text_color(colour)
}

pub fn dot(colour: Rgba) -> Div {
    div().size(px(7.)).flex_none().rounded_full().bg(colour)
}

/// What a button is for decides how it looks.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Main,
    Plain,
    Danger,
}

pub fn button(
    id: impl Into<SharedString>,
    words: impl Into<SharedString>,
    kind: Kind,
    look: &Look,
) -> Stateful<Div> {
    let (ground, line, ink) = match kind {
        Kind::Main => (look.action, look.action, look.action_ink),
        Kind::Plain => (look.paper, look.edge, look.ink),
        Kind::Danger => (look.paper, look.bad, look.bad),
    };
    div()
        .id(gpui::ElementId::Name(id.into()))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .h(px(34.))
        .px(px(15.))
        .rounded_full()
        .bg(ground)
        .border_1()
        .border_color(line)
        .text_color(ink)
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|s| s.opacity(0.86))
        .child(words.into())
}

/// Words that do something, without the weight of a button.
pub fn link(
    id: impl Into<SharedString>,
    words: impl Into<SharedString>,
    look: &Look,
) -> Stateful<Div> {
    let ink = look.ink;
    div()
        .id(gpui::ElementId::Name(id.into()))
        .flex_none()
        .text_color(look.soft)
        .underline()
        .cursor_pointer()
        .hover(move |s| s.text_color(ink))
        .child(words.into())
}

pub fn title(words: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(25.))
        .line_height(px(32.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(words.into())
}

pub fn heading(words: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(17.))
        .line_height(px(24.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(words.into())
}

pub fn soft(words: impl Into<SharedString>, look: &Look) -> Div {
    div().text_color(look.soft).child(words.into())
}

/// A white field with a line around it.
pub fn panel(look: &Look) -> Div {
    div()
        .bg(look.paper)
        .border_1()
        .border_color(look.rule)
        .rounded(px(14.))
}

/// The colour a state has.
pub fn state_colour(state: &desk::State, look: &Look) -> Rgba {
    match state.class.as_str() {
        "live" => look.live,
        "busy" => look.busy,
        "bad" => look.bad,
        _ => look.soft,
    }
}

pub fn state(state: &desk::State, look: &Look) -> Div {
    let colour = state_colour(state, look);
    div()
        .flex()
        .items_center()
        .gap(px(7.))
        .text_color(colour)
        .child(dot(colour))
        .child(state.words.clone())
}

/// A field with its name above it.
pub fn field(name: &'static str, input: &Entity<TextInput>, look: &Look) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(div().font_weight(FontWeight::MEDIUM).child(name))
        .child(
            div()
                .px(px(12.))
                .py(px(8.))
                .rounded(px(10.))
                .bg(look.paper)
                .border_1()
                .border_color(look.edge)
                .child(input.clone()),
        )
}

// ------------------------------------------------------------------ choices

/// A list that opens when it is clicked.
pub struct Select {
    pub choices: Vec<desk::Choice>,
    pub at: usize,
    open: bool,
}

/// Another one was chosen.
pub struct Chosen;
impl gpui::EventEmitter<Chosen> for Select {}

impl Select {
    pub fn new(choices: Vec<desk::Choice>) -> Self {
        Self {
            choices,
            at: 0,
            open: false,
        }
    }

    /// Other choices; what was chosen stays so, if it is still there.
    pub fn set(&mut self, choices: Vec<desk::Choice>, prefer: Option<&str>) {
        let now = self.value().to_owned();
        let at = |value: &str| choices.iter().position(|one| one.value == value);
        self.at = at(&now).or_else(|| at(prefer?)).unwrap_or(0);
        self.choices = choices;
    }

    pub fn value(&self) -> &str {
        self.choices.get(self.at).map_or("", |one| &one.value)
    }
}

impl Render for Select {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let words = self
            .choices
            .get(self.at)
            .map_or_else(String::new, |one| one.label.clone());
        let list = self.open.then(|| {
            deferred(
                anchored().snap_to_window_with_margin(px(8.)).child(
                    div()
                        .id("choices")
                        .occlude()
                        .mt(px(4.))
                        .min_w(px(220.))
                        .max_h(px(340.))
                        .overflow_y_scroll()
                        .p(px(5.))
                        .rounded(px(12.))
                        .bg(look.paper)
                        .text_color(look.ink)
                        .border_1()
                        .border_color(look.edge)
                        .shadow_lg()
                        .on_mouse_down_out(cx.listener(|select, _, _, cx| {
                            select.open = false;
                            cx.notify();
                        }))
                        .children(self.choices.iter().enumerate().map(|(at, one)| {
                            div()
                                .id(at)
                                .px(px(10.))
                                .py(px(6.))
                                .rounded(px(8.))
                                .cursor_pointer()
                                .when(at == self.at, |d| d.font_weight(FontWeight::SEMIBOLD))
                                .hover(|s| s.bg(look.sunk))
                                .child(one.label.clone())
                                .on_click(cx.listener(move |select, _, _, cx| {
                                    select.at = at;
                                    select.open = false;
                                    cx.emit(Chosen);
                                    cx.notify();
                                }))
                        })),
                ),
            )
            .with_priority(1)
        });
        div()
            .child(
                div()
                    .id("select")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(10.))
                    .bg(look.paper)
                    .text_color(look.ink)
                    .border_1()
                    .border_color(look.edge)
                    .cursor_pointer()
                    .child(div().flex_1().truncate().child(words))
                    .child(icon("down", look.soft))
                    .on_click(cx.listener(|select, _, _, cx| {
                        select.open = !select.open;
                        cx.notify();
                    })),
            )
            .children(list)
    }
}

// -------------------------------------------------------------------- work

/// Does `work` away from the window, then `then` in the view if it is still
/// there.
pub fn work<V: 'static, T: Send + 'static>(
    cx: &mut Context<'_, V>,
    work: impl FnOnce() -> T + Send + 'static,
    then: impl FnOnce(&mut V, T, &mut Context<'_, V>) + 'static,
) {
    cx.spawn(async move |view, cx| {
        let done = cx.background_executor().spawn(async move { work() }).await;
        let _ = view.update(cx, |view, cx| {
            then(view, done, cx);
            cx.notify();
        });
    })
    .detach();
}

/// Does something again and again, for as long as the view is there.
pub fn every<V: 'static>(
    cx: &mut Context<'_, V>,
    pace: Duration,
    again: impl Fn(&mut V, &mut Context<'_, V>) + 'static,
) {
    cx.spawn(async move |view, cx| {
        loop {
            cx.background_executor().timer(pace).await;
            if view.update(cx, |view, cx| again(view, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

/// Bytes as `5.2 GB`.
pub fn size(bytes: u64) -> String {
    for (unit, scale) in [("GB", 1_u64 << 30), ("MB", 1 << 20), ("KB", 1 << 10)] {
        if bytes >= scale {
            return format!("{}.{} {unit}", bytes / scale, bytes % scale * 10 / scale);
        }
    }
    format!("{bytes} bytes")
}
