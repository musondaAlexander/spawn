//! GUARD G3 (key-file part): secret hygiene for the node identity
//! (SPAWN.md §4.1, §7; PLAN.md §7). The token part of G3 is drafted in S3.
//!
//! RELEASE-BLOCKING and OWNED BY THE USER (AGENT.md §3.1). Do not modify or
//! loosen without the user's explicit sign-off.

#![allow(
    clippy::unwrap_used,
    reason = "guard test; a panic is the desired failure mode"
)]

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

use spawn_core::identity::{IdentityError, NodeIdentity};

/// A fresh, empty directory per test (no external tempdir crate).
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "spawn-g3-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn key(&self) -> PathBuf {
        self.0.join("node.key")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The secret seed as stored on disk (bytes after the 9-byte magic).
fn seed_on_disk(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()[9..].to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn assert_no_secret(text: &str, seed: &[u8]) {
    assert!(
        !text.contains(&hex(seed)),
        "GUARD G3: secret (hex) leaked: {text}"
    );
    assert!(
        !text.contains(&format!("{seed:?}")),
        "GUARD G3: secret (bytes) leaked: {text}"
    );
}

#[test]
fn saved_key_file_is_accessible_only_to_its_owner_and_system() {
    let scratch = Scratch::new();
    NodeIdentity::generate()
        .unwrap()
        .save(&scratch.key())
        .unwrap();
    platform::assert_owner_only(&scratch.key());
}

#[test]
fn save_leaves_no_temporary_file_behind() {
    let scratch = Scratch::new();
    NodeIdentity::generate()
        .unwrap()
        .save(&scratch.key())
        .unwrap();
    let entries: Vec<_> = std::fs::read_dir(&scratch.0)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, vec![std::ffi::OsString::from("node.key")]);
}

#[test]
fn existing_key_is_never_overwritten() {
    let scratch = Scratch::new();
    let first = NodeIdentity::generate().unwrap();
    first.save(&scratch.key()).unwrap();
    let before = std::fs::read(scratch.key()).unwrap();

    let err = NodeIdentity::generate()
        .unwrap()
        .save(&scratch.key())
        .unwrap_err();
    assert!(matches!(err, IdentityError::AlreadyExists { .. }));
    assert_eq!(std::fs::read(scratch.key()).unwrap(), before);
}

#[test]
fn load_round_trips_the_identity() {
    let scratch = Scratch::new();
    let original = NodeIdentity::generate().unwrap();
    original.save(&scratch.key()).unwrap();
    let loaded = NodeIdentity::load(&scratch.key()).unwrap();
    assert_eq!(loaded.public_key(), original.public_key());
}

#[test]
fn debug_output_never_contains_the_secret() {
    let scratch = Scratch::new();
    let identity = NodeIdentity::generate().unwrap();
    identity.save(&scratch.key()).unwrap();
    let seed = seed_on_disk(&scratch.key());

    assert_no_secret(&format!("{identity:?}"), &seed);
    assert_no_secret(&format!("{identity:#?}"), &seed);
    assert_no_secret(&identity.fingerprint().to_string(), &seed);
}

#[test]
fn errors_never_contain_the_secret() {
    let scratch = Scratch::new();
    NodeIdentity::generate()
        .unwrap()
        .save(&scratch.key())
        .unwrap();
    let seed = seed_on_disk(&scratch.key());

    // A corrupted copy (extra byte) still holds the seed; the error must not echo it.
    let corrupt = scratch.0.join("corrupt.key");
    let mut bytes = std::fs::read(scratch.key()).unwrap();
    bytes.push(0);
    std::fs::write(&corrupt, &bytes).unwrap();
    platform::make_owner_only(&corrupt);

    let err = NodeIdentity::load(&corrupt).unwrap_err();
    assert!(matches!(err, IdentityError::Malformed { .. }));
    assert_no_secret(&format!("{err} {err:?}"), &seed);
}

#[cfg(unix)]
#[test]
fn load_refuses_a_key_file_other_users_can_read() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new();
    NodeIdentity::generate()
        .unwrap()
        .save(&scratch.key())
        .unwrap();
    for mode in [0o640, 0o604, 0o644, 0o660] {
        std::fs::set_permissions(scratch.key(), std::fs::Permissions::from_mode(mode)).unwrap();
        let err = NodeIdentity::load(&scratch.key()).unwrap_err();
        assert!(
            matches!(err, IdentityError::TooOpen { .. }),
            "mode {mode:o} was accepted"
        );
    }
}

#[cfg(unix)]
mod platform {
    use std::{os::unix::fs::PermissionsExt, path::Path};

    pub fn assert_owner_only(path: &Path) {
        let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "GUARD G3: key file mode is {mode:o}, expected 600"
        );
    }

    pub fn make_owner_only(path: &Path) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

#[cfg(windows)]
mod platform {
    use std::{collections::BTreeSet, path::Path, process::Command};

    /// Reads the file's DACL back as SIDs (locale-independent) through .NET in
    /// Windows PowerShell 5.1. No cmdlet modules are used, and the parent's
    /// `PSModulePath` is cleared, because a PowerShell 7 parent breaks module
    /// autoloading in 5.1. Any script error fails the guard loudly.
    fn acl(path: &Path) -> (bool, BTreeSet<String>) {
        let script = "$ErrorActionPreference = 'Stop'; \
            $acl = (New-Object System.IO.FileInfo $env:SPAWN_G3_PATH).GetAccessControl(); \
            'protected=' + $acl.AreAccessRulesProtected; \
            foreach ($r in $acl.GetAccessRules($true, $true, \
                [System.Security.Principal.SecurityIdentifier])) { \
              $r.IdentityReference.Value + '|' + $r.AccessControlType + '|' + $r.IsInherited }";
        let powershell = std::env::var_os("SystemRoot")
            .map_or_else(|| r"C:\Windows".into(), std::path::PathBuf::from)
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let output = Command::new(powershell)
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("SPAWN_G3_PATH", path)
            .env_remove("PSModulePath")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "GUARD G3: reading the ACL failed: {output:?}"
        );
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
        let protected = match lines.next() {
            Some("protected=True") => true,
            Some("protected=False") => false,
            other => panic!("GUARD G3: unexpected ACL output {other:?} in {text:?}"),
        };
        (protected, lines.map(str::to_owned).collect())
    }

    pub fn assert_owner_only(path: &Path) {
        let (protected, aces) = acl(path);
        assert!(protected, "GUARD G3: key file still inherits permissions");
        let expected: BTreeSet<String> = ["S-1-5-18|Allow|False", "S-1-3-4|Allow|False"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            aces, expected,
            "GUARD G3: key file ACL must grant only SYSTEM and OWNER RIGHTS"
        );
    }

    pub fn make_owner_only(_path: &Path) {}
}
