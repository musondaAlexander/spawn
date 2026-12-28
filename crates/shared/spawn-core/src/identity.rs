//! Node identity: an ed25519 keypair kept in an owner-only key file
//! (SPAWN.md §4.1, §7). HUMAN-EYES PATH (AGENT.md §3.3).
//!
//! Key file format: the 9-byte magic `SPAWNKEY1` followed by the 32-byte
//! secret seed. Permissions are restricted **before** the secret is written:
//! - Unix: created with mode `0600`; loading refuses group/other access.
//! - Windows: inheritance removed and access granted only to SYSTEM and the
//!   file's owner (OWNER RIGHTS), via `%SystemRoot%\System32\icacls.exe`
//!   with well-known SIDs (locale-independent, no `unsafe`).
//!
//! The secret never leaves this module: no accessor, and `Debug` prints only
//! the fingerprint.

use std::{
    fmt,
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use sha2::{Digest as _, Sha256};
use spawn_proto::{PublicKeyBytes, SignatureBytes};
use zeroize::Zeroizing;

const MAGIC: &[u8; 9] = b"SPAWNKEY1";
const SEED_LEN: usize = 32;
const FILE_LEN: usize = MAGIC.len() + SEED_LEN;

/// Identity and key-file errors. Messages never contain key material.
#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    /// The OS random number generator failed.
    #[error("OS random number generator failed: {0}")]
    Rng(getrandom::Error),
    /// Reading or writing the key file failed.
    #[error("key file {}: {source}", path.display())]
    Io {
        /// Key file path.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// The file is not a Spawn key file.
    #[error("{} is not a Spawn key file", path.display())]
    Malformed {
        /// Key file path.
        path: PathBuf,
    },
    /// Refusing to overwrite an existing key.
    #[error("key file {} already exists; refusing to overwrite it", path.display())]
    AlreadyExists {
        /// Key file path.
        path: PathBuf,
    },
    /// The key file is accessible to other users.
    #[error("key file {} is accessible to other users (mode {mode:o}); run `chmod 600` on it", path.display())]
    TooOpen {
        /// Key file path.
        path: PathBuf,
        /// Offending Unix mode bits.
        mode: u32,
    },
    /// Restricting the key file's permissions failed.
    #[error("cannot restrict permissions on {}: {detail}", path.display())]
    Permissions {
        /// Key file path.
        path: PathBuf,
        /// What went wrong.
        detail: String,
    },
}

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> IdentityError + '_ {
    move |source| IdentityError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// SHA-256 of a public key; shown in the tray and the dashboard.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint(pub [u8; 32]);

impl Fingerprint {
    /// Fingerprint of `public_key`.
    #[must_use]
    pub fn of(public_key: &PublicKeyBytes) -> Self {
        let digest = Sha256::digest(public_key.as_ref());
        let mut out = [0_u8; 32];
        out.copy_from_slice(&digest);
        Self(out)
    }

    /// Short human form: the first 8 bytes as four dash-separated groups,
    /// e.g. `7f3a-9c21-0b4e-55d2`.
    #[must_use]
    pub fn short(&self) -> String {
        let hex = spawn_proto::FixedBytes(self.0).to_hex();
        [&hex[0..4], &hex[4..8], &hex[8..12], &hex[12..16]].join("-")
    }
}

impl fmt::Display for Fingerprint {
    /// Full fingerprint as `SHA256:<64 hex chars>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SHA256:{}", spawn_proto::FixedBytes(self.0).to_hex())
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// What [`connect_code`] hashes before the key, so the code is unrelated to
/// the fingerprint.
const CONNECT_CODE_DOMAIN: &[u8] = b"spawn connect code v1";

/// The short code a person reads out so that support can find their
/// computer: nine digits in three groups, e.g. `813 542 116`.
///
/// It is derived from the public key, so it is **not a secret** and grants
/// nothing by itself: it only says which waiting machine is meant, and an
/// admin still approves that machine on the control side. The control
/// service computes the same code from the key the machine enrolled with
/// (`spawn-orch-registry`), so the two must never drift apart: both test the
/// same vectors.
#[must_use]
pub fn connect_code(public_key: &PublicKeyBytes) -> String {
    let digest = Sha256::new()
        .chain_update(CONNECT_CODE_DOMAIN)
        .chain_update(public_key.as_ref())
        .finalize();
    let number = digest
        .iter()
        .take(8)
        .fold(0_u64, |number, byte| (number << 8) | u64::from(*byte))
        % 1_000_000_000;
    let digits = format!("{number:09}");
    [&digits[..3], &digits[3..6], &digits[6..]].join(" ")
}

/// What [`server_number`] hashes before the key.
const SERVER_NUMBER_DOMAIN: &[u8] = b"spawn server number v1";

/// The number people type to join a server: twenty digits in five groups,
/// e.g. `4821 0937 5516 2240 7713`.
///
/// Like [`connect_code`] it is derived from the public key and not a secret:
/// it only lets somebody ask to join. It is longer because here **nobody
/// answers a question on the server's behalf**: whoever joins gives the
/// computer behind the number full access, so the number itself has to prove
/// which server it is. Twenty digits (66 bits) are out of reach for someone
/// trying keys until one has the same number; nine are not.
#[must_use]
pub fn server_number(public_key: &PublicKeyBytes) -> String {
    let digest = Sha256::new()
        .chain_update(SERVER_NUMBER_DOMAIN)
        .chain_update(public_key.as_ref())
        .finalize();
    let number = digest
        .iter()
        .take(16)
        .fold(0_u128, |number, byte| (number << 8) | u128::from(*byte))
        % 100_000_000_000_000_000_000;
    let digits = format!("{number:020}");
    [
        &digits[..4],
        &digits[4..8],
        &digits[8..12],
        &digits[12..16],
        &digits[16..],
    ]
    .join(" ")
}

/// A fingerprint string could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid fingerprint: expected `SHA256:` followed by 64 hex characters")]
pub struct ParseFingerprintError;

impl std::str::FromStr for Fingerprint {
    type Err = ParseFingerprintError;

    /// Parses `SHA256:<64 hex>` (the prefix is optional, case-insensitive hex).
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let hex = text.trim();
        let hex = hex.strip_prefix("SHA256:").unwrap_or(hex);
        if hex.len() != 64 || !hex.is_ascii() {
            return Err(ParseFingerprintError);
        }
        let mut out = [0_u8; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
                .map_err(|_| ParseFingerprintError)?;
        }
        Ok(Self(out))
    }
}

/// A node's ed25519 identity. The secret is zeroized on drop.
pub struct NodeIdentity {
    key: SigningKey,
}

impl fmt::Debug for NodeIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeIdentity")
            .field("fingerprint", &self.fingerprint())
            .finish_non_exhaustive()
    }
}

impl NodeIdentity {
    /// Generates a fresh identity from the OS random number generator.
    ///
    /// # Errors
    /// [`IdentityError::Rng`] if the OS RNG fails.
    pub fn generate() -> Result<Self, IdentityError> {
        let mut seed = Zeroizing::new([0_u8; SEED_LEN]);
        getrandom::fill(seed.as_mut()).map_err(IdentityError::Rng)?;
        Ok(Self {
            key: SigningKey::from_bytes(&seed),
        })
    }

    /// The public key (safe to share).
    #[must_use]
    pub fn public_key(&self) -> PublicKeyBytes {
        PublicKeyBytes::from(self.key.verifying_key().to_bytes())
    }

    /// Fingerprint of the public key.
    #[must_use]
    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint::of(&self.public_key())
    }

    /// PKCS#8 DER of the secret key, for building TLS credentials inside this
    /// crate only (the secret never leaves `spawn-core`).
    #[cfg(feature = "tls")]
    pub(crate) fn pkcs8_der(&self) -> Option<Zeroizing<Vec<u8>>> {
        use ed25519_dalek::pkcs8::EncodePrivateKey as _;
        self.key
            .to_pkcs8_der()
            .ok()
            .map(|doc| Zeroizing::new(doc.as_bytes().to_vec()))
    }

    /// The 32-byte secret seed, for building the iroh endpoint inside this
    /// crate only (the secret never leaves `spawn-core`).
    #[cfg(feature = "transport")]
    pub(crate) fn seed(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.key.to_bytes())
    }

    /// Signs `message`.
    #[must_use]
    pub fn sign(&self, message: &[u8]) -> SignatureBytes {
        SignatureBytes::from(self.key.sign(message).to_bytes())
    }

    /// Verifies `signature` over `message` by `public_key` (strict verification).
    #[must_use]
    pub fn verify(public_key: &PublicKeyBytes, message: &[u8], signature: &SignatureBytes) -> bool {
        let Ok(key) = VerifyingKey::from_bytes(&public_key.0) else {
            return false;
        };
        let signature = ed25519_dalek::Signature::from_bytes(&signature.0);
        key.verify_strict(message, &signature).is_ok()
    }

    /// Writes the identity to a new key file. Never overwrites an existing file.
    ///
    /// The file is created and locked down before the secret is written, then
    /// moved into place, so a crash never leaves a readable or partial key.
    ///
    /// # Errors
    /// [`IdentityError::AlreadyExists`], permission or I/O errors.
    pub fn save(&self, path: &Path) -> Result<(), IdentityError> {
        if path.exists() {
            return Err(IdentityError::AlreadyExists {
                path: path.to_path_buf(),
            });
        }
        if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(io_err(dir))?;
        }

        let tmp = tmp_path(path);
        let result = self.write_locked(&tmp);
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
            return result;
        }
        // A link never replaces a key that somebody else wrote meanwhile, as
        // renaming would. Where the disk knows no links, renaming has to do.
        let placed = match std::fs::hard_link(&tmp, path) {
            Err(err) if err.kind() != io::ErrorKind::AlreadyExists && !path.exists() => {
                std::fs::rename(&tmp, path)
            }
            placed => placed,
        };
        let _ = std::fs::remove_file(&tmp);
        placed.map_err(|source| match source.kind() {
            io::ErrorKind::AlreadyExists => IdentityError::AlreadyExists {
                path: path.to_path_buf(),
            },
            _ => io_err(path)(source),
        })
    }

    fn write_locked(&self, tmp: &Path) -> Result<(), IdentityError> {
        let mut file = platform::create_private(tmp).map_err(io_err(tmp))?;
        platform::restrict(tmp)?;
        let mut contents = Zeroizing::new([0_u8; FILE_LEN]);
        contents[..MAGIC.len()].copy_from_slice(MAGIC);
        contents[MAGIC.len()..].copy_from_slice(self.key.as_bytes());
        file.write_all(contents.as_ref()).map_err(io_err(tmp))?;
        file.sync_all().map_err(io_err(tmp))
    }

    /// Loads an identity from a key file, refusing files other users can access.
    ///
    /// # Errors
    /// [`IdentityError::TooOpen`], [`IdentityError::Malformed`] or I/O errors.
    pub fn load(path: &Path) -> Result<Self, IdentityError> {
        let mut file = File::open(path).map_err(io_err(path))?;
        let meta = file.metadata().map_err(io_err(path))?;
        platform::check_private(path, &meta)?;

        let mut contents = Zeroizing::new(Vec::with_capacity(FILE_LEN + 1));
        Read::by_ref(&mut file)
            .take(u64::try_from(FILE_LEN + 1).unwrap_or(u64::MAX))
            .read_to_end(&mut contents)
            .map_err(io_err(path))?;
        if contents.len() != FILE_LEN || !contents.starts_with(MAGIC) {
            return Err(IdentityError::Malformed {
                path: path.to_path_buf(),
            });
        }
        let mut seed = Zeroizing::new([0_u8; SEED_LEN]);
        seed.copy_from_slice(&contents[MAGIC.len()..]);
        Ok(Self {
            key: SigningKey::from_bytes(&seed),
        })
    }

    /// Loads the identity at `path`, or generates and saves a new one.
    /// Returns the identity and whether it was newly created.
    ///
    /// # Errors
    /// Any [`IdentityError`] from loading, generating or saving.
    pub fn load_or_create(path: &Path) -> Result<(Self, bool), IdentityError> {
        if path.exists() {
            return Self::load(path).map(|identity| (identity, false));
        }
        let identity = Self::generate()?;
        match identity.save(path) {
            Ok(()) => Ok((identity, true)),
            // Somebody else was first: theirs is the key.
            Err(IdentityError::AlreadyExists { .. }) => {
                Self::load(path).map(|identity| (identity, false))
            }
            Err(err) => Err(err),
        }
    }
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    name.push(format!(".tmp-{}-{next}", std::process::id()));
    path.with_file_name(name)
}

#[cfg(unix)]
mod platform {
    use std::{
        fs::{File, Metadata, OpenOptions},
        io,
        os::unix::fs::{OpenOptionsExt, PermissionsExt},
        path::Path,
    };

    use super::IdentityError;

    pub(super) fn create_private(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
    }

    /// Mode 0600 is applied atomically at creation.
    pub(super) fn restrict(_path: &Path) -> Result<(), IdentityError> {
        Ok(())
    }

    pub(super) fn check_private(path: &Path, meta: &Metadata) -> Result<(), IdentityError> {
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 == 0 {
            Ok(())
        } else {
            Err(IdentityError::TooOpen {
                path: path.to_path_buf(),
                mode,
            })
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::{
        fs::{File, Metadata, OpenOptions},
        io,
        path::{Path, PathBuf},
        process::Command,
    };

    use super::IdentityError;

    /// Well-known SIDs: LocalSystem, and OWNER RIGHTS (the file's owner,
    /// which is the service account in production).
    const GRANTS: [&str; 2] = ["*S-1-5-18:F", "*S-1-3-4:F"];

    pub(super) fn create_private(path: &Path) -> io::Result<File> {
        OpenOptions::new().write(true).create_new(true).open(path)
    }

    fn icacls() -> PathBuf {
        std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
            .join("System32")
            .join("icacls.exe")
    }

    fn run_icacls(path: &Path, args: &[&str]) -> Result<(), IdentityError> {
        let output = Command::new(icacls())
            .arg(path)
            .args(args)
            .output()
            .map_err(|err| IdentityError::Permissions {
                path: path.to_path_buf(),
                detail: format!("cannot run icacls: {err}"),
            })?;
        if output.status.success() {
            Ok(())
        } else {
            Err(IdentityError::Permissions {
                path: path.to_path_buf(),
                detail: format!(
                    "icacls {} exited with {}: {}",
                    args.first().copied().unwrap_or_default(),
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            })
        }
    }

    /// Makes the DACL exactly "SYSTEM + owner, not inherited".
    ///
    /// `/grant:r` alone only replaces grants for the named SIDs: any *explicit*
    /// ACE already on the file survives. Files created by an elevated admin on
    /// Windows Server carry explicit Administrators/Administrator ACEs (found
    /// by guard G3 on the CI runner). So: `/reset` first (drops every explicit
    /// ACE, leaving only inherited ones), then remove inheritance and grant.
    /// This runs while the file is still empty, before the secret is written.
    pub(super) fn restrict(path: &Path) -> Result<(), IdentityError> {
        run_icacls(path, &["/reset"])?;
        run_icacls(path, &["/inheritance:r", "/grant:r", GRANTS[0], GRANTS[1]])
    }

    /// Windows ACLs are set at creation and verified by guard G3; there is no
    /// cheap safe-Rust ACL read, so loading does not re-check them.
    pub(super) fn check_private(_path: &Path, _meta: &Metadata) -> Result<(), IdentityError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The service and an admin command may both be the first to start.
    #[test]
    fn everyone_who_creates_the_key_at_once_gets_the_same() {
        for round in 0..20 {
            let name = format!("spawn-key-{}-{round}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let path = dir.join("a.key");
            let start = std::sync::Barrier::new(8);
            let keys: Vec<_> = std::thread::scope(|scope| {
                let all: Vec<_> = (0..8)
                    .map(|_| {
                        scope.spawn(|| {
                            start.wait();
                            NodeIdentity::load_or_create(&path).unwrap().0.fingerprint()
                        })
                    })
                    .collect();
                all.into_iter().map(|one| one.join().unwrap()).collect()
            });
            let kept = NodeIdentity::load(&path).unwrap().fingerprint();
            assert!(keys.iter().all(|key| *key == kept));
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn signatures_verify_and_tampering_is_detected() {
        let id = NodeIdentity::generate().unwrap();
        let sig = id.sign(b"hello");
        assert!(NodeIdentity::verify(&id.public_key(), b"hello", &sig));
        assert!(!NodeIdentity::verify(&id.public_key(), b"hellO", &sig));
        let other = NodeIdentity::generate().unwrap();
        assert!(!NodeIdentity::verify(&other.public_key(), b"hello", &sig));
    }

    #[test]
    fn generated_identities_differ() {
        let a = NodeIdentity::generate().unwrap();
        let b = NodeIdentity::generate().unwrap();
        assert_ne!(a.public_key(), b.public_key());
    }

    #[test]
    fn fingerprint_parses_its_own_display() {
        let id = NodeIdentity::generate().unwrap();
        let fp = id.fingerprint();
        assert_eq!(fp.to_string().parse::<Fingerprint>().unwrap(), fp);
        assert_eq!(
            fp.to_string()["SHA256:".len()..]
                .parse::<Fingerprint>()
                .unwrap(),
            fp
        );
        assert!("SHA256:abc".parse::<Fingerprint>().is_err());
        assert!(
            format!("SHA256:{}", "zz".repeat(32))
                .parse::<Fingerprint>()
                .is_err()
        );
    }

    #[test]
    fn connect_codes_match_the_shared_vectors() {
        // The same vectors are tested in spawn-orch-registry.
        assert_eq!(connect_code(&PublicKeyBytes::from([7; 32])), "813 542 116");
        let mut key = [0_u8; 32];
        for (value, byte) in (0_u8..).zip(key.iter_mut()) {
            *byte = value;
        }
        assert_eq!(connect_code(&PublicKeyBytes::from(key)), "747 336 624");
    }

    #[test]
    fn server_numbers_are_twenty_digits_of_the_key() {
        let number = server_number(&PublicKeyBytes::from([7; 32]));
        assert_eq!(number, server_number(&PublicKeyBytes::from([7; 32])));
        assert_ne!(number, server_number(&PublicKeyBytes::from([8; 32])));
        let groups: Vec<&str> = number.split(' ').collect();
        assert_eq!(groups.len(), 5);
        assert!(
            groups
                .iter()
                .all(|group| group.len() == 4 && group.bytes().all(|b| b.is_ascii_digit()))
        );
    }

    #[test]
    fn fingerprint_formats() {
        let fp = Fingerprint([0xAB; 32]);
        assert_eq!(fp.short(), "abab-abab-abab-abab");
        assert_eq!(fp.to_string(), format!("SHA256:{}", "ab".repeat(32)));
    }
}

/// Regression for the G3 failure on the Windows Server CI runner: explicit
/// ACEs present at creation must not survive `restrict`.
#[cfg(all(test, windows))]
mod windows_acl_regression {
    use std::{collections::BTreeSet, path::Path, process::Command};

    fn system32(tool: &str) -> std::path::PathBuf {
        std::env::var_os("SystemRoot")
            .map_or_else(|| r"C:\Windows".into(), std::path::PathBuf::from)
            .join("System32")
            .join(tool)
    }

    fn aces(path: &Path) -> (String, BTreeSet<String>) {
        let script = "$ErrorActionPreference = 'Stop'; \
            $acl = (New-Object System.IO.FileInfo $env:SPAWN_ACL_PATH).GetAccessControl(); \
            'protected=' + $acl.AreAccessRulesProtected; \
            foreach ($r in $acl.GetAccessRules($true, $true, \
                [System.Security.Principal.SecurityIdentifier])) { \
              $r.IdentityReference.Value + '|' + $r.IsInherited }";
        let output = Command::new(system32(r"WindowsPowerShell\v1.0\powershell.exe"))
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("SPAWN_ACL_PATH", path)
            .env_remove("PSModulePath")
            .output()
            .expect("cannot run Windows PowerShell");
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
        let first = lines.next().unwrap_or_default().to_owned();
        (first, lines.map(str::to_owned).collect())
    }

    #[test]
    fn explicit_aces_present_at_creation_are_removed() {
        let dir = std::env::temp_dir().join(format!("spawn-acl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("key.tmp");
        std::fs::write(&file, b"").unwrap();

        // Simulate Windows Server: explicit Administrators (full) and Users (read).
        let injected = Command::new(system32("icacls.exe"))
            .arg(&file)
            .args(["/grant", "*S-1-5-32-544:F", "*S-1-5-32-545:R"])
            .output()
            .unwrap();
        assert!(injected.status.success());
        assert!(
            aces(&file).1.contains("S-1-5-32-544|False"),
            "injection failed"
        );

        super::platform::restrict(&file).unwrap();
        let (protected, aces) = aces(&file);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(protected, "protected=True");
        let expected: BTreeSet<String> = ["S-1-3-4|False", "S-1-5-18|False"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(aces, expected);
    }
}
