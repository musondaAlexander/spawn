//! `/api/v1` job history and full output (MVP backbone). All three routes
//! need `job:read`; the scheduler checks it before looking anything up and
//! audits every answer that contains output.
//!
//! - `GET /jobs?node=&status=&before=&limit=`: history, newest first.
//! - `GET /jobs/{id}`: one job with the last lines of each node's output.
//! - `GET /jobs/{id}/output?node=&stream=&tail=|lines=|grep=|offset=`: a
//!   selection as a [`JobOutput`] document; `format=raw` downloads the whole
//!   kept stream; `follow=true` streams `application/x-ndjson`
//!   [`OutputEvent`]s until the job ends (optionally from `tail=` or
//!   `offset=`). A client that goes away stops following, never the job.

use std::time::Duration;

use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{Path, Query, State, rejection::PathRejection, rejection::QueryRejection},
    http::header,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use spawn_api::{
    ApiError, ErrorCode,
    job::{
        JobDetail, JobList, JobNodeDetail, JobNodeStatus, JobOutput, JobSummary, NodeRef,
        NodeResult, OutputEvent,
    },
};
use spawn_orch_registry::Principal;
use spawn_orch_scheduler::{
    FollowFrom, FollowUpdate, JobQuery, JobStatus, NodeRun, OutputSelect, OutputStream,
    history::{MAX_PAGE, at_limit, stream_name},
};
use tokio::sync::mpsc;

use crate::{
    WebError, WebState,
    jobs::{Lines, Utf8Carry, scheduler},
};

/// Keepalive interval on a silent follow stream.
const KEEPALIVE: Duration = Duration::from_secs(15);
/// Longest text searched for.
const MAX_GREP: usize = 1000;

fn invalid(message: &str) -> WebError {
    WebError(ApiError::new(ErrorCode::ValidationFailed, message))
}

fn job_path(path: Result<Path<String>, PathRejection>) -> Result<String, WebError> {
    path.map(|Path(id)| id)
        .map_err(|_| WebError(ApiError::new(ErrorCode::NotFound, "no such job")))
}

fn node_status(run: NodeRun) -> JobNodeStatus {
    JobNodeStatus {
        node: run.alias,
        node_id: run.node_id,
        display_name: run.display_name,
        status: run.status.as_str().to_owned(),
        exit_code: run.exit_code,
        duration_ms: run.duration_ms,
        started_at: run.started_at.0,
        finished_at: run.finished_at.map(|at| at.0),
        truncated: run.truncated,
    }
}

/// `GET /api/v1/jobs` query.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JobsQuery {
    node: Option<String>,
    status: Option<String>,
    before: Option<String>,
    limit: Option<u32>,
}

pub(crate) async fn list_jobs(
    State(state): State<WebState>,
    Extension(principal): Extension<Principal>,
    query: Result<Query<JobsQuery>, QueryRejection>,
) -> Result<Json<JobList>, WebError> {
    let Query(query) = query.map_err(|_| {
        invalid("query must be node=, status=, before= (a job id) and limit= (1-500)")
    })?;
    let status = query
        .status
        .as_deref()
        .map(|name| {
            JobStatus::parse(name).ok_or_else(|| {
                invalid("status must be running, ok, failed, timeout, cancelled, offline or lost")
            })
        })
        .transpose()?;
    if query
        .limit
        .is_some_and(|limit| limit == 0 || limit > MAX_PAGE)
    {
        return Err(invalid("limit must be 1-500"));
    }
    let page = scheduler(&state)?
        .jobs(
            &principal,
            &JobQuery {
                node: query.node,
                status,
                before: query.before,
                limit: query.limit,
            },
        )
        .await?;
    Ok(Json(JobList {
        jobs: page
            .jobs
            .into_iter()
            .map(|job| JobSummary {
                job_id: job.job_id,
                actor: job.actor,
                selector: job.selector,
                command: job.command,
                shell: job.shell,
                created_at: job.created_at.0,
                results: job.runs.into_iter().map(node_status).collect(),
            })
            .collect(),
        next_before: page.next_before,
    }))
}

pub(crate) async fn job_detail(
    State(state): State<WebState>,
    Extension(principal): Extension<Principal>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<JobDetail>, WebError> {
    let job_id = job_path(path)?;
    let detail = scheduler(&state)?.job(&principal, &job_id).await?;
    let job = detail.job;
    Ok(Json(JobDetail {
        results: job
            .runs
            .into_iter()
            .zip(detail.tails)
            .map(|(run, tails)| JobNodeDetail {
                started_at: run.started_at.0,
                finished_at: run.finished_at.map(|at| at.0),
                stdout_bytes: run.stdout_bytes,
                stderr_bytes: run.stderr_bytes,
                result: NodeResult {
                    node: run.alias,
                    node_id: run.node_id,
                    display_name: run.display_name,
                    status: run.status.as_str().to_owned(),
                    exit_code: run.exit_code,
                    duration_ms: run.duration_ms,
                    stdout_tail: tails.stdout,
                    stderr_tail: tails.stderr,
                    stdout_ref: run.stdout_ref,
                    stderr_ref: run.stderr_ref,
                    truncated: run.truncated,
                },
            })
            .collect(),
        job_id: job.job_id,
        actor: job.actor,
        selector: job.selector,
        command: job.command,
        shell: job.shell,
        cwd: job.cwd,
        timeout_s: job.timeout_s,
        created_at: job.created_at.0,
    }))
}

/// `GET /api/v1/jobs/{id}/output` query.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OutputQuery {
    node: Option<String>,
    stream: Option<String>,
    tail: Option<u64>,
    lines: Option<String>,
    grep: Option<String>,
    offset: Option<u64>,
    follow: Option<bool>,
    format: Option<String>,
}

/// `A-B`, `A-` or `A` (lines from 1).
fn parse_lines(text: &str) -> Option<OutputSelect> {
    let (from, to) = match text.split_once('-') {
        Some((from, "")) => (from.trim().parse().ok()?, None),
        Some((from, to)) => (from.trim().parse().ok()?, Some(to.trim().parse().ok()?)),
        None => {
            let line = text.trim().parse().ok()?;
            (line, Some(line))
        }
    };
    (from >= 1 && to.is_none_or(|to| to >= from)).then_some(OutputSelect::Lines { from, to })
}

struct Parsed {
    node: Option<String>,
    stream: OutputStream,
    select: OutputSelect,
    follow: bool,
    raw: bool,
}

fn parse_output(query: OutputQuery) -> Result<Parsed, WebError> {
    let stream = match query.stream.as_deref().unwrap_or("stdout") {
        "stdout" => OutputStream::Stdout,
        "stderr" => OutputStream::Stderr,
        _ => return Err(invalid("stream must be stdout or stderr")),
    };
    let chosen = [
        query.tail.is_some(),
        query.lines.is_some(),
        query.grep.is_some(),
        query.offset.is_some(),
    ]
    .into_iter()
    .filter(|set| *set)
    .count();
    if chosen > 1 {
        return Err(invalid(
            "use at most one of tail=, lines=, grep= and offset=",
        ));
    }
    let select = if let Some(n) = query.tail {
        OutputSelect::Tail(n)
    } else if let Some(lines) = &query.lines {
        parse_lines(lines).ok_or_else(|| invalid("lines must be A-B, A- or A, from line 1"))?
    } else if let Some(text) = query.grep {
        if text.is_empty() || text.len() > MAX_GREP {
            return Err(invalid("grep must be 1-1000 characters"));
        }
        OutputSelect::Grep(text)
    } else if let Some(offset) = query.offset {
        OutputSelect::From(offset)
    } else {
        OutputSelect::All
    };
    let follow = query.follow.unwrap_or(false);
    if follow && matches!(select, OutputSelect::Lines { .. } | OutputSelect::Grep(_)) {
        return Err(invalid("follow works from the start, tail= or offset="));
    }
    let raw = match query.format.as_deref() {
        None | Some("json") => false,
        Some("raw") => true,
        Some(_) => return Err(invalid("format must be json or raw")),
    };
    if raw && (follow || select != OutputSelect::All) {
        return Err(invalid(
            "format=raw downloads the whole stream; drop the other options",
        ));
    }
    Ok(Parsed {
        node: query.node,
        stream,
        select,
        follow,
        raw,
    })
}

pub(crate) async fn job_output(
    State(state): State<WebState>,
    Extension(principal): Extension<Principal>,
    path: Result<Path<String>, PathRejection>,
    query: Result<Query<OutputQuery>, QueryRejection>,
) -> Result<Response, WebError> {
    let job_id = job_path(path)?;
    let Query(query) = query.map_err(|_| {
        invalid(
            "query must be node=, stream=, one of tail=, lines=, grep= or offset=, \
             follow= and format=",
        )
    })?;
    let parsed = parse_output(query)?;
    let scheduler = scheduler(&state)?;
    if parsed.follow {
        let from = match parsed.select {
            OutputSelect::Tail(n) => FollowFrom::Tail(n),
            OutputSelect::From(offset) => FollowFrom::Offset(offset),
            _ => FollowFrom::Start,
        };
        let follow = scheduler
            .follow_output(
                &principal,
                &job_id,
                parsed.node.as_deref(),
                parsed.stream,
                from,
            )
            .await?;
        return Ok(follow_response(follow.updates));
    }
    let page = scheduler
        .output(
            &principal,
            &job_id,
            parsed.node.as_deref(),
            parsed.stream,
            parsed.select,
        )
        .await?;
    if parsed.raw {
        let name = format!(
            "attachment; filename=\"{}-{}.{}.log\"",
            page.job_id,
            page.run.node_id,
            stream_name(page.stream)
        );
        return Ok((
            [
                (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
                (header::CONTENT_DISPOSITION, name),
            ],
            page.selected.bytes,
        )
            .into_response());
    }
    let complete = page.run.status != JobStatus::Running;
    let bytes_printed = if complete {
        page.run.printed(page.stream)
    } else {
        page.bytes_kept
    };
    let truncated = if complete {
        bytes_printed > page.bytes_kept
    } else {
        at_limit(page.bytes_kept)
    };
    Ok(Json(JobOutput {
        job_id: page.job_id,
        node: NodeRef {
            node_id: page.run.node_id,
            alias: page.run.alias,
            display_name: page.run.display_name,
        },
        stream: stream_name(page.stream).to_owned(),
        status: page.run.status.as_str().to_owned(),
        complete,
        bytes_printed,
        bytes_kept: page.bytes_kept,
        truncated,
        total_lines: page.selected.total_lines,
        selection: page.select.name().to_owned(),
        first_line: page.selected.first_line,
        last_line: page.selected.last_line,
        matches: page.selected.matches,
        next_offset: page.selected.next_offset,
        text: String::from_utf8_lossy(&page.selected.bytes).into_owned(),
    })
    .into_response())
}

fn line(event: &OutputEvent) -> Bytes {
    let mut text = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned());
    text.push('\n');
    Bytes::from(text)
}

/// Streams a follow as NDJSON. When the client goes away, sending fails and
/// dropping `updates` stops following; the job itself carries on.
fn follow_response(mut updates: mpsc::Receiver<FollowUpdate>) -> Response {
    let (tx, rx) = mpsc::channel::<Bytes>(16);
    tokio::spawn(async move {
        let mut carry = Utf8Carry::default();
        let mut keepalive = tokio::time::interval(KEEPALIVE);
        keepalive.tick().await;
        loop {
            let event = tokio::select! {
                update = updates.recv() => match update {
                    Some(FollowUpdate::Output(bytes)) => {
                        let data = carry.push(&bytes);
                        if data.is_empty() {
                            continue;
                        }
                        OutputEvent::Output { data }
                    }
                    Some(FollowUpdate::End(run)) => {
                        let _ = tx.send(line(&OutputEvent::End(node_status(*run)))).await;
                        return;
                    }
                    None => return,
                },
                _ = keepalive.tick() => OutputEvent::Keepalive,
            };
            if tx.send(line(&event)).await.is_err() {
                return;
            }
        }
    });
    (
        [(header::CONTENT_TYPE, "application/x-ndjson")],
        Body::from_stream(Lines(rx)),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(pairs: &[(&str, &str)]) -> Result<Parsed, WebError> {
        let text: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let Query(query) =
            Query::<OutputQuery>::try_from_uri(&format!("/x?{}", text.join("&")).parse().unwrap())
                .unwrap();
        parse_output(query)
    }

    #[test]
    fn line_ranges_parse() {
        assert_eq!(
            parse_lines("2-5"),
            Some(OutputSelect::Lines {
                from: 2,
                to: Some(5)
            })
        );
        assert_eq!(
            parse_lines("7-"),
            Some(OutputSelect::Lines { from: 7, to: None })
        );
        assert_eq!(
            parse_lines("3"),
            Some(OutputSelect::Lines {
                from: 3,
                to: Some(3)
            })
        );
        for bad in ["0-2", "5-2", "x", "-3", ""] {
            assert_eq!(parse_lines(bad), None, "{bad}");
        }
    }

    #[test]
    fn output_options_are_checked() {
        let all = query(&[]).ok().unwrap();
        assert_eq!(
            (all.stream, all.select, all.follow, all.raw),
            (OutputStream::Stdout, OutputSelect::All, false, false)
        );
        let tail = query(&[("stream", "stderr"), ("tail", "20"), ("follow", "true")])
            .ok()
            .unwrap();
        assert_eq!(
            (tail.stream, tail.select, tail.follow),
            (OutputStream::Stderr, OutputSelect::Tail(20), true)
        );
        for bad in [
            &[("tail", "5"), ("grep", "x")][..],
            &[("grep", "x"), ("follow", "true")],
            &[("format", "raw"), ("tail", "5")],
            &[("stream", "both")],
            &[("grep", "")],
            &[("format", "xml")],
        ] {
            assert!(query(bad).is_err(), "{bad:?}");
        }
        assert!(query(&[("format", "raw")]).ok().unwrap().raw);
    }
}
