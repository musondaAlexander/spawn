//! Files appended to an executable ("bundle"), so one file can carry what it
//! installs: the control setup carries the agent builds, and a node setup
//! carries its join code. Operating systems ignore data after the image, so
//! the program still runs.
//!
//! Layout: `exe · data₁ · … · dataₙ · index · index_len (u64 LE) · MAGIC`,
//! where the index lists `name_len (u16 LE) · name · data_len (u64 LE)` for
//! each entry, in order.

use std::{fs, io, path::Path};

const MAGIC: &[u8; 8] = b"SPWNBDL1";
const TRAILER: usize = 8 + MAGIC.len();

/// A malformed bundle.
#[derive(Debug, thiserror::Error)]
pub enum BundleError {
    /// The trailer or index is inconsistent with the file.
    #[error("the appended data is damaged")]
    Damaged,
    /// The file could not be read.
    #[error("cannot read the program file: {0}")]
    Io(#[from] io::Error),
}

/// An executable and the files appended to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    /// The executable itself, without anything appended.
    pub exe: Vec<u8>,
    /// Appended files, in order.
    pub entries: Vec<(String, Vec<u8>)>,
}

fn read_u64(bytes: &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?))
}

impl Bundle {
    /// Splits `bytes` into the executable and its appended files. A file
    /// without a bundle is all executable.
    ///
    /// # Errors
    /// [`BundleError::Damaged`] if the trailer is present but inconsistent.
    pub fn parse(bytes: &[u8]) -> Result<Self, BundleError> {
        if bytes.len() < TRAILER || !bytes.ends_with(MAGIC) {
            return Ok(Self {
                exe: bytes.to_vec(),
                entries: Vec::new(),
            });
        }
        let damaged = || BundleError::Damaged;
        let trailer_at = bytes.len() - TRAILER;
        let index_len = usize::try_from(read_u64(&bytes[trailer_at..]).ok_or_else(damaged)?)
            .map_err(|_| damaged())?;
        let index_at = trailer_at.checked_sub(index_len).ok_or_else(damaged)?;
        let mut index = &bytes[index_at..trailer_at];
        let mut layout = Vec::new();
        while !index.is_empty() {
            let name_len = usize::from(u16::from_le_bytes(
                index
                    .get(..2)
                    .ok_or_else(damaged)?
                    .try_into()
                    .map_err(|_| damaged())?,
            ));
            let name = index.get(2..2 + name_len).ok_or_else(damaged)?;
            let name = String::from_utf8(name.to_vec()).map_err(|_| damaged())?;
            let len =
                read_u64(index.get(2 + name_len..).ok_or_else(damaged)?).ok_or_else(damaged)?;
            layout.push((name, usize::try_from(len).map_err(|_| damaged())?));
            index = &index[2 + name_len + 8..];
        }
        let total: usize = layout.iter().map(|(_, len)| *len).sum();
        let exe_len = index_at.checked_sub(total).ok_or_else(damaged)?;
        let mut at = exe_len;
        let mut entries = Vec::with_capacity(layout.len());
        for (name, len) in layout {
            entries.push((name, bytes[at..at + len].to_vec()));
            at += len;
        }
        Ok(Self {
            exe: bytes[..exe_len].to_vec(),
            entries,
        })
    }

    /// Reads and splits the file at `path`.
    ///
    /// # Errors
    /// [`BundleError`].
    pub fn read(path: &Path) -> Result<Self, BundleError> {
        Self::parse(&fs::read(path)?)
    }

    /// Reads the running program.
    ///
    /// # Errors
    /// [`BundleError`].
    pub fn read_own() -> Result<Self, BundleError> {
        Self::read(&std::env::current_exe()?)
    }

    /// The appended file called `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.entries
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, data)| data.as_slice())
    }

    /// The executable with `entries` appended (replacing any it had).
    #[must_use]
    pub fn assemble(exe: &[u8], entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = exe.to_vec();
        let mut index = Vec::new();
        for (name, data) in entries {
            out.extend_from_slice(data);
            let name_len = u16::try_from(name.len()).unwrap_or(u16::MAX);
            index.extend_from_slice(&name_len.to_le_bytes());
            index.extend_from_slice(&name.as_bytes()[..usize::from(name_len)]);
            index.extend_from_slice(&(data.len() as u64).to_le_bytes());
        }
        out.extend_from_slice(&index);
        out.extend_from_slice(&(index.len() as u64).to_le_bytes());
        out.extend_from_slice(MAGIC);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_plain_files_have_no_entries() {
        let exe = b"MZ\x90\x00 pretend program".to_vec();
        let plain = Bundle::parse(&exe).unwrap();
        assert_eq!(plain.exe, exe);
        assert!(plain.entries.is_empty());

        let bytes = Bundle::assemble(
            &exe,
            &[("join", b"code"), ("empty", b""), ("agent", b"\0\x01")],
        );
        let bundle = Bundle::parse(&bytes).unwrap();
        assert_eq!(bundle.exe, exe);
        assert_eq!(bundle.get("join"), Some(&b"code"[..]));
        assert_eq!(bundle.get("empty"), Some(&b""[..]));
        assert_eq!(bundle.get("agent"), Some(&b"\0\x01"[..]));
        assert_eq!(bundle.get("missing"), None);

        // Re-bundling the executable part drops the old entries.
        let again = Bundle::parse(&Bundle::assemble(&bundle.exe, &[("x", b"1")])).unwrap();
        assert_eq!(again.entries, vec![("x".to_owned(), b"1".to_vec())]);
    }

    #[test]
    fn damaged_trailers_are_refused() {
        let mut bytes = Bundle::assemble(b"exe", &[("join", b"code")]);
        let len = bytes.len();
        bytes[len - 16] = 0xFF; // index length
        assert!(matches!(Bundle::parse(&bytes), Err(BundleError::Damaged)));
        assert!(matches!(
            Bundle::parse(&[&[0_u8; 3][..], &u64::MAX.to_le_bytes(), MAGIC].concat()),
            Err(BundleError::Damaged)
        ));
    }
}
