//! Domain vocabulary is data, not code (CLAUDE.md; AGENT.md §2.3).
//!
//! The device types and purposes seeded by the registry migration must not
//! appear as string literals in product code: they are rows in managed
//! tables, and code that branches on one silently breaks when an operator
//! renames or removes it. Test code (`tests/`, and everything from a
//! `#[cfg(test)]` line to the end of a file) and migrations may use them.

#![allow(
    clippy::unwrap_used,
    reason = "test; a panic is the desired failure mode"
)]

use std::path::{Path, PathBuf};

fn workspace() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Values seeded into `device_types` and `purposes`: the first quoted value
/// of each tuple in the migration's `INSERT INTO <table>` statements.
fn seeded_vocabulary() -> Vec<String> {
    let migrations = workspace().join("crates/orchestrator/spawn-orch-registry/migrations");
    let mut words = Vec::new();
    for entry in std::fs::read_dir(migrations).unwrap() {
        let sql = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        let mut seeding = false;
        for line in sql.lines() {
            let line = line.trim();
            if line.starts_with("INSERT INTO device_types")
                || line.starts_with("INSERT INTO purposes")
            {
                seeding = true;
                continue;
            }
            if seeding {
                match line
                    .strip_prefix("('")
                    .and_then(|rest| rest.split_once('\''))
                {
                    Some((word, _)) => words.push(word.to_owned()),
                    None => seeding = false,
                }
            }
        }
    }
    words
}

fn product_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if !matches!(name.as_str(), "tests" | "target" | "migrations" | "benches") {
                product_sources(&path, out);
            }
        } else if name.ends_with(".rs") && path.components().any(|c| c.as_os_str() == "src") {
            out.push(path);
        }
    }
}

#[test]
fn seeded_vocabulary_is_not_hardcoded() {
    let words = seeded_vocabulary();
    assert!(
        words.len() >= 6 && words.iter().any(|w| w == "laptop"),
        "could not read the seeded vocabulary: {words:?}"
    );

    let mut files = Vec::new();
    product_sources(&workspace().join("crates"), &mut files);
    assert!(files.len() > 20, "found too few source files");

    let mut found = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let product = text.split("#[cfg(test)]").next().unwrap_or_default();
        for (number, line) in product.lines().enumerate() {
            for word in &words {
                if line.contains(&format!("\"{word}\"")) {
                    found.push(format!("{}:{}: \"{word}\"", file.display(), number + 1));
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "domain vocabulary hardcoded in product code (use the lookup tables):\n{}",
        found.join("\n")
    );
}
