//! New versions of Spawn itself. HUMAN-EYES PATH. Finding, checking and
//! installing one is the orchestrator's part ([`Updates`]); here a person
//! with `node:approve` sees it and says when. Connected computers update
//! themselves: their page runs one command on them, like any other.

use askama::Template;
use axum::{Extension, extract::State as Shared, http::StatusCode, response::Response};
use spawn_orch_registry::{Node, Scope};

use super::{
    Checked, Dashboard, Nothing, Signed,
    pages::{Data, Frame, Problem, page, see_other},
};

/// How far an update of this control machine is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UpdateStage {
    /// Nothing happens now.
    #[default]
    Idle,
    /// Fetching and checking it.
    Fetching,
    /// Setup runs; the service restarts in a moment.
    Installing,
    /// The last try did not work, and why.
    Failed(&'static str),
}

/// What is known about new versions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateView {
    /// The new version, if there is one.
    pub version: Option<String>,
    /// Where to read what is new in it.
    pub notes: Option<String>,
    /// How far it is.
    pub stage: UpdateStage,
}

/// Updates this control machine; the orchestrator implements it.
pub trait Updates: Send + Sync {
    /// What is known now.
    fn view(&self) -> UpdateView;
    /// Looks for a new version soon.
    fn look(&self);
    /// Installs the version found, if there is one.
    fn install(&self);
}

/// The version of the programs built together with this one.
pub(super) const INSTALLED: &str = env!("CARGO_PKG_VERSION");

#[derive(Template)]
#[template(path = "update.html")]
struct UpdatePage {
    frame: Frame,
    installed: &'static str,
    version: Option<String>,
    notes: Option<String>,
    working: bool,
    problem: Option<&'static str>,
}

impl Data for UpdatePage {
    type Page = spawn_api::desk::Update;
    fn data(&self) -> Self::Page {
        spawn_api::desk::Update {
            frame: (&self.frame).into(),
            installed: self.installed.to_owned(),
            version: self.version.clone(),
            notes: self.notes.clone(),
            working: self.working,
            problem: self.problem.map(str::to_owned),
        }
    }
}

fn updates(dashboard: &Dashboard, signed: &Signed) -> Result<std::sync::Arc<dyn Updates>, Problem> {
    if !signed.principal.has(Scope::NodeApprove) {
        return Err(Problem::forbidden(
            "Only an administrator can update Spawn. Ask them to do it.",
        ));
    }
    dashboard
        .0
        .updates
        .clone()
        .ok_or_else(|| Problem::not_found("page"))
}

pub(super) async fn update(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
) -> Result<Response, Problem> {
    let now = updates(&dashboard, &signed)?.view();
    page(
        StatusCode::OK,
        &UpdatePage {
            frame: Frame::new("Update Spawn", "update", &signed),
            installed: INSTALLED,
            version: now.version,
            notes: now.notes,
            working: matches!(now.stage, UpdateStage::Fetching | UpdateStage::Installing),
            problem: match now.stage {
                UpdateStage::Failed(why) => Some(why),
                _ => None,
            },
        },
    )
}

pub(super) async fn look(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Checked(Nothing {}): Checked<Nothing>,
) -> Result<Response, Problem> {
    updates(&dashboard, &signed)?.look();
    Ok(see_other("/update"))
}

pub(super) async fn install(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Checked(Nothing {}): Checked<Nothing>,
) -> Result<Response, Problem> {
    let updates = updates(&dashboard, &signed)?;
    let Some(version) = updates.view().version else {
        return Ok(see_other("/update"));
    };
    dashboard
        .0
        .registry
        .record_update(&signed.principal, &version)
        .await?;
    updates.install();
    Ok(see_other("/update"))
}

/// What to say about the Spawn on a connected computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Agent {
    /// Older than this control machine: this command updates it.
    CanUpdate(&'static str),
    /// Too old to update itself.
    ByHand,
}

/// The first version that can update itself.
const FIRST: [u32; 3] = [0, 4, 0];

fn parts(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|part| part.parse().ok());
    let three = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(three)
}

pub(super) fn agent(node: &Node) -> Option<Agent> {
    older(&node.agent_ver, INSTALLED).map(|can| match (can, node.os.as_str()) {
        (false, _) => Agent::ByHand,
        (true, "windows") => {
            Agent::CanUpdate("& \"$env:ProgramFiles\\Spawn Agent\\spawn-agent.exe\" update")
        }
        (true, _) => Agent::CanUpdate("/usr/local/bin/spawn-agent update"),
    })
}

/// Whether an agent older than `ours` can update itself; `None` if it is not
/// older.
fn older(agent: &str, ours: &str) -> Option<bool> {
    let (agent, ours) = (parts(agent)?, parts(ours)?);
    (agent < ours).then_some(agent >= FIRST)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_older_agents_are_offered_an_update() {
        assert_eq!(older("0.4.0", "0.4.0"), None);
        assert_eq!(older("0.5.0", "0.4.9"), None);
        assert_eq!(older("0.4.0", "0.10.0"), Some(true));
        assert_eq!(older("0.3.0", "0.4.0"), Some(false));
        assert_eq!(older("nonsense", "0.4.0"), None);
        assert_eq!(older("0.4", "0.4.1"), None);
    }
}
