//! Updating this control machine (`spawn_core::update`): looks for a new
//! release now and then, and installs it when a person says so in the
//! dashboard. HUMAN-EYES PATH.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use spawn_core::update::{self, Edition, Release, Source, UpdateError, Version};
use spawn_orch_web::{UpdateStage, UpdateView, Updates};
use tokio::sync::Notify;

use crate::setup;

const FIRST_LOOK: Duration = Duration::from_secs(20);
const LOOK_AGAIN: Duration = Duration::from_secs(6 * 3600);
/// Setup stops this service long before this; if not, it failed.
const SETUP_TIME: Duration = Duration::from_secs(4 * 60);

/// Runs a fetched setup file; it goes on when it stops this service.
pub type Run = fn(&Path) -> io::Result<()>;

struct Inner {
    source: Source,
    folder: PathBuf,
    run: Run,
    now: Mutex<(UpdateView, Option<Release>)>,
    look: Notify,
}

/// Updates the installed control program.
#[derive(Clone)]
pub struct ControlUpdates(Arc<Inner>);

impl ControlUpdates {
    /// Starts looking. `data_dir` is closed to everyone but the system and
    /// administrators. Must be called inside a Tokio runtime.
    #[must_use]
    pub fn start(source: Source, data_dir: &Path, run: Run) -> Self {
        let folder = data_dir.join("update");
        // The setup file that installed this version.
        let _ = fs::remove_dir_all(&folder);
        let updates = Self(Arc::new(Inner {
            source,
            folder,
            run,
            now: Mutex::default(),
            look: Notify::new(),
        }));
        let looking = updates.clone();
        tokio::spawn(async move {
            let mut wait = FIRST_LOOK;
            loop {
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = looking.0.look.notified() => {}
                }
                looking.look_now().await;
                wait = LOOK_AGAIN;
            }
        });
        updates
    }

    fn with<T>(&self, work: impl FnOnce(&mut (UpdateView, Option<Release>)) -> T) -> T {
        work(&mut self.0.now.lock().unwrap_or_else(PoisonError::into_inner))
    }

    async fn look_now(&self) {
        let Ok(installed) = env!("CARGO_PKG_VERSION").parse::<Version>() else {
            return;
        };
        let found = self.0.source.newer_than(installed).await;
        self.with(|(view, release)| {
            if matches!(view.stage, UpdateStage::Fetching | UpdateStage::Installing) {
                return;
            }
            match found {
                Ok(new) => {
                    view.version = new.as_ref().map(|new| new.version.to_string());
                    view.notes = view.version.as_deref().map(|new| self.0.source.notes(new));
                    view.stage = UpdateStage::Idle;
                    *release = new;
                }
                Err(err) => {
                    tracing::info!(%err, "cannot look for a new version");
                    view.stage = UpdateStage::Failed(words(err));
                }
            }
        });
    }

    async fn fetch_and_run(&self, release: &Release) -> Result<(), &'static str> {
        let own = std::env::current_exe().and_then(fs::read);
        // Each edition stays what it is.
        let edition = if own.is_ok_and(|own| setup::is_server_setup(&own)) {
            Edition::Server
        } else {
            Edition::Controller
        };
        let _ = fs::remove_dir_all(&self.0.folder);
        fs::create_dir_all(&self.0.folder).map_err(|_| FAILED)?;
        let file = self
            .0
            .folder
            .join(if cfg!(windows) { "setup.exe" } else { "setup" });
        self.0
            .source
            .fetch(release, &update::setup_file(edition), &file)
            .await
            .map_err(words)?;
        tracing::info!(version = %release.version, "installing an update");
        (self.0.run)(&file).map_err(|err| {
            tracing::error!(%err, "cannot run the update");
            FAILED
        })
    }
}

impl Updates for ControlUpdates {
    fn view(&self) -> UpdateView {
        self.with(|(view, _)| view.clone())
    }

    fn look(&self) {
        self.0.look.notify_one();
    }

    fn install(&self) {
        let release = self.with(|(view, release)| {
            // One at a time: a second click changes nothing.
            if matches!(view.stage, UpdateStage::Fetching | UpdateStage::Installing) {
                return None;
            }
            let release = release.clone()?;
            view.stage = UpdateStage::Fetching;
            Some(release)
        });
        let Some(release) = release else { return };
        let updates = self.clone();
        tokio::spawn(async move {
            match updates.fetch_and_run(&release).await {
                Ok(()) => {
                    updates.with(|(view, _)| view.stage = UpdateStage::Installing);
                    tokio::time::sleep(SETUP_TIME).await;
                    tracing::error!("the update did not finish");
                    updates.with(|(view, _)| view.stage = UpdateStage::Failed(FAILED));
                }
                Err(why) => updates.with(|(view, _)| view.stage = UpdateStage::Failed(why)),
            }
        });
    }
}

const FAILED: &str = "The update could not be installed. The log of the Spawn service says why. \
                      You can also run the newest setup file from the website.";

fn words(err: UpdateError) -> &'static str {
    match err {
        UpdateError::Unreachable => {
            "New versions cannot be reached. Check this computer's internet connection."
        }
        UpdateError::Signature | UpdateError::Manifest | UpdateError::File => {
            "What was downloaded is not a genuine release of Spawn, so it was thrown away."
        }
        UpdateError::NoFile | UpdateError::Disk => FAILED,
    }
}
