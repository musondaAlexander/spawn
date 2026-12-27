//! Calls: asking the person at a computer for access by its code, from the
//! question to the connected computer. HUMAN-EYES PATH (AGENT.md §3.3).
//!
//! A call runs in the background and pages only look at its [`Stage`]. It
//! belongs to the user who started it. The registry checks the permission
//! and writes the audit rows; the computer is contacted only after that.

use std::{
    collections::HashMap,
    fmt::Write as _,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use spawn_orch_registry::{Adoption, Node, Principal, Registry, RegistryError};
use spawn_orch_relay::{
    Accepted, AskError, AskProgress, Caller, FindError, Introduction, NodeId, PublicKeyBytes,
};
use tokio::task::AbortHandle;

/// Finished calls stay visible this long.
const KEEP: Duration = Duration::from_secs(10 * 60);
/// Calls remembered at most; the oldest go first.
const MAX_CALLS: usize = 64;

/// How far a call is. It only moves forward, and ends in `Connected` or
/// `Failed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stage {
    /// Looking the code up.
    Looking,
    /// Found; reaching the computer.
    Calling,
    /// The question is on their screen.
    Ringing,
    /// Accepted and registered; the computer connects by itself.
    Connected {
        /// The node.
        node_id: String,
    },
    /// It ended without access.
    Failed(Why),
}

impl Stage {
    fn rank(&self) -> u8 {
        match self {
            Self::Looking => 0,
            Self::Calling => 1,
            Self::Ringing => 2,
            Self::Connected { .. } | Self::Failed(_) => 3,
        }
    }

    pub(crate) fn finished(&self) -> bool {
        self.rank() == 3
    }
}

/// Why a call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    UnknownCode,
    NoDirectory,
    Unreachable,
    Declined,
    NoAnswer,
    NobodyThere,
    Busy,
    /// Removed or refused here earlier (guard G5).
    Removed,
    Lost,
    Internal,
}

impl From<AskError> for Why {
    fn from(err: AskError) -> Self {
        match err {
            AskError::Find(FindError::Unknown | FindError::NotACode | FindError::Off) => {
                Self::UnknownCode
            }
            AskError::Find(FindError::Unreachable) => Self::NoDirectory,
            AskError::Unreachable => Self::Unreachable,
            AskError::Declined => Self::Declined,
            AskError::NoAnswer => Self::NoAnswer,
            AskError::NobodyThere => Self::NobodyThere,
            AskError::Busy => Self::Busy,
            AskError::Lost => Self::Lost,
        }
    }
}

struct Call {
    owner: String,
    code: String,
    stage: Stage,
    changed: Instant,
    task: Option<AbortHandle>,
}

/// A call as its page shows it.
#[derive(Debug, Clone)]
pub(crate) struct CallView {
    /// The code that was dialled, in groups.
    pub code: String,
    pub stage: Stage,
}

/// Starts and tracks calls. Cheap to clone.
#[derive(Clone)]
pub(crate) struct Calls {
    registry: Registry,
    caller: Caller,
    machine: String,
    calls: Arc<Mutex<HashMap<String, Call>>>,
}

fn new_id() -> Option<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    let mut out = String::with_capacity(32);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    Some(out)
}

/// `813542116` as `813 542 116`.
fn grouped(code: &str) -> String {
    let digits: Vec<char> = code.chars().filter(char::is_ascii_digit).collect();
    digits
        .chunks(3)
        .map(|group| group.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

impl Calls {
    pub(crate) fn new(registry: Registry, caller: Caller, machine: String) -> Self {
        Self {
            registry,
            caller,
            machine,
            calls: Arc::default(),
        }
    }

    /// Computers set up by others can be found, not only our own.
    pub(crate) fn finds_any_computer(&self) -> bool {
        self.caller.finds_any_computer()
    }

    /// The number the person sees for this control machine.
    pub(crate) fn number(&self) -> &str {
        self.caller.number()
    }

    fn with<T>(&self, work: impl FnOnce(&mut HashMap<String, Call>) -> T) -> T {
        work(&mut self.calls.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Calls the computer with this code, for `by`. `known` is the node if
    /// the registry has it. Returns the call's id. A call `by` had open is
    /// hung up first: one person asks one question at a time.
    ///
    /// # Errors
    /// [`RegistryError`] if `by` may not, or it is not a code.
    pub(crate) async fn start(
        &self,
        by: &Principal,
        code: &str,
        known: Option<&Node>,
    ) -> Result<String, RegistryError> {
        self.registry.record_ask(by, code).await?;
        let key = match known {
            Some(node) => Some(PublicKeyBytes::from(
                self.registry.node_key(by, &node.node_id).await?,
            )),
            None => None,
        };
        let id = new_id().ok_or_else(|| RegistryError::Conflict("no randomness".into()))?;
        let now = Instant::now();
        self.with(|calls| {
            calls.retain(|_, call| {
                let open = !call.stage.finished();
                if open && call.owner == by.user_id() {
                    hang_up(call);
                    return false;
                }
                open || now.duration_since(call.changed) < KEEP
            });
            while calls.len() >= MAX_CALLS {
                let oldest = calls
                    .iter()
                    .min_by_key(|(_, call)| call.changed)
                    .map(|(id, _)| id.clone());
                let Some(mut call) = oldest.and_then(|id| calls.remove(&id)) else {
                    break;
                };
                hang_up(&mut call);
            }
            calls.insert(
                id.clone(),
                Call {
                    owner: by.user_id().to_owned(),
                    code: grouped(code),
                    stage: Stage::Looking,
                    changed: now,
                    task: None,
                },
            );
        });
        let task = tokio::spawn({
            let (calls, by, id, code) = (self.clone(), by.clone(), id.clone(), code.to_owned());
            async move {
                let end = match calls.run(&by, &id, &code, key).await {
                    Ok(node_id) => Stage::Connected { node_id },
                    Err(why) => Stage::Failed(why),
                };
                tracing::info!(call = %id, ?end, "call ended");
                calls.advance(&id, end);
            }
        });
        self.with(|calls| match calls.get_mut(&id) {
            Some(call) => call.task = Some(task.abort_handle()),
            None => task.abort(),
        });
        Ok(id)
    }

    fn advance(&self, id: &str, stage: Stage) {
        self.with(|calls| {
            if let Some(call) = calls.get_mut(id)
                && stage.rank() > call.stage.rank()
            {
                call.stage = stage;
                call.changed = Instant::now();
            }
        });
    }

    async fn run(
        &self,
        by: &Principal,
        id: &str,
        code: &str,
        known: Option<PublicKeyBytes>,
    ) -> Result<String, Why> {
        let from = Introduction {
            who: by.user().to_owned(),
            machine: self.machine.clone(),
        };
        let accepted = self
            .caller
            .ask(code, known, from, |progress| {
                self.advance(
                    id,
                    match progress {
                        AskProgress::Calling => Stage::Calling,
                        AskProgress::Ringing => Stage::Ringing,
                    },
                );
            })
            .await?;
        self.join(by, accepted).await
    }

    /// The person accepted: register the computer, then tell it so.
    async fn join(&self, by: &Principal, accepted: Accepted) -> Result<String, Why> {
        // The permission may have been withdrawn while it rang.
        let by = self.registry.renew(by).await.map_err(|_| Why::Internal)?;
        let adopted = self
            .registry
            .adopt(
                &by,
                Adoption {
                    public_key: accepted.public_key.0,
                    hw_fp: accepted.hw_fp.0,
                    hostname: accepted.hostname.clone(),
                    os: accepted.os.as_str().to_owned(),
                    arch: accepted.arch.as_str().to_owned(),
                    agent_ver: accepted.agent_ver.clone(),
                },
            )
            .await;
        let node = match adopted {
            Ok(node) => node,
            Err(RegistryError::InvalidTransition(_)) => return Err(Why::Removed),
            Err(err) => {
                tracing::error!(%err, "cannot add a computer that accepted");
                return Err(Why::Internal);
            }
        };
        accepted
            .joined(NodeId::from(node.node_id.as_str()))
            .await
            .map_err(Why::from)?;
        Ok(node.node_id)
    }

    /// A call of `by`'s.
    pub(crate) fn get(&self, by: &Principal, id: &str) -> Option<CallView> {
        self.with(|calls| {
            calls
                .get(id)
                .filter(|call| call.owner == by.user_id())
                .map(|call| CallView {
                    code: call.code.clone(),
                    stage: call.stage.clone(),
                })
        })
    }

    /// Hangs up: the question leaves their screen.
    pub(crate) fn cancel(&self, by: &Principal, id: &str) {
        self.with(|calls| {
            if calls.get(id).is_some_and(|call| call.owner == by.user_id())
                && let Some(mut call) = calls.remove(id)
            {
                hang_up(&mut call);
            }
        });
    }
}

fn hang_up(call: &mut Call) {
    if let Some(task) = call.task.take() {
        task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_only_moves_forward() {
        let order = [
            Stage::Looking,
            Stage::Calling,
            Stage::Ringing,
            Stage::Failed(Why::Declined),
        ];
        for pair in order.windows(2) {
            assert!(pair[0].rank() < pair[1].rank());
        }
        // Neither end can become the other.
        let connected = Stage::Connected {
            node_id: "n_1".into(),
        };
        assert_eq!(connected.rank(), Stage::Failed(Why::Lost).rank());
        assert!(connected.finished() && !Stage::Ringing.finished());
    }

    #[test]
    fn codes_are_shown_in_groups() {
        assert_eq!(grouped("813542116"), "813 542 116");
        assert_eq!(grouped("813-542 116"), "813 542 116");
    }
}
