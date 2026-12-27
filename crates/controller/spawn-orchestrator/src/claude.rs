//! Claude Code on the control machine. HUMAN-EYES PATH (AGENT.md §3.3):
//! setup prepares it for the person installing, so that in a session in any
//! folder "can you connect to Spawn?" just works, with nothing to paste:
//!
//! - **Its own key:** `claude.conf` next to the person's `client.conf`,
//!   with a technician token for the user `claude`. It can look at machines
//!   and run commands, but the control service never lets it approve or
//!   remove machines or issue tokens. `spawn` reads it when Claude Code runs
//!   it, so the audit log names Claude ([`spawn_cli::Settings::resolve`]).
//! - **The Spawn skill** (`~/.claude/skills/spawn/SKILL.md`): the commands,
//!   long jobs and the rules.
//! - **Permission rules** in `~/.claude/settings.json`: the commands for
//!   looking and running are allowed without asking, those for people are
//!   blocked. A convenience, not the protection: the same program started
//!   another way does not match them. The key is the limit.
//!
//! Uninstalling removes all three and leaves the person's own settings as
//! they were, key order included.

use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, MapAccess, SeqAccess, Visitor},
    ser::{SerializeMap, SerializeSeq},
};
use spawn_core::install::{self, Invoker};

/// The skill setup writes.
pub const SKILL: &str = include_str!("claude/SKILL.md");
/// How setup recognises its own skill, so it never replaces or removes a
/// skill of the person's that happens to be called `spawn`.
const SKILL_MARK: &str = "Written by Spawn Control setup";
/// The user Claude's token belongs to, as the audit log shows it.
pub const USER: &str = "claude";

/// Commands Claude may run without asking.
pub const ALLOWED: &[&str] = &[
    "whoami",
    "ls",
    "info",
    "exec",
    "job",
    "ticket",
    "node pending",
    "status",
    "help",
];
/// Commands for people. Some exist today; `approve`, `deny`, `revoke`,
/// `kill` and `node revoke` are planned (SPAWN.md §9) and blocked before
/// they arrive.
pub const FOR_PEOPLE: &[&str] = &[
    "node approve",
    "node deny",
    "node revoke",
    "approve",
    "deny",
    "revoke",
    "kill",
    "admin",
    "enroll-token",
    "node-installer",
    "dashboard",
    "install",
    "uninstall",
    "serve",
];

/// The rules for one command: with and without `--json`, for each of Claude
/// Code's command tools (Bash everywhere, PowerShell on Windows).
#[must_use]
pub fn forms(command: &str) -> Vec<String> {
    let tools: &[&str] = if cfg!(windows) {
        &["Bash", "PowerShell"]
    } else {
        &["Bash"]
    };
    tools
        .iter()
        .flat_map(|tool| {
            [
                format!("{tool}(spawn {command} *)"),
                format!("{tool}(spawn --json {command} *)"),
            ]
        })
        .collect()
}

/// The `allow` rules setup adds.
#[must_use]
pub fn allow_rules() -> Vec<String> {
    ALLOWED.iter().flat_map(|command| forms(command)).collect()
}

/// The `deny` rules setup adds: the commands for people, and reading
/// Spawn's settings folder (`spawn_dir`), which holds the keys (Claude's and
/// the person's).
#[must_use]
pub fn deny_rules(spawn_dir: &Path) -> Vec<String> {
    let mut rules: Vec<String> = FOR_PEOPLE
        .iter()
        .flat_map(|command| forms(command))
        .collect();
    rules.push(read_rule(spawn_dir));
    rules
}

/// A `Read` rule for everything in `dir`, as an absolute path: `//` and the
/// path in POSIX form, which is how Claude Code matches paths on Windows
/// too (`C:\Users\alex` is `/c/Users/alex`).
fn read_rule(dir: &Path) -> String {
    let path = dir.to_string_lossy().replace('\\', "/");
    let path = match path.as_bytes() {
        [drive, b':', ..] if drive.is_ascii_alphabetic() => {
            format!("/{}{}", drive.to_ascii_lowercase() as char, &path[2..])
        }
        _ => path,
    };
    format!("Read(/{}/**)", path.trim_end_matches('/'))
}

/// Where the skill goes.
#[must_use]
pub fn skill_file(home: &Path) -> PathBuf {
    home.join(".claude")
        .join("skills")
        .join("spawn")
        .join("SKILL.md")
}

/// Claude Code's settings for the person, in every folder.
#[must_use]
pub fn settings_file(home: &Path) -> PathBuf {
    home.join(".claude").join("settings.json")
}

/// Writes the skill (also replacing an older version of it).
///
/// # Errors
/// When a skill of the person's has the name, or writing fails.
pub fn install_skill(invoker: &Invoker) -> anyhow::Result<PathBuf> {
    let path = skill_file(&invoker.home);
    if let Ok(existing) = fs::read_to_string(&path)
        && !existing.contains(SKILL_MARK)
    {
        bail!(
            "{} is a skill of yours, so it was left as it is",
            path.display()
        );
    }
    install::write_in_home(invoker, &path, SKILL)?;
    Ok(path)
}

/// Adds the permission rules to the person's Claude Code settings.
///
/// # Errors
/// When the settings file cannot be read or understood (it is then left
/// alone), or writing fails.
pub fn install_permissions(invoker: &Invoker) -> anyhow::Result<PathBuf> {
    let path = settings_file(&invoker.home);
    let text = match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
    };
    let edit = add_rules(text.as_deref(), &invoker.config_dir)
        .with_context(|| path.display().to_string())?;
    if let Edit::Write(text) = edit {
        install::write_in_home(invoker, &path, &text)?;
    }
    Ok(path)
}

/// Removes the skill and the permission rules from the person's `home`
/// (`spawn_dir`: their Spawn settings folder, as setup wrote the rules for
/// it); returns what went wrong.
#[must_use]
pub fn uninstall(home: &Path, spawn_dir: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    let skill = skill_file(home);
    if fs::read_to_string(&skill).is_ok_and(|text| text.contains(SKILL_MARK)) {
        if let Err(err) = fs::remove_file(&skill) {
            problems.push(format!("{}: {err}", skill.display()));
        }
        // Each only when empty.
        for dir in skill.ancestors().skip(1).take(2) {
            let _ = fs::remove_dir(dir);
        }
    }
    let settings = settings_file(home);
    if let Ok(text) = fs::read_to_string(&settings) {
        let done = match remove_rules(&text, spawn_dir) {
            Ok(Edit::Unchanged) => Ok(()),
            Ok(Edit::Write(text)) => fs::write(&settings, text),
            Ok(Edit::Remove) => fs::remove_file(&settings),
            Err(err) => Err(io::Error::other(err)),
        };
        if let Err(err) = done {
            problems.push(format!("{}: {err}", settings.display()));
        }
    }
    problems
}

/// What to do with a settings file.
#[derive(Debug, PartialEq, Eq)]
pub enum Edit {
    /// Nothing to change.
    Unchanged,
    /// Write this text.
    Write(String),
    /// Nothing is left in it: remove the file.
    Remove,
}

/// A settings file setup will not change.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// Not JSON.
    #[error("not valid JSON ({0}), so it was left as it is")]
    Invalid(serde_json::Error),
    /// JSON, but not shaped as Claude Code's settings are.
    #[error("`{0}` is not what Claude Code expects, so the file was left as it is")]
    Shape(&'static str),
}

/// Adds the rules to a settings file's text (`None`: no file yet), for the
/// Spawn settings folder `spawn_dir`.
///
/// # Errors
/// [`SettingsError`]: the file is then left alone.
pub fn add_rules(text: Option<&str>, spawn_dir: &Path) -> Result<Edit, SettingsError> {
    let mut root = match text.map(without_bom).map(str::trim) {
        None | Some("") => Json::Object(Vec::new()),
        Some(text) => serde_json::from_str(text).map_err(SettingsError::Invalid)?,
    };
    let Json::Object(top) = &mut root else {
        return Err(SettingsError::Shape("the file"));
    };
    let Json::Object(permissions) = entry(top, "permissions", || Json::Object(Vec::new())) else {
        return Err(SettingsError::Shape("permissions"));
    };
    let mut changed = false;
    for (kind, rules) in [("allow", allow_rules()), ("deny", deny_rules(spawn_dir))] {
        let Json::Array(list) = entry(permissions, kind, || Json::Array(Vec::new())) else {
            return Err(SettingsError::Shape(kind));
        };
        for rule in rules {
            let rule = Json::String(rule);
            if !list.contains(&rule) {
                list.push(rule);
                changed = true;
            }
        }
    }
    Ok(if changed {
        Edit::Write(render(&root))
    } else {
        Edit::Unchanged
    })
}

/// Removes the rules from a settings file's text, and the lists and the
/// `permissions` object if that leaves them empty.
///
/// # Errors
/// [`SettingsError`]: the file is then left alone.
pub fn remove_rules(text: &str, spawn_dir: &Path) -> Result<Edit, SettingsError> {
    let text = without_bom(text).trim();
    if text.is_empty() {
        return Ok(Edit::Unchanged);
    }
    let mut root: Json = serde_json::from_str(text).map_err(SettingsError::Invalid)?;
    let Json::Object(top) = &mut root else {
        return Err(SettingsError::Shape("the file"));
    };
    let ours: Vec<Json> = allow_rules()
        .into_iter()
        .chain(deny_rules(spawn_dir))
        .map(Json::String)
        .collect();
    let mut changed = false;
    if let Some(Json::Object(permissions)) = get(top, "permissions") {
        for kind in ["allow", "deny"] {
            if let Some(Json::Array(list)) = get(permissions, kind) {
                let before = list.len();
                list.retain(|rule| !ours.contains(rule));
                changed |= list.len() != before;
            }
        }
        if changed {
            permissions.retain(|(key, value)| {
                !(matches!(key.as_str(), "allow" | "deny")
                    && matches!(value, Json::Array(list) if list.is_empty()))
            });
        }
    }
    if changed {
        top.retain(|(key, value)| {
            !(key == "permissions" && matches!(value, Json::Object(entries) if entries.is_empty()))
        });
    }
    Ok(match (changed, top.is_empty()) {
        (false, _) => Edit::Unchanged,
        (true, true) => Edit::Remove,
        (true, false) => Edit::Write(render(&root)),
    })
}

fn without_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

fn render(root: &Json) -> String {
    // Serializing this type cannot fail: every key is a string.
    let mut text = serde_json::to_string_pretty(root).unwrap_or_default();
    text.push('\n');
    text
}

fn get<'a>(entries: &'a mut [(String, Json)], key: &str) -> Option<&'a mut Json> {
    entries
        .iter_mut()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

fn entry<'a>(
    entries: &'a mut Vec<(String, Json)>,
    key: &str,
    missing: impl FnOnce() -> Json,
) -> &'a mut Json {
    let at = match entries.iter().position(|(name, _)| name == key) {
        Some(at) => at,
        None => {
            entries.push((key.to_owned(), missing()));
            entries.len() - 1
        }
    };
    &mut entries[at].1
}

/// A JSON value that keeps the order of object keys, so rewriting the
/// person's settings file changes only what setup adds or removes.
#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(JsonVisitor)
    }
}

struct JsonVisitor;

impl<'de> Visitor<'de> for JsonVisitor {
    type Value = Json;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Json, E> {
        Ok(Json::Null)
    }

    fn visit_none<E>(self) -> Result<Json, E> {
        Ok(Json::Null)
    }

    fn visit_bool<E>(self, value: bool) -> Result<Json, E> {
        Ok(Json::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Json, E> {
        Ok(Json::Number(value.into()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Json, E> {
        Ok(Json::Number(value.into()))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Json, E> {
        serde_json::Number::from_f64(value)
            .map(Json::Number)
            .ok_or_else(|| E::custom("not a JSON number"))
    }

    fn visit_str<E>(self, value: &str) -> Result<Json, E> {
        Ok(Json::String(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Json, E> {
        Ok(Json::String(value))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(Json::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
        let mut entries = Vec::new();
        while let Some(entry) = map.next_entry::<String, Json>()? {
            entries.push(entry);
        }
        Ok(Json::Object(entries))
    }
}

impl Serialize for Json {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Number(value) => value.serialize(serializer),
            Self::String(value) => serializer.serialize_str(value),
            Self::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            Self::Object(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEIRS: &str = r#"{
  "permissions": {
    "allow": [
      "Bash(npm run *)"
    ],
    "additionalDirectories": [
      "D:\\work"
    ]
  },
  "enabledPlugins": {
    "z-plugin": true,
    "a-plugin": false
  },
  "effortLevel": "high",
  "cleanupPeriodDays": 30,
  "ratio": 1.5
}
"#;

    fn spawn_dir() -> &'static Path {
        Path::new(r"C:\Users\alex\AppData\Roaming\Spawn")
    }

    fn add(text: Option<&str>) -> Result<Edit, SettingsError> {
        add_rules(text, spawn_dir())
    }

    fn remove(text: &str) -> Result<Edit, SettingsError> {
        remove_rules(text, spawn_dir())
    }

    fn written(edit: Edit) -> String {
        match edit {
            Edit::Write(text) => text,
            other => panic!("expected a write, got {other:?}"),
        }
    }

    #[test]
    fn rules_are_added_once_and_the_rest_is_kept_in_order() {
        let added = written(add(Some(THEIRS)).unwrap());
        let value: serde_json::Value = serde_json::from_str(&added).unwrap();
        let allow = value["permissions"]["allow"].as_array().unwrap();
        assert_eq!(allow[0], "Bash(npm run *)");
        assert!(allow.iter().any(|rule| rule == "Bash(spawn --json ls *)"));
        let deny = value["permissions"]["deny"].as_array().unwrap();
        assert!(deny.iter().any(|rule| rule == "Bash(spawn node approve *)"));
        assert!(
            deny.iter()
                .any(|rule| rule == "Read(//c/Users/alex/AppData/Roaming/Spawn/**)")
        );
        // Key order and values stay as the person had them.
        let at = |key: &str| added.find(key).unwrap();
        assert!(at("\"permissions\"") < at("\"enabledPlugins\""));
        assert!(at("\"z-plugin\"") < at("\"a-plugin\""));
        assert!(at("\"enabledPlugins\"") < at("\"effortLevel\""));
        assert!(added.contains("\"ratio\": 1.5") && added.contains(r#""D:\\work""#));
        // Running setup again changes nothing.
        assert_eq!(add(Some(&added)).unwrap(), Edit::Unchanged);
        // Uninstalling gives the person's file back exactly.
        assert_eq!(written(remove(&added).unwrap()), THEIRS);
    }

    #[test]
    fn a_new_settings_file_is_removed_again() {
        let added = written(add(None).unwrap());
        assert!(added.starts_with("{\n  \"permissions\": {\n    \"allow\": [\n"));
        assert_eq!(remove(&added).unwrap(), Edit::Remove);
        assert!(matches!(add(Some("\u{feff}  \n")), Ok(Edit::Write(_))));
    }

    #[test]
    fn files_setup_does_not_understand_are_left_alone() {
        for text in ["{ \"permissions\": ", "[1, 2]", "{\"permissions\": []}"] {
            assert!(add(Some(text)).is_err(), "{text}");
        }
        assert!(add(Some(r#"{"permissions": {"deny": "x"}}"#)).is_err());
        assert!(remove("not json").is_err());
        assert_eq!(remove(THEIRS).unwrap(), Edit::Unchanged);
    }

    #[test]
    fn the_person_s_own_spawn_rules_stay() {
        let mine = r#"{"permissions": {"allow": ["Bash(spawn:*)"]}}"#;
        let added = written(add(Some(mine)).unwrap());
        let removed = written(remove(&added).unwrap());
        let value: serde_json::Value = serde_json::from_str(&removed).unwrap();
        assert_eq!(
            value,
            serde_json::json!({ "permissions": { "allow": ["Bash(spawn:*)"] } })
        );
    }

    #[test]
    fn the_settings_folder_is_named_as_claude_code_matches_it() {
        assert_eq!(
            read_rule(spawn_dir()),
            "Read(//c/Users/alex/AppData/Roaming/Spawn/**)"
        );
        assert_eq!(
            read_rule(Path::new("/home/alex/.config/spawn/")),
            "Read(//home/alex/.config/spawn/**)"
        );
    }

    #[test]
    fn rules_never_allow_a_command_for_people() {
        for allowed in ALLOWED {
            for blocked in FOR_PEOPLE {
                assert!(
                    allowed != blocked && !blocked.starts_with(&format!("{allowed} ")),
                    "allowing `{allowed}` would allow `{blocked}`"
                );
            }
        }
        let allow = allow_rules();
        for rule in deny_rules(spawn_dir()) {
            assert!(!allow.contains(&rule), "{rule} is both allowed and denied");
        }
    }

    #[test]
    fn setup_installs_and_removes_everything_and_keeps_the_rest() {
        let home = tempfile::tempdir().unwrap();
        let invoker = Invoker {
            user: "alex".into(),
            sid: None,
            ids: None,
            config_dir: spawn_dir().to_path_buf(),
            desktop: home.path().to_path_buf(),
            home: home.path().to_path_buf(),
        };
        // Twice: running setup again replaces the skill and adds nothing.
        for _ in 0..2 {
            assert_eq!(install_skill(&invoker).unwrap(), skill_file(home.path()));
            install_permissions(&invoker).unwrap();
        }
        assert_eq!(fs::read_to_string(skill_file(home.path())).unwrap(), SKILL);
        assert!(uninstall(home.path(), spawn_dir()).is_empty());
        assert!(!settings_file(home.path()).exists());
        assert!(
            home.path().join(".claude").exists(),
            "only its own folders go"
        );
        // With the person's own settings, those come back as they were.
        fs::write(settings_file(home.path()), THEIRS).unwrap();
        install_permissions(&invoker).unwrap();
        assert_ne!(
            fs::read_to_string(settings_file(home.path())).unwrap(),
            THEIRS
        );
        assert!(uninstall(home.path(), spawn_dir()).is_empty());
        assert_eq!(
            fs::read_to_string(settings_file(home.path())).unwrap(),
            THEIRS
        );
        // A file it cannot understand is reported and left alone.
        fs::write(settings_file(home.path()), "{ oops").unwrap();
        assert!(install_permissions(&invoker).is_err());
        assert_eq!(uninstall(home.path(), spawn_dir()).len(), 1);
        assert_eq!(
            fs::read_to_string(settings_file(home.path())).unwrap(),
            "{ oops"
        );
    }

    #[test]
    fn the_skill_is_recognised_as_setup_s_own() {
        assert!(SKILL.starts_with("---\nname: spawn\ndescription: "));
        assert!(SKILL.contains(SKILL_MARK));
        let home = tempfile::tempdir().unwrap();
        let skill = skill_file(home.path());
        fs::create_dir_all(skill.parent().unwrap()).unwrap();
        fs::write(&skill, "---\nname: spawn\n---\nmine").unwrap();
        assert!(uninstall(home.path(), spawn_dir()).is_empty());
        assert!(skill.exists(), "the person's own skill was removed");
        fs::write(&skill, SKILL).unwrap();
        fs::write(settings_file(home.path()), written(add(None).unwrap())).unwrap();
        assert!(uninstall(home.path(), spawn_dir()).is_empty());
        assert!(!skill.exists() && !home.path().join(".claude/skills").exists());
        assert!(!settings_file(home.path()).exists());
    }
}
