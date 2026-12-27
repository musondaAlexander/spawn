//! Small `key = value` configuration files: the agent's, the control
//! service's and the CLI's. A tiny format keeps the agent free of a parser
//! dependency (guard G2).
//!
//! ```text
//! # comment
//! orchestrator = 192.168.1.10:4433, ALEX-PC:4433
//! orchestrator_fingerprint = SHA256:…
//! ```

use std::{fs, io, path::Path};

/// A malformed configuration file.
#[derive(Debug, thiserror::Error)]
pub enum ConfError {
    /// A line is not `key = value`, or a key is repeated.
    #[error("{path}: line {line}: expected `key = value` with a unique key")]
    Syntax {
        /// The file.
        path: String,
        /// 1-based line number.
        line: usize,
    },
    /// The file could not be read.
    #[error("cannot read {path}: {source}")]
    Io {
        /// The file.
        path: String,
        /// The cause.
        source: io::Error,
    },
}

/// Parsed `key = value` pairs, in file order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conf {
    entries: Vec<(String, String)>,
}

impl Conf {
    /// Parses `text`; `origin` names it in errors.
    ///
    /// # Errors
    /// [`ConfError::Syntax`] for a line that is not `key = value`, or a repeated key.
    pub fn parse(text: &str, origin: &str) -> Result<Self, ConfError> {
        let mut entries: Vec<(String, String)> = Vec::new();
        for (index, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let syntax = || ConfError::Syntax {
                path: origin.to_owned(),
                line: index + 1,
            };
            let (key, value) = line.split_once('=').ok_or_else(syntax)?;
            let key = key.trim();
            let valid_key = !key.is_empty()
                && key
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
            if !valid_key || entries.iter().any(|(k, _)| k == key) {
                return Err(syntax());
            }
            entries.push((key.to_owned(), value.trim().to_owned()));
        }
        Ok(Self { entries })
    }

    /// Reads and parses `path`; `Ok(None)` if it does not exist.
    ///
    /// # Errors
    /// [`ConfError`] for unreadable or malformed files.
    pub fn load(path: &Path) -> Result<Option<Self>, ConfError> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text, &path.display().to_string()).map(Some),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(ConfError::Io {
                path: path.display().to_string(),
                source,
            }),
        }
    }

    /// The value of `key`, if present and not empty.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
    }

    /// A comma-separated value as a list (empty items dropped).
    #[must_use]
    pub fn list(&self, key: &str) -> Vec<String> {
        self.get(key)
            .map(|value| {
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Renders entries as a file, with `header` as `#` comment lines.
    #[must_use]
    pub fn render(header: &str, entries: &[(&str, &str)]) -> String {
        let mut out = String::new();
        for line in header.lines() {
            out.push_str("# ");
            out.push_str(line);
            out.push('\n');
        }
        for (key, value) in entries {
            out.push_str(key);
            out.push_str(" = ");
            out.push_str(value);
            out.push('\n');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_renders() {
        let text = Conf::render(
            "written by the installer\nsecond line",
            &[("a", "1"), ("list", "x, y ,,z"), ("empty", "")],
        );
        let conf = Conf::parse(&text, "t").unwrap();
        assert_eq!(conf.get("a"), Some("1"));
        assert_eq!(conf.list("list"), vec!["x", "y", "z"]);
        assert_eq!(conf.get("empty"), None);
        assert_eq!(conf.get("missing"), None);
        assert!(text.starts_with("# written by the installer\n# second line\n"));
    }

    #[test]
    fn rejects_bad_lines_and_duplicates() {
        for bad in ["novalue", "A = upper", "a = 1\na = 2", " = 1"] {
            assert!(Conf::parse(bad, "t").is_err(), "{bad:?}");
        }
        assert!(
            Conf::parse("# only = a comment\n\n", "t")
                .unwrap()
                .get("only")
                .is_none()
        );
    }
}
