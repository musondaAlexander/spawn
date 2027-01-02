//! The window: the menu, what is open, and the way between pages.

use std::{borrow::Cow, collections::HashMap, sync::Arc, time::Duration};

use gpui::{
    AnyView, App, AssetSource, Bounds, Context, Div, Entity, FontWeight, ObjectFit, Result,
    SharedString, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowControlArea,
    WindowOptions, div, img, prelude::*, px, rgb, size,
};
use gpui_platform::application;
use spawn_api::desk;

use crate::{
    activity, art, chat,
    computer::Computer,
    door::{Door, Shared, Trouble},
    files,
    home::{self, Home},
    input,
    look::{self, Look, SANS, dot, every, icon, link, work},
    options, prefs, screen,
    settings::{self, Section},
    tickets,
    transfers::Transfers,
};

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        fn icon_file(path: &str) -> Option<&'static [u8]> {
            match path {
                $($name => Some(include_bytes!(concat!("../assets/icons/", $name, ".svg"))),)*
                _ => None,
            }
        }
    };
}
icons!(
    "activity",
    "assistant",
    "back",
    "close",
    "computers",
    "down",
    "file",
    "files",
    "folder",
    "fresh",
    "left",
    "look",
    "max",
    "min",
    "people",
    "plus",
    "pointer",
    "rack",
    "right",
    "screen",
    "settings",
    "tickets",
    "up",
);

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let drawn = || art::draw(path).map(|svg| Cow::Owned(svg.into_bytes()));
        Ok(icon_file(path).map(Cow::Borrowed).or_else(drawn))
    }
    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

/// What the window shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Home,
    Call(String),
    Confirm(String),
    Computer(String),
    Files(String),
    Screen(String),
    Tickets,
    Ticket(String),
    Activity,
    Job(String),
    /// A new conversation; a model to offer first.
    Assistant(Option<String>),
    Chat(String),
    Add,
    Settings(Section),
    /// What a new model offers, as part of the settings.
    Offers(String),
}

impl Place {
    /// Where an address of the dashboard is in this app.
    fn of(address: &str) -> Self {
        let (path, query) = address.split_once('?').unwrap_or((address, ""));
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        let id = |id: &&str| (*id).to_owned();
        if path == "/server" {
            return Self::Settings(Section::Server);
        }
        match parts.as_slice() {
            ["calls", call] => Self::Call(id(call)),
            ["connect", node] => Self::Confirm(id(node)),
            ["computers", node] => Self::Computer(id(node)),
            ["computers", node, "files"] => Self::Files(id(node)),
            ["computers", node, "screen"] => Self::Screen(id(node)),
            ["tickets"] => Self::Tickets,
            ["tickets", ticket] => Self::Ticket(id(ticket)),
            ["activity"] => Self::Activity,
            ["activity", job] => Self::Job(id(job)),
            ["assistant"] => Self::Assistant(query.strip_prefix("model=").map(str::to_owned)),
            ["assistant", "models"] => Self::Settings(Section::Models),
            ["assistant", "models", model] => Self::Offers(id(model)),
            ["assistant", chat] => Self::Chat(id(chat)),
            ["add"] => Self::Add,
            ["controllers"] => Self::Settings(Section::Controllers),
            ["update"] => Self::Settings(Section::Update),
            _ => Self::Home,
        }
    }

    /// The computer it is about.
    fn computer(&self) -> Option<&str> {
        match self {
            Self::Computer(id) | Self::Files(id) | Self::Screen(id) => Some(id),
            _ => None,
        }
    }

    /// The section of the settings it is in.
    const fn section(&self) -> Option<Section> {
        match self {
            Self::Settings(section) => Some(*section),
            Self::Offers(_) => Some(Section::Models),
            _ => None,
        }
    }
}

/// What every page gets: the way in, and the way around the window.
#[derive(Clone)]
pub struct Way {
    pub door: Shared,
    pub transfers: Entity<Transfers>,
    desk: WeakEntity<Desk>,
}

impl Way {
    pub fn go(&self, place: Place, cx: &mut App) {
        let desk = self.desk.clone();
        // After what is being done now: it may close the page that asks.
        cx.defer(move |cx| {
            let _ = desk.update(cx, |desk, cx| desk.show(place, cx));
        });
    }

    /// Goes where an answer leads.
    pub fn follow(&self, address: &str, cx: &mut App) {
        self.go(Place::of(address), cx);
    }

    /// Says what did not work, above the page.
    pub fn trouble(&self, words: Trouble, cx: &mut App) {
        let desk = self.desk.clone();
        cx.defer(move |cx| {
            let _ = desk.update(cx, |desk, cx| {
                desk.trouble = Some(words);
                cx.notify();
            });
        });
    }

    /// Opens the dashboard of the server this controller joined, here.
    pub fn enter_server(&self, door: Door, cx: &mut App) {
        let desk = self.desk.clone();
        cx.defer(move |cx| {
            let _ = desk.update(cx, |desk, cx| desk.enter(Arc::new(door), cx));
        });
    }
}

pub struct Desk {
    way: Way,
    /// This computer's own, while a server's is open.
    own: Option<Shared>,
    place: Place,
    view: AnyView,
    home: Entity<Home>,
    /// They stay, so that commands go on while another page is open.
    computers: HashMap<String, Entity<Computer>>,
    now: Option<desk::Home>,
    trouble: Option<Trouble>,
    /// Spawn does not answer; said until it does.
    lost: Option<Trouble>,
    asking: bool,
}

impl Desk {
    fn new(cx: &mut Context<'_, Self>) -> Self {
        let way = Way {
            door: Arc::new(Door::new()),
            transfers: cx.new(|_| Transfers::default()),
            desk: cx.weak_entity(),
        };
        let home = cx.new(|cx| Home::new(way.clone(), cx));
        cx.observe(&way.transfers, |_, _, cx| cx.notify()).detach();
        let mut desk = Self {
            view: home.clone().into(),
            way,
            own: None,
            place: Place::Home,
            home,
            computers: HashMap::new(),
            now: None,
            trouble: None,
            lost: None,
            asking: false,
        };
        desk.look(cx);
        every(cx, Duration::from_secs(3), Self::look);
        desk
    }

    /// Looks at the list of computers, without keeping the session awake.
    fn look(&mut self, cx: &mut Context<'_, Self>) {
        if self.asking {
            return;
        }
        self.asking = true;
        let door = self.way.door.clone();
        let asked = Arc::clone(&door);
        work(
            cx,
            move || door.page::<desk::Home>("/", true),
            move |desk, home, cx| {
                desk.asking = false;
                if !Arc::ptr_eq(&asked, &desk.way.door) {
                    return;
                }
                match home {
                    Ok(now) => {
                        desk.lost = None;
                        desk.home.update(cx, |home, cx| home.set(now.clone(), cx));
                        desk.now = Some(now);
                    }
                    Err(why) => desk.lost = Some(why),
                }
            },
        );
    }

    fn show(&mut self, place: Place, cx: &mut Context<'_, Self>) {
        self.trouble = None;
        let way = self.way.clone();
        self.view = match place.clone() {
            Place::Home => {
                self.look(cx);
                self.home.clone().into()
            }
            Place::Call(id) => cx.new(|cx| home::Call::new(way, id, cx)).into(),
            Place::Confirm(id) => cx.new(|cx| home::Confirm::new(way, id, cx)).into(),
            Place::Computer(id) => {
                let page = self
                    .computers
                    .entry(id.clone())
                    .or_insert_with(|| cx.new(|cx| Computer::new(way, id, cx)));
                page.update(cx, Computer::opened);
                page.clone().into()
            }
            Place::Files(id) => cx.new(|cx| files::Files::new(way, id, cx)).into(),
            Place::Screen(id) => cx.new(|cx| screen::Screen::new(way, id, cx)).into(),
            Place::Tickets => cx.new(|cx| tickets::Tickets::new(way, cx)).into(),
            Place::Ticket(id) => cx.new(|cx| tickets::Ticket::new(way, id, cx)).into(),
            Place::Activity => cx.new(|cx| activity::Activity::new(way, cx)).into(),
            Place::Job(id) => cx.new(|cx| activity::Job::new(way, id, cx)).into(),
            Place::Assistant(model) => cx.new(|cx| chat::Chat::new(way, None, model, cx)).into(),
            Place::Chat(id) => cx.new(|cx| chat::Chat::new(way, Some(id), None, cx)).into(),
            Place::Offers(id) => cx.new(|cx| settings::Offers::new(way, id, cx)).into(),
            Place::Add => cx.new(|cx| settings::Add::new(way, cx)).into(),
            Place::Settings(section) => match section {
                Section::Appearance => cx.new(|_| options::Appearance::new(way)).into(),
                Section::Work => cx.new(|cx| options::Work::new(way, cx)).into(),
                Section::Models => cx.new(|cx| settings::Models::new(way, cx)).into(),
                Section::Server => cx.new(|cx| settings::Server::new(way, cx)).into(),
                Section::Controllers => cx.new(|cx| settings::Controllers::new(way, cx)).into(),
                Section::Update => cx.new(|cx| settings::Update::new(way, cx)).into(),
            },
        };
        self.place = place;
        cx.notify();
    }

    /// Goes on in another dashboard: the server's, or back to this one.
    fn enter(&mut self, door: Shared, cx: &mut Context<'_, Self>) {
        let before = std::mem::replace(&mut self.way.door, door);
        self.own = match self.own.take() {
            None => Some(before),
            Some(_) => None,
        };
        self.now = None;
        self.computers.clear();
        self.asking = false;
        let way = self.way.clone();
        self.home = cx.new(|cx| Home::new(way, cx));
        self.show(Place::Home, cx);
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
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(control("min", WindowControlArea::Min))
            .child(control("max", WindowControlArea::Max))
            .child(control("close", WindowControlArea::Close))
    }

    fn side(&self, look: &Look, cx: &mut Context<'_, Self>) -> Div {
        let item = |name: &'static str, words: &'static str, to: Place, here: bool, count: i64| {
            let ink = if here { look.ink } else { look.soft };
            div()
                .id(words)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(11.))
                .h(px(34.))
                .px(px(10.))
                .rounded(px(8.))
                .text_color(ink)
                .cursor_pointer()
                .when(here, |d| d.bg(look.sunk).font_weight(FontWeight::MEDIUM))
                .hover(|s| s.bg(look.sunk))
                .child(icon(name, ink))
                .child(words)
                .when(count > 0, |d| {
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
                .on_click(cx.listener(move |desk, _, _, cx| desk.show(to.clone(), cx)))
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
        let frame = self.now.as_ref().map(|now| &now.frame);
        let may = |what: fn(&desk::Frame) -> bool| frame.is_some_and(what);
        let at = &self.place;
        let online = self
            .now
            .iter()
            .flat_map(|now| &now.computers)
            .filter(|computer| computer.state.class == "live");
        div()
            .w(px(236.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(12.))
            .bg(look.glass)
            .border_r_1()
            .border_color(look.rule)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(10.))
                    .px(px(8.))
                    .pt(px(2.))
                    .pb(px(if self.own.is_some() { 4. } else { 18. }))
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .window_control_area(WindowControlArea::Drag)
                    .child(mark)
                    .child("Spawn"),
            )
            .when_some(self.own.clone(), |d, own| {
                let server = frame.and_then(|frame| frame.place.clone());
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .px(px(10.))
                        .pb(px(14.))
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(format!("on {}", server.unwrap_or("the server".into()))),
                        )
                        .child(
                            link("own", "Back to this computer", look)
                                .text_size(px(13.))
                                .on_click(cx.listener(move |desk, _, _, cx| {
                                    desk.enter(own.clone(), cx);
                                })),
                        ),
                )
            })
            .child(item(
                "computers",
                "Computers",
                Place::Home,
                matches!(at, Place::Home | Place::Call(_) | Place::Confirm(_)),
                0,
            ))
            .when(may(|frame| frame.tickets.is_some()), |d| {
                let open = frame.and_then(|frame| frame.tickets).unwrap_or(0);
                let here = matches!(at, Place::Tickets | Place::Ticket(_));
                d.child(item("tickets", "Tickets", Place::Tickets, here, open))
            })
            .when(may(|frame| frame.assistant), |d| {
                let here = matches!(at, Place::Assistant(_) | Place::Chat(_));
                d.child(item(
                    "assistant",
                    "Assistant",
                    Place::Assistant(None),
                    here,
                    0,
                ))
            })
            .child(item(
                "activity",
                "Activity",
                Place::Activity,
                matches!(at, Place::Activity | Place::Job(_)),
                0,
            ))
            .child(item(
                "plus",
                "Add a computer",
                Place::Add,
                *at == Place::Add,
                0,
            ))
            .child(
                div()
                    .flex_none()
                    .px(px(10.))
                    .pt(px(22.))
                    .pb(px(6.))
                    .text_size(px(12.5))
                    .text_color(look.soft)
                    .child("Online now"),
            )
            .child(
                div()
                    .id("online")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(online.enumerate().map(|(row, computer)| {
                        let id = computer.id.clone();
                        div()
                            .id(("side", row))
                            .flex()
                            .items_center()
                            .gap(px(11.))
                            .h(px(32.))
                            .pl(px(15.))
                            .pr(px(10.))
                            .rounded(px(8.))
                            .cursor_pointer()
                            .when(at.computer() == Some(&id), |d| {
                                d.bg(look.sunk).font_weight(FontWeight::MEDIUM)
                            })
                            .hover(|s| s.bg(look.sunk))
                            .child(dot(look.live))
                            .child(div().truncate().child(computer.name.clone()))
                            .on_click(cx.listener(move |desk, _, _, cx| {
                                desk.show(Place::Computer(id.clone()), cx);
                            }))
                    })),
            )
            .when_some(
                frame.and_then(|frame| frame.update.clone()),
                |d, version| {
                    d.child(
                        look::button(
                            "update",
                            format!("Update to {version}"),
                            look::Kind::Plain,
                            look,
                        )
                        .justify_center()
                        .mb(px(10.))
                        .on_click(cx.listener(|desk, _, _, cx| {
                            desk.show(Place::Settings(Section::Update), cx)
                        })),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(look.rule)
                    .child(item(
                        "settings",
                        "Settings",
                        Place::Settings(Section::Appearance),
                        at.section().is_some(),
                        0,
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .px(px(10.))
                    .pt(px(8.))
                    .text_color(look.soft)
                    .truncate()
                    .child(frame.map_or_else(String::new, |frame| frame.user.clone())),
            )
    }
}

impl Render for Desk {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let base = div()
            .relative()
            .size_full()
            .flex()
            .text_color(look.ink)
            .font_family(SANS)
            .text_size(px(14.))
            .line_height(px(21.));
        // In full screen, a computer's picture has all of it.
        if window.is_fullscreen() && matches!(self.place, Place::Screen(_)) {
            return base.child(self.view.clone());
        }
        let said = self.trouble.clone().or_else(|| self.lost.clone());
        let can_close = self.trouble.is_some();
        // The desktop behind the window shines through a little, blurred.
        let light = img(art::behind(look.dark))
            .absolute()
            .size_full()
            .object_fit(ObjectFit::Fill)
            .opacity(match (prefs::now().see_through, look.dark) {
                (false, _) => 1.,
                (true, true) => 0.88,
                (true, false) => 0.9,
            });
        let sections = self.place.section().map(|here| {
            let frame = self.now.as_ref().map(|now| &now.frame);
            settings::sections(here, frame, &self.way, &look)
        });
        base.child(light).child(self.side(&look, cx)).child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .child(Self::title_bar(&look))
                .children(said.map(|why| {
                    div()
                        .flex()
                        .flex_none()
                        .items_start()
                        .gap(px(14.))
                        .mx(px(28.))
                        .mb(px(14.))
                        .px(px(16.))
                        .py(px(10.))
                        .rounded(px(10.))
                        .bg(look.glass)
                        .border_1()
                        .border_color(look.bad)
                        .child(div().flex_1().min_w_0().child(why))
                        .when(can_close, |d| {
                            d.child(link("seen", "Close", &look).on_click(cx.listener(
                                |desk, _, _, cx| {
                                    desk.trouble = None;
                                    cx.notify();
                                },
                            )))
                        })
                }))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .children(sections)
                        .child(div().flex_1().min_w_0().h_full().child(self.view.clone())),
                )
                .child(self.way.transfers.clone()),
        )
    }
}

/// A page that scrolls as a whole.
pub fn scrolling(id: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .size_full()
        .overflow_y_scroll()
        .px(px(28.))
        .pb(px(32.))
}

/// Opens the window and stays until it is closed.
pub fn run() {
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
        input::bind_keys(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1240.), px(800.)),
                cx,
            ))),
            window_background: options::backdrop(),
            window_min_size: Some(size(px(920.), px(600.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Spawn".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            cx.new(|cx| {
                cx.observe_window_appearance(window, |_, _, cx| cx.notify())
                    .detach();
                Desk::new(cx)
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

#[cfg(test)]
mod tests {
    use super::{Place, Section};

    #[test]
    fn answers_of_the_dashboard_lead_to_places_here() {
        let id = |id: &str| id.to_owned();
        for (address, place) in [
            ("/", Place::Home),
            ("/calls/c_1", Place::Call(id("c_1"))),
            ("/connect/n_1", Place::Confirm(id("n_1"))),
            ("/computers/n_1", Place::Computer(id("n_1"))),
            ("/activity/j_1", Place::Job(id("j_1"))),
            ("/assistant?model=m_1", Place::Assistant(Some(id("m_1")))),
            ("/assistant/models", Place::Settings(Section::Models)),
            ("/server", Place::Settings(Section::Server)),
            ("/controllers", Place::Settings(Section::Controllers)),
            ("/update", Place::Settings(Section::Update)),
            ("/assistant/models/m_1", Place::Offers(id("m_1"))),
            ("/assistant/a_1", Place::Chat(id("a_1"))),
            ("/somewhere/else", Place::Home),
        ] {
            assert_eq!(Place::of(address), place, "{address}");
        }
    }
}
