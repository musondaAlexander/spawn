//! Signing releases, so that installed programs can tell a real update
//! (`spawn_core::update`). HUMAN-EYES PATH: whoever has the release key can
//! run programs with full rights on every computer that updates itself.
//!
//! - `cargo xtask release-key` makes the key, once. The public half goes
//!   into the source; the private half onto the clipboard, to be pasted as
//!   the secret `SPAWN_RELEASE_KEY` of the GitHub repository. It is never
//!   printed or written to a file.
//! - `cargo xtask sign-release DIR` runs in the release workflow: it lists
//!   every setup file in DIR with its hash in `spawn-update.txt`, and signs
//!   that in `spawn-update.sig`.

use std::{
    env, fs,
    io::Write as _,
    path::Path,
    process::{Command, ExitCode, Stdio},
};

use ed25519_dalek::{Signer as _, SigningKey};
use sha2::{Digest as _, Sha256};

use crate::workspace_root;

const PUBLIC: &str = "crates/shared/spawn-core/release-key.pub";
const SECRET: &str = "SPAWN_RELEASE_KEY";
/// `spawn_core::update::DOMAIN`.
const DOMAIN: &[u8] = b"spawn release v1\n";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<[u8; 32]> {
    let text = text.trim();
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut out = [0; 32];
    for (at, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[at * 2..at * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn finish(result: Result<String, String>) -> ExitCode {
    match result {
        Ok(words) => {
            println!("{words}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("release: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Runs `release-key`.
pub fn key() -> ExitCode {
    finish(make_key(&workspace_root().join(PUBLIC)))
}

fn make_key(public: &Path) -> Result<String, String> {
    if fs::read_to_string(public).is_ok_and(|text| !text.trim().is_empty()) {
        return Err(format!(
            "there is a release key already ({PUBLIC}). Computers accept updates only from it: \
             with another one, each of them has to be updated by hand once"
        ));
    }
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).map_err(|err| format!("no randomness: {err}"))?;
    let key = SigningKey::from_bytes(&seed);
    to_clipboard(&hex(&seed))?;
    fs::write(public, format!("{}\n", hex(key.verifying_key().as_bytes())))
        .map_err(|err| format!("cannot write {PUBLIC}: {err}"))?;
    Ok(format!(
        "The private release key is on your clipboard now, and nowhere else.\n\n\
         1. Open https://github.com/musondaAlexander/spawn/settings/secrets/actions/new\n\
         2. Name: {SECRET}\n\
         3. Secret: paste, then choose Add secret.\n\
         4. Keep a copy in a password manager: GitHub never shows it again.\n\
         5. Copy something else, so that it leaves the clipboard.\n\n\
         Then commit {PUBLIC}, which is not secret."
    ))
}

fn to_clipboard(text: &str) -> Result<(), String> {
    let (program, args): (&str, &[&str]) = if cfg!(windows) {
        ("clip.exe", &[])
    } else if cfg!(target_os = "macos") {
        ("pbcopy", &[])
    } else {
        ("xclip", &["-selection", "clipboard"])
    };
    let cannot = |err: std::io::Error| format!("cannot use the clipboard ({program}): {err}");
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(cannot)?;
    if let Some(mut input) = child.stdin.take() {
        input.write_all(text.as_bytes()).map_err(cannot)?;
    }
    if child.wait().map_err(cannot)?.success() {
        Ok(())
    } else {
        Err(format!("{program} did not take the key"))
    }
}

/// Runs `sign-release DIR`.
pub fn sign(args: &[String]) -> ExitCode {
    let [dir] = args else {
        return finish(Err("usage: cargo xtask sign-release DIR".into()));
    };
    let public = fs::read_to_string(workspace_root().join(PUBLIC)).unwrap_or_default();
    if public.trim().is_empty() {
        // Before the first key: a release like the ones before it.
        return finish(Ok(
            "release: no release key yet, so this one is not signed".into()
        ));
    }
    let secret = env::var(SECRET).unwrap_or_default();
    finish(sign_dir(
        Path::new(dir),
        env!("CARGO_PKG_VERSION"),
        &secret,
        &public,
    ))
}

fn sign_dir(dir: &Path, version: &str, secret: &str, public: &str) -> Result<String, String> {
    let seed = unhex(secret).ok_or(format!("the secret {SECRET} is missing or damaged"))?;
    let key = SigningKey::from_bytes(&seed);
    if hex(key.verifying_key().as_bytes()) != public.trim() {
        return Err(format!("the secret {SECRET} does not belong to {PUBLIC}"));
    }
    let cannot = |err: std::io::Error| format!("cannot read {}: {err}", dir.display());
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).map_err(cannot)? {
        let entry = entry.map_err(cannot)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.to_lowercase().contains("-setup-") {
            let bytes = fs::read(entry.path()).map_err(cannot)?;
            files.push(format!(
                "file {} {} {name}\n",
                hex(&Sha256::digest(&bytes)),
                bytes.len()
            ));
        }
    }
    if files.is_empty() {
        return Err(format!("no setup files in {}", dir.display()));
    }
    files.sort_by_key(|line| line.rsplit(' ').next().map(str::to_owned));
    let manifest = format!("version {version}\n{}", files.concat());
    let signature = key.sign(&[DOMAIN, manifest.as_bytes()].concat());
    fs::write(dir.join("spawn-update.txt"), &manifest).map_err(cannot)?;
    fs::write(dir.join("spawn-update.sig"), hex(&signature.to_bytes())).map_err(cannot)?;
    Ok(format!("release: signed version {version}\n{manifest}"))
}

#[cfg(test)]
mod tests {
    use spawn_core::update;

    use super::*;

    #[test]
    fn installed_programs_accept_what_is_signed_here() {
        let dir = env::temp_dir().join(format!("spawn-sign-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Spawn-Client-Setup-windows-x86_64.exe"), b"setup").unwrap();
        fs::write(dir.join("SHA256SUMS.txt"), b"x").unwrap();
        let key = SigningKey::from_bytes(&[7; 32]);
        let (secret, public) = (hex(&[7; 32]), hex(key.verifying_key().as_bytes()));
        sign_dir(&dir, "0.4.0", &secret, &public).unwrap();

        assert_eq!(DOMAIN, update::DOMAIN);
        let manifest = fs::read(dir.join(update::MANIFEST)).unwrap();
        let signature = fs::read_to_string(dir.join(update::SIGNATURE)).unwrap();
        let known = spawn_core::join::parse_key(&public).unwrap();
        let release = update::Release::check(&manifest, &signature, &known).unwrap();
        assert_eq!(release.version.to_string(), "0.4.0");
        assert_eq!(
            manifest.iter().filter(|b| **b == b'\n').count(),
            2,
            "setups only"
        );

        assert!(sign_dir(&dir, "0.4.0", "", &public).is_err(), "no secret");
        assert!(
            sign_dir(&dir, "0.4.0", &hex(&[8; 32]), &public).is_err(),
            "another key"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_key_in_use_is_never_replaced() {
        let file = env::temp_dir().join(format!("spawn-key-{}", std::process::id()));
        fs::write(&file, "ab\n").unwrap();
        assert!(make_key(&file).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "ab\n");
        fs::remove_file(&file).unwrap();
    }
}
