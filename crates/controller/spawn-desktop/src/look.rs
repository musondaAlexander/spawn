//! The app's colours, light and dark, and its parts. Everything is glass over
//! the light that `art` draws; green means connected, as in the dashboard.

use gpui::{Rgba, WindowAppearance, rgb, rgba};

use crate::prefs::{self, Shade};

pub const SANS: &str = "Geist";
pub const MONO: &str = "Geist Mono";

pub struct Look {
    pub dark: bool,
    /// A pane, and its upper end, where light falls on it.
    pub glass: Rgba,
    pub shine: Rgba,
    /// For what lies over other words, such as an open list.
    pub solid: Rgba,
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
        // To try the other one without changing anybody's settings.
        Self::new(match std::env::var("SPAWN_LOOK").as_deref() {
            Ok("light") => false,
            Ok("dark") => true,
            _ => match prefs::now().shade {
                Shade::Light => false,
                Shade::Dark => true,
                Shade::System => matches!(
                    appearance,
                    WindowAppearance::Dark | WindowAppearance::VibrantDark
                ),
            },
        })
    }

    pub fn new(dark: bool) -> Self {
        if dark {
            Self {
                dark: true,
                glass: rgba(0xffff_ff12),
                shine: rgba(0xffff_ff24),
                solid: rgb(0x1d2129),
                sunk: rgba(0xffff_ff1c),
                ink: rgb(0xf3f5f8),
                soft: rgb(0xb4bac4),
                rule: rgba(0xffff_ff1f),
                edge: rgba(0xffff_ff3d),
                lcd: rgba(0x0609_0e8c),
                lcd_edge: rgba(0xffff_ff2e),
                action: rgb(0xf2f3f4),
                action_ink: rgb(0x17181a),
                live: rgb(0x5fd699),
                bad: rgb(0xff9d92),
                busy: rgb(0xe8bd66),
            }
        } else {
            Self {
                dark: false,
                glass: rgba(0xffff_ff7a),
                shine: rgba(0xffff_ffc4),
                solid: rgb(0xf7f9fc),
                sunk: rgba(0x1a24_3817),
                ink: rgb(0x14171c),
                soft: rgb(0x474d58),
                rule: rgba(0x1a24_3821),
                edge: rgba(0x1a24_3852),
                lcd: rgba(0x1219_26db),
                lcd_edge: rgba(0xffff_ff66),
                action: rgb(0x17181a),
                action_ink: rgb(0xffffff),
                live: rgb(0x0b6b39),
                bad: rgb(0xa51d16),
                busy: rgb(0x774c00),
            }
        }
    }
}

// ------------------------------------------------------------------ parts

use std::time::Duration;

use gpui::{
    Bounds, BoxShadow, Context, Div, Entity, FontWeight, PathBuilder, SharedString, Stateful, Svg,
    anchored, canvas, deferred, div, fill, linear_color_stop, linear_gradient, point, prelude::*,
    px, svg,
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
        Kind::Plain => (look.glass, look.edge, look.ink),
        Kind::Danger => (look.glass, look.bad, look.bad),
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

/// A pane of glass: light falls on its upper end and its edge.
pub fn panel(look: &Look) -> Div {
    div()
        .bg(pane(look))
        .border_1()
        .border_color(look.shine)
        .rounded(px(16.))
        .shadow(vec![lift(look)])
}

pub fn pane(look: &Look) -> gpui::Background {
    linear_gradient(
        165.,
        linear_color_stop(look.shine, 0.),
        linear_color_stop(look.glass, 0.6),
    )
}

/// The soft shadow under a pane.
pub fn lift(look: &Look) -> BoxShadow {
    let depth = rgba(if look.dark { 0x0000_0047 } else { 0x2a3a_5a24 });
    BoxShadow::new(px(0.), px(8.), depth.into()).blur_radius(px(24.))
}

/// A gauge: a ring filled up to `percent`, with the number in it. Without a
/// number it is empty.
pub fn ring(percent: Option<u8>, name: &'static str, look: &Look) -> Div {
    const SIZE: f32 = 58.;
    const LINE: f32 = 6.;
    let (track, soft) = (look.sunk, look.soft);
    let full = match percent {
        Some(90..) => look.busy,
        _ if look.dark => rgb(0xd3d7de),
        _ => rgb(0x3a4250),
    };
    let share = f32::from(percent.unwrap_or(0).min(100)) / 100.;
    let drawn = canvas(
        |_, _, _| (),
        move |area, (), window, _| {
            let middle = area.center();
            let radius = (SIZE - LINE) / 2.;
            let at = |turn: f32| {
                let angle = (turn - 0.25) * std::f32::consts::TAU;
                middle + point(px(radius * angle.cos()), px(radius * angle.sin()))
            };
            let mut arc = |share: f32, colour: Rgba| {
                // An arc cannot end where it starts, so it goes in two.
                let mut path = PathBuilder::stroke(px(LINE));
                let round = point(px(radius), px(radius));
                path.move_to(at(0.));
                path.arc_to(round, px(0.), false, true, at(share / 2.));
                path.arc_to(round, px(0.), false, true, at(share));
                if let Ok(path) = path.build() {
                    window.paint_path(path, colour);
                }
            };
            arc(1., track);
            if share > 0. {
                arc(share, full);
                for end in [at(0.), at(share)] {
                    let half = point(px(LINE / 2.), px(LINE / 2.));
                    let cap = Bounds::new(end - half, gpui::size(px(LINE), px(LINE)));
                    window.paint_quad(fill(cap, full).corner_radii(px(LINE / 2.)));
                }
            }
        },
    );
    div()
        .flex()
        .flex_col()
        .flex_1()
        .items_center()
        .gap(px(7.))
        .child(
            div()
                .relative()
                .size(px(SIZE))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(drawn.absolute().size_full())
                .child(percent.map_or_else(
                    || div().text_color(soft).child("-"),
                    |percent| div().child(format!("{percent}%")),
                )),
        )
        .child(div().text_size(px(12.5)).text_color(soft).child(name))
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
                .bg(look.glass)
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
                        .bg(look.solid)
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
                    .bg(look.glass)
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
