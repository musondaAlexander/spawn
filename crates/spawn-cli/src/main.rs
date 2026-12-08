//! `spawn`: the CLI that technicians and Claude Code use (SPAWN.md §4.4).
//!
//! Contract: results go to stdout (JSON with `--json`, one document per
//! command, see docs/json-schemas), diagnostics to stderr, and the process
//! exits with a [`spawn_api::ExitCode`].
//!
//! Connection settings come from the environment so the token never lands in
//! shell history or the process list: `SPAWN_URL`, `SPAWN_FINGERPRINT`
//! (the orchestrator key, as printed in `data/orchestrator.fingerprint`) and
//! `SPAWN_TOKEN`.

mod client;
mod output;

use std::collections::BTreeMap;

use clap::{Args, Parser, Subcommand};
use spawn_api::{
    ApiError, ErrorCode,
    node::{
        ApproveNode, CreateEnrollToken, DenyNode, EnrollTokenCreated, Node, NodeDetails,
        NodeStatusChanged, PendingNodes, WhoAmI,
    },
};
use spawn_core::identity::Fingerprint;

use crate::client::Api;

/// Claude-driven remote support and multi-machine build orchestration.
#[derive(Debug, Parser)]
#[command(name = "spawn", version)]
struct Cli {
    /// Emit machine-readable JSON (stable schema, see docs/json-schemas).
    #[arg(long, global = true)]
    json: bool,

    /// Orchestrator API address.
    #[arg(
        long,
        env = "SPAWN_URL",
        default_value = "https://127.0.0.1:8443",
        global = true
    )]
    url: String,

    /// Orchestrator key fingerprint to pin (`SHA256:<hex>`).
    #[arg(long, env = "SPAWN_FINGERPRINT", global = true, hide_env_values = true)]
    fingerprint: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Show the user, role and scopes behind SPAWN_TOKEN.
    Whoami,
    /// Create a one-time enrolment token for `spawn-agent --enroll`.
    ///
    /// Generic by default: the node enrols as pending and must be approved.
    /// With --name, --device-type and --purpose the token is pre-filled and
    /// the node is active at once (needs the node:approve scope).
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

#[derive(Debug, Subcommand)]
enum NodeCommand {
    /// List nodes waiting for approval.
    Pending,
    /// Approve a pending node: name it and make it active (admin only).
    ///
    /// Compare the fingerprint in `spawn node pending` with the one the agent
    /// printed on the machine before approving.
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
struct DetailArgs {
    /// Display name, e.g. "JAMES LAWLESS FRONT DESK LAPTOP".
    #[arg(long)]
    name: Option<String>,
    /// Device type from the managed list (laptop, desktop, server, vm, …).
    #[arg(long)]
    device_type: Option<String>,
    /// Purpose from the managed list (support, dev, vm, …).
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

fn connect(cli: &Cli) -> Result<Api, ApiError> {
    let fingerprint: Fingerprint = cli
        .fingerprint
        .as_deref()
        .ok_or_else(|| {
            usage(
                "set SPAWN_FINGERPRINT (or --fingerprint) to the orchestrator key fingerprint \
                 from data/orchestrator.fingerprint",
            )
        })?
        .parse()
        .map_err(|_| usage("invalid fingerprint (expected SHA256:<64 hex>)"))?;
    if !cli.url.starts_with("https://") {
        return Err(usage("SPAWN_URL must start with https://"));
    }
    let token = std::env::var("SPAWN_TOKEN")
        .ok()
        .map(|token| token.trim().to_owned())
        .filter(|token| !token.is_empty())
        .ok_or_else(|| usage("set SPAWN_TOKEN to an API token (st_…)"))?;
    Api::new(&cli.url, fingerprint, token)
}

/// Runs the command; returns the JSON document and the human text.
fn run(cli: Cli) -> Result<(serde_json::Value, String), ApiError> {
    let api = connect(&cli)?;
    match cli.command {
        Command::Whoami => {
            let me: WhoAmI = api.get("/whoami")?;
            Ok(output::render(&me, output::whoami(&me)))
        }
        Command::EnrollToken {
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
            };
            let created: EnrollTokenCreated = api.post("/enroll-tokens", &body)?;
            Ok(output::render(&created, output::enroll_token(&created)))
        }
        Command::Node(NodeCommand::Pending) => {
            let pending: PendingNodes = api.get("/nodes/pending")?;
            Ok(output::render(&pending, output::pending(&pending)))
        }
        Command::Node(NodeCommand::Approve {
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
            let node: Node = api.post(
                &format!("/nodes/{}/approve", path_segment(&node_id)?),
                &body,
            )?;
            Ok(output::render(&node, output::approved(&node)))
        }
        Command::Node(NodeCommand::Deny { node_id, reason }) => {
            let body = DenyNode {
                reason: Some(reason),
            };
            let changed: NodeStatusChanged =
                api.post(&format!("/nodes/{}/deny", path_segment(&node_id)?), &body)?;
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

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    let json = cli.json;
    match run(cli) {
        Ok((document, text)) => {
            if json {
                println!("{document}");
            } else {
                println!("{text}");
            }
            std::process::ExitCode::SUCCESS
        }
        Err(err) => {
            report(&err, json);
            err.code().exit_code().into()
        }
    }
}

/// Prints an error: the envelope on stdout with `--json`, a line on stderr otherwise.
fn report(err: &ApiError, json: bool) {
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
