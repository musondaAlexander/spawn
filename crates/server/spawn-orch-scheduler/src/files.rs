//! Sending files to computers and fetching them. HUMAN-EYES PATH.
//!
//! - **Who:** whoever may run commands there (`node:exec`), because a
//!   command can read and write the same files. **Not Claude**, as for
//!   screens: its key works through commands, where the policy sees them.
//! - **Audited** before the computer hears of it (`file.list`, `file.send`,
//!   `file.fetch`), and when a file is through or was given up (`file.end`,
//!   with its size and SHA-256). What is in a file is not recorded.

use serde_json::{Value, json};
use spawn_orch_audit::Action;
use spawn_orch_registry::{NodeStatus, Principal, RegistryError, Scope};
use spawn_orch_relay::{Digest, Fetching, FilesError, Listing, NodeId, Sending};

use crate::{Scheduler, SchedulerError, screens::is_claude};

const LIST: Action = Action::new("file.list");
const SEND: Action = Action::new("file.send");
const FETCH: Action = Action::new("file.fetch");
const END: Action = Action::new("file.end");

/// Longest path or name that is passed on, in bytes.
const MAX_PATH: usize = 4096;

/// Whether this person may move files at all.
#[must_use]
pub fn may_move_files(by: &Principal) -> bool {
    by.has(Scope::NodeExec) && !is_claude(by)
}

/// Writes down how a file ended, also when whoever moved it just left.
struct Record {
    scheduler: Scheduler,
    actor: String,
    node_id: String,
    what: &'static str,
    path: String,
    size: u64,
    moved: u64,
    open: bool,
}

impl Record {
    fn row(&mut self, digest: Option<Digest>) -> impl Future<Output = ()> + Send + 'static {
        self.open = false;
        let detail = json!({
            "what": self.what,
            "path": self.path,
            "size": self.size,
            "moved": self.moved,
            "whole": digest.is_some(),
            "sha256": digest.map(|digest| digest.to_hex()),
        });
        let (scheduler, actor, node) = (
            self.scheduler.clone(),
            self.actor.clone(),
            self.node_id.clone(),
        );
        async move {
            if let Err(err) = scheduler.write_down(END, &actor, &node, detail).await {
                tracing::error!(%err, %node, "cannot write down that a file was moved");
            }
        }
    }

    async fn close(mut self, digest: Digest) {
        self.row(Some(digest)).await;
    }
}

impl Drop for Record {
    fn drop(&mut self) {
        if self.open
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(self.row(None));
        }
    }
}

/// A file on its way to a computer. Dropping it gives it up.
pub struct FileUpload {
    sending: Sending,
    record: Record,
}

impl FileUpload {
    /// Sends the next bytes.
    ///
    /// # Errors
    /// [`FilesError`]; then the file is not saved.
    pub async fn write(&mut self, bytes: &[u8]) -> Result<(), FilesError> {
        self.sending.write(bytes).await?;
        self.record.moved += bytes.len() as u64;
        Ok(())
    }

    /// Waits until the file is checked and saved; returns its path there.
    ///
    /// # Errors
    /// [`FilesError`]; then the file is not saved.
    pub async fn finish(self) -> Result<String, FilesError> {
        let Self {
            sending,
            mut record,
        } = self;
        let (path, digest) = sending.finish().await?;
        record.path.clone_from(&path);
        record.close(digest).await;
        Ok(path)
    }
}

/// A file on its way from a computer. Dropping it gives it up.
pub struct FileDownload {
    fetching: Fetching,
    /// Taken when it is written.
    record: Option<Record>,
}

impl FileDownload {
    /// Its name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.fetching.name
    }

    /// Its size.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.fetching.size
    }

    /// The next bytes; `None` when all came and were checked.
    ///
    /// # Errors
    /// [`FilesError`]; then what came is to be thrown away.
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, FilesError> {
        let bytes = self.fetching.next().await?;
        if let (Some(bytes), Some(record)) = (&bytes, &mut self.record) {
            record.moved += bytes.len() as u64;
        }
        if bytes.is_none()
            && let (Some(digest), Some(record)) = (self.fetching.digest(), self.record.take())
        {
            record.close(digest).await;
        }
        Ok(bytes)
    }
}

impl Scheduler {
    /// Checks who asks and for which computer, and writes that down.
    async fn before_files(
        &self,
        by: &Principal,
        node_id: &str,
        action: Action,
        texts: &[&str],
        mut detail: Value,
    ) -> Result<NodeId, SchedulerError> {
        if !may_move_files(by) {
            tracing::info!(user = %by.user_id(), "forbidden: moving files");
            return Err(RegistryError::Forbidden(Scope::NodeExec).into());
        }
        if texts
            .iter()
            .any(|text| text.is_empty() || text.len() > MAX_PATH || text.contains('\0'))
        {
            return Err(SchedulerError::Validation(
                "that name or path cannot be used".into(),
            ));
        }
        let node = self.inner.registry.node(by, node_id).await?;
        if node.status != NodeStatus::Active {
            return Err(SchedulerError::NotActive(node.status.as_str()));
        }
        let node_ref = NodeId::from(node.node_id.as_str());
        if self.inner.sessions.get_by_node(&node_ref).is_none() {
            return Err(SchedulerError::Offline);
        }
        detail["api_token"] = json!(by.token_id());
        self.write_down(action, by.user_id(), &node.node_id, detail)
            .await?;
        Ok(node_ref)
    }

    fn moving(&self, by: &Principal, node: &NodeId, what: &'static str, path: String) -> Record {
        Record {
            scheduler: self.clone(),
            actor: by.user_id().to_owned(),
            node_id: node.0.clone(),
            what,
            path,
            size: 0,
            moved: 0,
            open: true,
        }
    }

    /// What is in a folder on a computer; `None` is the folder it shares
    /// with support. `node_id` is an exact id, here and below.
    ///
    /// # Errors
    /// [`SchedulerError`]; [`SchedulerError::Files`] says what the computer
    /// answered.
    pub async fn list_folder(
        &self,
        by: &Principal,
        node_id: &str,
        folder: Option<String>,
    ) -> Result<Listing, SchedulerError> {
        let texts: Vec<&str> = folder.as_deref().into_iter().collect();
        let detail = json!({ "folder": folder });
        let node = self.before_files(by, node_id, LIST, &texts, detail).await?;
        Ok(self.inner.sessions.list_folder(&node, folder).await?)
    }

    /// Starts sending a file of `size` bytes to a computer.
    ///
    /// # Errors
    /// As [`Scheduler::list_folder`].
    pub async fn send_file(
        &self,
        by: &Principal,
        node_id: &str,
        folder: Option<String>,
        name: String,
        size: u64,
    ) -> Result<FileUpload, SchedulerError> {
        let mut texts: Vec<&str> = folder.as_deref().into_iter().collect();
        texts.push(&name);
        let detail = json!({ "folder": folder, "name": name, "size": size });
        let node = self.before_files(by, node_id, SEND, &texts, detail).await?;
        let mut record = self.moving(by, &node, "send", name.clone());
        record.size = size;
        let sending = self
            .inner
            .sessions
            .send_file(&node, folder, name, size)
            .await?;
        Ok(FileUpload { sending, record })
    }

    /// Starts fetching a file from a computer.
    ///
    /// # Errors
    /// As [`Scheduler::list_folder`].
    pub async fn fetch_file(
        &self,
        by: &Principal,
        node_id: &str,
        path: String,
    ) -> Result<FileDownload, SchedulerError> {
        let detail = json!({ "path": path });
        let node = self
            .before_files(by, node_id, FETCH, &[&path], detail)
            .await?;
        let mut record = self.moving(by, &node, "fetch", path.clone());
        let fetching = self.inner.sessions.fetch_file(&node, path).await?;
        record.size = fetching.size;
        Ok(FileDownload {
            fetching,
            record: Some(record),
        })
    }
}
