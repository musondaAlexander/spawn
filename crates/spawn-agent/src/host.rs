//! Facts about this machine sent at enrolment and on every connection, and
//! the persisted node id.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use sha2::{Digest as _, Sha256};
use spawn_proto::{Digest, NodeId};
use sysinfo::{Motherboard, Product, System};

/// Longest host name the registry accepts.
const MAX_HOSTNAME: usize = 253;

/// Placeholder values firmware vendors leave in SMBIOS fields. A field
/// holding one of these says nothing about the machine.
const JUNK: &[&str] = &[
    "none",
    "default string",
    "not specified",
    "not applicable",
    "not available",
    "to be filled by o.e.m.",
    "system serial number",
    "system product name",
    "base board serial number",
    "chassis serial number",
    "123456789",
    "0123456789",
    "03000200-0400-0500-0006-000700080009",
];

/// This machine's host name, or `unnamed` if the OS gives none.
#[must_use]
pub fn hostname() -> String {
    let name = System::host_name().unwrap_or_default();
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return "unnamed".to_owned();
    }
    let mut end = name.len().min(MAX_HOSTNAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_owned()
}

/// A firmware field worth fingerprinting: trimmed, lower-cased, and not a
/// vendor placeholder or a run of one repeated digit (`0000…`, `FFFF…`).
fn meaningful(value: Option<String>) -> Option<String> {
    let value = value?.trim().to_lowercase();
    let mut digits = value.chars().filter(|c| *c != '-' && *c != ' ');
    let first = digits.next()?;
    if digits.all(|c| c == first) || JUNK.contains(&value.as_str()) {
        return None;
    }
    Some(value)
}

/// SHA-256 over the product UUID, the product serial number and the
/// motherboard serial number (SMBIOS on Windows, `/sys/class/dmi` on Linux).
/// All zeros when none of them is available, e.g. when the agent cannot read
/// them. The registry raises an identity flag if this changes for a key.
#[must_use]
pub fn hardware_fingerprint() -> Digest {
    let fields = [
        ("product_uuid", meaningful(Product::uuid().ok())),
        ("product_serial", meaningful(Product::serial_number().ok())),
        (
            "board_serial",
            meaningful(
                Motherboard::new()
                    .ok()
                    .and_then(|board| board.serial_number()),
            ),
        ),
    ];
    fingerprint_of(&fields)
}

fn fingerprint_of(fields: &[(&str, Option<String>)]) -> Digest {
    if fields.iter().all(|(_, value)| value.is_none()) {
        return Digest::from([0; 32]);
    }
    let mut hasher = Sha256::new();
    hasher.update(b"spawn-hwfp-v1\n");
    for (label, value) in fields {
        hasher.update(label.as_bytes());
        hasher.update(b"=");
        hasher.update(value.as_deref().unwrap_or_default().as_bytes());
        hasher.update(b"\n");
    }
    Digest::from(<[u8; 32]>::from(hasher.finalize()))
}

/// Where the node id is kept: `node.id` next to the key file.
#[must_use]
pub fn node_id_file(key_file: &Path) -> PathBuf {
    key_file.with_file_name("node.id")
}

/// Reads the persisted node id, if the node has enrolled.
///
/// # Errors
/// Any I/O error other than the file not existing.
pub fn load_node_id(path: &Path) -> io::Result<Option<NodeId>> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let id = text.trim();
            Ok((!id.is_empty()).then(|| NodeId::from(id)))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Persists the node id (write to a temporary file, then rename).
///
/// # Errors
/// Any I/O error.
pub fn save_node_id(path: &Path, id: &NodeId) -> io::Result<()> {
    let tmp = path.with_extension("id.tmp");
    fs::write(&tmp, format!("{id}\n"))?;
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_not_meaningful() {
        for junk in [
            "",
            "   ",
            "To Be Filled By O.E.M.",
            "Default string",
            "00000000-0000-0000-0000-000000000000",
            "FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF",
            "0",
        ] {
            assert_eq!(meaningful(Some(junk.to_owned())), None, "{junk:?}");
        }
        assert_eq!(meaningful(None), None);
        assert_eq!(
            meaningful(Some(" 4C4C4544-0042-3510-8051-B4C04F563232 ".to_owned())),
            Some("4c4c4544-0042-3510-8051-b4c04f563232".to_owned())
        );
    }

    #[test]
    fn fingerprint_is_zero_only_without_any_field() {
        assert_eq!(
            fingerprint_of(&[("a", None), ("b", None)]),
            Digest::from([0; 32])
        );
        let one = fingerprint_of(&[("a", Some("x".into())), ("b", None)]);
        let other = fingerprint_of(&[("a", None), ("b", Some("x".into()))]);
        assert_ne!(one, Digest::from([0; 32]));
        assert_ne!(one, other, "the field a value came from matters");
        assert_eq!(one, fingerprint_of(&[("a", Some("x".into())), ("b", None)]));
    }

    #[test]
    fn hostname_is_never_empty() {
        let name = hostname();
        assert!(!name.is_empty() && name.len() <= MAX_HOSTNAME);
    }

    #[test]
    fn node_id_round_trips() {
        let dir = std::env::temp_dir().join(format!("spawn-agent-host-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = node_id_file(&dir.join("node.key"));
        assert_eq!(path, dir.join("node.id"));
        let _ = fs::remove_file(&path);
        assert_eq!(load_node_id(&path).unwrap(), None);
        save_node_id(&path, &NodeId::from("n_1a2b3c4d")).unwrap();
        assert_eq!(
            load_node_id(&path).unwrap(),
            Some(NodeId::from("n_1a2b3c4d"))
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
