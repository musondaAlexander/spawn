//! Files that a control machine with access sends here or fetches.
//! HUMAN-EYES PATH: reads and writes files with the agent's own rights.
//!
//! Whoever has access can run commands with those rights already, so the
//! person is not asked again. What this adds is care:
//! - **Nothing is replaced**, and a file appears only once all of it has
//!   arrived and its SHA-256 is right ([`spawn_core::files`]).
//! - **Spawn's own keys and settings** are neither sent nor written: a file
//!   put there could give somebody access.
//! - **Only local paths**, in full and without `..`; only files, no devices.
//! - The folder both sides share is open to everybody at the computer, so
//!   links in it are not followed.

use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use sha2::{Digest as _, Sha256};
use spawn_core::{
    files::{self, Unfinished},
    net::{RecvStream, SendStream},
    paths,
};
use spawn_proto::{
    Digest,
    files::{
        Entry, FilesProblem, Folder, FromFiles, MAX_ENTRIES, MAX_PATH, PART, Part, ToFiles,
        read_part, write_end, write_part,
    },
    read_frame, write_frame,
};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    task::spawn_blocking,
    time::timeout,
};

/// Time for the control machine to say what it wants.
const GREETING: Duration = Duration::from_secs(10);
/// A file whose next part takes longer than this is given up.
const STALLED: Duration = Duration::from_secs(120);
/// Entries sent in one message; the longest ones fit in a frame.
const BATCH: usize = 100;

/// Which folders are special here.
#[derive(Debug, Clone)]
pub(crate) struct Files {
    /// The folder both sides share.
    pub shared: PathBuf,
    /// Spawn's own: nothing in them is read or written.
    pub private: Vec<PathBuf>,
}

impl Files {
    /// `key_file` is the agent's; everything beside it is private.
    pub(crate) fn new(shared: PathBuf, key_file: &Path) -> Self {
        let mut private = vec![paths::agent_data_dir(), paths::control_data_dir()];
        private.extend(paths::agent_config_file().parent().map(Path::to_owned));
        private.extend(key_file.parent().map(Path::to_owned));
        Self { shared, private }
    }

    /// Refuses what is Spawn's own, wherever links lead. `path` exists.
    fn not_private(&self, path: &Path) -> Result<(), FilesProblem> {
        let real = fs::canonicalize(path).map_err(|err| problem(&err))?;
        let inside = |folder: &PathBuf| {
            fs::canonicalize(folder).is_ok_and(|private| real.starts_with(private))
        };
        if self.private.iter().any(inside) {
            return Err(FilesProblem::Private);
        }
        Ok(())
    }

    /// The folder to look in or save to; the shared one is made if missing.
    fn folder(&self, named: Option<&str>) -> Result<PathBuf, FilesProblem> {
        let folder = if let Some(named) = named {
            let folder = full_path(named)?;
            if !fs::metadata(&folder).map_err(|err| problem(&err))?.is_dir() {
                return Err(FilesProblem::NotAFolder);
            }
            folder
        } else {
            files::real_folder(&self.shared).map_err(|err| problem(&err))?;
            self.shared.clone()
        };
        self.not_private(&folder)?;
        Ok(folder)
    }

    fn list(&self, named: Option<&str>) -> Result<(Folder, Vec<Entry>, bool), FilesProblem> {
        let path = self.folder(named)?;
        let mut entries = Vec::new();
        for entry in fs::read_dir(&path).map_err(|err| problem(&err))? {
            let Ok(entry) = entry else { continue };
            // A name that is not text cannot be asked for either.
            let (Ok(name), Some(path)) = (
                entry.file_name().into_string(),
                entry.path().to_str().map(str::to_owned),
            ) else {
                continue;
            };
            // Where a link leads; if nowhere, the link.
            let Ok(facts) = fs::metadata(&path).or_else(|_| entry.metadata()) else {
                continue;
            };
            entries.push(Entry {
                name,
                path,
                folder: facts.is_dir(),
                size: if facts.is_dir() { 0 } else { facts.len() },
                changed: facts
                    .modified()
                    .ok()
                    .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
                    .and_then(|since| i64::try_from(since.as_secs()).ok()),
            });
        }
        // Folders first, then by name as people sort them.
        entries.sort_by_cached_key(|entry| (!entry.folder, entry.name.to_lowercase()));
        let more = entries.len() > MAX_ENTRIES;
        entries.truncate(MAX_ENTRIES);
        let text = |path: &Path| path.to_str().map(str::to_owned);
        let folder = Folder {
            parent: path.parent().and_then(text),
            shared: path == self.shared,
            places: places(),
            path: text(&path).ok_or(FilesProblem::BadName)?,
        };
        Ok((folder, entries, more))
    }

    /// Makes room for a file: the unfinished file, and the name it gets.
    fn receive(
        &self,
        folder: Option<&str>,
        below: &str,
    ) -> Result<(Unfinished, fs::File, String), FilesProblem> {
        if below.len() > MAX_PATH {
            return Err(FilesProblem::BadName);
        }
        let folder = self.folder(folder)?;
        let (folder, name) = files::place(&folder, below).map_err(|err| problem(&err))?;
        self.not_private(&folder)?;
        let (unfinished, file) = Unfinished::start(&folder).map_err(|err| problem(&err))?;
        Ok((unfinished, file, name.to_owned()))
    }

    fn open(&self, path: &str) -> Result<(fs::File, String, u64), FilesProblem> {
        let path = full_path(path)?;
        // Before opening: opening a device or a pipe can do something.
        if !fs::metadata(&path).map_err(|err| problem(&err))?.is_file() {
            return Err(FilesProblem::NotAFile);
        }
        self.not_private(&path)?;
        let file = fs::File::open(&path).map_err(|err| problem(&err))?;
        let size = file.metadata().map_err(|err| problem(&err))?.len();
        let name = path.file_name().and_then(|name| name.to_str());
        Ok((file, name.ok_or(FilesProblem::BadName)?.to_owned(), size))
    }
}

/// A path someone sent, if it is a full one on this computer.
fn full_path(text: &str) -> Result<PathBuf, FilesProblem> {
    let path = PathBuf::from(text);
    let mut parts = path.components();
    let rooted = if cfg!(windows) {
        // A drive and its root, so no `\\server\share` and no `\\.\device`.
        matches!(
            (parts.next(), parts.next()),
            (Some(Component::Prefix(prefix)), Some(Component::RootDir))
                if matches!(prefix.kind(), std::path::Prefix::Disk(_))
        )
    } else {
        matches!(parts.next(), Some(Component::RootDir))
    };
    let plain = parts.all(|part| match part {
        Component::Normal(name) => name
            .to_str()
            .is_some_and(|name| !name.contains('\0') && (!cfg!(windows) || !name.contains(':'))),
        _ => false,
    });
    if rooted && plain && text.len() <= MAX_PATH {
        Ok(path)
    } else {
        Err(FilesProblem::BadName)
    }
}

/// Where to start looking: the drives, or the root.
fn places() -> Vec<String> {
    if cfg!(windows) {
        ('A'..='Z')
            .map(|letter| format!("{letter}:\\"))
            .filter(|drive| Path::new(drive).exists())
            .collect()
    } else {
        vec!["/".to_owned()]
    }
}

fn problem(err: &io::Error) -> FilesProblem {
    /// Windows: another program has the file open, or part of it.
    const SHARING: [i32; 2] = [32, 33];
    match err.kind() {
        io::ErrorKind::NotFound => FilesProblem::NotFound,
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            FilesProblem::NotAllowed
        }
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => FilesProblem::Full,
        io::ErrorKind::InvalidFilename | io::ErrorKind::AlreadyExists => FilesProblem::BadName,
        io::ErrorKind::NotADirectory => FilesProblem::NotAFolder,
        _ if cfg!(windows)
            && err
                .raw_os_error()
                .is_some_and(|code| SHARING.contains(&code)) =>
        {
            FilesProblem::InUse
        }
        _ => {
            tracing::warn!(%err, "a file could not be read or written");
            FilesProblem::Failed
        }
    }
}

/// Serves one files stream of a control machine that has access.
pub(crate) async fn serve(mut send: SendStream, mut recv: RecvStream, files: Files) {
    let request = timeout(GREETING, read_frame::<_, ToFiles>(&mut recv)).await;
    let Ok(Ok(Some(request))) = request else {
        return;
    };
    let result = match request {
        ToFiles::List { folder } => list(&mut send, files, folder).await,
        ToFiles::Put { folder, name, size } => {
            put(&mut send, &mut recv, files, folder, name, size).await
        }
        ToFiles::Get { path } => get(&mut send, files, path).await,
    };
    if let Err(Some(problem)) = result {
        tracing::info!(?problem, "a file was not moved");
        let _ = write_frame(&mut send, &FromFiles::Refused(problem)).await;
    }
    let _ = send.finish();
}

/// `None`: the control machine is gone, so there is nobody to tell.
type Done = Result<(), Option<FilesProblem>>;

/// Work with the disk, away from the connections.
async fn on_disk<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, FilesProblem> + Send + 'static,
) -> Result<T, Option<FilesProblem>> {
    let done = spawn_blocking(work).await;
    done.unwrap_or(Err(FilesProblem::Failed)).map_err(Some)
}

async fn say(send: &mut SendStream, message: &FromFiles) -> Done {
    write_frame(send, message).await.map_err(|_| None)
}

async fn list(send: &mut SendStream, files: Files, folder: Option<String>) -> Done {
    let (folder, entries, more) = on_disk(move || files.list(folder.as_deref())).await?;
    say(send, &FromFiles::Folder(folder)).await?;
    for batch in entries.chunks(BATCH) {
        say(send, &FromFiles::Entries(batch.to_vec())).await?;
    }
    say(send, &FromFiles::Listed { more }).await
}

async fn put(
    send: &mut SendStream,
    recv: &mut RecvStream,
    files: Files,
    folder: Option<String>,
    below: String,
    size: u64,
) -> Done {
    let (unfinished, file, name) =
        on_disk(move || files.receive(folder.as_deref(), &below)).await?;
    let ready = FromFiles::Ready {
        name: name.clone(),
        size,
    };
    say(send, &ready).await?;
    let mut file = tokio::fs::File::from_std(file);
    let failed = |err: io::Error| Some(problem(&err));
    let (mut hasher, mut arrived) = (Sha256::new(), 0_u64);
    let digest = loop {
        // Cut off or given up: what there is of it is deleted.
        let part = timeout(STALLED, read_part(recv)).await;
        match part.map_err(|_| None)?.map_err(|_| None)? {
            Part::Bytes(bytes) => {
                arrived += bytes.len() as u64;
                if arrived > size {
                    return Err(Some(FilesProblem::Damaged));
                }
                hasher.update(&bytes);
                file.write_all(&bytes).await.map_err(failed)?;
            }
            Part::End(digest) => break digest,
        }
    };
    // Waits for the last bytes, and hears if they did not fit.
    file.flush().await.map_err(failed)?;
    drop(file.into_std().await);
    if arrived != size || Digest::from(<[u8; 32]>::from(hasher.finalize())) != digest {
        return Err(Some(FilesProblem::Damaged));
    }
    let path = on_disk(move || unfinished.finish(&name).map_err(|err| problem(&err))).await?;
    tracing::info!(path = %path.display(), size, "a file was saved for a control machine");
    let path = path.to_string_lossy().into_owned();
    say(send, &FromFiles::Saved { path }).await
}

async fn get(send: &mut SendStream, files: Files, path: String) -> Done {
    let asked = path.clone();
    let (file, name, size) = on_disk(move || files.open(&path)).await?;
    say(send, &FromFiles::Ready { name, size }).await?;
    // As long as it was when it was opened, even if it grows meanwhile.
    let mut file = tokio::fs::File::from_std(file).take(size);
    let (mut hasher, mut sent) = (Sha256::new(), 0_u64);
    let mut part = vec![0; PART];
    loop {
        let read = file.read(&mut part).await;
        // From here on the stream has no room for words: it ends without
        // its end, which says that the file is not whole.
        let count = read.map_err(|err| {
            tracing::warn!(%err, "a file could not be read to its end");
            None
        })?;
        if count == 0 {
            break;
        }
        hasher.update(&part[..count]);
        write_part(send, &part[..count]).await.map_err(|_| None)?;
        sent += count as u64;
    }
    if sent != size {
        tracing::warn!("a file became shorter while it was read");
        return Err(None);
    }
    let digest = Digest::from(<[u8; 32]>::from(hasher.finalize()));
    write_end(send, &digest).await.map_err(|_| None)?;
    tracing::info!(path = %asked, size, "a file was sent to a control machine");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Place {
        _dir: tempfile::TempDir,
        root: PathBuf,
        files: Files,
    }

    fn place() -> Place {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        for folder in ["node", "docs", "docs/b"] {
            fs::create_dir(root.join(folder)).unwrap();
        }
        fs::write(root.join("node/node.key"), "secret").unwrap();
        fs::write(root.join("docs/A.txt"), "hello").unwrap();
        let files = Files::new(root.join("shared"), &root.join("node/node.key"));
        Place {
            _dir: dir,
            root,
            files,
        }
    }

    fn text(path: &Path) -> String {
        path.to_str().unwrap().to_owned()
    }

    #[test]
    fn a_folder_is_listed_with_folders_first() {
        let place = place();
        let docs = text(&place.root.join("docs"));
        let (folder, entries, more) = place.files.list(Some(&docs)).unwrap();
        assert_eq!(folder.parent, Some(text(&place.root)));
        assert!(!folder.shared && !folder.places.is_empty() && !more);
        let names: Vec<(&str, bool, u64)> = entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.folder, entry.size))
            .collect();
        assert_eq!(names, [("b", true, 0), ("A.txt", false, 5)]);

        let (shared, entries, _) = place.files.list(None).unwrap();
        assert!(shared.shared && entries.is_empty(), "made when needed");
        let file = text(&place.root.join("docs/A.txt"));
        assert_eq!(
            place.files.list(Some(&file)).unwrap_err(),
            FilesProblem::NotAFolder
        );
    }

    /// Proposed for the user's guards: this never gives the computer's key
    /// away, and cannot be used to write an access file.
    #[test]
    fn spawns_own_folder_is_closed() {
        let place = place();
        let node = place.root.join("node");
        fs::create_dir(node.join("controls")).unwrap();
        let private = Some(FilesProblem::Private);
        assert_eq!(place.files.list(Some(&text(&node))).err(), private);
        let key = text(&node.join("node.key"));
        assert_eq!(place.files.open(&key).err(), private);
        for folder in [node.clone(), node.join("controls")] {
            let got = place.files.receive(Some(&text(&folder)), "x.conf");
            assert_eq!(got.err(), private, "{folder:?}");
        }
        // Not by way of the folder above it either.
        let above = place
            .files
            .receive(Some(&text(&place.root)), "node/controls/x.conf");
        assert_eq!(above.err(), private);
        assert_eq!(fs::read_dir(node.join("controls")).unwrap().count(), 0);
        if cfg!(windows) {
            let other_case = text(&place.root).to_uppercase() + r"\NODE\NODE.KEY";
            assert_eq!(place.files.open(&other_case).err(), private);
        }
    }

    #[test]
    fn only_full_local_paths_count() {
        let bad: &[&str] = if cfg!(windows) {
            &[
                "",
                "docs",
                r"C:docs",
                r"\docs",
                r"\\server\share\x",
                r"\\.\PhysicalDrive0",
                r"\\?\C:\x",
                r"C:\a\..\b",
                r"C:\a.txt:stream",
                "C:\\a\0b",
            ]
        } else {
            &["", "docs", "./x", "/a/../b", "/a\0b"]
        };
        for path in bad {
            assert_eq!(full_path(path), Err(FilesProblem::BadName), "{path:?}");
        }
        let place = place();
        let missing = text(&place.root.join("nothing"));
        assert_eq!(
            place.files.open(&missing).err(),
            Some(FilesProblem::NotFound)
        );
        let folder = text(&place.root.join("docs"));
        assert_eq!(
            place.files.open(&folder).err(),
            Some(FilesProblem::NotAFile)
        );
    }
}
