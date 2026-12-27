//! Keeping this computer's Spawn up to date (`spawn_core::update`).
//! HUMAN-EYES PATH: what is fetched here runs with full rights.
//!
//! The agent looks for a new version now and then and only says so. A person
//! at the computer, or a command from a control machine with access, starts
//! it. That needs no administrator: it can only ever install the newest
//! release that the release key signed, and gives nobody access.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use spawn_core::update::{self, Edition, Release, Source, UpdateError, Version};
use spawn_proto::ipc::UpdateProblem;

/// How long after starting the agent looks first: not while the computer is
/// busy starting.
pub(crate) const FIRST_LOOK: Duration = Duration::from_secs(45);
/// How often it looks after that.
pub(crate) const LOOK_AGAIN: Duration = Duration::from_secs(6 * 3600);
/// Setup stops this agent long before this; if not, it failed.
pub(crate) const SETUP_TIME: Duration = Duration::from_secs(4 * 60);

/// How an installed agent updates itself.
#[derive(Debug, Clone)]
pub struct Updates {
    /// Where new versions come from.
    pub source: Source,
    /// The version that is installed.
    pub installed: Version,
    /// Runs a fetched setup file; it goes on when it stops this agent.
    pub run: fn(&Path) -> io::Result<()>,
}

impl Updates {
    /// For the program that runs.
    #[must_use]
    pub fn of(source: Source) -> Option<Self> {
        Some(Self {
            source,
            installed: env!("CARGO_PKG_VERSION").parse().ok()?,
            run: update::run_setup,
        })
    }

    pub(crate) async fn look(&self) -> Result<Option<Release>, UpdateError> {
        self.source.newer_than(self.installed).await
    }

    /// Fetches the client setup of `release` into `dir` and runs it.
    pub(crate) async fn install(
        &self,
        release: &Release,
        dir: PathBuf,
    ) -> Result<(), UpdateProblem> {
        // Beside the node key, in the folder only administrators can change.
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).map_err(|_| UpdateProblem::Failed)?;
        let setup = dir.join(if cfg!(windows) { "setup.exe" } else { "setup" });
        self.source
            .fetch(release, &update::setup_file(Edition::Client), &setup)
            .await
            .map_err(|err| {
                tracing::warn!(%err, "the update was not taken");
                problem(err)
            })?;
        tracing::info!(version = %release.version, "installing an update");
        (self.run)(&setup).map_err(|err| {
            tracing::error!(%err, "cannot run the update");
            UpdateProblem::Failed
        })
    }
}

/// Where an update is fetched to; emptied when the agent starts.
pub(crate) fn folder(key_file: &Path) -> PathBuf {
    key_file.with_file_name("update")
}

pub(crate) fn problem(err: UpdateError) -> UpdateProblem {
    match err {
        UpdateError::Unreachable => UpdateProblem::Unreachable,
        UpdateError::Signature | UpdateError::Manifest | UpdateError::File => {
            UpdateProblem::NotGenuine
        }
        UpdateError::NoFile | UpdateError::Disk => UpdateProblem::Failed,
    }
}
