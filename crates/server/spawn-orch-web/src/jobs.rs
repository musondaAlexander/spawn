//! `/api/v1` S4 routes: list nodes, node info, run a command, cancel it.
//! HUMAN-EYES PATH: `POST /exec` runs commands on machines.
//!
//! `POST /exec` streams `application/x-ndjson` (see `spawn_api::job`), with
//! a keepalive line every [`KEEPALIVE`] while the command is silent. A
//! client that goes away does not stop the job: Claude's command tool ends
//! `spawn exec` after a few minutes, and the job must carry on. Stopping
//! is explicit (`POST /jobs/{id}/cancel`; the CLI sends it on Ctrl-C).

use std::{
    collections::BTreeMap,
    convert::Infallible,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{Path, Query, State, rejection::PathRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use spawn_api::{
    ApiError, ErrorCode,
    job::{
        ExecEvent, ExecRequest, ExecResult, ExecSummary, Health, JobCancelled, NodeInfo, NodeList,
        NodeRef, NodeResult, NodeSummary,
    },
};
use spawn_orch_registry::{NodeFilter, Principal};
use spawn_orch_scheduler::{
    ExecSpec, ExecUpdate, JobResult, JobStatus, NodeView, OutputStream, Scheduler, SchedulerError,
    Shell,
};
use tokio::sync::mpsc;

use crate::{WebError, WebState, api::ApiJson, api::node_body};

/// Keepalive interval on a silent exec stream.
const KEEPALIVE: Duration = Duration::from_secs(15);

impl From<SchedulerError> for WebError {
    fn from(err: SchedulerError) -> Self {
        let (code, message) = match err {
            SchedulerError::Registry(err) => return err.into(),
            SchedulerError::Validation(message) => (ErrorCode::ValidationFailed, message),
            SchedulerError::NotActive(status) => (
                ErrorCode::Conflict,
                format!("the node is {status}, not active"),
            ),
            SchedulerError::Offline => (ErrorCode::NodeOffline, "the node is offline".to_owned()),
            SchedulerError::Files(err) => (ErrorCode::Conflict, err.to_string()),
            SchedulerError::NoSuchJob => (ErrorCode::NotFound, "no such running job".to_owned()),
            SchedulerError::JobNotFound => (ErrorCode::NotFound, "no such job".to_owned()),
            SchedulerError::NotInJob => (
                ErrorCode::NotFound,
                "this job did not run on that machine".to_owned(),
            ),
            SchedulerError::OutputGone => (
                ErrorCode::NotFound,
                "the output of this job is no longer kept (it is deleted after 30 days)".to_owned(),
            ),
            SchedulerError::ChooseNode(nodes) => {
                return Self(
                    ApiError::new(
                        ErrorCode::ValidationFailed,
                        "this job ran on several machines; choose one with node=",
                    )
                    .with_details(serde_json::json!({ "nodes": nodes })),
                );
            }
            SchedulerError::Store(_) | SchedulerError::Audit(_) | SchedulerError::Io(_) => {
                tracing::error!(%err, "scheduler operation failed");
                return Self::internal();
            }
        };
        Self(ApiError::new(code, message))
    }
}

pub(crate) fn scheduler(state: &WebState) -> Result<&Scheduler, WebError> {
    state.scheduler.as_ref().ok_or_else(|| {
        WebError(ApiError::new(
            ErrorCode::Unavailable,
            "running commands is not available on this server",
        ))
    })
}

fn health(view: &NodeView) -> Option<Health> {
    view.health.map(|h| Health {
        uptime_s: h.uptime_s,
        cpu_percent: h.cpu_percent,
        mem_used_bytes: h.mem_used_bytes,
        mem_total_bytes: h.mem_total_bytes,
    })
}

/// `GET /api/v1/nodes` query.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListQuery {
    /// Only connected nodes.
    #[serde(default)]
    online: Option<bool>,
    /// `key=value` tags, comma-separated; all must match.
    #[serde(default)]
    tags: Option<String>,
    /// Include revoked nodes.
    #[serde(default)]
    all: Option<bool>,
}

fn parse_tags(text: Option<&str>) -> Result<BTreeMap<String, String>, WebError> {
    let mut tags = BTreeMap::new();
    for pair in text
        .unwrap_or_default()
        .split(',')
        .filter(|p| !p.trim().is_empty())
    {
        let (key, value) = pair.split_once('=').ok_or_else(|| {
            WebError(ApiError::new(
                ErrorCode::ValidationFailed,
                "tags must be key=value pairs separated by commas",
            ))
        })?;
        tags.insert(key.trim().to_owned(), value.trim().to_owned());
    }
    Ok(tags)
}

pub(crate) async fn list_nodes(
    State(state): State<WebState>,
    Extension(principal): Extension<Principal>,
    query: Result<Query<ListQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<NodeList>, WebError> {
    let Query(query) = query.map_err(|_| {
        WebError(ApiError::new(
            ErrorCode::ValidationFailed,
            "query must be online=true|false, tags=key=value,… and all=true|false",
        ))
    })?;
    let filter = NodeFilter {
        tags: parse_tags(query.tags.as_deref())?,
        include_revoked: query.all.unwrap_or(false),
    };
    let views = scheduler(&state)?
        .nodes(&principal, &filter, query.online.unwrap_or(false))
        .await?;
    Ok(Json(NodeList {
        nodes: views
            .into_iter()
            .map(|view| NodeSummary {
                online: view.online,
                last_seen: view.last_seen.map(|at| at.0),
                node_id: view.node.node_id,
                alias: view.node.alias,
                display_name: view.node.display_name,
                status: view.node.status.as_str().to_owned(),
                os: view.node.os,
                arch: view.node.arch,
                device_type: view.node.device_type,
                purpose: view.node.purpose,
                site_id: view.node.site_id,
                tags: view.node.tags,
            })
            .collect(),
    }))
}

pub(crate) async fn node_info(
    State(state): State<WebState>,
    Extension(principal): Extension<Principal>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<NodeInfo>, WebError> {
    let Path(selector) =
        path.map_err(|_| WebError(ApiError::new(ErrorCode::NotFound, "no such node")))?;
    let view = scheduler(&state)?.node(&principal, &selector).await?;
    let online = view.online;
    let health = health(&view);
    let mut node = node_body(view.node);
    node.last_seen = view.last_seen.map(|at| at.0);
    Ok(Json(NodeInfo {
        node,
        online,
        health,
    }))
}

pub(crate) async fn cancel_job(
    State(state): State<WebState>,
    Extension(principal): Extension<Principal>,
    path: Result<Path<String>, PathRejection>,
) -> Result<(StatusCode, Json<JobCancelled>), WebError> {
    let Path(job_id) =
        path.map_err(|_| WebError(ApiError::new(ErrorCode::NotFound, "no such running job")))?;
    scheduler(&state)?.cancel(&principal, &job_id).await?;
    Ok((StatusCode::ACCEPTED, Json(JobCancelled { job_id })))
}

fn shell(name: Option<&str>) -> Result<Shell, WebError> {
    match name.unwrap_or("default") {
        "default" => Ok(Shell::Default),
        "sh" => Ok(Shell::Sh),
        "bash" => Ok(Shell::Bash),
        "pwsh" | "powershell" => Ok(Shell::Pwsh),
        "cmd" => Ok(Shell::Cmd),
        _ => Err(WebError(ApiError::new(
            ErrorCode::ValidationFailed,
            "shell must be one of default, sh, bash, pwsh, cmd",
        ))),
    }
}

/// Turns output bytes into text without splitting a UTF-8 character
/// across two chunks.
#[derive(Default)]
pub(crate) struct Utf8Carry(Vec<u8>);

impl Utf8Carry {
    pub(crate) fn push(&mut self, bytes: &[u8]) -> String {
        self.0.extend_from_slice(bytes);
        let (text, rest) = match std::str::from_utf8(&self.0) {
            Ok(text) => (text.to_owned(), Vec::new()),
            Err(err) if err.error_len().is_none() => {
                // Incomplete character at the end: keep it for the next chunk.
                let valid = err.valid_up_to();
                (
                    String::from_utf8_lossy(&self.0[..valid]).into_owned(),
                    self.0[valid..].to_vec(),
                )
            }
            Err(_) => (String::from_utf8_lossy(&self.0).into_owned(), Vec::new()),
        };
        self.0 = rest;
        text
    }
}

fn result_document(selector: String, result: JobResult) -> ExecResult {
    let summary = ExecSummary {
        total: 1,
        ok: u32::from(result.status == JobStatus::Ok),
        offline: u32::from(result.status == JobStatus::Offline),
        failed: u32::from(!matches!(result.status, JobStatus::Ok | JobStatus::Offline)),
    };
    ExecResult {
        job_id: result.job_id.clone(),
        selector,
        results: vec![NodeResult {
            node: result.alias,
            node_id: result.node_id,
            display_name: result.display_name,
            status: result.status.as_str().to_owned(),
            exit_code: result.exit_code,
            duration_ms: result.duration_ms,
            stdout_tail: result.stdout_tail,
            stderr_tail: result.stderr_tail,
            stdout_ref: result.stdout_ref,
            stderr_ref: result.stderr_ref,
            truncated: result.truncated,
        }],
        summary,
    }
}

fn line(event: &ExecEvent) -> Bytes {
    let mut text = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned());
    text.push('\n');
    Bytes::from(text)
}

/// The response body: lines from the job task.
pub(crate) struct Lines(pub(crate) mpsc::Receiver<Bytes>);

impl futures_core::Stream for Lines {
    type Item = Result<Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx).map(|line| line.map(Ok))
    }
}

pub(crate) async fn exec(
    State(state): State<WebState>,
    Extension(principal): Extension<Principal>,
    ApiJson(body): ApiJson<ExecRequest>,
) -> Result<Response, WebError> {
    let scheduler = scheduler(&state)?.clone();
    let spec = ExecSpec {
        selector: body.selector.clone(),
        command: body.command,
        shell: shell(body.shell.as_deref())?,
        cwd: body.cwd,
        env: body.env.into_iter().collect(),
        timeout_s: body.timeout_s,
    };
    let mut job = scheduler.exec(&principal, spec).await?;
    let (tx, rx) = mpsc::channel::<Bytes>(64);
    let selector = body.selector;
    tokio::spawn(async move {
        let job_id = job.job_id.clone();
        let started = ExecEvent::Started {
            job_id: job_id.clone(),
            node: NodeRef {
                node_id: job.node.node_id.clone(),
                alias: job.node.alias.clone(),
                display_name: job.node.display_name.clone(),
            },
        };
        let mut alive = tx.send(line(&started)).await.is_ok();
        let (mut out, mut err) = (Utf8Carry::default(), Utf8Carry::default());
        let mut keepalive = tokio::time::interval(KEEPALIVE);
        keepalive.tick().await;
        loop {
            let event = tokio::select! {
                update = job.updates.recv() => match update {
                    Some(ExecUpdate::Output { stream, bytes }) => {
                        let (name, carry) = match stream {
                            OutputStream::Stdout => ("stdout", &mut out),
                            OutputStream::Stderr => ("stderr", &mut err),
                        };
                        let data = carry.push(&bytes);
                        if data.is_empty() {
                            continue;
                        }
                        ExecEvent::Output { stream: name.to_owned(), data }
                    }
                    Some(ExecUpdate::Finished(result)) => {
                        let _ = tx
                            .send(line(&ExecEvent::Result(result_document(selector, *result))))
                            .await;
                        return;
                    }
                    None => return,
                },
                _ = keepalive.tick() => ExecEvent::Keepalive,
            };
            if alive && tx.send(line(&event)).await.is_err() {
                // The job carries on; its output is still kept.
                alive = false;
                tracing::info!(job = %job_id, "client went away; the job carries on");
            }
        }
    });
    Ok((
        [(header::CONTENT_TYPE, "application/x-ndjson")],
        Body::from_stream(Lines(rx)),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_characters_are_joined() {
        let text = "héllo ✓";
        let bytes = text.as_bytes();
        let mut carry = Utf8Carry::default();
        let mut out = String::new();
        for chunk in bytes.chunks(1) {
            out.push_str(&carry.push(chunk));
        }
        assert_eq!(out, text);
        assert_eq!(Utf8Carry::default().push(b"\xff ok"), "\u{fffd} ok");
    }

    #[test]
    fn tags_parse() {
        let tags = parse_tags(Some("os=linux, site = hq")).unwrap();
        assert_eq!(tags.get("site").map(String::as_str), Some("hq"));
        assert!(parse_tags(Some("oops")).is_err());
        assert!(parse_tags(None).unwrap().is_empty());
    }
}
