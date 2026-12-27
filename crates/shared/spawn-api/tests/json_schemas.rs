//! Keeps `docs/json-schemas/` in sync with the types in `spawn-api`.
//!
//! A failure means a public JSON shape changed. If the change is intended,
//! regenerate with `SPAWN_BLESS=1 cargo test -p spawn-api --test json_schemas`
//! and review the diff: it is a contract change for Claude Code and scripts.

use std::path::PathBuf;

fn schema_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../docs/json-schemas")
}

#[test]
fn published_schemas_match_types() {
    let bless = std::env::var_os("SPAWN_BLESS").is_some();
    let dir = schema_dir();
    let mut stale = Vec::new();

    for (name, schema) in spawn_api::json_schemas() {
        let mut generated = serde_json::to_string_pretty(&schema).unwrap();
        generated.push('\n');
        let path = dir.join(name);
        if bless {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&path, &generated).unwrap();
        } else if std::fs::read_to_string(&path).ok().as_deref() != Some(generated.as_str()) {
            stale.push(name);
        }
    }

    assert!(
        stale.is_empty(),
        "out-of-date schemas in docs/json-schemas: {stale:?} (see module docs to regenerate)"
    );
}
