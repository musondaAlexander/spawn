//! The app's way into Spawn Control: the dashboard's own address on this
//! computer, entered with a one-time link, as a browser does.
//!
//! So the app can see and do what the same person can in the browser, no
//! more: every check and every audit row is the service's. Here are only the
//! session (in memory, never written down), and how to ask.
//!
//! Calls block: run them away from the window's thread.

use std::{
    io::{self, Read},
    net::TcpStream,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use serde::{Deserialize, de::DeserializeOwned};
use spawn_api::desk;
use tungstenite::{ClientRequestBuilder, WebSocket, protocol::Role};
use ureq::{Agent, Body, SendBody, http::Response};

/// What people read when something did not work.
pub type Trouble = String;

const DATA: &str = "application/json";
const TOO_OLD: &str = "The Spawn Control on this computer is older than this app. Install \
                       version 0.6.3 or newer, then open the app again.";

#[derive(Clone)]
struct Session {
    /// `127.0.0.1:8444`
    host: String,
    cookie: String,
    csrf: String,
}

/// What a page or a form is answered with.
#[derive(Debug)]
pub enum Answer<T> {
    Page(T),
    /// Go on at this address.
    Go(String),
}

pub struct Door {
    agent: Agent,
    session: Mutex<Option<Session>>,
    /// Opened from a controller: the dashboard of its server. It cannot be
    /// entered again without the controller.
    of_server: bool,
}

/// A value in a query or a form.
pub fn percent(text: &str) -> String {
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

fn unreachable(err: &ureq::Error) -> Trouble {
    format!("Spawn Control does not answer ({err}). Check that the Spawn service runs.")
}

/// Asks the installed `spawn` program for a link. It works once, within a
/// minute, for this person only.
fn link() -> Result<String, Trouble> {
    // A demo writes its link to a file (docs/development.md).
    if let Some(file) = std::env::var_os("SPAWN_LINK_FILE") {
        return std::fs::read_to_string(file).map_err(|err| format!("no demo link: {err}"));
    }
    // Setup puts both programs in one folder.
    let beside = std::env::current_exe()
        .ok()
        .and_then(|app| Some(app.parent()?.join("spawn.exe")))
        .filter(|program| program.is_file());
    let mut command = Command::new(beside.unwrap_or_else(|| "spawn".into()));
    command
        .args(["--json", "dashboard", "--no-open"])
        .stdin(Stdio::null());
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command.output().map_err(|err| {
        format!(
            "Spawn Control was not found on this computer ({err}). Install it, then open the \
             app again."
        )
    })?;
    #[derive(Deserialize)]
    struct Link {
        url: String,
    }
    #[derive(Deserialize)]
    struct Envelope {
        error: Words,
    }
    #[derive(Deserialize)]
    struct Words {
        message: String,
    }
    serde_json::from_slice::<Link>(&output.stdout)
        .map(|link| link.url)
        .map_err(|_| {
            serde_json::from_slice::<Envelope>(&output.stdout).map_or_else(
                |_| "Spawn Control gave no link to sign in with.".to_owned(),
                |envelope| envelope.error.message,
            )
        })
}

/// The address in a link, if it is one of this computer.
fn split(url: &str) -> Option<&str> {
    let rest = url.trim().strip_prefix("http://")?;
    let (host, _) = rest.split_once('/')?;
    // The link is a key: it only ever goes to this computer.
    let address: std::net::SocketAddr = host.parse().ok()?;
    address.ip().is_loopback().then_some(host)
}

impl Door {
    pub fn new() -> Self {
        Self::at(None)
    }

    fn at(session: Option<Session>) -> Self {
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_connect(Some(Duration::from_secs(5)))
            .build()
            .new_agent();
        Self {
            agent,
            of_server: session.is_some(),
            session: Mutex::new(session),
        }
    }

    /// The dashboard a link leads to, as a door of its own.
    pub fn of_server(link: &str) -> Result<Self, Trouble> {
        let door = Self::at(None);
        let session = door.enter(link)?;
        Ok(Self::at(Some(session)))
    }

    fn enter(&self, link: &str) -> Result<Session, Trouble> {
        let host = split(link).ok_or("The link to sign in with is not for this computer.")?;
        let answer = self
            .agent
            .get(link.trim())
            .header("accept", DATA)
            .call()
            .map_err(|err| unreachable(&err))?;
        let cookie = answer
            .headers()
            .get("set-cookie")
            .and_then(|set| set.to_str().ok()?.split(';').next())
            .ok_or("Signing in to Spawn did not work. Try again.")?
            .to_owned();
        let mut session = Session {
            host: host.to_owned(),
            cookie,
            csrf: String::new(),
        };
        let mut home = self
            .agent
            .get(format!("http://{host}/"))
            .header("accept", DATA)
            .header("cookie", &session.cookie)
            .call()
            .map_err(|err| unreachable(&err))?;
        let home: desk::Home = home.body_mut().read_json().map_err(|_| TOO_OLD)?;
        session.csrf = home.frame.csrf;
        Ok(session)
    }

    /// The session, signing in first if there is none.
    fn session(&self) -> Result<Session, Trouble> {
        let mut kept = self.session.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(session) = &*kept {
            return Ok(session.clone());
        }
        if self.of_server {
            return Err("You are signed out of the server. Open it again under Server.".into());
        }
        let session = self.enter(&link()?)?;
        *kept = Some(session.clone());
        Ok(session)
    }

    /// Forgets a session the service does not know any more.
    fn forget(&self, old: &Session) {
        let mut kept = self.session.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.as_ref().is_some_and(|now| now.cookie == old.cookie) {
            *kept = None;
        }
    }

    /// Does `ask`, and once more after signing in again if that was over.
    fn signed<T>(
        &self,
        ask: impl Fn(&Session) -> Result<Response<Body>, ureq::Error>,
        read: impl Fn(Response<Body>) -> Result<T, Trouble>,
    ) -> Result<T, Trouble> {
        let session = self.session()?;
        let answer = ask(&session).map_err(|err| unreachable(&err))?;
        if answer.status() != 401 {
            return read(answer);
        }
        self.forget(&session);
        let session = self.session()?;
        read(ask(&session).map_err(|err| unreachable(&err))?)
    }

    /// Reads a page. `quiet` is for looking again by itself, which does not
    /// keep the session from ending.
    pub fn get<T: DeserializeOwned>(&self, path: &str, quiet: bool) -> Result<Answer<T>, Trouble> {
        self.signed(
            |session| {
                let mut request = self
                    .agent
                    .get(format!("http://{}{path}", session.host))
                    .header("accept", DATA)
                    .header("cookie", &session.cookie);
                if quiet {
                    request = request.header("x-spawn-refresh", "1");
                }
                request.call()
            },
            page,
        )
    }

    /// A page that is where it was asked for.
    pub fn page<T: DeserializeOwned>(&self, path: &str, quiet: bool) -> Result<T, Trouble> {
        match self.get(path, quiet)? {
            Answer::Page(page) => Ok(page),
            Answer::Go(_) => Err("That is not there any more.".into()),
        }
    }

    fn form(&self, path: &str, fields: &[(&str, &str)]) -> Result<Response<Body>, Trouble> {
        self.signed(
            |session| {
                let body = fields.iter().fold(
                    format!("csrf={}", percent(&session.csrf)),
                    |body, (name, value)| format!("{body}&{name}={}", percent(value)),
                );
                self.agent
                    .post(format!("http://{}{path}", session.host))
                    .header("accept", DATA)
                    .header("cookie", &session.cookie)
                    .content_type("application/x-www-form-urlencoded")
                    .send(body)
            },
            Ok,
        )
    }

    /// Sends a form.
    pub fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        fields: &[(&str, &str)],
    ) -> Result<Answer<T>, Trouble> {
        page(self.form(path, fields)?)
    }

    /// Sends a form that leads somewhere, and says where.
    pub fn act(&self, path: &str, fields: &[(&str, &str)]) -> Result<String, Trouble> {
        match self.post::<desk::Problem>(path, fields)? {
            Answer::Go(to) => Ok(to),
            Answer::Page(problem) => Err(words(&problem)),
        }
    }

    /// Sends a form that is answered with a file: its name and its bytes.
    pub fn file(&self, path: &str) -> Result<(String, Vec<u8>), Trouble> {
        let mut answer = self.form(path, &[])?;
        if answer.status() != 200 {
            return Err(problem(answer));
        }
        let name = answer
            .headers()
            .get("content-disposition")
            .and_then(|value| value.to_str().ok()?.split('"').nth(1))
            .unwrap_or("Spawn Setup")
            .to_owned();
        let mut bytes = Vec::new();
        answer
            .body_mut()
            .as_reader()
            .read_to_end(&mut bytes)
            .map_err(|err| format!("The file did not arrive: {err}"))?;
        Ok((name, bytes))
    }

    /// Something that arrives bit by bit: its size if known, and its bytes.
    pub fn stream(&self, path: &str) -> Result<(Option<u64>, impl Read + use<>), Trouble> {
        let answer = self.signed(
            |session| {
                self.agent
                    .get(format!("http://{}{path}", session.host))
                    .header("accept", DATA)
                    .header("cookie", &session.cookie)
                    .call()
            },
            Ok,
        )?;
        if answer.status() != 200 {
            return Err(problem(answer));
        }
        let size = answer
            .headers()
            .get("content-length")
            .and_then(|size| size.to_str().ok()?.parse().ok());
        let body = answer.into_body().into_with_config().limit(u64::MAX);
        Ok((size, body.reader()))
    }

    /// Sends a file to a computer; says where it is there.
    pub fn send(&self, path: &str, file: &Path, pace: &Pace) -> Result<String, Trouble> {
        let session = self.session()?;
        let source = std::fs::File::open(file).map_err(|err| unreadable(&err))?;
        let size = source.metadata().map_err(|err| unreadable(&err))?.len();
        let mut source = Counted {
            inner: source.take(size),
            pace,
        };
        let mut answer = self
            .agent
            .post(format!("http://{}{path}", session.host))
            .header("accept", DATA)
            .header("cookie", &session.cookie)
            .header("x-spawn-csrf", &session.csrf)
            .header("content-length", size.to_string())
            .content_type("application/octet-stream")
            .send(SendBody::from_reader(&mut source))
            .map_err(|err| {
                if pace.stopped() {
                    "Stopped.".to_owned()
                } else {
                    format!("The connection was lost, or the file cannot be read ({err}).")
                }
            })?;
        if answer.status() == 200 {
            let saved: desk::FileSaved = answer.body_mut().read_json().map_err(|_| TOO_OLD)?;
            return Ok(saved.path);
        }
        // Refusals of a file are plain words.
        let text = answer.body_mut().read_to_string().unwrap_or_default();
        Err(serde_json::from_str(&text).map_or(text, |problem| words(&problem)))
    }

    /// Opens the live connection to a screen: one end to read from, and one
    /// to write to.
    pub fn screen(&self, id: &str) -> Result<(Socket, Socket), Trouble> {
        let session = self.session()?;
        let lost = |err: &dyn std::fmt::Display| format!("The screen did not open ({err}).");
        let address = format!(
            "ws://{}/computers/{}/screen/live",
            session.host,
            percent(id)
        );
        let address = address
            .parse()
            .map_err(|_| "That computer has an odd id.")?;
        let request = ClientRequestBuilder::new(address)
            .with_header("Cookie", &session.cookie)
            .with_header("Origin", format!("http://{}", session.host));
        let stream = TcpStream::connect(&session.host).map_err(|err| lost(&err))?;
        stream.set_nodelay(true).map_err(|err| lost(&err))?;
        let (socket, _) = tungstenite::client(request, stream).map_err(|err| lost(&err))?;
        // Reading blocks, so writing has its own end of the same connection.
        let other = socket.get_ref().try_clone().map_err(|err| lost(&err))?;
        Ok((
            socket,
            WebSocket::from_raw_socket(other, Role::Client, None),
        ))
    }
}

pub type Socket = WebSocket<TcpStream>;

fn unreadable(err: &io::Error) -> Trouble {
    format!("This file cannot be read: {err}")
}

fn words(problem: &desk::Problem) -> Trouble {
    format!(
        "{}. {}",
        problem.title.trim_end_matches('.'),
        problem.message
    )
}

fn problem(mut answer: Response<Body>) -> Trouble {
    let problem = answer.body_mut().read_json::<desk::Problem>();
    problem.map_or_else(|_| TOO_OLD.to_owned(), |problem| words(&problem))
}

/// A page, where to go on, or what went wrong. A form that was not accepted
/// comes back as its page, with the reason on it.
fn page<T: DeserializeOwned>(mut answer: Response<Body>) -> Result<Answer<T>, Trouble> {
    if answer.status().is_redirection() {
        let to = answer.headers().get("location");
        let to = to.and_then(|to| to.to_str().ok()).unwrap_or("/");
        return Ok(Answer::Go(to.to_owned()));
    }
    let text = answer
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_string()
        .map_err(|err| format!("Spawn Control's answer broke off ({err}). Try again."))?;
    serde_json::from_str(&text).map(Answer::Page).map_err(|_| {
        serde_json::from_str(&text).map_or_else(|_| TOO_OLD.to_owned(), |problem| words(&problem))
    })
}

/// How far a file is, and whether to stop.
#[derive(Default)]
pub struct Pace {
    done: AtomicU64,
    stop: AtomicBool,
}

impl Pace {
    pub fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }
    pub fn add(&self, bytes: u64) {
        self.done.fetch_add(bytes, Ordering::Relaxed);
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

struct Counted<'a, R> {
    inner: R,
    pace: &'a Pace,
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if self.pace.stopped() {
            return Err(io::Error::other("stopped"));
        }
        let read = self.inner.read(into)?;
        self.pace.add(read as u64);
        Ok(read)
    }
}

/// Shared by everything in the window.
pub type Shared = Arc<Door>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_only_used_on_this_computer() {
        assert!(split("http://127.0.0.1:8444/login?code=ab").is_some());
        for elsewhere in [
            "http://10.0.0.5:8444/login?code=ab",
            "http://127.0.0.1.evil.test/login?code=ab",
            "https://127.0.0.1:8444/login?code=ab",
            "http://localhost:8444/login?code=ab",
        ] {
            assert!(split(elsewhere).is_none(), "{elsewhere}");
        }
    }

    #[test]
    fn values_cannot_add_fields() {
        assert_eq!(percent("a&b=c d/é"), "a%26b%3Dc%20d%2F%C3%A9");
    }
}
