//! Boundary validation for registry inputs. Every message names the field
//! and the rule, never the submitted value (guard G3).

use std::collections::BTreeMap;

use sqlx::SqliteConnection;

use crate::error::{RegistryError, invalid};

/// Tag keys the orchestrator sets itself (SPAWN.md §5).
pub(crate) const RESERVED_TAGS: [&str; 2] = ["os", "arch"];
const MAX_TAGS: usize = 32;
const MAX_TEXT: usize = 128;
const MAX_ALIAS: usize = 63;

fn has_control(value: &str) -> bool {
    value.chars().any(char::is_control)
}

/// Required free text: 1–128 characters, no control characters, not blank.
pub(crate) fn text(field: &str, value: &str) -> Result<String, RegistryError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_TEXT || has_control(trimmed) {
        return Err(invalid(format!(
            "{field} must be 1-{MAX_TEXT} printable characters"
        )));
    }
    Ok(trimmed.to_owned())
}

/// Optional free text; blank means absent.
pub(crate) fn optional_text(
    field: &str,
    value: Option<&str>,
) -> Result<Option<String>, RegistryError> {
    match value.map(str::trim) {
        None | Some("") => Ok(None),
        Some(value) => text(field, value).map(Some),
    }
}

/// An alias: 1–63 of `a-z`, `0-9` and `-`, starting with a letter or digit.
pub(crate) fn alias(value: &str) -> Result<String, RegistryError> {
    let ok = !value.is_empty()
        && value.len() <= MAX_ALIAS
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !value.starts_with('-');
    if ok {
        Ok(value.to_owned())
    } else {
        Err(invalid(
            "alias must be 1-63 characters of a-z, 0-9 and '-', not starting with '-'",
        ))
    }
}

/// Free `key=value` tags. Keys: 1–64 of `a-z`, `0-9`, `_`, `.`, `-`, not
/// reserved. Values: 1–128 printable characters. At most 32 tags.
pub(crate) fn tags(
    tags: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, RegistryError> {
    if tags.len() > MAX_TAGS {
        return Err(invalid(format!("at most {MAX_TAGS} tags are allowed")));
    }
    let mut out = BTreeMap::new();
    for (key, value) in tags {
        let key_ok = !key.is_empty()
            && key.len() <= 64
            && key.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
            });
        if !key_ok {
            return Err(invalid(
                "tag keys must be 1-64 characters of a-z, 0-9, '_', '.' and '-'",
            ));
        }
        if RESERVED_TAGS.contains(&key.as_str()) {
            return Err(invalid(
                "tags: os and arch are reserved (the orchestrator sets them)",
            ));
        }
        out.insert(key.clone(), text("tag value", value)?);
    }
    Ok(out)
}

async fn exists(
    conn: &mut SqliteConnection,
    sql: &'static str,
    value: &str,
) -> Result<bool, RegistryError> {
    Ok(sqlx::query_scalar::<_, i64>(sql)
        .bind(value)
        .fetch_optional(conn)
        .await?
        .is_some())
}

/// A device type from the `device_types` lookup table.
pub(crate) async fn device_type(
    conn: &mut SqliteConnection,
    value: &str,
) -> Result<String, RegistryError> {
    if exists(
        conn,
        "SELECT 1 FROM device_types WHERE device_type = ?",
        value,
    )
    .await?
    {
        Ok(value.to_owned())
    } else {
        Err(invalid("device_type is not a known device type"))
    }
}

/// A purpose from the `purposes` lookup table.
pub(crate) async fn purpose(
    conn: &mut SqliteConnection,
    value: &str,
) -> Result<String, RegistryError> {
    if exists(conn, "SELECT 1 FROM purposes WHERE purpose = ?", value).await? {
        Ok(value.to_owned())
    } else {
        Err(invalid("purpose is not a known purpose"))
    }
}

/// An optional site from the `sites` table.
pub(crate) async fn site(
    conn: &mut SqliteConnection,
    value: Option<&str>,
) -> Result<Option<String>, RegistryError> {
    match value.map(str::trim) {
        None | Some("") => Ok(None),
        Some(value) => {
            if exists(conn, "SELECT 1 FROM sites WHERE site_id = ?", value).await? {
                Ok(Some(value.to_owned()))
            } else {
                Err(invalid("site_id is not a known site"))
            }
        }
    }
}

/// A slug for an alias: lowercase, runs of other characters become `-`.
pub(crate) fn slug(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 48 {
            break;
        }
    }
    let out = out.trim_end_matches('-').to_owned();
    if out.is_empty() { "node".into() } else { out }
}

/// `base`, or `base-2`, `base-3`, … whichever is free. Call inside the write
/// transaction that inserts it (writes are serialised).
pub(crate) async fn free_alias(
    conn: &mut SqliteConnection,
    base: &str,
) -> Result<String, RegistryError> {
    for n in 1..=1000_u32 {
        let candidate = if n == 1 {
            base.to_owned()
        } else {
            format!("{base}-{n}")
        };
        if !exists(conn, "SELECT 1 FROM nodes WHERE alias = ?", &candidate).await? {
            return Ok(candidate);
        }
    }
    Err(RegistryError::Conflict(
        "no free alias for this name".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_follow_the_spec_examples() {
        assert_eq!(
            slug("JAMES LAWLESS FRONT DESK LAPTOP"),
            "james-lawless-front-desk-laptop"
        );
        assert_eq!(slug("build-01.lan"), "build-01-lan");
        assert_eq!(slug("  ##  "), "node");
        assert!(slug(&"x".repeat(100)).len() <= 48);
    }

    #[test]
    fn validation_messages_never_echo_values() {
        let secret = "se_0123456789abcdef";
        let mut tags = BTreeMap::new();
        tags.insert(format!("{secret}!"), "v".to_owned());
        let errors = [
            text("display_name", &format!("{secret}\u{7}x")).unwrap_err(),
            alias(secret).unwrap_err(),
            self::tags(&tags).unwrap_err(),
        ];
        for err in errors {
            assert!(!err.to_string().contains(secret), "{err}");
        }
    }

    #[test]
    fn reserved_tags_are_refused() {
        let mut tags = BTreeMap::new();
        tags.insert("os".to_owned(), "windows".to_owned());
        assert!(self::tags(&tags).is_err());
    }
}
