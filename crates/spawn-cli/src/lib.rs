//! The `spawn` commands that talk to the control service over HTTPS
//! (SPAWN.md §4.4). A library: the control program `spawn` includes these
//! commands, and a client-only build for technicians' workstations can
//! reuse them later (server edition).
//!
//! Contract: results go to stdout (JSON with `--json`, one document per
//! command, see docs/json-schemas), diagnostics to stderr, and the process
//! exits with a [`spawn_api::ExitCode`].
//!
//! Settings, first match wins: `--url` / `--fingerprint` flags, the
//! `SPAWN_URL` / `SPAWN_FINGERPRINT` / `SPAWN_TOKEN` environment, then the
//! user's `client.conf`, written by the Spawn Control installer. The token is
//! never accepted as a flag, so it stays out of shell history and the
//! process list.

mod client;
mod output;

use std::{collections::BTreeMap, process::ExitCode, time::Duration};

use clap::{Args, Subcommand};
use spawn_api::{
    ApiError, ErrorCode,
    node::{
        ApproveNode, CreateEnrollToken, DenyNode, EnrollTokenCreated, Node, NodeDetails,
        NodeStatusChanged, PendingNodes, WhoAmI,
    },
};
use spawn_core::{conf::Conf, identity::Fingerprint, paths};

pub use crate::client::Api;

/// Default API address when nothing else is configured.
pub const DEFAULT_URL: &str = "https://127.0.0.1:8443";

/// Connection flags shared by every client command.
#[derive(Debug, Clone, Default, Args)]
pub struct ClientArgs {
    /// Control service API address [default: from client.conf, else https://127.0.0.1:8443].
    #[arg(long, env = "SPAWN_URL", global = true)]
    pub url: Option<String>,

    /// Control service key fingerprint to pin (`SHA256:<hex>`) [default: from client.conf].
    #[arg(long, env = "SPAWN_FINGERPRINT", global = true, hide_env_values = true)]
    pub fingerprint: Option<String>,
}

/// Commands that talk to the control service.
#[derive(Debug, Subcommand)]
pub enum ClientCommand {
    /// Show the user, role and scopes behind your token.
    Whoami,
    /// Create a one-time enrolment token for `spawn-agent --enroll`.
    ///
    /// Generic by default: the node enrols as pending and must be approved.
    /// With --name, --device-type and --purpose the token is pre-filled and
    /// the node is active at once (needs the node:approve scope). Most people
    /// never need this: `spawn node-installer` makes setup files instead.
    EnrollToken {
        /// Lifetime, e.g. 24h, 30m or 7d.
        #[arg(long, default_value = "24h")]
        ttl: String,
        /// Note for the audit log.
        #[arg(long)]
        reason: Option<String>,
        #[command(flatten)]
        details: DetailArgs,
    },
    /// Nodes.
    #[command(subcommand)]
    Node(NodeCommand),
}

/// Node commands.
#[derive(Debug, Subcommand)]
pub enum NodeCommand {
    /// List nodes waiting for approval.
    Pending,
    /// Approve a pending node: name it and make it active (admin only).
    ///
    /// Compare the fingerprint in `spawn node pending` with the one the node
    /// setup showed on the machine before approving.
    Approve {
        /// Node id (`n_…`).
        node_id: String,
        #[command(flatten)]
        details: DetailArgs,
        /// Why (mandatory, audited).
        #[arg(long)]
        reason: String,
    },
    /// Turn a pending node away for good (admin only).
    Deny {
        /// Node id (`n_…`).
        node_id: String,
        /// Why (mandatory, audited).
        #[arg(long)]
        reason: String,
    },
}

/// How a node is named and classified.
#[derive(Debug, Args)]
pub struct DetailArgs {
    /// Display name, e.g. "JAMES LAWLESS FRONT DESK LAPTOP".
    #[arg(long)]
    name: Option<String>,
    /// Device type from the managed list.
    #[arg(long)]
    device_type: Option<String>,
    /// Purpose from the managed list.
    #[arg(long)]
    purpose: Option<String>,
    /// Alias; derived from the name if absent.
    #[arg(long)]
    alias: Option<String>,
    /// Owner (person).
    #[arg(long)]
    owner: Option<String>,
    /// Role, e.g. "Front Desk".
    #[arg(long)]
    role: Option<String>,
    /// Site id.
    #[arg(long)]
    site: Option<String>,
    /// Tag as key=value (repeatable).
    #[arg(long = "tag", value_parser = parse_tag)]
    tags: Vec<(String, String)>,
}

impl DetailArgs {
    fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.device_type.is_none()
            && self.purpose.is_none()
            && self.alias.is_none()
            && self.owner.is_none()
            && self.role.is_none()
            && self.site.is_none()
            && self.tags.is_empty()
    }

    fn into_details(self) -> NodeDetails {
        NodeDetails {
            display_name: self.name.unwrap_or_default(),
            alias: self.alias,
            owner: self.owner,
            role: self.role,
            site_id: self.site,
            device_type: self.device_type.unwrap_or_default(),
            purpose: self.purpose.unwrap_or_default(),
            tags: self.tags.into_iter().collect::<BTreeMap<_, _>>(),
        }
    }
}

fn parse_tag(text: &str) -> Result<(String, String), String> {
    text.split_once('=')
        .filter(|(key, _)| !key.is_empty())
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .ok_or_else(|| "expected key=value".to_owned())
}

fn usage(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::ValidationFailed, message.into())
}

/// Resolved connection settings.
#[derive(Clone, PartialEq, Eq)]
pub struct Settings {
    /// API address.
    pub url: String,
    /// Pinned key.
    pub fingerprint: Fingerprint,
    /// Bearer token.
    pub token: String,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("url", &self.url)
            .field("fingerprint", &self.fingerprint)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl Settings {
    /// Resolves flags, environment and `client.conf`.
    ///
    /// # Errors
    /// A usage error naming what is missing.
    pub fn resolve(args: &ClientArgs) -> Result<Self, ApiError> {
        let file = paths::client_config_file();
        let conf = Conf::load(&file)
            .map_err(|err| usage(err.to_string()))?
            .unwrap_or_default();
        let not_set_up = "this computer is not set up to control Spawn: install Spawn Control \
                          here, or set SPAWN_URL, SPAWN_FINGERPRINT and SPAWN_TOKEN";
        let url = args
            .url
            .clone()
            .or_else(|| conf.get("url").map(str::to_owned))
            .unwrap_or_else(|| DEFAULT_URL.to_owned());
        if !url.starts_with("https://") {
            return Err(usage("the control service URL must start with https://"));
        }
        let fingerprint = args
            .fingerprint
            .clone()
            .or_else(|| conf.get("fingerprint").map(str::to_owned))
            .ok_or_else(|| usage(not_set_up))?
            .parse()
            .map_err(|_| usage("invalid fingerprint (expected SHA256:<64 hex>)"))?;
        let token = std::env::var("SPAWN_TOKEN")
            .ok()
            .map(|token| token.trim().to_owned())
            .filter(|token| !token.is_empty())
            .or_else(|| conf.get("token").map(str::to_owned))
            .ok_or_else(|| usage(not_set_up))?;
        Ok(Self {
            url,
            fingerprint,
            token,
        })
    }

    /// A client for these settings.
    ///
    /// # Errors
    /// If the TLS client cannot be built.
    pub fn connect(&self) -> Result<Api, ApiError> {
        Api::new(&self.url, self.fingerprint, self.token.clone())
    }
}

/// Creates an installer token for node setup files.
///
/// # Errors
/// The server's error envelope.
pub fn create_installer_token(
    api: &Api,
    ttl: Duration,
    max_uses: u32,
) -> Result<EnrollTokenCreated, ApiError> {
    api.post(
        "/enroll-tokens",
        &CreateEnrollToken {
            ttl_s: Some(ttl.as_secs()),
            prefill: None,
            reason: Some("node setup file".into()),
            max_uses: Some(max_uses),
        },
    )
}

/// Runs a client command; returns the JSON document and the human text.
///
/// # Errors
/// An envelope: usage errors locally, or the server's.
pub fn run(
    args: &ClientArgs,
    command: ClientCommand,
) -> Result<(serde_json::Value, String), ApiError> {
    let api = Settings::resolve(args)?.connect()?;
    match command {
        ClientCommand::Whoami => {
            let me: WhoAmI = api.get("/whoami")?;
            Ok(output::render(&me, output::whoami(&me)))
        }
        ClientCommand::EnrollToken {
            ttl,
            reason,
            details,
        } => {
            let ttl =
                spawn_core::time::parse_duration(&ttl).map_err(|err| usage(err.to_string()))?;
            let prefill = (!details.is_empty()).then(|| details.into_details());
            let body = CreateEnrollToken {
                ttl_s: Some(ttl.as_secs()),
                prefill,
                reason,
                max_uses: None,
            };
            let created: EnrollTokenCreated = api.post("/enroll-tokens", &body)?;
            Ok(output::render(&created, output::enroll_token(&created)))
        }
        ClientCommand::Node(NodeCommand::Pending) => {
            let pending: PendingNodes = api.get("/nodes/pending")?;
            Ok(output::render(&pending, output::pending(&pending)))
        }
        ClientCommand::Node(NodeCommand::Approve {
            node_id,
            details,
            reason,
        }) => {
            let details = details.into_details();
            let body = ApproveNode {
                display_name: details.display_name,
                alias: details.alias,
                owner: details.owner,
                role: details.role,
                site_id: details.site_id,
                device_type: details.device_type,
                purpose: details.purpose,
                tags: details.tags,
                reason: Some(reason),
            };
            let path = format!("/nodes/{}/approve", path_segment(&node_id)?);
            let node: Node = api.post(&path, &body)?;
            Ok(output::render(&node, output::approved(&node)))
        }
        ClientCommand::Node(NodeCommand::Deny { node_id, reason }) => {
            let body = DenyNode {
                reason: Some(reason),
            };
            let path = format!("/nodes/{}/deny", path_segment(&node_id)?);
            let changed: NodeStatusChanged = api.post(&path, &body)?;
            let text = format!("{} is now {}", changed.node_id, changed.status);
            Ok(output::render(&changed, text))
        }
    }
}

/// Node ids are `n_` plus hex; anything else could alter the URL.
fn path_segment(node_id: &str) -> Result<&str, ApiError> {
    if !node_id.is_empty()
        && node_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Ok(node_id)
    } else {
        Err(usage("invalid node id"))
    }
}

/// Prints a command's result and returns the exit code.
#[must_use]
pub fn finish(result: Result<(serde_json::Value, String), ApiError>, json: bool) -> ExitCode {
    match result {
        Ok((document, text)) => {
            if json {
                println!("{document}");
            } else {
                println!("{text}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            report(&err, json);
            err.code().exit_code().into()
        }
    }
}

/// Prints an error: the envelope on stdout with `--json`, a line on stderr otherwise.
pub fn report(err: &ApiError, json: bool) {
    if json {
        match serde_json::to_string(err) {
            Ok(text) => println!("{text}"),
            Err(ser) => eprintln!(
                "spawn: {} (and failed to encode JSON: {ser})",
                err.error.message
            ),
        }
    } else {
        eprintln!("spawn: {}", err.error.message);
    }
}
