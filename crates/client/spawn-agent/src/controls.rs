//! Which control machines have access to this computer, on disk. HUMAN-EYES
//! PATH: a file here lets its control machine run commands.
//!
//! - The **home** control machine comes from the setup file (`agent.conf`,
//!   `node.id`). A person can turn its access off; the marker file
//!   `home.off` remembers that. `home.always` remembers that it sees the
//!   screen without asking.
//! - **Others** were accepted by a person at this computer, one file each in
//!   `controls/`, and are deleted when their access ends.
//!
//! All of it is in the agent's data directory, closed to everyone but the
//! system and administrators.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use spawn_core::{conf::Conf, net};
use spawn_proto::{NodeId, PublicKeyBytes};

use crate::{config, host};

/// Most accepted control machines at a time.
pub(crate) const MAX_ACCEPTED: usize = 16;
/// Longest name shown for a person or machine.
const MAX_NAME: usize = 48;
/// Most address hints kept for one control machine.
const MAX_ADDRESSES: usize = 8;

/// A control machine a person accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Control {
    /// Its public key: what is dialled, and the only key accepted there.
    pub key: PublicKeyBytes,
    /// Who asked (a claim).
    pub who: String,
    /// Its machine name (a claim).
    pub machine: String,
    /// Its relay, if not the public default.
    pub relay: Option<String>,
    /// Direct address hints.
    pub addresses: Vec<String>,
    /// This computer's id there.
    pub node_id: NodeId,
    /// A server a person here joined by its number, not one that asked;
    /// `who` is then the server's name.
    pub server: bool,
    /// An administrator here lets it see and control the screen without
    /// asking. Ends with its access.
    pub always: bool,
}

/// A name someone sent, made safe to show and store: no control or
/// direction-changing characters, single spaces, a sensible length.
pub(crate) fn clean_name(text: &str) -> String {
    let visible: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| {
            !c.is_control()
                && !matches!(*c,
                    '\u{200B}'..='\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{206F}'
                    | '\u{FEFF}')
        })
        .collect();
    let words: Vec<&str> = visible.split_whitespace().collect();
    words.join(" ").chars().take(MAX_NAME).collect()
}

/// Address hints someone sent: only plain `host:port` ones, and not many.
pub(crate) fn clean_addresses(addresses: Vec<String>) -> Vec<String> {
    addresses
        .into_iter()
        .filter(|address| {
            address.len() <= 255
                && address.contains(':')
                && address
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".:-_[]%".contains(c))
        })
        .take(MAX_ADDRESSES)
        .collect()
}

/// A relay someone sent, if it is one the transport accepts.
pub(crate) fn clean_relay(relay: Option<String>) -> Option<String> {
    relay.filter(|url| {
        url.len() <= 255 && matches!(url.parse(), Ok(net::Relays::Custom(urls)) if urls.len() == 1)
    })
}

impl Control {
    fn render(&self) -> String {
        Conf::render(
            "A control machine a person at this computer accepted.",
            &[
                ("key", &self.key.to_hex()),
                ("who", &self.who),
                ("machine", &self.machine),
                ("relay", self.relay.as_deref().unwrap_or_default()),
                ("addresses", &self.addresses.join(", ")),
                ("node_id", &self.node_id.0),
                ("joined_by_number", if self.server { "yes" } else { "no" }),
                ("always_allow", if self.always { "yes" } else { "no" }),
            ],
        )
    }

    fn parse(conf: &Conf) -> Option<Self> {
        Some(Self {
            key: net::parse_key(conf.get("key")?).ok()?,
            who: conf.get("who").unwrap_or_default().to_owned(),
            machine: conf.get("machine").unwrap_or_default().to_owned(),
            relay: conf.get("relay").map(str::to_owned),
            addresses: conf.list("addresses"),
            node_id: NodeId::from(conf.get("node_id")?),
            server: conf.get("joined_by_number") == Some("yes"),
            always: conf.get("always_allow") == Some("yes"),
        })
    }
}

/// The files, next to the node key.
#[derive(Debug, Clone)]
pub(crate) struct Store {
    dir: PathBuf,
    home_off: PathBuf,
    home_always: PathBuf,
    /// From 0.6.0: everyone with access sees the screen without asking.
    screen_unasked: PathBuf,
}

/// Deletes a file that may not be there.
fn delete(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

impl Store {
    pub(crate) fn beside(key_file: &Path) -> Self {
        Self {
            dir: key_file.with_file_name("controls"),
            home_off: key_file.with_file_name("home.off"),
            home_always: key_file.with_file_name("home.always"),
            screen_unasked: key_file.with_file_name("screen.unasked"),
        }
    }

    fn file(&self, key: &PublicKeyBytes) -> PathBuf {
        self.dir.join(format!("{}.conf", key.to_hex()))
    }

    /// Every accepted control machine. A damaged file gives no access.
    pub(crate) fn load(&self) -> Vec<Control> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut controls: Vec<Control> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "conf"))
            .filter_map(|entry| {
                let path = entry.path();
                let control = Conf::load(&path)
                    .ok()
                    .flatten()
                    .as_ref()
                    .and_then(Control::parse);
                if control.is_none() {
                    tracing::warn!(file = %path.display(), "ignoring a damaged access file");
                }
                control
            })
            .collect();
        controls.sort_by_key(|control| (control.who.clone(), control.key.0));
        controls
    }

    /// Remembers an accepted control machine.
    pub(crate) fn save(&self, control: &Control) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let path = self.file(&control.key);
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, control.render())?;
        fs::rename(&tmp, &path)
    }

    /// Ends an accepted control machine's access.
    pub(crate) fn remove(&self, key: &PublicKeyBytes) -> io::Result<()> {
        delete(&self.file(key))
    }

    /// Whether a person turned the home control machine's access off.
    pub(crate) fn home_is_off(&self) -> bool {
        self.home_off.exists()
    }

    pub(crate) fn set_home_off(&self, off: bool) -> io::Result<()> {
        if off {
            fs::write(&self.home_off, "Access was turned off at this computer.\n")
        } else {
            delete(&self.home_off)
        }
    }

    /// Whether the home control machine sees the screen without asking.
    pub(crate) fn home_is_always(&self) -> bool {
        self.home_always.exists()
    }

    pub(crate) fn set_home_always(&self, always: bool) -> io::Result<()> {
        if always {
            fs::write(&self.home_always, "It sees the screen without asking.\n")
        } else {
            delete(&self.home_always)
        }
    }

    /// Until 0.6.0 one setting let everyone with access see the screen
    /// without asking. Now each of them is allowed by itself: those who have
    /// access when this version starts keep what they could do, and nobody
    /// who comes later gets it.
    pub(crate) fn take_over_old_setting(&self, home: bool) -> io::Result<()> {
        if !self.screen_unasked.exists() {
            return Ok(());
        }
        for mut control in self.load() {
            control.always = true;
            self.save(&control)?;
        }
        if home {
            self.set_home_always(true)?;
        }
        delete(&self.screen_unasked)
    }

    /// Forgets everyone (a new key: nobody has access any more).
    pub(crate) fn clear(&self) -> io::Result<()> {
        match fs::remove_dir_all(&self.dir) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
        delete(&self.screen_unasked)?;
        self.set_home_always(false)?;
        self.set_home_off(false)
    }
}

/// Prepares a new code: ends everyone's access, then deletes this
/// computer's key and what belongs to it. The next start makes a new key.
///
/// # Errors
/// If something could not be deleted. Access goes first, so stopping
/// halfway never leaves someone in.
pub fn start_over(key_file: &Path) -> io::Result<()> {
    let store = Store::beside(key_file);
    store.clear()?;
    // The setup file's control machine does not know the new key either: it
    // has to ask like everyone else.
    store.set_home_off(true)?;
    for file in [
        host::node_id_file(key_file),
        config::enroll_token_file(key_file),
        key_file.to_owned(),
    ] {
        match fs::remove_file(file) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(key: u8) -> Control {
        Control {
            key: PublicKeyBytes::from([key; 32]),
            who: "alex".into(),
            machine: "ALEX-PC".into(),
            relay: None,
            addresses: vec!["10.0.0.5:4433".into()],
            node_id: NodeId::from("n_1a2b3c4d"),
            server: key.is_multiple_of(2),
            always: key.is_multiple_of(3),
        }
    }

    #[test]
    fn access_is_kept_and_taken_away() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::beside(&dir.path().join("node.key"));
        assert!(store.load().is_empty() && !store.home_is_off());
        store.save(&control(1)).unwrap();
        store.save(&control(2)).unwrap();
        assert_eq!(store.load(), [control(1), control(2)]);

        // A damaged file gives nobody access and hides no other.
        fs::write(dir.path().join("controls").join("x.conf"), "key = zz\n").unwrap();
        assert_eq!(store.load().len(), 2);

        store.remove(&control(1).key).unwrap();
        store.remove(&control(1).key).unwrap();
        assert_eq!(store.load(), [control(2)]);

        store.set_home_off(true).unwrap();
        assert!(store.home_is_off());
        store.clear().unwrap();
        assert!(store.load().is_empty() && !store.home_is_off());
    }

    /// Who could see the screen without asking still can after the update,
    /// and it does not spread to anybody else.
    #[test]
    fn the_old_setting_becomes_one_for_each() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::beside(&dir.path().join("node.key"));
        let old = dir.path().join("screen.unasked");
        store.save(&control(1)).unwrap();
        store.take_over_old_setting(true).unwrap();
        assert!(!store.load()[0].always && !store.home_is_always());

        fs::write(&old, "The screen is shown without asking.\n").unwrap();
        store.take_over_old_setting(true).unwrap();
        assert!(store.load()[0].always && store.home_is_always() && !old.exists());
        store.save(&control(2)).unwrap();
        store.take_over_old_setting(true).unwrap();
        assert!(
            !store
                .load()
                .iter()
                .any(|c| c.key == control(2).key && c.always)
        );

        store.clear().unwrap();
        assert!(!store.home_is_always());
        fs::write(&old, "x").unwrap();
        store.take_over_old_setting(false).unwrap();
        assert!(!store.home_is_always(), "a home that is off gets nothing");
    }

    /// An access file from 0.6.0 does not know the setting.
    #[test]
    fn without_a_word_about_it_the_person_is_asked() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::beside(&dir.path().join("node.key"));
        store.save(&control(3)).unwrap();
        assert!(store.load()[0].always);
        let file = store.file(&control(3).key);
        let text = fs::read_to_string(&file).unwrap();
        let old: String = text
            .lines()
            .filter(|line| !line.starts_with("always_allow"))
            .map(|line| format!("{line}\n"))
            .collect();
        fs::write(&file, old).unwrap();
        assert!(!store.load()[0].always);
    }

    #[test]
    fn a_new_code_leaves_nothing_of_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("node.key");
        for file in ["node.key", "node.id", "enroll.token", "agent.log"] {
            fs::write(dir.path().join(file), "x").unwrap();
        }
        let store = Store::beside(&key);
        store.save(&control(1)).unwrap();
        start_over(&key).unwrap();
        assert!(store.load().is_empty() && store.home_is_off());
        for file in ["node.key", "node.id", "enroll.token"] {
            assert!(!dir.path().join(file).exists(), "{file}");
        }
        assert!(dir.path().join("agent.log").exists());
        start_over(&key).unwrap();
    }

    #[test]
    fn names_from_outside_are_harmless() {
        assert_eq!(clean_name("  Alex   Musonda "), "Alex Musonda");
        assert_eq!(clean_name("a\nnode_id = n_evil\tb"), "a node_id = n_evil b");
        assert_eq!(clean_name("abc\u{202E}gpj.exe\u{200B}"), "abcgpj.exe");
        assert_eq!(clean_name(&"x".repeat(500)).len(), MAX_NAME);
        let mut hostile = control(3);
        hostile.who = clean_name("a\nkey = 00");
        let dir = tempfile::tempdir().unwrap();
        let store = Store::beside(&dir.path().join("node.key"));
        store.save(&hostile).unwrap();
        assert_eq!(store.load(), [hostile]);
    }

    #[test]
    fn only_plain_addresses_and_relays_are_kept() {
        assert_eq!(
            clean_addresses(vec![
                "192.168.1.10:4433".into(),
                "ALEX-PC:4433".into(),
                "no-port".into(),
                "a b:1".into(),
                "x:1\nkey = 1".into(),
            ]),
            ["192.168.1.10:4433", "ALEX-PC:4433"]
        );
        let good = Some("https://relay.example.com/".to_owned());
        assert_eq!(clean_relay(good.clone()), good);
        assert_eq!(clean_relay(Some("disabled".into())), None);
        assert_eq!(clean_relay(Some("nonsense here".into())), None);
        assert_eq!(clean_relay(None), None);
    }
}
