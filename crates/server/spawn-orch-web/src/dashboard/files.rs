//! Files on a computer: looking into its folders, sending files there and
//! fetching them. HUMAN-EYES PATH.
//!
//! Files pass through in pieces and are never kept here. A file is sent as
//! the body of its own request, not as a form, so its anti-forgery value is
//! in a header ([`CSRF`]); other sites cannot set that. Whether the person
//! may still do this is looked at again every few seconds, since a large
//! file can take hours.

use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
    time::{Duration, Instant},
};

use askama::Template;
use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{Path, Query, State as Shared},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_core::Stream;
use serde::Deserialize;
use spawn_api::desk;
use spawn_orch_relay::FilesProblem;
use spawn_orch_scheduler::{FileDownload, FileUpload, FilesError, SchedulerError, may_move_files};
use tokio::sync::mpsc;

use super::{
    Dashboard, Signed, cookie,
    pages::{Data, Frame, Problem, now, page},
    sessions, view,
};

/// Carries the session's anti-forgery value with a file.
const CSRF: &str = "x-spawn-csrf";
/// How often it is checked that the person is still signed in and allowed.
const CHECK: Duration = Duration::from_secs(5);
/// How much of a file that was refused is still read, so that the browser
/// hears why instead of a broken connection.
const READ_ON: u64 = 64 * 1024 * 1024;

/// What a person reads when a file was not moved.
pub(super) fn words(err: FilesError) -> &'static str {
    match err {
        FilesError::Offline => "The computer is offline. Check that it is on, then try again.",
        FilesError::TooOld => {
            "The Spawn on that computer is too old for files. Update it from its page, then try \
             again."
        }
        FilesError::Lost => "The connection to the computer was lost. Try again.",
        FilesError::Refused(problem) => match problem {
            FilesProblem::NotFound => "That file or folder is not there any more.",
            FilesProblem::NotAllowed => "Its system does not allow that in this folder.",
            FilesProblem::InUse => {
                "Another program on that computer has the file open. Close it there, then try \
                 again."
            }
            FilesProblem::Full => "The disk of that computer is full.",
            FilesProblem::BadName => "That name cannot be used on that computer.",
            FilesProblem::NotAFile => "That is not a file.",
            FilesProblem::NotAFolder => "That is not a folder.",
            FilesProblem::Private => "Spawn keeps its own keys there, so this folder is closed.",
            FilesProblem::Damaged => {
                "The file changed on its way, so it was thrown away. Try again."
            }
            FilesProblem::Failed => "The computer could not do that. Its Spawn log says why.",
        },
    }
}

/// The page for a file or folder that did not come.
fn not_moved(err: SchedulerError) -> Problem {
    match err {
        // Said for commands otherwise.
        SchedulerError::Offline => Problem::new(
            StatusCode::CONFLICT,
            "That did not work",
            words(FilesError::Offline),
        ),
        other => other.into(),
    }
}

fn forbidden() -> Problem {
    Problem::forbidden("Your account cannot move files. Ask an administrator for access.")
}

/// A value in the query of a link.
fn percent(text: &str) -> String {
    use std::fmt::Write as _;
    text.bytes().fold(String::new(), |mut out, byte| {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
        out
    })
}

#[derive(Deserialize)]
pub(super) struct Look {
    folder: Option<String>,
}

struct Row {
    name: String,
    /// The link's query value.
    path: String,
    folder: bool,
    detail: String,
}

struct Place {
    name: String,
    path: String,
    here: bool,
}

#[derive(Template)]
#[template(path = "files.html")]
struct FilesPage {
    frame: Frame,
    id: String,
    name: String,
    /// Where files dropped here go, as the link's query value.
    folder: String,
    path: String,
    shared: bool,
    parent: Option<String>,
    places: Vec<Place>,
    rows: Vec<Row>,
    more: bool,
    /// Why the folder cannot be shown.
    error: Option<&'static str>,
}

impl Data for FilesPage {
    type Page = desk::Files;
    fn data(&self) -> Self::Page {
        desk::Files {
            frame: (&self.frame).into(),
            id: self.id.clone(),
            name: self.name.clone(),
            folder: self.folder.clone(),
            path: self.path.clone(),
            shared: self.shared,
            parent: self.parent.clone(),
            places: self
                .places
                .iter()
                .map(|place| desk::Place {
                    name: place.name.clone(),
                    path: place.path.clone(),
                    here: place.here,
                })
                .collect(),
            rows: self
                .rows
                .iter()
                .map(|row| desk::FileRow {
                    name: row.name.clone(),
                    path: row.path.clone(),
                    folder: row.folder,
                    detail: row.detail.clone(),
                })
                .collect(),
            more: self.more,
            error: self.error.map(str::to_owned),
        }
    }
}

/// `GET /computers/{id}/files?folder=…`
pub(super) async fn files(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Query(look): Query<Look>,
) -> Result<Response, Problem> {
    let by = &signed.principal;
    let node = dashboard.0.registry.node(by, &id).await?;
    if !may_move_files(by) {
        return Err(forbidden());
    }
    let name = view::name_of(&node);
    let folder = look.folder.filter(|folder| !folder.is_empty());
    let listed = dashboard.0.scheduler.list_folder(by, &id, folder).await;
    let (status, listing, error) = match listed {
        Ok(listing) => (StatusCode::OK, listing, None),
        // The page stays, with the way back to the shared folder.
        Err(SchedulerError::Files(err @ FilesError::Refused(_))) => {
            (StatusCode::CONFLICT, Default::default(), Some(words(err)))
        }
        Err(err) => return Err(not_moved(err)),
    };
    let now = now();
    let folder = listing.folder;
    let rows = listing
        .entries
        .into_iter()
        .map(|entry| {
            let changed = entry.changed.map(|at| view::ago(at, now));
            let size = (!entry.folder).then(|| view::size(entry.size));
            let detail: Vec<String> = size.into_iter().chain(changed).collect();
            Row {
                path: percent(&entry.path),
                folder: entry.folder,
                detail: detail.join(", "),
                name: entry.name,
            }
        })
        .collect();
    let place = |path: &String| Place {
        here: !folder.shared && folder.path.starts_with(path.as_str()),
        path: percent(path),
        name: path.clone(),
    };
    page(
        status,
        &FilesPage {
            frame: Frame::new(format!("Files on {name}"), "computers", &signed),
            id: node.node_id,
            name,
            folder: percent(&folder.path),
            shared: folder.shared,
            parent: folder.parent.as_deref().map(percent),
            places: folder.places.iter().map(place).collect(),
            path: folder.path,
            rows,
            more: listing.more,
            error,
        },
    )
}

#[derive(Deserialize)]
pub(super) struct Drop {
    folder: Option<String>,
    name: String,
}

/// An answer that the page's script shows as it is.
fn say(status: StatusCode, text: &'static str) -> Response {
    (status, text).into_response()
}

fn refused(err: SchedulerError) -> Response {
    match err {
        SchedulerError::Files(err) => say(StatusCode::CONFLICT, words(err)),
        SchedulerError::Offline => say(StatusCode::CONFLICT, words(FilesError::Offline)),
        SchedulerError::Validation(_) => say(
            StatusCode::UNPROCESSABLE_ENTITY,
            words(FilesError::Refused(FilesProblem::BadName)),
        ),
        other => Problem::from(other).into_response(),
    }
}

/// The next piece of a request's body.
async fn piece(
    body: &mut (impl Stream<Item = Result<Bytes, axum::Error>> + Unpin),
) -> Option<Bytes> {
    let next = std::future::poll_fn(|cx| Pin::new(&mut *body).poll_next(cx)).await;
    next?.ok()
}

/// `POST /computers/{id}/files/send?folder=…&name=…`: one file, as the body.
pub(super) async fn send(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Query(drop): Query<Drop>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let given = headers.get(CSRF).and_then(|value| value.to_str().ok());
    let session = cookie(&headers).map(str::to_owned);
    let (Some(given), Some(session)) = (given, session) else {
        return Problem::stale_form().into_response();
    };
    if sessions::hash(given) != sessions::hash(&signed.csrf) {
        tracing::warn!(user = %signed.principal.user_id(), "file refused: wrong anti-forgery value");
        return Problem::stale_form().into_response();
    }
    let size = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
    let Some(size) = size else {
        return say(
            StatusCode::LENGTH_REQUIRED,
            "The size of the file is missing.",
        );
    };
    let folder = drop.folder.filter(|folder| !folder.is_empty());
    let mut body = body.into_data_stream();
    let upload = dashboard
        .0
        .scheduler
        .send_file(&signed.principal, &id, folder, drop.name, size)
        .await;
    let result = match upload {
        Ok(upload) => pass_on(&dashboard, &signed, &session, upload, &mut body).await,
        Err(err) => Err(refused(err)),
    };
    match result {
        Ok(path) => Json(desk::FileSaved { path }).into_response(),
        Err(answer) => {
            let mut read = 0;
            while let Some(bytes) = piece(&mut body).await {
                read += bytes.len() as u64;
                if read > READ_ON {
                    break;
                }
            }
            answer
        }
    }
}

/// Browser → computer. The computer's pace is the browser's: nothing piles
/// up here.
async fn pass_on(
    dashboard: &Dashboard,
    signed: &Signed,
    session: &str,
    mut upload: FileUpload,
    body: &mut (impl Stream<Item = Result<Bytes, axum::Error>> + Unpin),
) -> Result<String, Response> {
    let failed = |err| say(StatusCode::CONFLICT, words(err));
    let mut checked = Instant::now();
    while let Some(bytes) = piece(body).await {
        upload.write(&bytes).await.map_err(failed)?;
        if checked.elapsed() >= CHECK {
            if !dashboard.still(signed, session, true, may_move_files).await {
                return Err(Problem::signed_out().into_response());
            }
            checked = Instant::now();
        }
    }
    // Fewer bytes than announced (the browser gave up) are refused in there.
    upload.finish().await.map_err(failed)
}

#[derive(Deserialize)]
pub(super) struct Fetch {
    path: String,
}

/// `GET /computers/{id}/files/fetch?path=…`: one file, as a download.
pub(super) async fn fetch(
    Shared(dashboard): Shared<Dashboard>,
    Extension(signed): Extension<Signed>,
    Path(id): Path<String>,
    Query(fetch): Query<Fetch>,
    headers: HeaderMap,
) -> Result<Response, Problem> {
    if !may_move_files(&signed.principal) {
        return Err(forbidden());
    }
    let session = cookie(&headers).map(str::to_owned);
    let session = session.ok_or_else(Problem::signed_out)?;
    let download = dashboard
        .0
        .scheduler
        .fetch_file(&signed.principal, &id, fetch.path)
        .await
        .map_err(not_moved)?;
    let headers = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        ),
        (header::CONTENT_LENGTH, HeaderValue::from(download.size())),
        (header::CONTENT_DISPOSITION, disposition(download.name())),
    ];
    let (tx, rx) = mpsc::channel(4);
    tokio::spawn(hand_over(dashboard, signed, session, download, tx));
    Ok((headers, Body::from_stream(Pieces(rx))).into_response())
}

/// The file's name for the browser: as it is, and in ASCII for old ones.
fn disposition(name: &str) -> HeaderValue {
    let plain: String = name
        .chars()
        .map(|c| match c {
            '"' | '\\' | '%' => '_',
            ' '..='~' => c,
            _ => '_',
        })
        .collect();
    let value = format!(
        "attachment; filename=\"{plain}\"; filename*=UTF-8''{}",
        percent(name)
    );
    HeaderValue::from_str(&value).unwrap_or(HeaderValue::from_static("attachment"))
}

type Piece = Result<Bytes, io::Error>;

/// Computer → browser. The last piece is held back until the whole file is
/// checked: without it, the browser knows that the download failed.
async fn hand_over(
    dashboard: Dashboard,
    signed: Signed,
    session: String,
    mut download: FileDownload,
    to: mpsc::Sender<Piece>,
) {
    let mut checked = Instant::now();
    let mut held: Option<Bytes> = None;
    loop {
        let next = tokio::select! {
            next = download.next() => next,
            () = to.closed() => return,
        };
        let done = match &next {
            Ok(next) => next.is_none(),
            Err(err) => {
                tracing::info!(%err, "a file could not be fetched");
                let _ = to.send(Err(io::Error::other(*err))).await;
                return;
            }
        };
        if let Some(bytes) = held.take()
            && to.send(Ok(bytes)).await.is_err()
        {
            return;
        }
        if done {
            return;
        }
        held = next.ok().flatten().map(Bytes::from);
        if checked.elapsed() >= CHECK {
            if !dashboard
                .still(&signed, &session, true, may_move_files)
                .await
            {
                let _ = to.send(Err(io::ErrorKind::PermissionDenied.into())).await;
                return;
            }
            checked = Instant::now();
        }
    }
}

struct Pieces(mpsc::Receiver<Piece>);

impl Stream for Pieces {
    type Item = Piece;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_change_the_header_it_is_in() {
        let value = disposition("Über \"x\"\r\nSet-Cookie: a.pdf");
        assert_eq!(
            value.to_str().unwrap(),
            "attachment; filename=\"_ber _x___Set-Cookie: a.pdf\"; \
             filename*=UTF-8''%C3%9Cber%20%22x%22%0D%0ASet-Cookie%3A%20a.pdf"
        );
    }
}
