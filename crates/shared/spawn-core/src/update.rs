//! New versions of Spawn: finding, checking and fetching them (feature
//! `update`). HUMAN-EYES PATH (AGENT.md §3.3): what passes here runs with
//! full rights on every computer.
//!
//! Each release has a **manifest** (its version, and the SHA-256 and size of
//! every setup file) and a signature over it by the release key. What makes
//! a file trustworthy is only that chain: the public key built into the
//! installed program, the signature, the hash. Neither the address it came
//! from nor HTTPS is relied on.
//!
//! - A manifest that is not newer than the installed version is ignored, so
//!   an old, signed release cannot be played back.
//! - Files are checked while they are written, into a folder only the system
//!   and administrators can change.
//! - Without a release key (a build before one was made, or a fork) nothing
//!   is looked for.

use std::{fmt, fs, io::Write as _, path::Path, str::FromStr, time::Duration};

use sha2::{Digest as _, Sha256};
use spawn_proto::{PublicKeyBytes, SignatureBytes};

use crate::{identity::NodeIdentity, join::parse_key};

/// The project's releases; `latest` always leads to the newest.
const RELEASES: &str = "https://github.com/musondaAlexander/spawn/releases";
/// The public half of the release key (`cargo xtask release-key`); empty
/// until there is one.
const RELEASE_KEY: &str = include_str!("../release-key.pub");
/// The manifest's file name in a release, and its signature's.
pub const MANIFEST: &str = "spawn-update.txt";
/// See [`MANIFEST`].
pub const SIGNATURE: &str = "spawn-update.sig";
/// What the signature covers before the manifest, so that a signature made
/// for anything else is never one for a release.
pub const DOMAIN: &[u8] = b"spawn release v1\n";
/// Set for a setup that an installed Spawn runs to update itself: nobody is
/// at the screen, and it changes the programs only.
pub const UPDATING: &str = "SPAWN_UPDATING";

const MAX_MANIFEST: usize = 64 * 1024;
const MAX_FILE: u64 = 500 * 1024 * 1024;
const CONNECT: Duration = Duration::from_secs(20);
/// A download may be slow, but not silent.
const SILENCE: Duration = Duration::from_secs(60);

/// A version, `major.minor.patch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl FromStr for Version {
    type Err = UpdateError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = text.split('.').collect();
        let number = |part: &str| {
            (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse().ok())
                .flatten()
                .ok_or(UpdateError::Manifest)
        };
        match parts.as_slice() {
            [major, minor, patch] => Ok(Self(number(major)?, number(minor)?, number(patch)?)),
            _ => Err(UpdateError::Manifest),
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Why there is no update, or it was not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UpdateError {
    /// The releases cannot be reached.
    #[error("the releases cannot be reached")]
    Unreachable,
    /// The signature is not the release key's.
    #[error("the release is not signed by Spawn's release key")]
    Signature,
    /// The manifest makes no sense.
    #[error("the release's list of files is damaged")]
    Manifest,
    /// A file is not the one that was signed.
    #[error("the downloaded file is not the one that was released")]
    File,
    /// This release has nothing for this system.
    #[error("the release has no setup file for this computer")]
    NoFile,
    /// The file could not be written.
    #[error("the update could not be saved")]
    Disk,
}

/// A setup file of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReleaseFile {
    name: String,
    sha256: [u8; 32],
    size: u64,
}

/// A checked manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Its version.
    pub version: Version,
    files: Vec<ReleaseFile>,
}

fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 || !text.is_ascii() {
        return None;
    }
    let mut out = [0; N];
    for (at, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[at * 2..at * 2 + 2], 16).ok()?;
    }
    Some(out)
}

impl Release {
    /// Reads a manifest whose signature by `key` is good.
    ///
    /// # Errors
    /// [`UpdateError::Signature`] or [`UpdateError::Manifest`].
    pub fn check(
        manifest: &[u8],
        signature: &str,
        key: &PublicKeyBytes,
    ) -> Result<Self, UpdateError> {
        let signature = unhex::<64>(signature.trim()).ok_or(UpdateError::Signature)?;
        let signed = [DOMAIN, manifest].concat();
        if !NodeIdentity::verify(key, &signed, &SignatureBytes::from(signature)) {
            return Err(UpdateError::Signature);
        }
        let text = std::str::from_utf8(manifest).map_err(|_| UpdateError::Manifest)?;
        let mut version = None;
        let mut files = Vec::new();
        for line in text.lines() {
            let words: Vec<&str> = line.split(' ').collect();
            match words.as_slice() {
                ["version", text] if version.is_none() => version = Some(text.parse()?),
                ["file", sha256, size, name] => files.push(ReleaseFile {
                    name: (*name).to_owned(),
                    sha256: unhex(sha256).ok_or(UpdateError::Manifest)?,
                    size: size
                        .parse()
                        .ok()
                        .filter(|size| (1..=MAX_FILE).contains(size))
                        .ok_or(UpdateError::Manifest)?,
                }),
                _ => return Err(UpdateError::Manifest),
            }
        }
        Ok(Self {
            version: version.ok_or(UpdateError::Manifest)?,
            files,
        })
    }

    fn file(&self, name: &str) -> Result<&ReleaseFile, UpdateError> {
        self.files
            .iter()
            .find(|file| file.name.eq_ignore_ascii_case(name))
            .ok_or(UpdateError::NoFile)
    }
}

/// What Spawn is on a computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edition {
    /// A computer that gets help.
    Client,
    /// The computer someone helps from.
    Controller,
    /// A team's server.
    Server,
}

/// The setup file of `edition` for this system, as releases name it (any
/// case).
#[must_use]
pub fn setup_file(edition: Edition) -> String {
    let start = match edition {
        Edition::Client => "spawn-client-setup",
        Edition::Controller => "spawn-control-setup",
        Edition::Server => "spawn-server-setup",
    };
    let end = if cfg!(windows) { ".exe" } else { "" };
    format!(
        "{start}-{}-{}{end}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// Where new versions come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// Somebody's own address with a release's files, or the project's.
    url: Option<String>,
    key: PublicKeyBytes,
}

impl Source {
    /// The project's releases, or `None` if this build has no release key.
    #[must_use]
    pub fn project() -> Option<Self> {
        let key = parse_key(RELEASE_KEY)?;
        Some(Self { url: None, key })
    }

    /// From a settings file: `updates = off` turns them off, `update_url`
    /// and `update_key` name releases of one's own.
    ///
    /// # Errors
    /// Which setting is wrong.
    pub fn from_conf(conf: &crate::conf::Conf) -> Result<Option<Self>, &'static str> {
        match conf.get("updates") {
            None | Some("on") => {}
            Some("off") => return Ok(None),
            Some(_) => return Err("updates (on or off)"),
        }
        match (conf.get("update_url"), conf.get("update_key")) {
            (None, None) => Ok(Self::project()),
            (Some(url), Some(key)) => {
                let key = parse_key(key).ok_or("update_key (64 hex characters)")?;
                if !(url.starts_with("https://") || url.starts_with("http://")) {
                    return Err("update_url (an https:// address)");
                }
                Ok(Some(Self::of(url, key)))
            }
            _ => Err("update_url and update_key (both or neither)"),
        }
    }

    /// Releases at `url` signed with `key`.
    #[must_use]
    pub fn of(url: &str, key: PublicKeyBytes) -> Self {
        Self {
            url: Some(url.trim_end_matches('/').to_owned()),
            key,
        }
    }

    fn newest(&self, file: &str) -> String {
        match &self.url {
            Some(url) => format!("{url}/{file}"),
            None => format!("{RELEASES}/latest/download/{file}"),
        }
    }

    /// From that very release: a newer one may come out meanwhile.
    fn of_version(&self, version: Version, file: &str) -> String {
        match &self.url {
            Some(url) => format!("{url}/{file}"),
            None => format!("{RELEASES}/download/v{version}/{file}"),
        }
    }

    /// Where people read what is new in `version`.
    #[must_use]
    pub fn notes(&self, version: &str) -> String {
        format!("{RELEASES}/tag/v{version}")
    }

    fn client() -> Result<reqwest::Client, UpdateError> {
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let tls = rustls::ClientConfig::builder_with_provider(crate::tls::provider())
            .with_safe_default_protocol_versions()
            .map_err(|_| UpdateError::Unreachable)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .user_agent("spawn")
            .connect_timeout(CONNECT)
            .read_timeout(SILENCE)
            .build()
            .map_err(|_| UpdateError::Unreachable)
    }

    async fn small(client: &reqwest::Client, url: String) -> Result<Vec<u8>, UpdateError> {
        let mut response = get(client, &url).await?;
        let mut out = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| UpdateError::Unreachable)?
        {
            out.extend_from_slice(&chunk);
            if out.len() > MAX_MANIFEST {
                return Err(UpdateError::Manifest);
            }
        }
        Ok(out)
    }

    /// The newest release, if it is newer than `installed`.
    ///
    /// # Errors
    /// [`UpdateError`].
    pub async fn newer_than(&self, installed: Version) -> Result<Option<Release>, UpdateError> {
        let client = Self::client()?;
        let manifest = Self::small(&client, self.newest(MANIFEST)).await?;
        let signature = Self::small(&client, self.newest(SIGNATURE)).await?;
        let signature = String::from_utf8(signature).map_err(|_| UpdateError::Signature)?;
        let release = Release::check(&manifest, &signature, &self.key)?;
        Ok((release.version > installed).then_some(release))
    }

    /// Fetches `name` of `release` to `dest`, whose folder must already be
    /// closed to everyone but the system and administrators. Nothing is left
    /// there unless it is exactly the released file.
    ///
    /// # Errors
    /// [`UpdateError`].
    pub async fn fetch(
        &self,
        release: &Release,
        name: &str,
        dest: &Path,
    ) -> Result<(), UpdateError> {
        let file = release.file(name)?;
        let fetched = self.write(release, file, dest).await;
        if fetched.is_err() {
            let _ = fs::remove_file(dest);
        }
        fetched
    }

    async fn write(
        &self,
        release: &Release,
        file: &ReleaseFile,
        dest: &Path,
    ) -> Result<(), UpdateError> {
        let url = self.of_version(release.version, &file.name);
        let mut response = get(&Self::client()?, &url).await?;
        let mut out = fs::File::create(dest).map_err(|_| UpdateError::Disk)?;
        let (mut hash, mut size) = (Sha256::new(), 0_u64);
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| UpdateError::Unreachable)?
        {
            size += chunk.len() as u64;
            if size > file.size {
                return Err(UpdateError::File);
            }
            hash.update(&chunk);
            out.write_all(&chunk).map_err(|_| UpdateError::Disk)?;
        }
        out.sync_all().map_err(|_| UpdateError::Disk)?;
        let sha256: [u8; 32] = hash.finalize().into();
        if size != file.size || sha256 != file.sha256 {
            return Err(UpdateError::File);
        }
        Ok(())
    }
}

async fn get(client: &reqwest::Client, url: &str) -> Result<reqwest::Response, UpdateError> {
    client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|err| {
            tracing::debug!(%err, "cannot fetch part of a release");
            UpdateError::Unreachable
        })
}

/// Runs a fetched setup file on its own, so that it goes on when it stops
/// the service that started it.
///
/// # Errors
/// If it cannot be started.
#[cfg(feature = "install")]
pub fn run_setup(setup: &Path) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let mut command;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command = Command::new(setup);
        command
            .arg("install")
            .env(UPDATING, "1")
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(setup, fs::Permissions::from_mode(0o700))?;
        // Stopping a unit ends everything it started, so this needs its own.
        command = Command::new("systemd-run");
        command
            .args(["--collect", "--quiet", "--setenv=SPAWN_UPDATING=1"])
            .arg(setup)
            .arg("install");
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    #[cfg(not(windows))]
    if !child.wait()?.success() {
        return Err(std::io::Error::other("systemd did not start the setup"));
    }
    #[cfg(windows)]
    let _ = child.try_wait();
    Ok(())
}

/// Whether this setup runs to update an installed Spawn ([`UPDATING`]).
#[must_use]
pub fn updating() -> bool {
    std::env::var_os(UPDATING).is_some()
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().fold(String::new(), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
    }

    fn sign(key: &NodeIdentity, manifest: &str) -> String {
        hex(&key.sign(&[DOMAIN, manifest.as_bytes()].concat()).0)
    }

    fn manifest(version: &str, name: &str, content: &[u8]) -> String {
        let sha256 = hex(&Sha256::digest(content));
        format!(
            "version {version}\nfile {sha256} {} {name}\n",
            content.len()
        )
    }

    #[test]
    fn versions_compare_as_numbers() {
        let version = |text: &str| text.parse::<Version>().unwrap();
        assert!(version("0.10.0") > version("0.9.9") && version("1.0.0") > version("0.99.0"));
        assert_eq!(version("0.4.0").to_string(), "0.4.0");
        for bad in [
            "", "1", "1.2", "1.2.3.4", "1.2.x", "v1.2.3", "1.2.+3", "1..3",
        ] {
            assert!(bad.parse::<Version>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_what_the_release_key_signed_is_a_release() {
        let (key, other) = (
            NodeIdentity::generate().unwrap(),
            NodeIdentity::generate().unwrap(),
        );
        let text = manifest("0.4.0", "spawn-client", b"program");
        let good = Release::check(text.as_bytes(), &sign(&key, &text), &key.public_key()).unwrap();
        assert_eq!(good.version, Version(0, 4, 0));
        assert!(good.file("SPAWN-Client").is_ok(), "names in any case");
        assert_eq!(good.file("spawn-server"), Err(UpdateError::NoFile));

        let refused = |text: &str, signature: &str| {
            Release::check(text.as_bytes(), signature, &key.public_key()).unwrap_err()
        };
        assert_eq!(refused(&text, &sign(&other, &text)), UpdateError::Signature);
        let changed = text.replace("0.4.0", "0.5.0");
        assert_eq!(
            refused(&changed, &sign(&key, &text)),
            UpdateError::Signature
        );
        // A signature of the same key for something else.
        let bare = hex(&key.sign(text.as_bytes()).0);
        assert_eq!(refused(&text, &bare), UpdateError::Signature);
        assert_eq!(refused(&text, ""), UpdateError::Signature);
        for nonsense in ["", "file x 1 a\n", "version 1.2\n", "version 1.2.3\nmore\n"] {
            assert_eq!(
                refused(nonsense, &sign(&key, nonsense)),
                UpdateError::Manifest
            );
        }
    }

    #[test]
    fn settings_choose_where_updates_come_from() {
        let read = |text: &str| Source::from_conf(&crate::conf::Conf::parse(text, "t").unwrap());
        assert_eq!(read(""), Ok(Source::project()));
        assert_eq!(read("updates = off\n"), Ok(None));
        let key = "ab".repeat(32);
        let own = read(&format!(
            "update_url = https://x.test/r/\nupdate_key = {key}\n"
        ));
        assert_eq!(own.unwrap().unwrap().newest("a"), "https://x.test/r/a");
        for bad in [
            "updates = maybe\n",
            "update_url = https://x.test\n",
            "update_key = ab\n",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }

    /// A small web server with these files.
    async fn serve(files: Vec<(&'static str, Vec<u8>)>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = [0; 2048];
                let read = stream.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..read]).into_owned();
                let path = request.split(' ').nth(1).unwrap().trim_start_matches('/');
                let (status, body) = files
                    .iter()
                    .find(|(name, _)| *name == path)
                    .map_or(("404 Not Found", &b""[..]), |(_, body)| ("200 OK", body));
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(body).await;
            }
        });
        url
    }

    #[tokio::test]
    async fn a_file_is_kept_only_if_it_is_the_released_one() {
        let key = NodeIdentity::generate().unwrap();
        let dir = std::env::temp_dir().join(format!("spawn-update-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("setup");
        for (served, expected) in [
            (&b"program"[..], Ok(())),
            (b"progrXm", Err(UpdateError::File)),
            (b"prog", Err(UpdateError::File)),
            (b"program and more", Err(UpdateError::File)),
        ] {
            let text = manifest("0.4.0", "setup", b"program");
            let url = serve(vec![
                (SIGNATURE, sign(&key, &text).into_bytes()),
                (MANIFEST, text.into_bytes()),
                ("setup", served.to_vec()),
            ])
            .await;
            let source = Source::of(&url, key.public_key());
            assert_eq!(
                source.newer_than(Version(0, 4, 0)).await,
                Ok(None),
                "not newer"
            );
            assert_eq!(source.newer_than(Version(1, 0, 0)).await, Ok(None), "older");
            let release = source.newer_than(Version(0, 3, 9)).await.unwrap().unwrap();
            assert_eq!(source.fetch(&release, "setup", &dest).await, expected);
            assert_eq!(dest.exists(), expected.is_ok());
        }
        fs::remove_dir_all(&dir).unwrap();
        let nobody = Source::of("http://127.0.0.1:9", key.public_key());
        assert_eq!(
            nobody.newer_than(Version(0, 0, 0)).await,
            Err(UpdateError::Unreachable)
        );
    }
}
