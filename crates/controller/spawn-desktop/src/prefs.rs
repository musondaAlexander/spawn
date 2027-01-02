//! What this person chose for the app itself, kept in a small file in their
//! own profile. Nothing secret, and nothing about other computers: that is
//! the service's.

use std::{fs, io, path::Path, path::PathBuf, sync::RwLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{door::Trouble, folders};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shade {
    #[default]
    System,
    Light,
    Dark,
}

/// The folder that *Files* opens on this computer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Start {
    #[default]
    Downloads,
    Desktop,
    Documents,
    Home,
}

impl Start {
    /// Each with its name for people.
    pub const ALL: [(Self, &'static str); 4] = [
        (Self::Downloads, "Downloads"),
        (Self::Desktop, "Desktop"),
        (Self::Documents, "Documents"),
        (Self::Home, "Home"),
    ];

    pub fn folder(self) -> Option<PathBuf> {
        match self {
            Self::Downloads => folders::downloads(),
            Self::Desktop => folders::desktop(),
            Self::Documents => folders::documents(),
            Self::Home => folders::home(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prefs {
    pub shade: Shade,
    /// The desktop behind the window shines through a little.
    pub see_through: bool,
    /// Mouse and keyboard work at once where the person there allows it.
    pub control: bool,
    pub start: Start,
}

const DEFAULT: Prefs = Prefs {
    shade: Shade::System,
    see_through: true,
    control: true,
    start: Start::Downloads,
};

static NOW: RwLock<Prefs> = RwLock::new(DEFAULT);

/// What is chosen now.
pub fn now() -> Prefs {
    NOW.read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Reads what was chosen before; once, when the app starts.
pub fn load() {
    if let Some(text) = file().and_then(|file| fs::read_to_string(file).ok()) {
        put(read(&text));
    }
}

/// Changes something, now and for the next time.
pub fn change(what: impl FnOnce(&mut Prefs)) -> Result<(), Trouble> {
    let mut next = now();
    what(&mut next);
    put(next.clone());
    file()
        .ok_or_else(|| io::Error::other("Windows names no folder for it"))
        .and_then(|file| write(&file, &next))
        .map_err(|err| {
            format!("This lasts only until you close Spawn: it cannot be saved ({err}).")
        })
}

fn put(prefs: Prefs) {
    *NOW.write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = prefs;
}

fn file() -> Option<PathBuf> {
    // For trying this, without touching this person's own choices.
    if let Some(file) = std::env::var_os("SPAWN_APP_SETTINGS") {
        return Some(file.into());
    }
    Some(folders::local()?.join("Spawn").join("app.json"))
}

/// What a file says. What it does not say, or says in a way this version does
/// not know, stays as it is at first; the rest of it still counts.
fn read(text: &str) -> Prefs {
    let Ok(Value::Object(said)) = serde_json::from_str(text) else {
        return DEFAULT;
    };
    said.into_iter().fold(DEFAULT, |prefs, (name, value)| {
        let with = || {
            let mut all = serde_json::to_value(&prefs).ok()?;
            *all.get_mut(&name)? = value;
            serde_json::from_value(all).ok()
        };
        with().unwrap_or(prefs)
    })
}

/// The file is replaced as a whole, so it is never half written.
fn write(file: &Path, prefs: &Prefs) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let fresh = file.with_extension("new");
    fs::write(&fresh, serde_json::to_string_pretty(prefs)?)?;
    fs::rename(fresh, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_is_there_the_next_time() {
        let folder = std::env::temp_dir().join(format!("spawn-prefs-{}", std::process::id()));
        let file = folder.join("Spawn").join("app.json");
        let mut chosen = Prefs {
            shade: Shade::Dark,
            see_through: false,
            control: false,
            start: Start::Documents,
        };
        write(&file, &chosen).unwrap();
        assert_eq!(read(&fs::read_to_string(&file).unwrap()), chosen);
        chosen.shade = Shade::Light;
        write(&file, &chosen).unwrap();
        assert_eq!(read(&fs::read_to_string(&file).unwrap()), chosen);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_strange_file_changes_only_what_it_says_clearly() {
        for text in ["", "no json", "[]", "null", "{}"] {
            assert_eq!(read(text), DEFAULT, "{text}");
        }
        let mixed = r#"{"shade":"sepia","control":false,"start":7,"from_later":{"a":1}}"#;
        let expected = Prefs {
            control: false,
            ..DEFAULT
        };
        assert_eq!(read(mixed), expected);
    }

    #[test]
    fn each_start_is_a_folder() {
        for (start, name) in Start::ALL {
            assert!(start.folder().unwrap().is_absolute(), "{name}");
        }
    }
}
