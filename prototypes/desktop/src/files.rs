//! Two computers side by side: this one on the left, the other one on the
//! right. Files and folders are dragged from one to the other.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use gpui::{
    App, Context, Div, ExternalPaths, FontWeight, Point, Render, SharedString, Stateful, Window,
    div, prelude::*, px,
};
use spawn_api::desk;

use crate::{
    Place, Way,
    look::{Kind, Look, button, icon, link, panel, size, soft, title, work},
    transfers::{Arrived, There},
};

/// A file or folder of this computer.
#[derive(Debug, Clone)]
struct Here {
    name: String,
    path: PathBuf,
    folder: bool,
    detail: String,
}

/// What is being dragged, and from which side.
#[derive(Debug, Clone)]
enum Dragged {
    Here(Vec<PathBuf>),
    There(Vec<There>),
}

impl Dragged {
    fn words(&self) -> String {
        let (count, first) = match self {
            Self::Here(paths) => (
                paths.len(),
                paths
                    .first()
                    .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned())),
            ),
            Self::There(items) => (items.len(), items.first().map(|item| item.name.clone())),
        };
        match (count, first) {
            (1, Some(name)) => name,
            (count, _) => format!("{count} things"),
        }
    }
}

/// What follows the pointer while dragging.
struct Ghost(SharedString);

impl Render for Ghost {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        div()
            .px(px(12.))
            .py(px(6.))
            .rounded(px(10.))
            .bg(look.action)
            .text_color(look.action_ink)
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .shadow_lg()
            .child(self.0.clone())
    }
}

/// A folder of this computer: where it is, and what is in it.
struct Folder {
    path: PathBuf,
    rows: Vec<Here>,
    error: Option<String>,
}

pub struct Files {
    way: Way,
    id: String,
    here: Folder,
    there: Option<desk::Files>,
    /// Chosen rows of each side, by their place in the list.
    picked_here: BTreeSet<usize>,
    picked_there: BTreeSet<usize>,
    asking: bool,
}

/// Places of this computer to start from.
fn places() -> Vec<(String, PathBuf)> {
    let known = [
        ("Desktop", dirs::desktop_dir()),
        ("Documents", dirs::document_dir()),
        ("Downloads", dirs::download_dir()),
        ("Home", dirs::home_dir()),
    ];
    let mut places: Vec<(String, PathBuf)> = known
        .into_iter()
        .filter_map(|(name, path)| Some((name.to_owned(), path?)))
        .collect();
    #[cfg(windows)]
    {
        // SAFETY: takes nothing and gives one bit for each letter.
        let letters = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
        for (at, letter) in ('A'..='Z').enumerate() {
            if letters & (1 << at) != 0 {
                let drive = format!("{letter}:\\");
                places.push((drive.clone(), drive.into()));
            }
        }
    }
    #[cfg(not(windows))]
    places.push(("/".to_owned(), "/".into()));
    places
}

/// How long ago, in its largest unit.
fn age(at: SystemTime) -> String {
    let seconds = at.elapsed().map_or(0, |since| since.as_secs());
    let (count, unit) = match seconds {
        0..60 => return "just now".to_owned(),
        60..3600 => (seconds / 60, "minute"),
        3600..86_400 => (seconds / 3600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

#[cfg(windows)]
fn is_hidden(about: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
    about.file_attributes() & HIDDEN_OR_SYSTEM != 0
}

#[cfg(not(windows))]
fn is_hidden(_: &fs::Metadata) -> bool {
    false
}

fn read(path: PathBuf) -> Folder {
    let list = match fs::read_dir(&path) {
        Ok(list) => list,
        Err(err) => {
            return Folder {
                path,
                rows: Vec::new(),
                error: Some(format!("This folder cannot be opened: {err}")),
            };
        }
    };
    let mut rows: Vec<Here> = list
        .flatten()
        .filter_map(|entry| {
            let about = entry.metadata().ok()?;
            if is_hidden(&about) || entry.file_name().to_string_lossy().starts_with('.') {
                return None;
            }
            let changed = about.modified().ok().map(age);
            let bytes = (!about.is_dir()).then(|| size(about.len()));
            Some(Here {
                name: entry.file_name().to_string_lossy().into_owned(),
                path: entry.path(),
                folder: about.is_dir(),
                detail: bytes
                    .into_iter()
                    .chain(changed)
                    .collect::<Vec<_>>()
                    .join(", "),
            })
        })
        .collect();
    rows.sort_by_cached_key(|row| (!row.folder, row.name.to_lowercase()));
    Folder {
        path,
        rows,
        error: None,
    }
}

impl Files {
    pub fn new(way: Way, id: String, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&way.transfers, |page, _, _: &Arrived, cx| {
            page.look_here(page.here.path.clone(), cx);
            let folder = page.there.as_ref().map(|there| there.folder.clone());
            page.look_there(folder, cx);
        })
        .detach();
        // Another folder to start in, for trying this.
        let start = std::env::var_os("SPAWN_FOLDER")
            .map(PathBuf::from)
            .or_else(dirs::download_dir)
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("/"));
        let mut page = Self {
            way,
            id,
            here: Folder {
                path: start.clone(),
                rows: Vec::new(),
                error: None,
            },
            there: None,
            picked_here: BTreeSet::new(),
            picked_there: BTreeSet::new(),
            asking: false,
        };
        page.look_here(start, cx);
        page.look_there(None, cx);
        page
    }

    fn look_here(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        work(
            cx,
            move || read(path),
            |page, folder, _| {
                // What was chosen stays so while it is the same folder.
                if folder.path != page.here.path {
                    page.picked_here.clear();
                }
                page.picked_here.retain(|at| *at < folder.rows.len());
                page.here = folder;
            },
        );
    }

    /// Opens a folder there (percent-encoded), or the shared one.
    fn look_there(&mut self, folder: Option<String>, cx: &mut Context<Self>) {
        self.asking = true;
        let door = self.way.door.clone();
        let path = folder.map_or_else(
            || format!("/computers/{}/files", self.id),
            |folder| format!("/computers/{}/files?folder={folder}", self.id),
        );
        work(
            cx,
            move || door.page::<desk::Files>(&path, false),
            |page, answer, cx| {
                page.asking = false;
                match answer {
                    Ok(mut there) => {
                        // Files that are still on their way.
                        there.rows.retain(|row| !row.name.ends_with(".spawn-part"));
                        if let Some(why) = &there.error {
                            page.way.trouble(why.clone(), cx);
                            return;
                        }
                        page.picked_there.clear();
                        page.there = Some(there);
                    }
                    Err(why) => page.way.trouble(why, cx),
                }
            },
        );
    }

    /// Sends files of this computer into a folder there; the open one if
    /// none is named.
    fn send(&mut self, paths: Vec<PathBuf>, folder: Option<String>, cx: &mut Context<Self>) {
        let Some(there) = &self.there else { return };
        let folder = folder.unwrap_or_else(|| there.folder.clone());
        let (door, id, name) = (self.way.door.clone(), self.id.clone(), there.name.clone());
        self.way.transfers.update(cx, |transfers, cx| {
            transfers.send(&door, &id, &name, &folder, paths, cx);
        });
    }

    /// Fetches files of the other computer into a folder here.
    fn fetch(&mut self, items: Vec<There>, into: &Path, cx: &mut Context<Self>) {
        let Some(there) = &self.there else { return };
        let (door, id, name) = (self.way.door.clone(), self.id.clone(), there.name.clone());
        self.way.transfers.update(cx, |transfers, cx| {
            transfers.fetch(&door, &id, &name, items, into, cx);
        });
    }

    fn chosen_here(&self) -> Vec<PathBuf> {
        self.picked_here
            .iter()
            .filter_map(|at| Some(self.here.rows.get(*at)?.path.clone()))
            .collect()
    }

    fn chosen_there(&self) -> Vec<There> {
        self.picked_there
            .iter()
            .filter_map(|at| self.there.as_ref()?.rows.get(*at).map(item))
            .collect()
    }

    /// One row, on either side.
    fn row(
        &self,
        ours: bool,
        at: usize,
        (name, detail, folder): (&str, &str, bool),
        look: &Look,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let picked = if ours {
            &self.picked_here
        } else {
            &self.picked_there
        };
        let here = picked.contains(&at);
        // Dragging one that is chosen takes all that are.
        let dragged = match (ours, here) {
            (true, true) => Dragged::Here(self.chosen_here()),
            (true, false) => Dragged::Here(vec![self.here.rows[at].path.clone()]),
            (false, true) => Dragged::There(self.chosen_there()),
            (false, false) => Dragged::There(
                self.there
                    .iter()
                    .filter_map(|there| there.rows.get(at).map(item))
                    .collect(),
            ),
        };
        div()
            .id((if ours { "here" } else { "there" }, at))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .h(px(34.))
            .rounded(px(8.))
            .when(here, |d| d.bg(look.sunk))
            .hover(|s| s.bg(look.sunk))
            .child(icon(if folder { "folder" } else { "file" }, look.soft))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(folder, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(name.to_owned()),
            )
            .child(
                soft(detail.to_owned(), look)
                    .flex_none()
                    .max_w(px(190.))
                    .truncate()
                    .text_size(px(12.5)),
            )
            .on_click(cx.listener(move |page, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() > 1 {
                    page.enter(ours, at, cx);
                    return;
                }
                let picked = if ours {
                    &mut page.picked_here
                } else {
                    &mut page.picked_there
                };
                let many = event.modifiers();
                if many.shift
                    && let Some(first) = picked.first().copied()
                {
                    *picked = (first.min(at)..=first.max(at)).collect();
                } else if many.control || many.platform {
                    if !picked.remove(&at) {
                        picked.insert(at);
                    }
                } else {
                    *picked = BTreeSet::from([at]);
                }
                cx.notify();
            }))
            .on_drag(dragged, |dragged, _: Point<_>, _, cx: &mut App| {
                let words = dragged.words().into();
                cx.new(|_| Ghost(words))
            })
    }

    /// Opens a folder that was clicked twice. A file is moved across.
    fn enter(&mut self, ours: bool, at: usize, cx: &mut Context<Self>) {
        if ours {
            let Some(row) = self.here.rows.get(at).cloned() else {
                return;
            };
            if row.folder {
                self.look_here(row.path, cx);
            } else {
                self.send(vec![row.path], None, cx);
            }
        } else if let Some(row) = self.there.as_ref().and_then(|there| there.rows.get(at)) {
            let row = item(row);
            if row.folder {
                self.look_there(Some(row.path), cx);
            } else {
                let into = self.here.path.clone();
                self.fetch(vec![row], &into, cx);
            }
        }
    }

    fn pane(
        name: String,
        path: String,
        places: Vec<Stateful<Div>>,
        up: Stateful<Div>,
        fresh: Stateful<Div>,
        look: &Look,
    ) -> Div {
        panel(look)
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(px(8.))
                    .p(px(14.))
                    .border_b_1()
                    .border_color(look.rule)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name),
                            )
                            .child(up)
                            .child(fresh),
                    )
                    .child(div().flex().flex_wrap().gap(px(5.)).children(places))
                    .child(soft(path, look).text_size(px(12.5)).truncate()),
            )
    }

    fn place(id: String, name: String, here: bool, look: &Look) -> Stateful<Div> {
        div()
            .id(gpui::ElementId::Name(id.into()))
            .px(px(10.))
            .py(px(2.))
            .rounded_full()
            .text_size(px(12.5))
            .cursor_pointer()
            .text_color(if here { look.ink } else { look.soft })
            .when(here, |d| d.bg(look.sunk).font_weight(FontWeight::MEDIUM))
            .hover(|s| s.bg(look.sunk))
            .child(name)
    }

    fn tool(id: &'static str, name: &'static str, look: &Look) -> Stateful<Div> {
        div()
            .id(id)
            .size(px(28.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .hover(|s| s.bg(look.sunk))
            .child(icon(name, look.soft))
    }

    fn here(&self, look: &Look, cx: &mut Context<Self>) -> Div {
        let places = places()
            .into_iter()
            .enumerate()
            .map(|(at, (name, path))| {
                let here = self.here.path == path;
                Self::place(format!("place-here-{at}"), name, here, look)
                    .on_click(cx.listener(move |page, _, _, cx| page.look_here(path.clone(), cx)))
            })
            .collect();
        let up = Self::tool("up-here", "up", look).on_click(cx.listener(|page, _, _, cx| {
            if let Some(parent) = page.here.path.parent() {
                page.look_here(parent.to_owned(), cx);
            }
        }));
        let fresh = Self::tool("fresh-here", "fresh", look)
            .on_click(cx.listener(|page, _, _, cx| page.look_here(page.here.path.clone(), cx)));
        let rows: Vec<Stateful<Div>> = self
            .here
            .rows
            .iter()
            .enumerate()
            .map(|(at, row)| {
                let into = row.path.clone();
                let line = self.row(true, at, (&row.name, &row.detail, row.folder), look, cx);
                if !row.folder {
                    return line;
                }
                let (ink, sunk) = (look.ink, look.sunk);
                line.drag_over::<Dragged>(move |style, dragged, _, _| match dragged {
                    Dragged::There(_) => style.bg(sunk).border_1().border_color(ink),
                    Dragged::Here(_) => style,
                })
                .on_drop(cx.listener(move |page, dragged: &Dragged, _, cx| {
                    if let Dragged::There(items) = dragged {
                        cx.stop_propagation();
                        page.fetch(items.clone(), &into, cx);
                    }
                }))
            })
            .collect();
        let nothing = self.here.error.clone().or_else(|| {
            rows.is_empty()
                .then(|| "There is nothing in this folder.".to_owned())
        });
        let ink = look.ink;
        Self::pane(
            "This computer".to_owned(),
            self.here.path.display().to_string(),
            places,
            up,
            fresh,
            look,
        )
        .child(
            div()
                .id("list-here")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(6.))
                .border_1()
                .border_color(look.paper)
                .drag_over::<Dragged>(move |style, dragged, _, _| match dragged {
                    Dragged::There(_) => style.border_color(ink),
                    Dragged::Here(_) => style,
                })
                .on_drop(cx.listener(|page, dragged: &Dragged, _, cx| {
                    if let Dragged::There(items) = dragged {
                        let into = page.here.path.clone();
                        page.fetch(items.clone(), &into, cx);
                    }
                }))
                .children(rows)
                .children(nothing.map(|words| soft(words, look).p(px(12.)))),
        )
    }

    fn there(&self, look: &Look, cx: &mut Context<Self>) -> Div {
        let Some(there) = &self.there else {
            return panel(look)
                .flex_1()
                .h_full()
                .p(px(18.))
                .child(soft("Opening its files", look));
        };
        let shared = Self::place(
            "place-shared".to_owned(),
            "Spawn Files".to_owned(),
            there.shared,
            look,
        )
        .on_click(cx.listener(|page, _, _, cx| page.look_there(None, cx)));
        let places = std::iter::once(shared)
            .chain(there.places.iter().enumerate().map(|(at, place)| {
                let path = place.path.clone();
                Self::place(
                    format!("place-there-{at}"),
                    place.name.clone(),
                    place.here,
                    look,
                )
                .on_click(
                    cx.listener(move |page, _, _, cx| page.look_there(Some(path.clone()), cx)),
                )
            }))
            .collect();
        let parent = there.parent.clone();
        let up = Self::tool("up-there", "up", look).on_click(cx.listener(move |page, _, _, cx| {
            if parent.is_some() {
                page.look_there(parent.clone(), cx);
            }
        }));
        let fresh =
            Self::tool("fresh-there", "fresh", look).on_click(cx.listener(|page, _, _, cx| {
                let folder = page.there.as_ref().map(|there| there.folder.clone());
                page.look_there(folder, cx);
            }));
        let rows: Vec<Stateful<Div>> = there
            .rows
            .iter()
            .enumerate()
            .map(|(at, row)| {
                let line = self.row(false, at, (&row.name, &row.detail, row.folder), look, cx);
                if !row.folder {
                    return line;
                }
                let (into, outside) = (row.path.clone(), row.path.clone());
                let (ink, sunk) = (look.ink, look.sunk);
                line.drag_over::<Dragged>(move |style, dragged, _, _| match dragged {
                    Dragged::Here(_) => style.bg(sunk).border_1().border_color(ink),
                    Dragged::There(_) => style,
                })
                .drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style.bg(sunk).border_1().border_color(ink)
                })
                .on_drop(cx.listener(move |page, dragged: &Dragged, _, cx| {
                    if let Dragged::Here(paths) = dragged {
                        cx.stop_propagation();
                        page.send(paths.clone(), Some(into.clone()), cx);
                    }
                }))
                .on_drop(cx.listener(
                    move |page, paths: &ExternalPaths, _, cx| {
                        cx.stop_propagation();
                        page.send(paths.paths().to_vec(), Some(outside.clone()), cx);
                    },
                ))
            })
            .collect();
        let nothing = rows.is_empty().then(|| {
            if there.shared {
                "Nothing here yet. What you send lands here, and so does what the person there drops on their Spawn window."
            } else {
                "There is nothing in this folder."
            }
        });
        let ink = look.ink;
        Self::pane(
            there.name.clone(),
            there.path.clone(),
            places,
            up,
            fresh,
            look,
        )
        .child(
            div()
                .id("list-there")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(6.))
                .border_1()
                .border_color(look.paper)
                .drag_over::<Dragged>(move |style, dragged, _, _| match dragged {
                    Dragged::Here(_) => style.border_color(ink),
                    Dragged::There(_) => style,
                })
                .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_color(ink))
                .on_drop(cx.listener(|page, dragged: &Dragged, _, cx| {
                    if let Dragged::Here(paths) = dragged {
                        page.send(paths.clone(), None, cx);
                    }
                }))
                .on_drop(cx.listener(|page, paths: &ExternalPaths, _, cx| {
                    page.send(paths.paths().to_vec(), None, cx);
                }))
                .children(rows)
                .children(nothing.map(|words| soft(words, look).p(px(12.))))
                .when(there.more, |d| {
                    d.child(soft("There is more in this folder than is listed.", look).p(px(12.)))
                }),
        )
    }
}

fn item(row: &desk::FileRow) -> There {
    There {
        name: row.name.clone(),
        path: row.path.clone(),
        folder: row.folder,
    }
}

impl Render for Files {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        let name = self
            .there
            .as_ref()
            .map_or_else(|| "the computer".to_owned(), |there| there.name.clone());
        let back = self.id.clone();
        let (sending, fetching) = (!self.picked_here.is_empty(), !self.picked_there.is_empty());
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(14.))
            .px(px(28.))
            .pb(px(18.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_end()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div().flex().child(
                                    link("back", format!("Back to {name}"), &look).on_click(
                                        cx.listener(move |page, _, _, cx| {
                                            page.way.go(Place::Computer(back.clone()), cx);
                                        }),
                                    ),
                                ),
                            )
                            .child(title("Files")),
                    )
                    .child(
                        soft(
                            "Drag between the two sides. Nothing is replaced, and every file is checked when it arrives.",
                            &look,
                        )
                        .text_size(px(13.)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(10.))
                    .child(self.here(&look, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .justify_center()
                            .gap(px(8.))
                            .child(
                                button(
                                    "send",
                                    "Send",
                                    if sending { Kind::Main } else { Kind::Plain },
                                    &look,
                                )
                                .justify_center()
                                .when(!sending, |d| d.opacity(0.5))
                                .child(icon("right", if sending { look.action_ink } else { look.ink }))
                                .on_click(cx.listener(|page, _, _, cx| {
                                    let paths = page.chosen_here();
                                    page.send(paths, None, cx);
                                })),
                            )
                            .child(
                                button(
                                    "fetch",
                                    "Fetch",
                                    if fetching { Kind::Main } else { Kind::Plain },
                                    &look,
                                )
                                .justify_center()
                                .when(!fetching, |d| d.opacity(0.5))
                                .child(icon("left", if fetching { look.action_ink } else { look.ink }))
                                .on_click(cx.listener(|page, _, _, cx| {
                                    let (items, into) =
                                        (page.chosen_there(), page.here.path.clone());
                                    page.fetch(items, &into, cx);
                                })),
                            ),
                    )
                    .child(self.there(&look, cx)),
            )
    }
}
