//! The settings and their sections, and the pages in them that the service
//! answers: models, the server, its controllers and updates of Spawn. Also the
//! page that makes setup files.

use std::{path::PathBuf, time::Duration};

use gpui::{Context, Div, Entity, FontWeight, Window, div, prelude::*, px};
use spawn_api::desk;

use crate::{
    Place, Way,
    door::{Answer, Door},
    input::TextInput,
    look::{
        Chosen, Kind, Look, Select, button, every, field, heading, icon, link, panel, soft, state,
        title, work,
    },
    scrolling,
    transfers::safe_name,
};

// ---------------------------------------------------------------- sections

/// A page of the settings. A new setting goes on the page where people would
/// look for it; a new page needs a line here, in `about` and in `Desk::show`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Appearance,
    Work,
    Models,
    Server,
    Controllers,
    Update,
}

impl Section {
    const ALL: [Self; 6] = [
        Self::Appearance,
        Self::Work,
        Self::Models,
        Self::Server,
        Self::Controllers,
        Self::Update,
    ];

    /// Its icon and its name.
    const fn about(self) -> (&'static str, &'static str) {
        match self {
            Self::Appearance => ("look", "Appearance"),
            Self::Work => ("screen", "Screen and files"),
            Self::Models => ("assistant", "Models"),
            Self::Server => ("rack", "Server"),
            Self::Controllers => ("people", "Controllers"),
            Self::Update => ("fresh", "Updates"),
        }
    }

    /// Whether this person gets it. What the app itself does is theirs always,
    /// also while Spawn does not answer.
    fn is_for(self, frame: Option<&desk::Frame>) -> bool {
        match self {
            Self::Appearance | Self::Work | Self::Update => true,
            Self::Models => frame.is_some_and(|frame| frame.assistant),
            Self::Server => frame.is_some_and(|frame| frame.can_join),
            Self::Controllers => frame.is_some_and(|frame| frame.controllers),
        }
    }
}

/// The list of sections, beside the one that is open.
pub fn sections(here: Section, frame: Option<&desk::Frame>, way: &Way, look: &Look) -> Div {
    let items = Section::ALL
        .into_iter()
        .filter(|section| *section == here || section.is_for(frame))
        .map(|section| {
            let (picture, name) = section.about();
            let ink = if section == here { look.ink } else { look.soft };
            let way = way.clone();
            div()
                .id(name)
                .flex()
                .items_center()
                .gap(px(10.))
                .h(px(34.))
                .px(px(10.))
                .rounded(px(8.))
                .text_color(ink)
                .cursor_pointer()
                .when(section == here, |d| {
                    d.bg(look.sunk).font_weight(FontWeight::MEDIUM)
                })
                .hover(|s| s.bg(look.sunk))
                .child(icon(picture, ink))
                .child(name)
                .on_click(move |_, _, cx| way.go(Place::Settings(section), cx))
        });
    div()
        .flex_none()
        .w(px(196.))
        .pl(px(28.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .px(px(10.))
                .pb(px(9.))
                .text_size(px(17.))
                .line_height(px(32.))
                .font_weight(FontWeight::SEMIBOLD)
                .child("Settings"),
        )
        .children(items)
}

// ------------------------------------------------------------------ models

pub struct Models {
    way: Way,
    now: Option<desk::Models>,
    provider: Entity<Select>,
    address: Entity<TextInput>,
    key: Entity<TextInput>,
    adding: bool,
}

impl Models {
    pub fn new(way: Way, cx: &mut Context<'_, Self>) -> Self {
        let provider = cx.new(|_| Select::new(Vec::new()));
        cx.subscribe(&provider, |_, _, _: &Chosen, cx| cx.notify())
            .detach();
        let mut page = Self {
            way,
            now: None,
            provider,
            address: cx.new(|cx| TextInput::new("https://api.example.com/v1", cx)),
            key: cx.new(|cx| TextInput::new("", cx).hidden()),
            adding: false,
        };
        page.look(cx);
        page
    }

    fn look(&mut self, cx: &mut Context<'_, Self>) {
        let door = self.way.door.clone();
        work(
            cx,
            move || door.page::<desk::Models>("/assistant/models", false),
            |page, answer, cx| match answer {
                Ok(now) => page.set(now, cx),
                Err(why) => page.way.trouble(why, cx),
            },
        );
    }

    fn set(&mut self, now: desk::Models, cx: &mut Context<'_, Self>) {
        self.provider
            .update(cx, |select, _| select.set(now.providers.clone(), None));
        self.now = Some(now);
    }

    fn add(&mut self, cx: &mut Context<'_, Self>) {
        if self.adding {
            return;
        }
        self.adding = true;
        cx.notify();
        let door = self.way.door.clone();
        let provider = self.provider.read(cx).value().to_owned();
        let address = self.address.read(cx).text().trim().to_owned();
        let key = self.key.update(cx, TextInput::take);
        work(
            cx,
            move || {
                let fields = [
                    ("provider", provider.as_str()),
                    ("address", &address),
                    ("key", key.trim()),
                ];
                door.post::<desk::Models>("/assistant/models", &fields)
            },
            |page, answer, cx| {
                page.adding = false;
                match answer {
                    Ok(Answer::Go(to)) => page.way.follow(&to, cx),
                    Ok(Answer::Page(now)) => page.set(now, cx),
                    Err(why) => page.way.trouble(why, cx),
                }
            },
        );
    }

    fn remove(&mut self, id: &str, cx: &mut Context<'_, Self>) {
        let (door, path) = (
            self.way.door.clone(),
            format!("/assistant/models/{id}/remove"),
        );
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

impl Render for Models {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let Some(now) = &self.now else {
            return scrolling("models").child(soft("Looking for models", &look));
        };
        let provider = self.provider.read(cx).value().to_owned();
        let rows = now.models.iter().enumerate().map(|(at, model)| {
            let (choose, remove) = (model.id.clone(), model.id.clone());
            let key = if model.has_key { ", with a key" } else { "" };
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(18.))
                .py(px(12.))
                .when(at > 0, |d| d.border_t_1().border_color(look.rule))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(model.name.clone()),
                        )
                        .child(soft(format!("{}{key}", model.address), &look).truncate()),
                )
                .child(
                    button(
                        format!("choose-{at}"),
                        if model.model.is_empty() {
                            "Choose a model"
                        } else {
                            "Change model"
                        },
                        Kind::Plain,
                        &look,
                    )
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.way.go(Place::Offers(choose.clone()), cx);
                    })),
                )
                .child(
                    button(format!("remove-{at}"), "Remove", Kind::Danger, &look)
                        .on_click(cx.listener(move |page, _, _, cx| page.remove(&remove, cx))),
                )
        });
        scrolling("models").child(
            div()
                .max_w(px(680.))
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(title("Models"))
                .when(!now.models.is_empty(), |d| {
                    d.child(panel(&look).children(rows))
                })
                .child(heading("Add a model"))
                .children(
                    now.error
                        .clone()
                        .map(|why| div().text_color(look.bad).child(why)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child(div().font_weight(FontWeight::MEDIUM).child("Provider"))
                        .child(self.provider.clone()),
                )
                .when(provider == "other", |d| {
                    d.child(field("Address", &self.address, &look))
                })
                .when(provider != "here", |d| {
                    d.child(field("API key", &self.key, &look)).child(soft(
                        "Your conversations, with everything the commands in them print, are sent to this provider.",
                        &look,
                    ))
                })
                .child(
                    div().flex().child(
                        button(
                            "add",
                            if self.adding { "Looking" } else { "Continue" },
                            Kind::Main,
                            &look,
                        )
                        .on_click(cx.listener(|page, _, _, cx| page.add(cx))),
                    ),
                ),
        )
    }
}

pub struct Offers {
    way: Way,
    id: String,
    now: Option<desk::Offers>,
    offer: Entity<Select>,
}

impl Offers {
    pub fn new(way: Way, id: String, cx: &mut Context<'_, Self>) -> Self {
        let (door, path) = (way.door.clone(), format!("/assistant/models/{id}"));
        work(
            cx,
            move || door.page::<desk::Offers>(&path, false),
            |page: &mut Self, answer, cx| match answer {
                Ok(now) => {
                    page.offer.update(cx, |select, _| {
                        select.set(now.offers.clone(), Some(&now.chosen));
                    });
                    page.now = Some(now);
                }
                Err(why) => page.way.trouble(why, cx),
            },
        );
        Self {
            way,
            id,
            now: None,
            offer: cx.new(|_| Select::new(Vec::new())),
        }
    }

    fn choose(&mut self, cx: &mut Context<'_, Self>) {
        let (door, path) = (
            self.way.door.clone(),
            format!("/assistant/models/{}", self.id),
        );
        let model = self.offer.read(cx).value().to_owned();
        work(
            cx,
            move || door.act(&path, &[("model", &model)]),
            |page, done, cx| match done {
                Ok(to) => page.way.follow(&to, cx),
                Err(why) => page.way.trouble(why, cx),
            },
        );
    }
}

impl Render for Offers {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let Some(now) = &self.now else {
            return scrolling("offers").child(soft("Asking which models there are", &look));
        };
        scrolling("offers").child(
            div()
                .max_w(px(620.))
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(title("Choose a model"))
                .child(soft(
                    format!(
                        "{} models at {} can work with the assistant.",
                        now.offers.len(),
                        now.host
                    ),
                    &look,
                ))
                .child(self.offer.clone())
                .child(
                    div().flex().child(
                        button("use", "Use this model", Kind::Main, &look)
                            .on_click(cx.listener(|page, _, _, cx| page.choose(cx))),
                    ),
                ),
        )
    }
}

// ------------------------------------------------------------- setup files

pub struct Add {
    way: Way,
    now: Option<desk::Add>,
    making: bool,
    saved: Option<PathBuf>,
}

impl Add {
    pub fn new(way: Way, cx: &mut Context<'_, Self>) -> Self {
        let door = way.door.clone();
        work(
            cx,
            move || door.page::<desk::Add>("/add", false),
            |page: &mut Self, answer, cx| match answer {
                Ok(now) => page.now = Some(now),
                Err(why) => page.way.trouble(why, cx),
            },
        );
        Self {
            way,
            now: None,
            making: false,
            saved: None,
        }
    }

    fn make(&mut self, system: &'static str, cx: &mut Context<'_, Self>) {
        if std::mem::replace(&mut self.making, true) {
            return;
        }
        cx.notify();
        let door = self.way.door.clone();
        work(
            cx,
            move || {
                let (name, bytes) = door.file(&format!("/add/{system}"))?;
                let folder = crate::folders::downloads()
                    .or_else(crate::folders::home)
                    .ok_or("There is no folder for downloads.")?;
                let path = folder.join(safe_name(&name));
                std::fs::write(&path, bytes)
                    .map(|()| path)
                    .map_err(|err| format!("The file cannot be saved: {err}"))
            },
            |page, saved, cx| {
                page.making = false;
                match saved {
                    Ok(path) => page.saved = Some(path),
                    Err(why) => page.way.trouble(why, cx),
                }
            },
        );
    }
}

impl Render for Add {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let Some(now) = &self.now else {
            return scrolling("add").child(soft("Opening", &look));
        };
        let saved = self.saved.clone().map(|path| {
            let words = format!("Saved as {}", path.display());
            panel(&look)
                .flex()
                .items_center()
                .gap(px(14.))
                .p(px(14.))
                .child(div().flex_1().min_w_0().child(words))
                .child(
                    link("show", "Show it", &look).on_click(move |_, _, cx| cx.reveal_path(&path)),
                )
        });
        scrolling("add").child(
            div()
                .max_w(px(680.))
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(title("Add a computer"))
                .child(heading("Somebody needs help now"))
                .child(soft(
                    "They download the Spawn client from the website, open it and read you the code. Type it in under Computers.",
                    &look,
                ))
                .child(
                    div().flex().child(
                        link("site", "musondaalexander.github.io/spawn", &look).on_click(
                            |_, _, cx| {
                                cx.open_url("https://musondaalexander.github.io/spawn/#client");
                            },
                        ),
                    ),
                )
                .child(heading("With your own setup file"))
                .child(soft(
                    "A computer set up with it asks to join you by itself, and waits until you connect it. The file works for 30 days, on up to 100 computers.",
                    &look,
                ))
                .when(!now.windows && !now.linux, |d| {
                    d.child(soft(
                        "This copy of Spawn Control was built without the files for that.",
                        &look,
                    ))
                })
                .child(
                    div()
                        .flex()
                        .gap(px(10.))
                        .when(now.windows, |d| {
                            d.child(
                                button("windows", "For Windows", Kind::Main, &look).on_click(
                                    cx.listener(|page, _, _, cx| page.make("windows", cx)),
                                ),
                            )
                        })
                        .when(now.linux, |d| {
                            d.child(
                                button("linux", "For Linux", Kind::Plain, &look)
                                    .on_click(cx.listener(|page, _, _, cx| page.make("linux", cx))),
                            )
                        }),
                )
                .when(self.making, |d| d.child(soft("Making the file", &look)))
                .children(saved),
        )
    }
}

// --------------------------------------------------------------- the server

pub struct Server {
    way: Way,
    now: Option<desk::Server>,
    number: Entity<TextInput>,
    leaving: bool,
}

impl Server {
    pub fn new(way: Way, cx: &mut Context<'_, Self>) -> Self {
        let mut page = Self {
            way,
            now: None,
            number: cx.new(|cx| TextInput::new("0000 0000 0000 0000 0000", cx)),
            leaving: false,
        };
        page.look(false, cx);
        every(cx, Duration::from_secs(2), |page, cx| page.look(true, cx));
        page
    }

    fn look(&mut self, quiet: bool, cx: &mut Context<'_, Self>) {
        let door = self.way.door.clone();
        work(
            cx,
            move || door.page::<desk::Server>("/server", quiet),
            move |page, answer, cx| match answer {
                Ok(now) => {
                    // What was wrong with a number stays until the next one.
                    let wrong = page.now.take().and_then(|before| before.error);
                    page.now = Some(desk::Server {
                        error: now.error.clone().or(wrong.filter(|_| quiet)),
                        ..now
                    });
                }
                Err(why) if !quiet => page.way.trouble(why, cx),
                Err(_) => {}
            },
        );
    }

    fn join(&mut self, cx: &mut Context<'_, Self>) {
        let door = self.way.door.clone();
        let number = self.number.read(cx).text().to_owned();
        work(
            cx,
            move || door.post::<desk::Server>("/server/join", &[("number", &number)]),
            |page, answer, cx| match answer {
                Ok(Answer::Go(_)) => page.look(false, cx),
                Ok(Answer::Page(now)) => page.now = Some(now),
                Err(why) => page.way.trouble(why, cx),
            },
        );
    }

    fn leave(&mut self, cx: &mut Context<'_, Self>) {
        self.leaving = false;
        let door = self.way.door.clone();
        work(
            cx,
            move || door.act("/server/leave", &[]),
            |page, done, cx| match done {
                Ok(_) => page.look(false, cx),
                Err(why) => page.way.trouble(why, cx),
            },
        );
    }

    fn open(&mut self, cx: &mut Context<'_, Self>) {
        let door = self.way.door.clone();
        work(
            cx,
            move || Door::of_server(&door.act("/server/open", &[])?),
            |page, opened, cx| match opened {
                Ok(door) => page.way.enter_server(door, cx),
                Err(why) => page.way.trouble(why, cx),
            },
        );
    }
}

impl Render for Server {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let Some(now) = &self.now else {
            return scrolling("joined").child(soft("Opening", &look));
        };
        let page = div().max_w(px(680.)).flex().flex_col().gap(px(18.));
        let Some(joined) = &now.joined else {
            return scrolling("joined").child(
                page.child(title("Join a server"))
                    .child(soft(
                        "A server keeps one list of computers and one history for a team. Type its twenty-digit number. Somebody there approves you.",
                        &look,
                    ))
                    .child(field("The server’s number", &self.number, &look))
                    .children(
                        now.error
                            .clone()
                            .map(|why| div().text_color(look.bad).child(why)),
                    )
                    .child(
                        div().flex().child(
                            button("join", "Join", Kind::Main, &look)
                                .on_click(cx.listener(|page, _, _, cx| page.join(cx))),
                        ),
                    ),
            );
        };
        scrolling("joined").child(
            page.child(title(joined.heading.clone()))
                .child(state(&joined.state, &look))
                .child(soft(joined.detail.clone(), &look))
                .child(soft(format!("Its number: {}", joined.number), &look))
                .child(soft(
                    format!("The code of this controller: {}", joined.code),
                    &look,
                ))
                .child(
                    div()
                        .flex()
                        .gap(px(10.))
                        .when(joined.can_open, |d| {
                            d.child(
                                button("open", "Open its computers", Kind::Main, &look)
                                    .on_click(cx.listener(|page, _, _, cx| page.open(cx))),
                            )
                        })
                        .child(
                            button(
                                "leave",
                                if self.leaving { "Stay" } else { "Leave" },
                                Kind::Plain,
                                &look,
                            )
                            .on_click(cx.listener(|page, _, _, cx| {
                                page.leaving = !page.leaving;
                                cx.notify();
                            })),
                        )
                        .when(self.leaving, |d| {
                            d.child(
                                button("leave-now", "Leave this server", Kind::Danger, &look)
                                    .on_click(cx.listener(|page, _, _, cx| page.leave(cx))),
                            )
                        }),
                ),
        )
    }
}

// --------------------------------------------------------- its controllers

pub struct Controllers {
    way: Way,
    now: Option<desk::Controllers>,
    /// The one to be removed, and why.
    removing: Option<String>,
    reason: Entity<TextInput>,
}

impl Controllers {
    pub fn new(way: Way, cx: &mut Context<'_, Self>) -> Self {
        let mut page = Self {
            way,
            now: None,
            removing: None,
            reason: cx.new(|cx| TextInput::new("For example: left the team", cx)),
        };
        page.look(false, cx);
        every(cx, Duration::from_secs(4), |page, cx| page.look(true, cx));
        page
    }

    fn look(&mut self, quiet: bool, cx: &mut Context<'_, Self>) {
        let door = self.way.door.clone();
        work(
            cx,
            move || door.page::<desk::Controllers>("/controllers", quiet),
            move |page, answer, cx| match answer {
                Ok(now) => page.now = Some(now),
                Err(why) if !quiet => page.way.trouble(why, cx),
                Err(_) => {}
            },
        );
    }

    fn act(&mut self, id: &str, what: &str, reason: Option<String>, cx: &mut Context<'_, Self>) {
        self.removing = None;
        let (door, path) = (self.way.door.clone(), format!("/controllers/{id}/{what}"));
        work(
            cx,
            move || match &reason {
                Some(reason) => door.act(&path, &[("reason", reason)]),
                None => door.act(&path, &[]),
            },
            |page, done, cx| match done {
                Ok(_) => page.look(false, cx),
                Err(why) => page.way.trouble(why, cx),
            },
        );
    }
}

impl Render for Controllers {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let Some(now) = &self.now else {
            return scrolling("controllers").child(soft("Opening", &look));
        };
        let list = |name: &'static str,
                    all: &[desk::Controller],
                    approve: bool,
                    remove: bool,
                    cx: &mut Context<'_, Self>| {
            let rows = all.iter().enumerate().map(|(at, one)| {
                let (yes, no) = (one.id.clone(), one.id.clone());
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(18.))
                    .py(px(12.))
                    .when(at > 0, |d| d.border_t_1().border_color(look.rule))
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(one.code.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(format!("{} on {}", one.who, one.machine)),
                            )
                            .child(soft(format!("asked {}", one.since), &look)),
                    )
                    .when(approve, |d| {
                        d.child(
                            button(format!("{name}-yes-{at}"), "Approve", Kind::Main, &look)
                                .on_click(cx.listener(move |page, _, _, cx| {
                                    page.act(&yes, "approve", None, cx);
                                })),
                        )
                    })
                    .when(remove, |d| {
                        d.child(
                            button(format!("{name}-no-{at}"), "Remove", Kind::Plain, &look)
                                .on_click(cx.listener(move |page, _, _, cx| {
                                    page.removing = Some(no.clone());
                                    cx.notify();
                                })),
                        )
                    })
            });
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(heading(name))
                .child(panel(&look).children(rows))
        };
        scrolling("controllers").child(
            div()
                .max_w(px(760.))
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(title("Controllers"))
                .child(soft("This server’s number, for those who join it:", &look))
                .child(
                    div()
                        .text_size(px(30.))
                        .line_height(px(38.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(now.number.clone()),
                )
                .child(soft(
                    "Everyone you approve can run any command on every computer that joined. Approve only people you trust with all of them.",
                    &look,
                ))
                .when(!now.waiting.is_empty(), |d| {
                    d.child(list("Waiting for you", &now.waiting, true, true, cx))
                })
                .when(!now.approved.is_empty(), |d| {
                    d.child(list("Approved", &now.approved, false, true, cx))
                })
                .when(!now.removed.is_empty(), |d| {
                    d.child(list("Removed", &now.removed, true, false, cx))
                })
                .when_some(self.removing.clone(), |d, id| {
                    d.child(
                        panel(&look)
                            .p(px(18.))
                            .flex()
                            .flex_col()
                            .items_start()
                            .gap(px(12.))
                            .child(field("Why are you removing it?", &self.reason, &look).w_full())
                            .child(
                                button("remove-now", "Remove", Kind::Danger, &look).on_click(
                                    cx.listener(move |page, _, _, cx| {
                                        let why = page.reason.read(cx).text().trim().to_owned();
                                        if !why.is_empty() {
                                            page.act(&id, "remove", Some(why), cx);
                                        }
                                    }),
                                ),
                            ),
                    )
                }),
        )
    }
}

// ---------------------------------------------------------------- updates

pub struct Update {
    way: Way,
    now: Option<desk::Update>,
}

impl Update {
    pub fn new(way: Way, cx: &mut Context<'_, Self>) -> Self {
        let mut page = Self { way, now: None };
        page.look(false, cx);
        every(cx, Duration::from_secs(2), |page, cx| page.look(true, cx));
        page
    }

    fn look(&mut self, quiet: bool, cx: &mut Context<'_, Self>) {
        let door = self.way.door.clone();
        work(
            cx,
            move || door.page::<desk::Update>("/update", quiet),
            move |page, answer, cx| match answer {
                Ok(now) => page.now = Some(now),
                Err(why) if !quiet => page.way.trouble(why, cx),
                // While it is installed, nothing answers for a moment.
                Err(_) => {}
            },
        );
    }

    fn act(&mut self, path: &'static str, cx: &mut Context<'_, Self>) {
        let door = self.way.door.clone();
        work(
            cx,
            move || door.act(path, &[]),
            |page, done, cx| match done {
                Ok(_) => page.look(false, cx),
                Err(why) => page.way.trouble(why, cx),
            },
        );
    }
}

impl Render for Update {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let Some(now) = &self.now else {
            return scrolling("update").child(soft("Opening", &look));
        };
        let words = match (&now.version, now.working) {
            (_, true) => "It is being installed. Spawn restarts in a moment.".to_owned(),
            (Some(version), _) => format!("Version {version} is there."),
            (None, _) => "This is the newest version.".to_owned(),
        };
        let notes = now.notes.clone().map(|notes| {
            div().flex().child(
                link("notes", "What is new in it", &look)
                    .on_click(move |_, _, cx| cx.open_url(&notes)),
            )
        });
        scrolling("update").child(
            div()
                .max_w(px(620.))
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(title("Update Spawn"))
                .child(soft(format!("You have version {}.", now.installed), &look))
                .child(words)
                .children(notes)
                .children(
                    now.problem
                        .clone()
                        .map(|why| div().text_color(look.bad).child(why)),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(10.))
                        .when(now.version.is_some() && !now.working, |d| {
                            d.child(
                                button("install", "Update now", Kind::Main, &look).on_click(
                                    cx.listener(|page, _, _, cx| page.act("/update", cx)),
                                ),
                            )
                        })
                        .when(!now.working, |d| {
                            d.child(button("look", "Look again", Kind::Plain, &look).on_click(
                                cx.listener(|page, _, _, cx| page.act("/update/look", cx)),
                            ))
                        }),
                ),
        )
    }
}
