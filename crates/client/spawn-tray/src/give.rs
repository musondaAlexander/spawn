//! Files the person drops on the window. They are copied into the folder
//! that this computer shares with support, on a thread of their own; support
//! fetches them from there. The window runs as the person, so only what they
//! may read themselves is copied.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use spawn_core::files::{Unfinished, place, real_folder};

/// Most files in one drop.
const MOST: usize = 10_000;
const PIECE: usize = 1024 * 1024;

/// How it goes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Progress {
    pub running: bool,
    /// Files that are to be copied, and their size.
    pub files: usize,
    pub size: u64,
    /// What was copied.
    pub done: usize,
    pub copied: u64,
    /// What was not, and the first of them with the reason.
    pub failed: usize,
    pub first: Option<(String, &'static str)>,
}

/// One drop on its way. Dropping it stops the copying.
pub(crate) struct Giving {
    progress: Arc<Mutex<Progress>>,
    stop: Arc<AtomicBool>,
}

impl Giving {
    /// Copies `from` (files and folders) into `to`; `changed` is called as
    /// it goes on.
    pub(crate) fn start(
        from: Vec<PathBuf>,
        to: PathBuf,
        changed: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let progress = Arc::new(Mutex::new(Progress {
            running: true,
            ..Progress::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let work = Work {
            progress: Arc::clone(&progress),
            stop: Arc::clone(&stop),
            changed: Box::new(changed),
        };
        std::thread::Builder::new()
            .name("files".into())
            .spawn(move || {
                work.copy_all(&from, &to);
                work.update(|progress| progress.running = false);
            })?;
        Ok(Self { progress, stop })
    }

    pub(crate) fn progress(&self) -> Progress {
        self.progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for Giving {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Work {
    progress: Arc<Mutex<Progress>>,
    stop: Arc<AtomicBool>,
    changed: Box<dyn Fn() + Send>,
}

impl Work {
    fn update(&self, change: impl FnOnce(&mut Progress)) {
        change(&mut self.progress.lock().unwrap_or_else(PoisonError::into_inner));
        (self.changed)();
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn failed(&self, name: &str, err: &io::Error) {
        self.update(|progress| {
            progress.failed += 1;
            if progress.first.is_none() {
                progress.first = Some((name.to_owned(), words(err)));
            }
        });
    }

    fn copy_all(&self, from: &[PathBuf], to: &Path) {
        if let Err(err) = real_folder(to) {
            return self.failed("Spawn Files", &err);
        }
        let mut files = Vec::new();
        for path in from.iter().filter(|path| !path.starts_with(to)) {
            match path.file_name().and_then(|name| name.to_str()) {
                Some(name) => self.collect(path, name, &mut files),
                // A whole drive, or a name that is not text.
                None => self.failed(
                    &path.to_string_lossy(),
                    &io::ErrorKind::InvalidFilename.into(),
                ),
            }
        }
        for (path, below) in files {
            if self.stopped() {
                return;
            }
            match self.copy(&path, &below, to) {
                Ok(()) => self.update(|progress| progress.done += 1),
                Err(_) if self.stopped() => return,
                Err(err) => self.failed(&below, &err),
            }
        }
    }

    /// Finds the files in `path`. Links are left out: they could lead
    /// anywhere, or in a circle.
    fn collect(&self, path: &Path, below: &str, files: &mut Vec<(PathBuf, String)>) {
        if self.stopped() {
            return;
        }
        let mut inside = || -> io::Result<()> {
            let facts = fs::symlink_metadata(path)?;
            if facts.is_file() {
                if files.len() >= MOST {
                    return Err(io::ErrorKind::QuotaExceeded.into());
                }
                files.push((path.to_owned(), below.to_owned()));
                self.update(|progress| {
                    progress.files += 1;
                    progress.size += facts.len();
                });
            } else if facts.is_dir() {
                for entry in fs::read_dir(path)? {
                    let entry = entry?;
                    if files.len() >= MOST {
                        return Err(io::ErrorKind::QuotaExceeded.into());
                    }
                    let name = entry.file_name();
                    let name = name.to_str().ok_or(io::ErrorKind::InvalidFilename)?;
                    self.collect(&entry.path(), &format!("{below}/{name}"), files);
                }
            }
            Ok(())
        };
        if let Err(err) = inside() {
            self.failed(below, &err);
        }
    }

    fn copy(&self, from: &Path, below: &str, to: &Path) -> io::Result<()> {
        let mut source = File::open(from)?;
        let (folder, name) = place(to, below)?;
        let (unfinished, mut file) = Unfinished::start(&folder)?;
        let mut piece = vec![0; PIECE];
        loop {
            if self.stopped() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let count = source.read(&mut piece)?;
            if count == 0 {
                break;
            }
            file.write_all(&piece[..count])?;
            self.update(|progress| progress.copied += count as u64);
        }
        drop(file);
        unfinished.finish(name)?;
        Ok(())
    }
}

fn words(err: &io::Error) -> &'static str {
    /// Another program has the file open, or part of it.
    const SHARING: [i32; 2] = [32, 33];
    match err.kind() {
        io::ErrorKind::NotFound => "It is not there any more.",
        io::ErrorKind::PermissionDenied => "Windows does not let you read it.",
        io::ErrorKind::StorageFull => "The disk is full.",
        io::ErrorKind::QuotaExceeded => "That is more than 10,000 files. Zip the folder first.",
        io::ErrorKind::InvalidFilename => "Its name cannot be used. Rename it first.",
        _ if err
            .raw_os_error()
            .is_some_and(|code| SHARING.contains(&code)) =>
        {
            "Another program has it open. Close it there first."
        }
        _ => "It could not be copied.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn over(giving: &Giving) -> Progress {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let progress = giving.progress();
            if !progress.running {
                return progress;
            }
            assert!(Instant::now() < deadline, "{progress:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn files_and_folders_arrive_and_replace_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("Spawn Files"));
        fs::create_dir_all(from.join("Photos/2026")).unwrap();
        fs::write(from.join("a.txt"), "hello").unwrap();
        fs::write(from.join("Photos/2026/b.jpg"), "picture").unwrap();
        let drop = || {
            let paths = vec![
                from.join("a.txt"),
                from.join("Photos"),
                from.join("missing.txt"),
            ];
            over(&Giving::start(paths, to.clone(), || ()).unwrap())
        };
        let progress = drop();
        assert_eq!((progress.files, progress.done, progress.size), (2, 2, 12));
        assert_eq!((progress.copied, progress.failed), (12, 1));
        assert_eq!(progress.first.unwrap().0, "missing.txt");
        let read = |name: &str| fs::read_to_string(to.join(name)).unwrap();
        assert_eq!(read("Photos/2026/b.jpg"), "picture");

        fs::write(from.join("a.txt"), "newer").unwrap();
        drop();
        assert_eq!(
            (read("a.txt"), read("a (1).txt")),
            ("hello".into(), "newer".into())
        );
        // What is there already is not copied onto itself.
        let again = over(&Giving::start(vec![to.join("a.txt")], to.clone(), || ()).unwrap());
        assert_eq!((again.files, again.failed), (0, 0));
    }
}
