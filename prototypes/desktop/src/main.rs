//! A trial of Spawn Control as a desktop app, drawn with GPUI.
//!
//! Everything in it is made up: it connects to nothing and reads no keys.
//! It answers one question: what would Spawn feel like as a real window?

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod look;
mod people;

use std::borrow::Cow;

use gpui::{
    AnyElement, App, AssetSource, Bounds, ClickEvent, Context, Div, FocusHandle, FontWeight,
    KeyDownEvent, Result, SharedString, Stateful, TitlebarOptions, Window, WindowBounds,
    WindowControlArea, WindowOptions, div, linear_color_stop, linear_gradient, prelude::*, px, rgb,
    size, svg,
};
use gpui_platform::application;
use look::{Look, MONO, SANS};
use people::{Computer, computers};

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

struct Desk {
    computers: Vec<Computer>,
    open: Option<usize>,
    show: Show,
    typed: String,
    code: FocusHandle,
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
    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if key == "backspace" {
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
        let item = |name: &'static str, words: &'static str, here: bool, count: Option<u8>| {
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
                item("computers", "Computers", self.open.is_none(), None).on_click(cx.listener(
                    |desk, _: &ClickEvent, _, cx| {
                        desk.open = None;
                        cx.notify();
                    },
                )),
            )
            .child(item("tickets", "Tickets", false, Some(1)))
            .child(item("assistant", "Assistant", false, None))
            .child(item("activity", "Activity", false, None))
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
                    .enumerate()
                    .filter(|(_, computer)| computer.online)
                    .map(|(at, computer)| {
                        div()
                            .id(("side", at))
                            .flex()
                            .items_center()
                            .gap(px(11.))
                            .h(px(32.))
                            .pl(px(15.))
                            .pr(px(10.))
                            .rounded(px(8.))
                            .when(self.open == Some(at), |d| {
                                d.bg(look.sunk).font_weight(FontWeight::MEDIUM)
                            })
                            .hover(|s| s.bg(look.sunk))
                            .child(dot(look.live))
                            .child(div().truncate().child(computer.name))
                            .on_click(cx.listener(move |desk, _: &ClickEvent, _, cx| {
                                desk.open = Some(at);
                                cx.notify();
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
                    .child("A trial with made-up computers"),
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
                    })
                    .when(!whole, |d| d.bg(rgb(0x26282b)).text_color(rgb(0x8b9097)))
                    .child("Connect"),
            )
    }

    fn tile(&self, at: usize, look: &Look, cx: &mut Context<Self>) -> Stateful<Div> {
        let computer = &self.computers[at];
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
                            .child(computer.code),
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
                    .when(computer.asks, |d| {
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
                    .child(computer.name),
            )
            .child(
                div()
                    .text_color(look.soft)
                    .text_size(px(13.))
                    .truncate()
                    .child(computer.system),
            )
            .on_click(cx.listener(move |desk, _: &ClickEvent, _, cx| {
                desk.open = Some(at);
                cx.notify();
            }))
    }

    fn home(&self, look: &Look, window: &Window, cx: &mut Context<Self>) -> Div {
        let online = self.computers.iter().filter(|c| c.online).count();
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
        let shown: Vec<usize> = (0..self.computers.len())
            .filter(|at| match self.show {
                Show::All => true,
                Show::Online => self.computers[*at].online,
                Show::Offline => !self.computers[*at].online,
            })
            .collect();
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
                                    .child(format!("{online} of {} online", self.computers.len())),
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
            .child(
                div()
                    .grid()
                    .grid_cols(columns)
                    .gap_x(px(18.))
                    .gap_y(px(24.))
                    .children(shown.into_iter().map(|at| self.tile(at, look, cx))),
            )
    }

    fn computer(&self, at: usize, look: &Look, cx: &mut Context<Self>) -> Div {
        let computer = &self.computers[at];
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
        };
        let fact = |label: &'static str, value: &'static str, first: bool| {
            div()
                .flex_1()
                .p(px(16.))
                .when(!first, |d| d.border_l_1().border_color(look.rule))
                .child(div().text_color(look.soft).text_size(px(13.)).child(label))
                .child(
                    div()
                        .text_size(px(21.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(value),
                )
        };
        div()
            .flex()
            .flex_col()
            .gap(px(22.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                div()
                                    .id("back")
                                    .size(px(34.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(look.sunk))
                                    .child(icon("back", look.ink))
                                    .on_click(cx.listener(|desk, _: &ClickEvent, _, cx| {
                                        desk.open = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .child(
                                        div()
                                            .text_size(px(25.))
                                            .line_height(px(30.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(computer.name),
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
                                            .child(computer.system),
                                    ),
                            ),
                    )
                    .when(computer.online, |d| {
                        d.child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .child(action("files", "Files", false))
                                .when(computer.windows, |d| {
                                    d.child(action("screen", "View screen", true))
                                }),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .bg(look.paper)
                    .border_1()
                    .border_color(look.rule)
                    .rounded(px(14.))
                    .child(fact("Processor", computer.processor, true))
                    .child(fact("Memory in use", computer.memory, false))
                    .child(fact("Switched on for", computer.up, false)),
            )
            .child(
                div()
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
                    .text_color(rgb(0xd4d6da))
                    .children(computer.ran.iter().map(|(command, output)| {
                        div()
                            .px(px(18.))
                            .py(px(13.))
                            .border_b_1()
                            .border_color(rgb(0x2a2c2f))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(10.))
                                    .text_color(rgb(0xffffff))
                                    .child(div().text_color(rgb(0x52c98a)).child(">"))
                                    .child(*command),
                            )
                            .children(output.lines().map(|line| {
                                div()
                                    .text_color(rgb(0xa3a7ad))
                                    .whitespace_nowrap()
                                    .child(SharedString::from(line.replace(' ', "\u{a0}")))
                            }))
                    }))
                    .child(
                        div()
                            .flex()
                            .gap(px(10.))
                            .px(px(18.))
                            .py(px(14.))
                            .text_color(rgb(0x8b9097))
                            .child(">")
                            .child("Run a command on this computer"),
                    ),
            )
    }
}

impl Render for Desk {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let page: AnyElement = match self.open {
            Some(at) => self.computer(at, &look, cx).into_any_element(),
            None => self.home(&look, window, cx).into_any_element(),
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
                    .child(
                        div()
                            .id("page")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(28.))
                            .pb(px(32.))
                            .child(page),
                    ),
            )
    }
}

fn main() {
    // `--open 0` and `--code 813542116` start it in a state, for pictures.
    let args: Vec<String> = std::env::args().collect();
    let after = |name: &str| {
        args.iter()
            .position(|arg| arg == name)
            .and_then(|at| args.get(at + 1))
            .cloned()
    };
    let open = after("--open").and_then(|at| at.parse().ok());
    let typed = after("--code").unwrap_or_default();
    application().with_assets(Assets).run(move |cx: &mut App| {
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
        let opened = cx.open_window(options, move |window, cx| {
            cx.new(|cx| {
                let code = cx.focus_handle();
                window.focus(&code, cx);
                cx.observe_window_appearance(window, |_, _, cx| cx.notify())
                    .detach();
                Desk {
                    computers: computers(),
                    open,
                    show: Show::All,
                    typed,
                    code,
                }
            })
        });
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
