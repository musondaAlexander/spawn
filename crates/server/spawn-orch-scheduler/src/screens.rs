//! Seeing and controlling a computer's screen. HUMAN-EYES PATH.
//!
//! - **Who:** whoever may run commands there (`node:exec`), because clicks
//!   can do as much. **Not Claude**: what a click does cannot be checked
//!   the way a command can, so its key is refused.
//! - **Audited** when somebody asks (`screen.ask`, before the computer hears
//!   of it) and when it is over (`screen.end`: whether it was shown, with or
//!   without control, and for how long). What was seen and typed is not
//!   recorded.

use serde_json::json;
use spawn_orch_audit::{Action, Entry, append};
use spawn_orch_registry::{NodeStatus, Principal, RegistryError, Scope};
use spawn_orch_relay::{FromScreen, JobError, NodeId, ScreenLine, ToScreen};

use crate::{Scheduler, SchedulerError};

const SCREEN_ASK: Action = Action::new("screen.ask");
const SCREEN_END: Action = Action::new("screen.end");

/// The user of the key that setup gives Claude Code.
const CLAUDE: &str = "claude";

/// One look at a computer's screen. Call [`ScreenView::end`] when it is over.
pub struct ScreenView {
    scheduler: Scheduler,
    line: ScreenLine,
    actor: String,
    node_id: String,
    /// The person there was asked; if not, they had allowed it for good.
    asked: bool,
    /// Shown since (Unix seconds), and with control or not.
    shown: Option<(i64, bool)>,
}

/// Whether this person may ask for screens at all.
#[must_use]
pub fn may_see_screens(by: &Principal) -> bool {
    by.has(Scope::NodeExec) && !is_claude(by)
}

/// Whether this is the key that setup gives Claude Code.
pub(crate) fn is_claude(by: &Principal) -> bool {
    by.user() == CLAUDE
}

impl Scheduler {
    /// Asks a computer to show its screen to `by`. `node_id` is an exact id.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`], [`SchedulerError::NotActive`],
    /// [`SchedulerError::Offline`], or storage errors (then nobody is asked).
    pub async fn see_screen(
        &self,
        by: &Principal,
        node_id: &str,
    ) -> Result<ScreenView, SchedulerError> {
        if !may_see_screens(by) {
            tracing::info!(user = %by.user_id(), "forbidden: seeing a screen");
            return Err(RegistryError::Forbidden(Scope::NodeExec).into());
        }
        let node = self.inner.registry.node(by, node_id).await?;
        if node.status != NodeStatus::Active {
            return Err(SchedulerError::NotActive(node.status.as_str()));
        }
        let node_ref = NodeId::from(node.node_id.as_str());
        if self.inner.sessions.get_by_node(&node_ref).is_none() {
            return Err(SchedulerError::Offline);
        }
        let detail = json!({ "api_token": by.token_id() });
        self.write_down(SCREEN_ASK, by.user_id(), &node.node_id, detail)
            .await?;
        let line = self
            .inner
            .sessions
            .open_screen(&node_ref, by.user().to_owned())
            .await
            .map_err(|err| {
                tracing::info!(node = %node.node_id, %err, "the screen could not be asked for");
                SchedulerError::Offline
            })?;
        Ok(ScreenView {
            scheduler: self.clone(),
            line,
            actor: by.user_id().to_owned(),
            node_id: node.node_id,
            asked: false,
            shown: None,
        })
    }

    pub(crate) async fn write_down(
        &self,
        action: Action,
        actor: &str,
        node_id: &str,
        detail: serde_json::Value,
    ) -> Result<(), SchedulerError> {
        let mut tx = self.inner.db.writer().begin().await?;
        append(
            &mut tx,
            self.inner.clock.now(),
            &Entry {
                action,
                actor,
                subject: node_id,
                node_id: Some(node_id),
                reason: None,
                detail,
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

impl ScreenView {
    /// The next message; `None` when the computer has ended it.
    pub async fn next(&mut self) -> Option<FromScreen> {
        let message = self.line.next().await?;
        match message {
            FromScreen::Asking { .. } => self.asked = true,
            FromScreen::Allowed { control } => {
                self.shown = Some((self.scheduler.inner.clock.now().0, control));
            }
            _ => {}
        }
        Some(message)
    }

    /// Sends what the viewer did.
    ///
    /// # Errors
    /// If the computer is gone.
    pub async fn say(&mut self, message: &ToScreen) -> Result<(), JobError> {
        self.line.say(message).await
    }

    /// Ends it and writes that down.
    pub async fn end(self) {
        let Self {
            scheduler,
            line,
            actor,
            node_id,
            asked,
            shown,
        } = self;
        drop(line);
        let now = scheduler.inner.clock.now().0;
        let detail = json!({
            "asked": asked,
            "shown": shown.is_some(),
            "control": shown.is_some_and(|(_, control)| control),
            "seconds": shown.map_or(0, |(since, _)| (now - since).max(0)),
        });
        if let Err(err) = scheduler
            .write_down(SCREEN_END, &actor, &node_id, detail)
            .await
        {
            tracing::error!(%err, node = %node_id, "cannot write down that a screen was seen");
        }
    }
}
