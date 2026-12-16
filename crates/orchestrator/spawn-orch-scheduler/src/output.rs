//! A job's output on the control machine: kept on disk up to
//! [`MAX_KEPT_BYTES`](crate::MAX_KEPT_BYTES) per stream, with the last bytes
//! in memory for the result's tail. Each chunk is flushed as it arrives, so
//! someone following the job reads it at once.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use tokio::io::AsyncWriteExt;

use crate::{MAX_KEPT_BYTES, TAIL_LINES};

/// Bytes of each stream held in memory for the tail.
const TAIL_BYTES: usize = 64 * 1024;

/// One stream of one job.
pub(crate) struct StreamOutput {
    path: PathBuf,
    file: Option<tokio::fs::File>,
    failed: bool,
    kept: u64,
    received: u64,
    tail: VecDeque<u8>,
}

/// What was kept of a stream.
pub(crate) struct Closed {
    pub tail: String,
    pub reference: Option<String>,
    pub truncated: bool,
    pub bytes: u64,
}

impl StreamOutput {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: None,
            failed: false,
            kept: 0,
            received: 0,
            tail: VecDeque::with_capacity(TAIL_BYTES),
        }
    }

    pub(crate) async fn write(&mut self, bytes: &[u8]) {
        self.received += bytes.len() as u64;
        self.tail.extend(bytes);
        let excess = self.tail.len().saturating_sub(TAIL_BYTES);
        self.tail.drain(..excess);

        let room = MAX_KEPT_BYTES.saturating_sub(self.kept);
        if room == 0 || self.failed {
            return;
        }
        let take = usize::try_from(room).map_or(bytes.len(), |room| bytes.len().min(room));
        if self.file.is_none() {
            if let Some(dir) = self.path.parent() {
                let _ = tokio::fs::create_dir_all(dir).await;
            }
            match tokio::fs::File::create(&self.path).await {
                Ok(file) => self.file = Some(file),
                Err(err) => {
                    tracing::warn!(%err, file = %self.path.display(), "cannot keep job output");
                    self.failed = true;
                    return;
                }
            }
        }
        if let Some(file) = &mut self.file {
            let written = match file.write_all(&bytes[..take]).await {
                Ok(()) => file.flush().await,
                Err(err) => Err(err),
            };
            if let Err(err) = written {
                tracing::warn!(%err, file = %self.path.display(), "cannot keep job output");
                self.failed = true;
                return;
            }
            self.kept += take as u64;
        }
    }

    /// Flushes the file and returns the tail and the path relative to
    /// `data_dir` (with `/` separators).
    pub(crate) async fn close(mut self, data_dir: &Path) -> Closed {
        if let Some(file) = &mut self.file {
            let _ = file.flush().await;
        }
        let reference = (self.kept > 0 && !self.failed)
            .then(|| self.path.strip_prefix(data_dir).ok().map(Path::to_path_buf))
            .flatten()
            .map(|relative| {
                relative
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/")
            });
        let (front, back) = self.tail.as_slices();
        let text = String::from_utf8_lossy(&[front, back].concat()).into_owned();
        Closed {
            tail: last_lines(&text, TAIL_LINES),
            reference,
            truncated: self.received > self.kept,
            bytes: self.received,
        }
    }
}

/// The last `count` lines of `text`.
pub(crate) fn last_lines(text: &str, count: usize) -> String {
    let trimmed = text.trim_end_matches(['\r', '\n']);
    let mut start = trimmed.len();
    for _ in 0..count {
        match trimmed[..start].rfind('\n') {
            Some(at) => start = at,
            None => {
                start = 0;
                break;
            }
        }
    }
    trimmed[start..].trim_start_matches('\n').to_owned()
}

/// Removes job folders in `jobs_dir` last modified more than `age` ago.
pub(crate) fn purge(jobs_dir: &Path, age: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(jobs_dir) else {
        return 0;
    };
    let cutoff = SystemTime::now()
        .checked_sub(age)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut removed = 0;
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| modified < cutoff);
        if old && entry.path().is_dir() && std::fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tails_keep_the_last_lines() {
        let text: String = (1..=60).map(|n| format!("line {n}\n")).collect();
        let tail = last_lines(&text, 50);
        assert!(tail.starts_with("line 11\n"), "{tail}");
        assert!(tail.ends_with("line 60"));
        assert_eq!(last_lines("one\ntwo\n", 50), "one\ntwo");
        assert_eq!(last_lines("", 50), "");
    }

    #[tokio::test]
    async fn output_is_kept_up_to_the_cap_and_referenced_relatively() {
        let dir = tempfile::tempdir().unwrap();
        let mut out = StreamOutput::new(dir.path().join("jobs").join("j_1").join("n_1.stdout"));
        out.write(b"hello\n").await;
        let closed = out.close(dir.path()).await;
        assert_eq!(closed.reference.as_deref(), Some("jobs/j_1/n_1.stdout"));
        assert_eq!(closed.tail, "hello");
        assert!(!closed.truncated);
        assert_eq!(
            std::fs::read(dir.path().join("jobs/j_1/n_1.stdout")).unwrap(),
            b"hello\n"
        );

        let empty = StreamOutput::new(dir.path().join("jobs/j_1/n_1.stderr"));
        let closed = empty.close(dir.path()).await;
        assert_eq!(closed.reference, None);
        assert_eq!(
            purge(&dir.path().join("jobs"), Duration::from_secs(3600)),
            0
        );
        assert_eq!(purge(&dir.path().join("jobs"), Duration::ZERO), 1);
    }
}
