//! Reading kept output back (MVP backbone): all of it, the last lines, a
//! range of lines, the lines containing a text, or a page from a byte
//! offset. Kept output is at most [`MAX_KEPT_BYTES`](crate::MAX_KEPT_BYTES)
//! per stream, so a selection reads the whole file.
//!
//! Lines are numbered from 1 and end at `\n`; a last line without one still
//! counts. Selections return the original bytes, except a text search,
//! which returns `<line number>:<line>` per matching line (like `grep -n`).

use std::{
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

/// Most bytes returned for one page read from an offset.
pub const PAGE_BYTES: u64 = 1024 * 1024;

/// Which part of a stream to return.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputSelect {
    /// Everything kept.
    All,
    /// The last `n` lines.
    Tail(u64),
    /// Lines `from` to `to` (inclusive; `None`: to the end).
    Lines {
        /// First line, from 1.
        from: u64,
        /// Last line.
        to: Option<u64>,
    },
    /// Lines containing this text, ignoring case.
    Grep(String),
    /// Up to [`PAGE_BYTES`] from this byte offset.
    From(u64),
}

impl OutputSelect {
    /// The name used in results and the audit log.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Tail(_) => "tail",
            Self::Lines { .. } => "lines",
            Self::Grep(_) => "grep",
            Self::From(_) => "offset",
        }
    }
}

/// A selection from a stream's kept bytes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Selected {
    /// The selected bytes (for a text search, `<n>:<line>\n` per match).
    pub bytes: Vec<u8>,
    /// Lines in the whole kept stream.
    pub total_lines: u64,
    /// Number of the first selected line, for line selections.
    pub first_line: Option<u64>,
    /// Number of the last selected line, for line selections.
    pub last_line: Option<u64>,
    /// Matching lines, for a text search.
    pub matches: Option<u64>,
    /// Byte offset just after the selection, to continue reading from
    /// (not for a text search).
    pub next_offset: Option<u64>,
}

/// Byte offsets where each line starts.
fn line_starts(data: &[u8]) -> Vec<usize> {
    if data.is_empty() {
        return Vec::new();
    }
    let mut starts = vec![0];
    starts.extend(
        data.iter()
            .enumerate()
            .filter(|&(at, byte)| *byte == b'\n' && at + 1 < data.len())
            .map(|(at, _)| at + 1),
    );
    starts
}

fn to_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn to_usize(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// Lines `from..=to` (1-based, already clamped to the stream).
fn line_range(data: &[u8], starts: &[usize], from: usize, to: usize) -> Selected {
    let start = starts[from - 1];
    let end = starts.get(to).copied().unwrap_or(data.len());
    Selected {
        bytes: data[start..end].to_vec(),
        total_lines: to_u64(starts.len()),
        first_line: Some(to_u64(from)),
        last_line: Some(to_u64(to)),
        matches: None,
        next_offset: Some(to_u64(end)),
    }
}

/// Selects from a stream's kept bytes.
#[must_use]
pub fn select(data: &[u8], how: &OutputSelect) -> Selected {
    let starts = line_starts(data);
    let total = starts.len();
    let nothing = |next_offset| Selected {
        total_lines: to_u64(total),
        next_offset,
        ..Selected::default()
    };
    match how {
        OutputSelect::All if total == 0 => nothing(Some(0)),
        OutputSelect::All => line_range(data, &starts, 1, total),
        OutputSelect::Tail(n) => {
            let n = to_usize(*n).min(total);
            if n == 0 {
                nothing(Some(to_u64(data.len())))
            } else {
                line_range(data, &starts, total - n + 1, total)
            }
        }
        OutputSelect::Lines { from, to } => {
            let from = to_usize(*from).max(1);
            let to = to.map_or(total, |to| to_usize(to).min(total));
            if from > to {
                nothing(None)
            } else {
                line_range(data, &starts, from, to)
            }
        }
        OutputSelect::Grep(text) => {
            let needle = text.to_lowercase();
            let mut bytes = Vec::new();
            let mut matches = 0;
            for (index, &start) in starts.iter().enumerate() {
                let end = starts.get(index + 1).copied().unwrap_or(data.len());
                let line = String::from_utf8_lossy(&data[start..end]);
                let line = line.trim_end_matches(['\n', '\r']);
                if line.to_lowercase().contains(&needle) {
                    matches += 1;
                    bytes.extend_from_slice(format!("{}:{line}\n", index + 1).as_bytes());
                }
            }
            Selected {
                bytes,
                total_lines: to_u64(total),
                matches: Some(matches),
                ..Selected::default()
            }
        }
        OutputSelect::From(offset) => {
            let start = to_usize(*offset).min(data.len());
            let end = start.saturating_add(to_usize(PAGE_BYTES)).min(data.len());
            Selected {
                bytes: data[start..end].to_vec(),
                total_lines: to_u64(total),
                next_offset: Some(to_u64(end)),
                ..Selected::default()
            }
        }
    }
}

/// Where the last `n` lines start.
#[must_use]
pub fn tail_start(data: &[u8], n: u64) -> u64 {
    select(data, &OutputSelect::Tail(n))
        .first_line
        .and_then(|first| line_starts(data).get(to_usize(first) - 1).copied())
        .map_or(to_u64(data.len()), to_u64)
}

/// Reads a kept stream; a stream that was never written reads as empty.
///
/// # Errors
/// Any error but "not found".
pub fn read_all(path: &Path) -> io::Result<Vec<u8>> {
    match std::fs::read(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        other => other,
    }
}

/// Reads up to `max` bytes from `offset` of a stream that may still be
/// growing; a stream not written yet reads as empty.
///
/// # Errors
/// Any error but "not found".
pub fn read_from(path: &Path, offset: u64, max: u64) -> io::Result<Vec<u8>> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &[u8] = b"one\ntwo\r\nThree ERROR here\nfour\nfive";

    #[test]
    fn everything_and_the_last_lines() {
        let all = select(TEXT, &OutputSelect::All);
        assert_eq!(all.bytes, TEXT);
        assert_eq!(
            (all.total_lines, all.first_line, all.last_line),
            (5, Some(1), Some(5))
        );
        assert_eq!(all.next_offset, Some(TEXT.len() as u64));

        let tail = select(TEXT, &OutputSelect::Tail(2));
        assert_eq!(tail.bytes, b"four\nfive");
        assert_eq!((tail.first_line, tail.last_line), (Some(4), Some(5)));
        assert_eq!(select(TEXT, &OutputSelect::Tail(99)).bytes, TEXT);
        assert!(select(TEXT, &OutputSelect::Tail(0)).bytes.is_empty());

        let ended = select(b"a\nb\n", &OutputSelect::Tail(1));
        assert_eq!(
            (ended.bytes.as_slice(), ended.total_lines),
            (&b"b\n"[..], 2)
        );
        let empty = select(b"", &OutputSelect::All);
        assert_eq!((empty.total_lines, empty.first_line), (0, None));
    }

    #[test]
    fn ranges_of_lines_are_clamped() {
        let range = select(
            TEXT,
            &OutputSelect::Lines {
                from: 2,
                to: Some(3),
            },
        );
        assert_eq!(range.bytes, b"two\r\nThree ERROR here\n");
        assert_eq!((range.first_line, range.last_line), (Some(2), Some(3)));
        let open = select(TEXT, &OutputSelect::Lines { from: 4, to: None });
        assert_eq!(open.bytes, b"four\nfive");
        let past = select(
            TEXT,
            &OutputSelect::Lines {
                from: 9,
                to: Some(12),
            },
        );
        assert!(past.bytes.is_empty() && past.first_line.is_none());
    }

    #[test]
    fn text_searches_number_the_matching_lines() {
        let found = select(TEXT, &OutputSelect::Grep("error".into()));
        assert_eq!(found.bytes, b"3:Three ERROR here\n");
        assert_eq!(found.matches, Some(1));
        let crlf = select(TEXT, &OutputSelect::Grep("TWO".into()));
        assert_eq!(crlf.bytes, b"2:two\n");
        assert_eq!(
            select(TEXT, &OutputSelect::Grep("absent".into())).matches,
            Some(0)
        );
        let invalid = select(b"caf\xe9 error\n", &OutputSelect::Grep("error".into()));
        assert_eq!(invalid.bytes, "1:caf\u{fffd} error\n".as_bytes());
    }

    #[test]
    fn pages_continue_from_an_offset() {
        let page = select(TEXT, &OutputSelect::From(4));
        assert_eq!(&page.bytes[..5], b"two\r\n");
        assert_eq!(page.next_offset, Some(TEXT.len() as u64));
        assert!(select(TEXT, &OutputSelect::From(999)).bytes.is_empty());
        assert_eq!(tail_start(TEXT, 2), 26);
        assert_eq!(&TEXT[26..], b"four\nfive");
        assert_eq!(tail_start(TEXT, 0), TEXT.len() as u64);
        assert_eq!(tail_start(b"", 5), 0);
    }

    #[test]
    fn files_are_read_whole_or_from_an_offset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n_1.stdout");
        assert!(read_all(&path).unwrap().is_empty());
        assert!(read_from(&path, 0, 10).unwrap().is_empty());
        std::fs::write(&path, TEXT).unwrap();
        assert_eq!(read_all(&path).unwrap(), TEXT);
        assert_eq!(read_from(&path, 4, 3).unwrap(), b"two");
        assert!(read_from(&path, 999, 3).unwrap().is_empty());
    }
}
