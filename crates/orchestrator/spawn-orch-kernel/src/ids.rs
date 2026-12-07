//! Random, prefixed identifiers (SPAWN.md §5): `n_7f3a9c21` for nodes,
//! `u_…` for users, and so on. Each module defines its own typed ids and
//! uses [`new_id`] to mint them.
//!
//! Ids are 32 random bits. They are identifiers, not secrets: callers insert
//! them under a `PRIMARY KEY`/`UNIQUE` constraint and retry on the rare
//! collision (see [`ID_ATTEMPTS`]).

use std::fmt::Write as _;

/// How many fresh ids a caller should try before giving up on collisions.
pub const ID_ATTEMPTS: usize = 4;

/// A new id: `prefix`, an underscore and 8 lowercase hex digits.
///
/// # Panics
/// If the operating system's random source fails, which also makes key
/// generation impossible; the orchestrator cannot run without it.
#[must_use]
pub fn new_id(prefix: &str) -> String {
    let mut bytes = [0_u8; 4];
    getrandom::fill(&mut bytes).expect("OS random source unavailable");
    let mut id = String::with_capacity(prefix.len() + 9);
    id.push_str(prefix);
    id.push('_');
    for byte in bytes {
        let _ = write!(id, "{byte:02x}");
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_have_the_spec_shape() {
        let id = new_id("n");
        assert_eq!(id.len(), 10);
        assert!(id.starts_with("n_"));
        assert!(
            id[2..]
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
    }

    #[test]
    fn ids_differ() {
        assert_ne!(new_id("u"), new_id("u"));
    }
}
