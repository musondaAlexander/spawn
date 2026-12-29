//! Saving files that come from somewhere else: the agent's, for support, and
//! the Spawn window's, for the person at the computer. Names are checked, a
//! file appears only once it is whole, and nothing is ever replaced.

use std::{
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

/// Longest file name, in bytes.
const MAX_NAME: usize = 255;
/// Most folders in one place below another.
const MAX_DEPTH: usize = 32;
/// Copies of one name that are tried: `report (999).pdf`.
const MAX_COPIES: u32 = 999;
/// What a file ends with until it is whole.
const UNFINISHED: &str = ".spawn-part";

/// Whether this can be the name of a file or folder here, and means nothing
/// else to the system: no path, no device, no hidden stream.
#[must_use]
pub fn is_name(name: &str) -> bool {
    let plain = !name.is_empty()
        && name.len() <= MAX_NAME
        && name != "."
        && name != ".."
        && !name.chars().any(|c| c.is_control() || c == '/');
    plain && (!cfg!(windows) || is_windows_name(name))
}

fn is_windows_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_uppercase();
    let numbered = |device: &str| {
        stem.strip_prefix(device).is_some_and(|rest| {
            let mut rest = rest.chars();
            matches!(
                (rest.next(), rest.next()),
                (Some('0'..='9' | '¹' | '²' | '³'), None)
            )
        })
    };
    !name.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
        && !name.ends_with(['.', ' '])
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !numbered("COM")
        && !numbered("LPT")
}

/// Makes `folder` if it is missing. It has to be a real folder: a link in
/// its place could lead what is saved somewhere else.
///
/// # Errors
/// If it cannot be made, or something else is there.
pub fn real_folder(folder: &Path) -> io::Result<()> {
    match fs::create_dir(folder) {
        Err(err) if err.kind() != io::ErrorKind::AlreadyExists => return Err(err),
        _ => {}
    }
    // On Windows a junction counts as a link here too.
    if fs::symlink_metadata(folder)?.file_type().is_dir() {
        Ok(())
    } else {
        Err(io::ErrorKind::NotADirectory.into())
    }
}

/// Finds the place `below` (names with `/` between them) under `folder`, and
/// makes the folders on the way. Returns the folder and the last name.
///
/// # Errors
/// [`io::ErrorKind::InvalidFilename`] for a name that cannot be used, or if
/// a folder cannot be made.
pub fn place<'a>(folder: &Path, below: &'a str) -> io::Result<(PathBuf, &'a str)> {
    let names: Vec<&str> = below.split('/').collect();
    if names.len() > MAX_DEPTH || !names.iter().all(|name| is_name(name)) {
        return Err(io::ErrorKind::InvalidFilename.into());
    }
    let (last, folders) = names.split_last().ok_or(io::ErrorKind::InvalidFilename)?;
    let mut folder = folder.to_owned();
    for name in folders {
        folder.push(name);
        real_folder(&folder)?;
    }
    Ok((folder, last))
}

/// A file that is not whole yet, under a name of its own. It is deleted
/// unless [`Unfinished::finish`] gives it its real one.
#[derive(Debug)]
pub struct Unfinished {
    path: PathBuf,
    folder: PathBuf,
}

impl Unfinished {
    /// Starts a file in `folder`. The file is to be closed before
    /// [`Unfinished::finish`].
    ///
    /// # Errors
    /// If it cannot be made there.
    pub fn start(folder: &Path) -> io::Result<(Self, File)> {
        let mut random = [0_u8; 8];
        getrandom::fill(&mut random).map_err(|_| io::Error::other("no random numbers"))?;
        let mut name = String::from(".");
        for byte in random {
            let _ = write!(name, "{byte:02x}");
        }
        name.push_str(UNFINISHED);
        let path = folder.join(name);
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let folder = folder.to_owned();
        Ok((Self { path, folder }, file))
    }

    /// The file is whole: gives it `name`, or `name (1)` and so on if there
    /// is one already. Returns its path.
    ///
    /// # Errors
    /// If it cannot be renamed; it is deleted then.
    pub fn finish(self, name: &str) -> io::Result<PathBuf> {
        // Taking the name first, with an empty file, makes sure that it is
        // ours: renaming alone would replace a file that has just appeared.
        let taken = take_name(&self.folder, name)?;
        if let Err(err) = fs::rename(&self.path, &taken) {
            let _ = fs::remove_file(&taken);
            return Err(err);
        }
        Ok(taken)
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        // After `finish` there is nothing under this name.
        let _ = fs::remove_file(&self.path);
    }
}

fn take_name(folder: &Path, name: &str) -> io::Result<PathBuf> {
    let (stem, ending) = match name.rfind('.') {
        Some(at) if at > 0 => name.split_at(at),
        _ => (name, ""),
    };
    for copy in 0..=MAX_COPIES {
        let path = if copy == 0 {
            folder.join(name)
        } else {
            folder.join(format!("{stem} ({copy}){ending}"))
        };
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            // A folder of that name, on Windows.
            Err(_) if path.is_dir() => {}
            Err(err) => return Err(err),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    fn save(folder: &Path, below: &str, text: &str) -> io::Result<PathBuf> {
        let (folder, name) = place(folder, below)?;
        let (unfinished, mut file) = Unfinished::start(&folder)?;
        file.write_all(text.as_bytes())?;
        drop(file);
        unfinished.finish(name)
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn nothing_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        for text in ["one", "two", "three"] {
            save(dir.path(), "report.pdf", text).unwrap();
        }
        fs::create_dir(dir.path().join("notes")).unwrap();
        save(dir.path(), "notes", "a file named like a folder").unwrap();
        save(dir.path(), ".hidden", "x").unwrap();
        save(dir.path(), ".hidden", "y").unwrap();
        assert_eq!(
            names(dir.path()),
            [
                ".hidden",
                ".hidden (1)",
                "notes",
                "notes (1)",
                "report (1).pdf",
                "report (2).pdf",
                "report.pdf"
            ]
        );
        let first = fs::read_to_string(dir.path().join("report.pdf")).unwrap();
        assert_eq!(first, "one");
    }

    #[test]
    fn a_file_that_is_not_whole_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (unfinished, mut file) = Unfinished::start(dir.path()).unwrap();
        file.write_all(b"half").unwrap();
        assert_eq!(names(dir.path()).len(), 1);
        drop(file);
        drop(unfinished);
        assert!(names(dir.path()).is_empty());
    }

    #[test]
    fn names_never_lead_out_of_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        for bad in [
            "",
            ".",
            "..",
            "../x",
            "a/../../x",
            "/x",
            "a//b",
            "a/",
            "a\0b",
            "a\nb",
        ] {
            let err = save(dir.path(), bad, "x").unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidFilename, "{bad:?}");
        }
        let deep = vec!["d"; MAX_DEPTH + 1].join("/");
        assert!(save(dir.path(), &deep, "x").is_err());
        assert!(names(dir.path()).is_empty());

        let path = save(dir.path(), "photos/may/one.jpg", "x").unwrap();
        assert!(path.starts_with(dir.path().join("photos").join("may")));
    }

    #[test]
    fn windows_names_are_no_devices_or_streams() {
        for bad in [
            "a\\b", "C:x", "a.txt:b", "con", "NUL.txt", "com1", "LPT9.log", "COM²", "a.", "a ",
            "a?", "aux .txt",
        ] {
            assert!(!is_windows_name(bad), "{bad:?}");
        }
        for good in [
            "console.log",
            "com10",
            "command",
            "a.b.c",
            "Übersicht (1).pdf",
        ] {
            assert!(is_windows_name(good), "{good:?}");
        }
    }

    /// A person without rights must not be able to turn the shared folder
    /// into a way to somewhere else.
    #[cfg(unix)]
    #[test]
    fn a_link_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), dir.path().join("sub")).unwrap();
        assert!(real_folder(&dir.path().join("sub")).is_err());
        assert!(save(dir.path(), "sub/x", "x").is_err());
        assert!(names(elsewhere.path()).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(dir.path().join("sub"))
            .arg(elsewhere.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        assert!(real_folder(&dir.path().join("sub")).is_err());
        assert!(save(dir.path(), "sub/x", "x").is_err());
        assert!(names(elsewhere.path()).is_empty());
    }
}
