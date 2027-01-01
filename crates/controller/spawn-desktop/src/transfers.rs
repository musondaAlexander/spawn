//! Files on their way between this computer and others. They go on while
//! another page is open, and are listed at the bottom of the window.
//!
//! Names from the other computer are untrusted: a file always lands in the
//! folder that was chosen here, under a name this system can have, and never
//! in place of another one.

use std::{
    collections::VecDeque,
    fs, io,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use gpui::{Context, Window, div, prelude::*, px, relative};
use spawn_api::desk;

use crate::{
    door::{Pace, Shared, Trouble, percent},
    look::{Look, link, size, soft},
};

/// Files of one batch that travel at the same time.
const AT_ONCE: usize = 3;
/// Folders in folders: a loop of links must end somewhere.
const DEPTH: usize = 40;

/// Something on the other computer, as its list gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct There {
    pub name: String,
    /// Percent-encoded for a query.
    pub path: String,
    pub folder: bool,
}

/// How far one batch is. Written by its threads, read by the window.
#[derive(Default)]
struct Course {
    pace: Pace,
    bytes: AtomicU64,
    files: AtomicUsize,
    done: AtomicUsize,
    wrong: Mutex<Vec<(String, Trouble)>>,
    over: AtomicBool,
}

impl Course {
    fn wrong(&self, name: &str, why: Trouble) {
        self.wrong
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((name.to_owned(), why));
    }

    fn found(&self, bytes: u64) {
        self.files.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Does all of `jobs`, a few at a time.
    fn all<T: Send>(&self, jobs: Vec<T>, each: impl Fn(T) -> Result<(), (String, Trouble)> + Sync) {
        let jobs = Mutex::new(VecDeque::from(jobs));
        thread::scope(|scope| {
            for _ in 0..AT_ONCE {
                scope.spawn(|| {
                    while !self.pace.stopped() {
                        let next = jobs
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .pop_front();
                        let Some(job) = next else { return };
                        if let Err((name, why)) = each(job)
                            && !self.pace.stopped()
                        {
                            self.wrong(&name, why);
                        }
                        self.done.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        });
    }
}

struct Batch {
    name: String,
    to: String,
    course: Arc<Course>,
    since: Instant,
    /// Its end was told to whoever shows the folders.
    told: bool,
}

impl Batch {
    fn words(&self) -> (String, bool) {
        let course = &self.course;
        let files = course.files.load(Ordering::Relaxed);
        let done = course.done.load(Ordering::Relaxed);
        let sent = course.pace.done();
        let count = |n: usize| format!("{n} file{}", if n == 1 { "" } else { "s" });
        if !course.over.load(Ordering::Acquire) {
            let seconds = self.since.elapsed().as_secs_f64();
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss,
                reason = "a pace for people"
            )]
            let pace = if seconds > 1. {
                format!(", {} a second", size((sent as f64 / seconds) as u64))
            } else {
                String::new()
            };
            let which = if files > 1 {
                format!("{done} of {}, ", count(files))
            } else {
                String::new()
            };
            let whole = size(course.bytes.load(Ordering::Relaxed));
            return (format!("{which}{} of {whole}{pace}", size(sent)), false);
        }
        let wrong = course.wrong.lock().unwrap_or_else(PoisonError::into_inner);
        let good = done.saturating_sub(wrong.len());
        if course.pace.stopped() {
            return (format!("Stopped after {}", count(good)), false);
        }
        match wrong.first() {
            None if files == 0 => ("There are no files in it".to_owned(), false),
            None => (format!("Done, {} and {}", count(good), size(sent)), false),
            Some((_, why)) if files <= 1 => (format!("Not moved. {why}"), true),
            Some((name, why)) => (
                format!(
                    "{} not moved, the first is {name}. {why}",
                    count(wrong.len())
                ),
                true,
            ),
        }
    }
}

/// A batch ended: folders that are shown may have changed.
pub struct Arrived;

#[derive(Default)]
pub struct Transfers {
    batches: Vec<Batch>,
    ticking: bool,
}

impl gpui::EventEmitter<Arrived> for Transfers {}

impl Transfers {
    /// Sends files and whole folders into `folder` (percent-encoded) of a
    /// computer.
    pub fn send(
        &mut self,
        door: &Shared,
        computer: &str,
        name: &str,
        folder: &str,
        paths: Vec<PathBuf>,
        cx: &mut Context<'_, Self>,
    ) {
        for path in paths {
            let course = Arc::new(Course::default());
            let title = path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into(),
            );
            self.add(title, format!("to {name}"), &course, cx);
            let door = Arc::clone(door);
            let to = format!("/computers/{computer}/files/send?folder={folder}&name=");
            thread::spawn(move || {
                let mut files = Vec::new();
                walk(&path, &mut files, &course, DEPTH);
                course.all(files, |(file, inside)| {
                    door.send(&format!("{to}{}", percent(&inside)), &file, &course.pace)
                        .map(|_| ())
                        .map_err(|why| (inside, why))
                });
                course.over.store(true, Ordering::Release);
            });
        }
    }

    /// Fetches files and whole folders into a folder of this computer.
    pub fn fetch(
        &mut self,
        door: &Shared,
        computer: &str,
        name: &str,
        items: Vec<There>,
        into: &Path,
        cx: &mut Context<'_, Self>,
    ) {
        for item in items {
            let course = Arc::new(Course::default());
            self.add(item.name.clone(), format!("from {name}"), &course, cx);
            let (door, into) = (Arc::clone(door), into.to_owned());
            let files = format!("/computers/{computer}/files");
            thread::spawn(move || {
                let mut found = Vec::new();
                look(&door, &files, &item, &into, &mut found, &course, DEPTH);
                course.all(found, |(item, into)| {
                    fetch(&door, &files, &item, &into, &course).map_err(|why| (item.name, why))
                });
                course.over.store(true, Ordering::Release);
            });
        }
    }

    fn add(&mut self, name: String, to: String, course: &Arc<Course>, cx: &mut Context<'_, Self>) {
        self.batches.push(Batch {
            name,
            to,
            course: Arc::clone(course),
            since: Instant::now(),
            told: false,
        });
        cx.notify();
        if std::mem::replace(&mut self.ticking, true) {
            return;
        }
        cx.spawn(async move |transfers, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let more = transfers.update(cx, |transfers, cx| {
                    let mut more = false;
                    for batch in &mut transfers.batches {
                        if !batch.course.over.load(Ordering::Acquire) {
                            more = true;
                        } else if !std::mem::replace(&mut batch.told, true) {
                            cx.emit(Arrived);
                        }
                    }
                    transfers.ticking = more;
                    cx.notify();
                    more
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }
}

/// Finds the files in a folder here. Links are not followed: they may lead
/// anywhere, or in a circle.
fn walk(path: &Path, files: &mut Vec<(PathBuf, String)>, course: &Course, depth: usize) {
    fn inner(
        path: &Path,
        inside: &str,
        files: &mut Vec<(PathBuf, String)>,
        course: &Course,
        depth: usize,
    ) {
        if course.pace.stopped() || depth == 0 {
            return;
        }
        let about = match fs::symlink_metadata(path) {
            Ok(about) => about,
            Err(err) => return course.wrong(inside, err.to_string()),
        };
        if about.is_file() {
            course.found(about.len());
            files.push((path.to_owned(), inside.to_owned()));
        } else if about.is_dir() {
            match fs::read_dir(path) {
                Ok(list) => {
                    for entry in list.flatten() {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        let inside = format!("{inside}/{name}");
                        inner(&entry.path(), &inside, files, course, depth - 1);
                    }
                }
                Err(err) => course.wrong(inside, err.to_string()),
            }
        }
    }
    let name = path.file_name().map_or_else(
        || "files".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    inner(path, &name, files, course, depth);
}

/// Finds the files in a folder there, with the folder here for each.
fn look(
    door: &Shared,
    files: &str,
    item: &There,
    into: &Path,
    found: &mut Vec<(There, PathBuf)>,
    course: &Course,
    depth: usize,
) {
    if course.pace.stopped() || depth == 0 {
        return;
    }
    if !item.folder {
        course.found(0);
        found.push((item.clone(), into.to_owned()));
        return;
    }
    let page = match door.page::<desk::Files>(&format!("{files}?folder={}", item.path), false) {
        Ok(page) => page,
        Err(why) => return course.wrong(&item.name, why),
    };
    if let Some(why) = page.error {
        return course.wrong(&item.name, why);
    }
    if page.more {
        let why = "It holds more files than Spawn lists, so some are missing.";
        course.wrong(&item.name, why.to_owned());
    }
    let into = into.join(safe_name(&item.name));
    for row in page.rows {
        let inner = There {
            name: row.name,
            path: row.path,
            folder: row.folder,
        };
        look(door, files, &inner, &into, found, course, depth - 1);
    }
}

fn fetch(
    door: &Shared,
    files: &str,
    item: &There,
    into: &Path,
    course: &Course,
) -> Result<(), Trouble> {
    let (size, mut from) = door.stream(&format!("{files}/fetch?path={}", item.path))?;
    course.bytes.fetch_add(size.unwrap_or(0), Ordering::Relaxed);
    let here = |err: io::Error| format!("It cannot be saved here: {err}");
    fs::create_dir_all(into).map_err(here)?;
    let name = safe_name(&item.name);
    let (part, mut file) = part(into, &name).map_err(here)?;
    let copied = copy(&mut from, &mut file, course, size);
    drop(file);
    let kept = copied.and_then(|()| keep(&part, into, &name).map_err(here));
    if kept.is_err() {
        let _ = fs::remove_file(&part);
    }
    kept
}

fn copy(
    from: &mut impl Read,
    to: &mut fs::File,
    course: &Course,
    size: Option<u64>,
) -> Result<(), Trouble> {
    let mut bytes = vec![0; 128 * 1024];
    let mut copied = 0;
    loop {
        if course.pace.stopped() {
            return Err("Stopped.".to_owned());
        }
        let read = from
            .read(&mut bytes)
            .map_err(|err| format!("The connection was lost ({err}). Try again."))?;
        if read == 0 {
            break;
        }
        to.write_all(&bytes[..read])
            .map_err(|err| format!("It cannot be saved here: {err}"))?;
        copied += read as u64;
        course.pace.add(read as u64);
    }
    // The service holds back the end of a file that changed on its way.
    if size.is_some_and(|size| size != copied) {
        return Err("It did not arrive whole, so it was thrown away. Try again.".to_owned());
    }
    Ok(())
}

/// A new file to write into, which gets its real name when it is whole.
fn part(into: &Path, name: &str) -> io::Result<(PathBuf, fs::File)> {
    for number in 0..1000 {
        let path = into.join(format!("{name}.{number}.spawn-part"));
        match fs::File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Gives a whole file its name, or `name (2)` if there is one already.
fn keep(part: &Path, into: &Path, name: &str) -> io::Result<()> {
    let (stem, kind) = match name.rsplit_once('.') {
        Some((stem, kind)) if !stem.is_empty() => (stem, format!(".{kind}")),
        _ => (name, String::new()),
    };
    for number in 1..10_000 {
        let path = if number == 1 {
            into.join(name)
        } else {
            into.join(format!("{stem} ({number}){kind}"))
        };
        // Taking the name first: renaming would replace what is there.
        match fs::File::create_new(&path) {
            Ok(_) => return fs::rename(part, &path),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// A name from elsewhere as one this system can have. It is one name: it
/// cannot lead out of its folder.
pub fn safe_name(name: &str) -> String {
    let plain: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let plain = plain.trim_end_matches(['.', ' ']).trim_start();
    if plain.is_empty() {
        return "_".to_owned();
    }
    let stem = plain.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_lowercase();
    let port = |kind: &str| {
        stem.strip_prefix(kind)
            .is_some_and(|rest| rest.chars().count() == 1 && rest != "0")
    };
    if ["con", "prn", "aux", "nul"].contains(&stem.as_str()) || port("com") || port("lpt") {
        return format!("_{plain}");
    }
    plain.to_owned()
}

impl Render for Transfers {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let look = Look::of(window.appearance());
        if self.batches.is_empty() {
            return div().id("transfers");
        }
        let running = self
            .batches
            .iter()
            .any(|batch| !batch.course.over.load(Ordering::Relaxed));
        let rows = self.batches.iter().enumerate().rev().map(|(at, batch)| {
            let (words, bad) = batch.words();
            let over = batch.course.over.load(Ordering::Relaxed);
            let whole = batch.course.bytes.load(Ordering::Relaxed).max(1);
            #[allow(clippy::cast_precision_loss, reason = "a bar is not that exact")]
            let part = (batch.course.pace.done() as f32 / whole as f32).clamp(0., 1.);
            let course = Arc::clone(&batch.course);
            div()
                .flex()
                .items_center()
                .gap(px(14.))
                .py(px(4.))
                .child(div().w(px(240.)).truncate().child(batch.name.clone()))
                .child(soft(batch.to.clone(), &look).w(px(170.)).truncate())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(if bad { look.bad } else { look.soft })
                        .child(words),
                )
                .when(!over, |d| {
                    d.child(
                        div()
                            .w(px(150.))
                            .h(px(6.))
                            .rounded_full()
                            .bg(look.sunk)
                            .child(div().h_full().w(relative(part)).rounded_full().bg(look.ink)),
                    )
                    .child(
                        link(format!("stop-{at}"), "Stop", &look)
                            .on_click(move |_, _, _| course.pace.stop()),
                    )
                })
        });
        div()
            .id("transfers")
            .flex()
            .flex_none()
            .flex_col()
            .max_h(px(168.))
            .overflow_y_scroll()
            .px(px(28.))
            .py(px(10.))
            .bg(look.paper)
            .border_t_1()
            .border_color(look.rule)
            .text_size(px(13.))
            .children(rows)
            .when(!running, |d| {
                d.child(div().flex().pt(px(2.)).child(
                    link("clear", "Clear this list", &look).on_click(cx.listener(
                        |transfers, _, _, cx| {
                            transfers.batches.clear();
                            cx.notify();
                        },
                    )),
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_from_elsewhere_stays_in_its_folder() {
        for (given, safe) in [
            ("report.pdf", "report.pdf"),
            ("../../evil.exe", ".._.._evil.exe"),
            ("C:\\Windows\\x.dll", "C__Windows_x.dll"),
            ("..", "_"),
            ("", "_"),
            ("a.txt:stream", "a.txt_stream"),
            ("nul.txt", "_nul.txt"),
            ("COM1", "_COM1"),
            ("command.txt", "command.txt"),
            ("end. . ", "end"),
            ("line\nbreak", "line_break"),
        ] {
            assert_eq!(safe_name(given), safe, "{given:?}");
            let path = Path::new("here").join(safe_name(given));
            assert_eq!(path.parent(), Some(Path::new("here")), "{given:?}");
        }
    }

    #[test]
    fn nothing_is_replaced() {
        let dir = std::env::temp_dir().join(format!("spawn-desktop-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.txt"), "first").unwrap();
        for text in ["second", "third"] {
            let (path, mut file) = part(&dir, "a.txt").unwrap();
            file.write_all(text.as_bytes()).unwrap();
            drop(file);
            keep(&path, &dir, "a.txt").unwrap();
        }
        let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap();
        assert_eq!(read("a.txt"), "first");
        assert_eq!(read("a (2).txt"), "second");
        assert_eq!(read("a (3).txt"), "third");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3, "no parts are left");
        fs::remove_dir_all(&dir).unwrap();
    }
}
