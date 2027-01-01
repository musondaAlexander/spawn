//! Finding nodes by what people type: a node id, an alias, a display name,
//! or a few words of it (SPAWN.md §4.4). It never guesses: several matches
//! are an error that lists them.

use std::collections::{BTreeMap, HashMap};

use crate::{
    Registry,
    error::{RegistryError, invalid},
    model::{NodeStatus, Scope},
    nodes::{Node, load_all},
    tokens::Principal,
};

/// Most candidates listed in an ambiguity error.
const MAX_CANDIDATES: usize = 20;

/// A node a selector could mean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Node id.
    pub node_id: String,
    /// Alias.
    pub alias: String,
    /// Display name.
    pub display_name: String,
    /// Lifecycle state.
    pub status: NodeStatus,
}

impl From<&Node> for Candidate {
    fn from(node: &Node) -> Self {
        Self {
            node_id: node.node_id.clone(),
            alias: node.alias.clone(),
            display_name: node.display_name.clone(),
            status: node.status,
        }
    }
}

/// Which nodes to list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NodeFilter {
    /// Every `key=value` here must match a tag of the node.
    pub tags: BTreeMap<String, String>,
    /// Include revoked nodes (hidden by default).
    pub include_revoked: bool,
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || c == '-' || c == '_')
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn haystack(node: &Node) -> String {
    format!(
        "{} {} {} {}",
        node.display_name,
        node.alias,
        node.hostname,
        node.owner.as_deref().unwrap_or_default()
    )
    .to_lowercase()
}

fn one_of(matches: &[&Node]) -> Result<Node, RegistryError> {
    match matches {
        [] => Err(RegistryError::NotFound),
        [node] => Ok((*node).clone()),
        _ => Err(RegistryError::Ambiguous(
            matches
                .iter()
                .take(MAX_CANDIDATES)
                .map(|node| Candidate::from(*node))
                .collect(),
        )),
    }
}

/// Resolves `selector` among `nodes`: exact node id, then alias, then
/// display name, then nodes whose names contain every word of it.
fn resolve_in(nodes: &[Node], selector: &str) -> Result<Node, RegistryError> {
    let selector = selector.trim();
    if selector.is_empty() {
        return Err(invalid("the node selector is empty"));
    }
    if let Some(node) = nodes.iter().find(|node| node.node_id == selector) {
        return Ok(node.clone());
    }
    if let Some(node) = nodes
        .iter()
        .find(|node| node.alias.eq_ignore_ascii_case(selector))
    {
        return Ok(node.clone());
    }
    let live: Vec<&Node> = nodes
        .iter()
        .filter(|node| node.status != NodeStatus::Revoked)
        .collect();
    let by_name: Vec<&Node> = live
        .iter()
        .copied()
        .filter(|node| node.display_name.eq_ignore_ascii_case(selector))
        .collect();
    if !by_name.is_empty() {
        return one_of(&by_name);
    }
    let wanted = words(selector);
    let matching: Vec<&Node> = live
        .into_iter()
        .filter(|node| {
            let text = haystack(node);
            wanted.iter().all(|word| text.contains(word.as_str()))
        })
        .collect();
    one_of(&matching)
}

/// One entry of a managed list: the stored value and what people see.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Choice {
    /// Stored value.
    pub value: String,
    /// Label.
    pub label: String,
}

/// The managed lists a machine is classified with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vocabulary {
    /// Device types, in list order.
    pub device_types: Vec<Choice>,
    /// Purposes, in the order they were added.
    pub purposes: Vec<Choice>,
}

impl Registry {
    /// The managed lists of device types and purposes, for forms.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:read`.
    pub async fn vocabulary(&self, by: &Principal) -> Result<Vocabulary, RegistryError> {
        by.require(Scope::NodeRead)?;
        Ok(Vocabulary {
            device_types: sqlx::query_as(
                "SELECT device_type AS value, label FROM device_types ORDER BY sort, label",
            )
            .fetch_all(self.db.reader())
            .await?,
            purposes: sqlx::query_as("SELECT purpose AS value, label FROM purposes ORDER BY rowid")
                .fetch_all(self.db.reader())
                .await?,
        })
    }

    /// How each device type is drawn, by its stored value.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:read`.
    pub async fn drawings(&self, by: &Principal) -> Result<HashMap<String, String>, RegistryError> {
        by.require(Scope::NodeRead)?;
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT device_type, drawing FROM device_types")
                .fetch_all(self.db.reader())
                .await?;
        Ok(rows.into_iter().collect())
    }

    /// Lists nodes, ordered by display name.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:read`.
    pub async fn list_nodes(
        &self,
        by: &Principal,
        filter: &NodeFilter,
    ) -> Result<Vec<Node>, RegistryError> {
        by.require(Scope::NodeRead)?;
        let mut conn = self.db.reader().acquire().await?;
        let nodes = load_all(&mut conn).await?;
        Ok(nodes
            .into_iter()
            .filter(|node| filter.include_revoked || node.status != NodeStatus::Revoked)
            .filter(|node| {
                filter
                    .tags
                    .iter()
                    .all(|(key, value)| node.tags.get(key) == Some(value))
            })
            .collect())
    }

    /// The node `selector` means, for a person reading it.
    ///
    /// # Errors
    /// [`RegistryError::Forbidden`] without `node:read`, `NotFound`, or
    /// `Ambiguous` with the candidates.
    pub async fn find_node(&self, by: &Principal, selector: &str) -> Result<Node, RegistryError> {
        by.require(Scope::NodeRead)?;
        self.resolve(selector).await
    }

    /// The node `selector` means. For modules that have already checked
    /// the caller's own scope (e.g. the scheduler checks `node:exec`).
    ///
    /// # Errors
    /// `NotFound`, `Ambiguous`, `Validation` for an empty selector.
    pub async fn resolve(&self, selector: &str) -> Result<Node, RegistryError> {
        let mut conn = self.db.reader().acquire().await?;
        let nodes = load_all(&mut conn).await?;
        resolve_in(&nodes, selector)
    }
}

#[cfg(test)]
mod tests {
    use spawn_orch_kernel::Timestamp;

    use super::*;

    fn node(id: &str, alias: &str, name: &str, status: NodeStatus) -> Node {
        Node {
            node_id: id.into(),
            display_name: name.into(),
            alias: alias.into(),
            owner: None,
            role: None,
            site_id: None,
            device_type: None,
            purpose: None,
            hostname: format!("{alias}-host"),
            os: "linux".into(),
            arch: "x86_64".into(),
            agent_ver: "0.1.0".into(),
            status,
            fingerprint: String::new(),
            connect_code: String::new(),
            identity_flag: false,
            created_at: Timestamp(0),
            approved_at: None,
            last_seen: None,
            tags: BTreeMap::new(),
        }
    }

    fn fleet() -> Vec<Node> {
        vec![
            node(
                "n_1",
                "jlawless-frontdesk",
                "JAMES LAWLESS FRONT DESK LAPTOP",
                NodeStatus::Active,
            ),
            node(
                "n_2",
                "front-desk-2",
                "SECOND FRONT DESK LAPTOP",
                NodeStatus::Active,
            ),
            node("n_3", "build-win", "BUILD VM WINDOWS", NodeStatus::Active),
            node("n_4", "old-build", "OLD BUILD BOX", NodeStatus::Revoked),
        ]
    }

    fn id(result: Result<Node, RegistryError>) -> String {
        result.unwrap().node_id
    }

    #[test]
    fn exact_ids_aliases_and_names_win() {
        let nodes = fleet();
        assert_eq!(id(resolve_in(&nodes, "n_3")), "n_3");
        assert_eq!(id(resolve_in(&nodes, "JLAWLESS-FRONTDESK")), "n_1");
        assert_eq!(id(resolve_in(&nodes, "build vm windows")), "n_3");
        // An exact id or alias still finds a revoked node (so it can be shown).
        assert_eq!(id(resolve_in(&nodes, "old-build")), "n_4");
    }

    #[test]
    fn fuzzy_words_must_all_match_and_never_guess() {
        let nodes = fleet();
        assert_eq!(id(resolve_in(&nodes, "james front desk")), "n_1");
        assert_eq!(id(resolve_in(&nodes, "windows")), "n_3");
        let Err(RegistryError::Ambiguous(candidates)) = resolve_in(&nodes, "front desk") else {
            panic!("expected an ambiguity");
        };
        let ids: Vec<_> = candidates.iter().map(|c| c.node_id.as_str()).collect();
        assert_eq!(ids, ["n_1", "n_2"]);
        assert!(matches!(
            resolve_in(&nodes, "printer"),
            Err(RegistryError::NotFound)
        ));
        // Revoked nodes are not found by words.
        assert!(matches!(
            resolve_in(&nodes, "old box"),
            Err(RegistryError::NotFound)
        ));
        assert!(matches!(
            resolve_in(&nodes, "  "),
            Err(RegistryError::Validation(_))
        ));
    }
}
