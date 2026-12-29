//! The support flow, end to end: the real `spawn` program, the real control
//! service (in-process) and a real agent that waits for approval. Support
//! opens the dashboard with a one-time link, types the code the machine's
//! user reads out, connects it, runs a command on it and reads the output.
//!
//! The test drives the pages as a browser does: it follows redirects, keeps
//! the session cookie and submits the forms it finds, so it breaks when a
//! person would be stuck, not when a route is renamed.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

use spawn_agent::{AgentConfig, Status};
use spawn_api::dashboard::DashboardLink;
use spawn_cli::Settings;
use spawn_core::{
    codes::CodeDirectory,
    conf::Conf,
    identity::{NodeIdentity, connect_code},
    ipc::{self, Address},
    join,
    paths::CLAUDE_CONF,
};
use spawn_orch_relay::{EnrollToken, Relays};
use spawn_orchestrator::server::{self, ServeConfig};
use spawn_proto::{
    ipc::{
        AgentToWindow, AskState, ClientKind, DeskState, IPC_VER, LinkState, ScreenAnswer,
        WindowToAgent,
    },
    read_frame, write_frame,
};
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
};

#[path = "../../../client/spawn-agent/tests/common/codes.rs"]
mod codes;

const DEADLINE: Duration = Duration::from_secs(30);
/// Typed as people type it: the node's page must show what it prints.
const COMMAND: &str = if cfg!(windows) {
    "Write-Output ('from the ' + 'machine <b>')"
} else {
    "printf '%s\\n' 'from the ''machine <b>'"
};
const PRINTED: &str = "from the machine <b>";
/// Prints something, then runs for longer than the service may take to stop.
const LONG_COMMAND: &str = if cfg!(windows) {
    "Write-Output 'started'; Start-Sleep 60"
} else {
    "echo started; sleep 60"
};

// ---------------------------------------------------------------- browser

/// One answer of the dashboard.
#[derive(Debug)]
struct Page {
    path: String,
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Page {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// Whether a person sees a piece of text that is `words`, or `words`
    /// and a comma ("Finished, after 2 seconds").
    fn shows(&self, words: &str) -> bool {
        self.body
            .split('<')
            .filter_map(|piece| piece.split_once('>'))
            .any(|(_, text)| {
                unescape(text)
                    .trim()
                    .strip_prefix(words)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(','))
            })
    }

    /// Where the page's script loads each output from (`data-output`).
    fn outputs(&self) -> Vec<String> {
        self.body
            .split("data-output=\"")
            .skip(1)
            .map(|rest| unescape(rest.split('"').next().unwrap()))
            .collect()
    }

    /// The first form on the page with a field called `field`.
    fn form(&self, field: &str) -> Form {
        forms(&self.body)
            .into_iter()
            .find(|form| form.fields.contains_key(field))
            .unwrap_or_else(|| {
                panic!(
                    "no form with a {field:?} field on {}: {}",
                    self.path, self.body
                )
            })
    }
}

/// A form as a browser would submit it untouched.
#[derive(Debug, Clone)]
struct Form {
    action: String,
    post: bool,
    fields: BTreeMap<String, String>,
}

/// A browser with one tab and a cookie jar.
struct Browser {
    address: SocketAddr,
    cookies: BTreeMap<String, String>,
}

impl Browser {
    fn new(address: SocketAddr) -> Self {
        Self {
            address,
            cookies: BTreeMap::new(),
        }
    }

    /// Sends one request; the answer is still to be read.
    fn send(&self, path: &str, form: Option<&BTreeMap<String, String>>) -> TcpStream {
        let mut stream = TcpStream::connect(self.address).unwrap();
        stream.set_read_timeout(Some(DEADLINE)).unwrap();
        let mut head = format!(
            "{} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
            if form.is_some() { "POST" } else { "GET" },
            self.address
        );
        if !self.cookies.is_empty() {
            let jar: Vec<String> = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            head.push_str(&format!("Cookie: {}\r\n", jar.join("; ")));
        }
        let mut body = String::new();
        if let Some(fields) = form {
            let pairs: Vec<String> = fields
                .iter()
                .map(|(k, v)| format!("{}={}", percent(k), percent(v)))
                .collect();
            body = pairs.join("&");
            head.push_str(&format!(
                "Origin: http://{}\r\nContent-Type: application/x-www-form-urlencoded\r\n\
                 Content-Length: {}\r\n",
                self.address,
                body.len()
            ));
        }
        stream
            .write_all(format!("{head}\r\n{body}").as_bytes())
            .unwrap();
        stream
    }

    /// One request, without following redirects.
    fn request(&mut self, path: &str, form: Option<&BTreeMap<String, String>>) -> Page {
        let mut stream = self.send(path, form);
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&raw[..split]).into_owned();
        let mut lines = head.lines();
        let status = lines
            .next()
            .unwrap()
            .split(' ')
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        let headers: Vec<(String, String)> = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(k, v)| (k.to_lowercase(), v.trim().to_owned()))
            .collect();
        let mut page = Page {
            path: path.to_owned(),
            status,
            headers,
            body: String::new(),
        };
        let bytes = &raw[split + 4..];
        page.body = String::from_utf8_lossy(&match page.header("transfer-encoding") {
            Some("chunked") => dechunk(bytes),
            _ => bytes.to_vec(),
        })
        .into_owned();
        for (name, value) in &page.headers {
            if name == "set-cookie" {
                let pair = value.split(';').next().unwrap();
                let (key, value) = pair.split_once('=').unwrap();
                self.cookies.insert(key.to_owned(), value.to_owned());
            }
        }
        page
    }

    /// Follows redirects to the page a person ends up on.
    fn settle(&mut self, mut page: Page) -> Page {
        for _ in 0..5 {
            if !(300..400).contains(&page.status) {
                return page;
            }
            let to = page.header("location").unwrap().to_owned();
            assert!(to.starts_with('/'), "redirects stay on the dashboard: {to}");
            page = self.request(&to, None);
        }
        panic!("too many redirects from {}", page.path);
    }

    fn get(&mut self, path: &str) -> Page {
        let page = self.request(path, None);
        self.settle(page)
    }

    /// Fills in `values` on `form` and submits it.
    fn submit(&mut self, form: &Form, values: &[(&str, &str)]) -> Page {
        assert!(form.post, "changes are made with POST: {form:?}");
        let mut fields = form.fields.clone();
        for (name, value) in values {
            assert!(fields.contains_key(*name), "no field {name:?} in {form:?}");
            fields.insert((*name).to_owned(), (*value).to_owned());
        }
        let page = self.request(&form.action, Some(&fields));
        self.settle(page)
    }
}

fn dechunk(mut bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(end) = bytes.windows(2).position(|w| w == b"\r\n") {
        let size = std::str::from_utf8(&bytes[..end]).unwrap();
        let size = usize::from_str_radix(size.split(';').next().unwrap().trim(), 16).unwrap();
        if size == 0 {
            break;
        }
        out.extend_from_slice(&bytes[end + 2..end + 2 + size]);
        bytes = &bytes[end + 2 + size + 2..];
    }
    out
}

fn percent(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Undoes HTML escaping (named entities and decimal or hex references).
fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let decoded = rest.find(';').and_then(|end| {
            let entity = &rest[1..end];
            let c = match entity {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                _ => {
                    let number = entity.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, end + 1))
        });
        let (c, used) = decoded.unwrap_or(('&', 1));
        out.push(c);
        rest = &rest[used..];
    }
    out.push_str(rest);
    out
}

/// The attributes of the tag that starts `tag` (up to its `>`).
fn attributes(tag: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut rest = tag
        .split_once(char::is_whitespace)
        .map_or("", |(_, rest)| rest);
    loop {
        rest = rest.trim_start();
        if rest.is_empty() || rest.starts_with(['>', '/']) {
            return out;
        }
        let end = rest
            .find(|c: char| c == '=' || c == '>' || c == '/' || c.is_whitespace())
            .unwrap_or(rest.len());
        let name = rest[..end].to_lowercase();
        rest = &rest[end..];
        let mut value = String::new();
        if let Some(quoted) = rest.strip_prefix("=\"") {
            let close = quoted.find('"').unwrap();
            value = unescape(&quoted[..close]);
            rest = &quoted[close + 1..];
        }
        out.insert(name, value);
    }
}

/// Every `<name …>` tag in `html`, with the text after it.
fn tags<'a>(html: &'a str, name: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
    let open = format!("<{name}");
    let starts: Vec<usize> = html
        .match_indices(&open)
        .map(|(at, _)| at)
        .filter(|at| html[at + open.len()..].starts_with(|c: char| c.is_whitespace() || c == '>'))
        .collect();
    starts.into_iter().map(|at| {
        let tag = &html[at..];
        tag.split_at(tag.find('>').unwrap() + 1)
    })
}

fn forms(html: &str) -> Vec<Form> {
    tags(html, "form")
        .map(|(tag, rest)| {
            let attrs = attributes(tag);
            let inner = rest.split("</form>").next().unwrap();
            let mut fields = BTreeMap::new();
            for (tag, _) in tags(inner, "input") {
                let input = attributes(tag);
                let kind = input.get("type").map_or("text", String::as_str);
                let off = matches!(kind, "checkbox" | "radio") && !input.contains_key("checked");
                if let Some(name) = input.get("name")
                    && !off
                    && kind != "submit"
                {
                    let value = input.get("value").cloned().unwrap_or_default();
                    fields.insert(name.clone(), value);
                }
            }
            for (tag, rest) in tags(inner, "textarea") {
                let text = rest.split("</textarea>").next().unwrap();
                fields.insert(
                    attributes(tag)["name"].clone(),
                    unescape(text.trim_start_matches('\n')),
                );
            }
            for (tag, rest) in tags(inner, "select") {
                let options: Vec<BTreeMap<String, String>> =
                    tags(rest.split("</select>").next().unwrap(), "option")
                        .map(|(option, _)| attributes(option))
                        .collect();
                let chosen = options
                    .iter()
                    .find(|option| option.contains_key("selected"))
                    .or_else(|| options.first());
                let value = chosen
                    .and_then(|o| o.get("value"))
                    .cloned()
                    .unwrap_or_default();
                fields.insert(attributes(tag)["name"].clone(), value);
            }
            Form {
                action: attrs.get("action").cloned().unwrap_or_default(),
                post: attrs
                    .get("method")
                    .is_some_and(|m| m.eq_ignore_ascii_case("post")),
                fields,
            }
        })
        .collect()
}

#[test]
fn the_test_browser_reads_forms_as_a_browser_does() {
    let html = "<form method=\"post\" action=\"/a?b=1&#38;c=2\"><input type=\"hidden\" \
                name=\"t\" value=\"x&#34;y\"><input name=code required><textarea name=\"cmd\">\
                \na &lt; b</textarea><select name=\"kind\"><option value=\"\">Choose</option>\
                <option value=\"k2\" selected>Two</option></select>\
                <input type=\"checkbox\" name=\"no\" value=\"1\"></form>";
    let html = html.replace("name=code", "name=\"code\"");
    let form = forms(&html).remove(0);
    assert_eq!((form.action.as_str(), form.post), ("/a?b=1&c=2", true));
    let fields: Vec<(&str, &str)> = form
        .fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(
        fields,
        [
            ("cmd", "a < b"),
            ("code", ""),
            ("kind", "k2"),
            ("t", "x\"y")
        ]
    );
    assert_eq!(dechunk(b"3\r\nabc\r\n2;x=1\r\nde\r\n0\r\n\r\n"), b"abcde");
}

// ---------------------------------------------------------------- fixture

/// The `spawn` program with only the settings a test gives it.
fn spawn(settings: Option<&Settings>, args: &[&str]) -> (i32, String, String) {
    let empty = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_spawn"));
    command
        .env("APPDATA", empty.path())
        .env("XDG_CONFIG_HOME", empty.path())
        .env_remove("SPAWN_TOKEN")
        .args(args);
    if let Some(settings) = settings {
        command
            .env("SPAWN_URL", &settings.url)
            .env("SPAWN_FINGERPRINT", settings.fingerprint.to_string())
            .env("SPAWN_TOKEN", &settings.token);
    }
    let output = command.output().unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// Asks again until `check` has an answer.
fn wait_for<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + DEADLINE;
    loop {
        if let Some(found) = check() {
            return found;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A token for `user` with every scope the dashboard uses.
fn admin_token(data: &Path) -> String {
    let data = data.display().to_string();
    let mut args = vec!["admin", "--data-dir", &data, "--json", "create-token"];
    args.extend(["--user", "alex", "--role", "admin"]);
    for scope in [
        "node:read",
        "node:enroll",
        "node:approve",
        "node:revoke",
        "node:exec",
        "job:read",
    ] {
        args.extend(["--scope", scope]);
    }
    let (code, out, err) = spawn(None, &args);
    assert_eq!(code, 0, "{err}");
    let issued: serde_json::Value = serde_json::from_str(&out).unwrap();
    issued["token"].as_str().unwrap().to_owned()
}

/// Starts the control service, which looks codes up in `codes`.
async fn control(
    data: &Path,
    codes: &CodeDirectory,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> (Settings, SocketAddr, JoinHandle<anyhow::Result<()>>) {
    let listen = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let nodes = UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let mut config = ServeConfig::resolve(
        Some(data.to_path_buf()),
        Some(listen),
        // On every address, as installed: it calls computers by code.
        Some(SocketAddr::from(([0, 0, 0, 0], nodes.port()))),
        vec![nodes.to_string()],
        Some(Relays::Disabled),
    )
    .unwrap();
    config.dashboard = Some(SocketAddr::from(([127, 0, 0, 1], 0)));
    config.codes = codes.clone();
    // One service per process: `serve` installs the global metrics recorder.
    let service = tokio::spawn(server::serve(config, shutdown));
    let data = data.to_path_buf();
    let settings = tokio::task::spawn_blocking(move || {
        let fingerprint = wait_for("the control key", || {
            std::fs::read_to_string(data.join("orchestrator.fingerprint"))
                .ok()?
                .trim()
                .parse()
                .ok()
        });
        let settings = Settings {
            url: format!("https://{listen}"),
            fingerprint,
            token: admin_token(&data),
        };
        wait_for("the API", || {
            (spawn(Some(&settings), &["whoami"]).0 == 0).then_some(())
        });
        settings
    })
    .await
    .unwrap();
    (settings, nodes, service)
}

/// Runs an agent as a node setup file would: with a multi-use installer
/// token, so it waits for approval. Returns the code it shows its user.
async fn waiting_machine(
    settings: &Settings,
    nodes: SocketAddr,
) -> (String, watch::Receiver<Status>) {
    let settings = settings.clone();
    let created = tokio::task::spawn_blocking(move || {
        let api = settings.connect().unwrap();
        spawn_cli::create_installer_token(&api, Duration::from_secs(3600), 5).unwrap()
    })
    .await
    .unwrap();
    assert_eq!((created.prefilled, created.max_uses), (false, 5));
    let key = join::parse_key(&created.join.unwrap().key).unwrap();
    let mut agent = AgentConfig::new(key, nodes.to_string(), PathBuf::from("unused"));
    agent.relays = Relays::Disabled;
    agent.enroll_token = Some(EnrollToken::new(created.token));
    let identity = Arc::new(NodeIdentity::generate().unwrap());
    let code = connect_code(&identity.public_key());
    let (status, seen) = watch::channel(Status::default());
    tokio::spawn(spawn_agent::run(
        agent,
        identity,
        status,
        std::future::pending(),
    ));
    (code, seen)
}

fn dashboard_link(settings: &Settings) -> DashboardLink {
    let (code, out, err) = spawn(Some(settings), &["--json", "dashboard", "--no-open"]);
    assert_eq!(code, 0, "{out}{err}");
    serde_json::from_str(&out).unwrap()
}

/// `http://127.0.0.1:PORT/path` → the address and the path.
fn split_url(url: &str) -> (SocketAddr, String) {
    let rest = url.strip_prefix("http://").unwrap();
    let (address, path) = rest.split_once('/').unwrap();
    (address.parse().unwrap(), format!("/{path}"))
}

// ---------------------------------------------------------------- the flow

#[tokio::test(flavor = "multi_thread")]
async fn support_connects_a_machine_with_the_code_its_user_reads_out() {
    let data = tempfile::tempdir().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let codes = codes::code_directory().await;
    let (settings, nodes, service) = control(data.path(), &codes, async {
        let _ = stopped.await;
    })
    .await;
    let (code, status) = waiting_machine(&settings, nodes).await;
    let (other_code, _other_status) = waiting_machine(&settings, nodes).await;
    let elsewhere = tempfile::tempdir().unwrap();
    let stranger = strangers_machine(elsewhere.path(), &codes);
    let open_page = tokio::task::spawn_blocking(move || {
        let mut browser = support(&settings, &code, &status);
        call_a_strangers_machine(&mut browser, &stranger);
        leave_a_page_open(browser, &other_code)
    })
    .await
    .unwrap();

    // Stopping the service does not wait for a page someone left open on a
    // command that is still running.
    let stopping = Instant::now();
    stop.send(()).unwrap();
    tokio::time::timeout(DEADLINE, service)
        .await
        .expect("the service must stop with a page open")
        .unwrap()
        .unwrap();
    let took = stopping.elapsed();
    assert!(took < Duration::from_secs(15), "stopped after {took:?}");
    drop(open_page);
}

// ------------------------------------------------ a computer set up by others

/// A computer with Spawn from somebody else's setup file: this control
/// machine knows nothing of it but the code its user reads out.
struct Stranger {
    code: String,
    window: Address,
    runtime: tokio::runtime::Handle,
}

fn strangers_machine(dir: &Path, codes: &CodeDirectory) -> Stranger {
    strangers_machine_with(dir, codes, PathBuf::from("no-such-program"))
}

fn strangers_machine_with(dir: &Path, codes: &CodeDirectory, screen_program: PathBuf) -> Stranger {
    let somebody_else = NodeIdentity::generate().unwrap().public_key();
    let mut agent = AgentConfig::new(somebody_else, "127.0.0.1:9".into(), dir.join("node.key"));
    agent.relays = Relays::Disabled;
    agent.codes = codes.clone();
    let name = format!("spawn-test-dashboard-{}", std::process::id());
    let window = if cfg!(windows) {
        Address::custom(&name)
    } else {
        Address::custom(&dir.join(name).display().to_string())
    };
    agent.window = Some(window.clone());
    agent.screen_program = screen_program;
    let (identity, _) = NodeIdentity::load_or_create(&agent.key_file).unwrap();
    let code = connect_code(&identity.public_key());
    let (status, _) = watch::channel(Status::default());
    let run = spawn_agent::run(agent, Arc::new(identity), status, std::future::pending());
    tokio::spawn(run);
    Stranger {
        code,
        window,
        runtime: tokio::runtime::Handle::current(),
    }
}

/// The person there, with their Spawn window open.
struct Person {
    window: Box<dyn ipc::Stream>,
    state: DeskState,
    runtime: tokio::runtime::Handle,
}

impl Stranger {
    fn sits_down(&self) -> Person {
        let mut window = wait_for("the agent to open its window's pipe", || {
            self.runtime.block_on(ipc::connect(&self.window)).ok()
        });
        self.runtime.block_on(async {
            let hello = WindowToAgent::Hello {
                ipc_ver: IPC_VER,
                kind: ClientKind::Window,
            };
            write_frame(&mut window, &hello).await.unwrap();
        });
        let mut person = Person {
            window,
            state: DeskState::default(),
            runtime: self.runtime.clone(),
        };
        person.sees("their code", |state| state.code == self.code);
        person
    }
}

impl Person {
    fn sees(&mut self, what: &str, fits: impl Fn(&DeskState) -> bool) {
        while !fits(&self.state) {
            let next = tokio::time::timeout(DEADLINE, read_frame(&mut self.window));
            match self.runtime.block_on(next) {
                Ok(Ok(Some(AgentToWindow::State(state)))) => self.state = state,
                other => panic!("waiting for {what}: {other:?}"),
            }
        }
    }

    fn says(&mut self, message: &WindowToAgent) {
        self.runtime
            .block_on(write_frame(&mut self.window, message))
            .unwrap();
    }

    fn answers(&mut self, accept: bool) -> AskState {
        self.sees("a question", |state| state.ask.is_some());
        let ask = self.state.ask.clone().unwrap();
        self.says(&WindowToAgent::Answer {
            request_id: ask.request_id.clone(),
            accept,
        });
        self.sees("the question gone", |state| state.ask.is_none());
        ask
    }
}

/// Support has only the code. The person says no, then yes, then ends the
/// access, and is asked again.
fn call_a_strangers_machine(browser: &mut Browser, stranger: &Stranger) {
    let home = browser.get("/");
    let dial = |browser: &mut Browser| {
        let page = browser.submit(&home.form("code"), &[("code", &stranger.code)]);
        assert!(
            page.path.starts_with("/calls/"),
            "{} {}",
            page.path,
            page.body
        );
        page
    };
    // Nobody is there; the code itself may take a moment to be published.
    wait_for("a call that nobody can answer", || {
        let call = dial(browser).path;
        wait_for("the call to end", || {
            let page = browser.get(&call);
            page.shows("Try again").then_some(page)
        })
        .shows("Nobody can answer at that computer")
        .then_some(())
    });

    let mut person = stranger.sits_down();
    let call = dial(browser).path;
    let ringing = wait_for("the question to be on their screen", || {
        let page = browser.get(&call);
        page.shows("Ask them to press Accept").then_some(page)
    });
    let ask = person.answers(false);
    assert_eq!(ask.who, "alex", "the person sees who asks");
    assert!(
        ringing.shows(&ask.number),
        "both sides show the same number: {}",
        ringing.body
    );
    let declined = wait_for("the refusal", || {
        let page = browser.get(&call);
        page.shows("They declined").then_some(page)
    });
    assert!(!browser.get("/").body.contains("Remove this computer"));

    // Support tries again from that page; now the person accepts.
    let call = browser.submit(&declined.form("code"), &[]).path;
    person.answers(true);
    let computer = wait_for("the call to lead to the computer", || {
        let page = browser.get(&call);
        page.path.starts_with("/computers/").then_some(page.path)
    });
    let connected = |browser: &mut Browser| {
        wait_for("their computer to connect", || {
            let page = browser.get(&computer);
            page.shows("Connected").then_some(page)
        })
    };
    let page = connected(browser);
    person.sees("who is connected", |state| {
        state
            .controls
            .iter()
            .any(|control| control.who == "alex" && control.link == LinkState::Connected)
    });
    let job = browser.submit(&page.form("command"), &[("command", COMMAND)]);
    let output = browser.request(&job.outputs()[0], None);
    assert_eq!(output.body.trim(), PRINTED);

    ask_for_the_screen(browser, &computer, &mut person);

    // They end it. Support has to ask, and may not simply come back.
    let control = person
        .state
        .controls
        .iter()
        .find(|control| control.who == "alex")
        .unwrap()
        .key;
    person.says(&WindowToAgent::Disconnect { control });
    let page = wait_for("their computer to be offline", || {
        let page = browser.get(&computer);
        page.shows("Ask to connect").then_some(page)
    });
    let ask = forms(&page.body)
        .into_iter()
        .find(|form| form.action.ends_with("/call"))
        .unwrap();
    let call = browser.submit(&ask, &[]);
    assert!(call.path.starts_with("/calls/"), "{}", call.path);
    person.answers(true);
    connected(browser);

    // A call belongs to the person who made it, and can be cancelled.
    person.says(&WindowToAgent::Disconnect { control });
    person.sees("access ended", |state| {
        state.controls.iter().all(|control| control.who != "alex")
    });
    wait_for("their computer to be offline again", || {
        browser.get(&computer).shows("Ask to connect").then_some(())
    });
    let call = dial(browser).path;
    person.sees("the question", |state| state.ask.is_some());
    let page = browser.get(&call);
    let cancel = forms(&page.body)
        .into_iter()
        .find(|form| form.action.ends_with("/cancel"))
        .unwrap();
    assert_eq!(browser.submit(&cancel, &[]).path, "/");
    person.sees("the question withdrawn", |state| state.ask.is_none());
    assert_eq!(browser.get(&call).path, "/", "a cancelled call is gone");
}

/// Support would like to see the screen of a computer they may run commands
/// on. That needs the dashboard's own page, and the person there, who says
/// no: nothing is captured.
fn ask_for_the_screen(browser: &mut Browser, computer: &str, person: &mut Person) {
    let live = format!("{computer}/screen/live");
    let own = format!("http://{}", browser.address);
    for origin in [None, Some("http://127.0.0.1:9")] {
        let (head, _) = open_socket(browser, &live, origin);
        assert!(head.starts_with("HTTP/1.1 403"), "{origin:?}: {head}");
    }
    let (head, _) = open_socket(&Browser::new(browser.address), &live, Some(&own));
    assert!(!head.starts_with("HTTP/1.1 101"), "not signed in: {head}");

    let (head, mut socket) = open_socket(browser, &live, Some(&own));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    let mut said = heard(&mut socket);
    if said.starts_with("{\"asking\"") {
        person.sees("the question about the screen", |state| {
            state.screen_ask.is_some()
        });
        let ask = person.state.screen_ask.clone().unwrap();
        assert_eq!(ask.who, "alex");
        person.says(&WindowToAgent::AnswerScreen {
            request_id: ask.request_id,
            answer: ScreenAnswer::No,
        });
        said = heard(&mut socket);
        assert!(said.contains("The person said no"), "{said}");
    } else {
        // Only Windows, and only where somebody is in front of the screen.
        assert!(
            said.contains("cannot show its screen") || said.contains("Nobody is at"),
            "{said}"
        );
    }
}

/// Opens a WebSocket as a page would, and returns the answer's head.
fn open_socket(browser: &Browser, path: &str, origin: Option<&str>) -> (String, TcpStream) {
    let mut stream = TcpStream::connect(browser.address).unwrap();
    stream.set_read_timeout(Some(DEADLINE)).unwrap();
    let mut head = format!(
        "GET {path} HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n",
        browser.address
    );
    for (name, value) in &browser.cookies {
        head.push_str(&format!("Cookie: {name}={value}\r\n"));
    }
    if let Some(origin) = origin {
        head.push_str(&format!("Origin: {origin}\r\n"));
    }
    stream.write_all(format!("{head}\r\n").as_bytes()).unwrap();
    let mut answer = Vec::new();
    while !answer.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        answer.push(byte[0]);
    }
    (String::from_utf8_lossy(&answer).into_owned(), stream)
}

/// The next short text message.
fn heard(stream: &mut TcpStream) -> String {
    let mut head = [0; 2];
    stream.read_exact(&mut head).unwrap();
    assert_eq!(head[0], 0x81, "one whole text message");
    let mut length = usize::from(head[1]);
    if length == 126 {
        let mut long = [0; 2];
        stream.read_exact(&mut long).unwrap();
        length = usize::from(u16::from_be_bytes(long));
    }
    let mut text = vec![0; length];
    stream.read_exact(&mut text).unwrap();
    String::from_utf8(text).unwrap()
}

/// Connects the machine with `code`, starts a long command on it and follows
/// the output, as the job's page does. Returns that open connection.
fn leave_a_page_open(mut browser: Browser, code: &str) -> TcpStream {
    let home = browser.get("/");
    let confirm = wait_for("the second machine to ask to join", || {
        let page = browser.submit(&home.form("code"), &[("code", code)]);
        (page.status == 200 && page.path.starts_with("/connect/")).then_some(page)
    });
    let computer = browser.submit(&confirm.form("name"), &[]).path;
    let page = wait_for("the second machine to connect", || {
        let page = browser.get(&computer);
        page.shows("Connected").then_some(page)
    });
    let job = browser.submit(&page.form("command"), &[("command", LONG_COMMAND)]);
    let mut stream = browser.send(&job.outputs()[0], None);
    let mut seen = Vec::new();
    while !String::from_utf8_lossy(&seen).contains("started") {
        let mut buffer = [0; 1024];
        let read = stream.read(&mut buffer).unwrap();
        assert_ne!(read, 0, "{}", String::from_utf8_lossy(&seen));
        seen.extend_from_slice(&buffer[..read]);
    }
    stream
}

fn support(settings: &Settings, code: &str, machine: &watch::Receiver<Status>) -> Browser {
    // `spawn dashboard` gives a link on this computer that works once.
    let link = dashboard_link(settings);
    let (address, path) = split_url(&link.url);
    assert!(address.ip().is_loopback() && address.port() != 0);

    let mut stranger = Browser::new(address);
    let page = stranger.get("/");
    assert_ne!(page.status, 200, "nothing to see without a link");
    assert!(forms(&page.body).is_empty(), "{}", page.body);

    let mut browser = Browser::new(address);
    let answer = browser.request(&path, None);
    let cookie = answer.header("set-cookie").unwrap().to_owned();
    assert!(
        cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"),
        "{cookie}"
    );
    let home = browser.settle(answer);
    assert_eq!((home.path.as_str(), home.status), ("/", 200));

    let again = stranger.get(&path);
    assert_ne!(again.status, 200, "the link is used up");
    assert!(stranger.cookies.is_empty(), "and signs nobody else in");

    // A code nobody has is explained, not an error page to get lost on.
    let wrong = if code == "000 000 000" {
        "000 000 001"
    } else {
        "000 000 000"
    };
    let page = browser.submit(&home.form("code"), &[("code", wrong)]);
    assert!(page.status < 500, "{}", page.body);
    assert!(!page.path.starts_with("/connect/"), "{}", page.path);

    // The code the user reads out finds their machine.
    let confirm = wait_for("the machine to ask to join", || {
        let page = browser.submit(&home.form("code"), &[("code", code)]);
        (page.status == 200 && page.path.starts_with("/connect/")).then_some(page)
    });
    assert!(!machine.borrow().connected, "nothing joins by itself");
    let form = confirm.form("name");
    let connecting = Instant::now();
    let page = browser.submit(&form, &[("name", "ANNA'S LAPTOP")]);
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.path.starts_with("/computers/"), "{}", page.path);

    // It is online within seconds, and the page says so.
    let computer = page.path.clone();
    let page = wait_for("the machine to connect", || {
        let page = browser.get(&computer);
        page.shows("Connected").then_some(page)
    });
    let took = connecting.elapsed();
    assert!(took < Duration::from_secs(15), "connected after {took:?}");
    assert!(machine.borrow().connected);
    assert!(unescape(&page.body).contains("ANNA'S LAPTOP"));

    // Typing the code of a connected machine opens it.
    let page = browser.submit(&home.form("code"), &[("code", &code.replace(' ', ""))]);
    assert_eq!(page.path, computer);

    // Run a command from its page. The page it leads to loads what the
    // machine prints while it runs, as plain text and never as markup.
    let page = browser.submit(&page.form("command"), &[("command", COMMAND)]);
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.path.starts_with("/activity/"), "{}", page.path);
    let job = page.path.clone();
    let outputs = page.outputs();
    assert!(!outputs.is_empty(), "{}", page.body);
    let output = browser.request(&outputs[0], None);
    assert_eq!((output.status, output.body.trim()), (200, PRINTED));
    assert!(
        output
            .header("content-type")
            .is_some_and(|kind| kind.starts_with("text/plain")),
        "{output:?}"
    );
    assert_eq!(output.header("x-content-type-options"), Some("nosniff"));
    wait_for("the page to say the command finished", || {
        browser.get(&job).shows("Finished").then_some(())
    });

    // Without the session, the same addresses give nothing away.
    for path in [&computer, &job, &outputs[0]] {
        let page = stranger.get(path);
        assert_ne!(page.status, 200, "{path}");
        assert!(!page.body.contains("ANNA"), "{path}");
        assert!(!page.body.contains("from the machine"), "{path}");
    }

    // The command line sees the same machine and the same job.
    let (exit, out, err) = spawn(Some(settings), &["--json", "ls", "--online"]);
    assert_eq!(exit, 0, "{err}");
    assert!(out.contains("ANNA'S LAPTOP"), "{out}");
    let id = job.trim_start_matches("/activity/");
    let (exit, out, err) = spawn(Some(settings), &["job", "output", id]);
    assert_eq!(exit, 0, "{err}");
    assert_eq!(out.trim(), PRINTED);

    // Removing it cuts it off at once, for good.
    let page = browser.get(&computer);
    let form = forms(&page.body)
        .into_iter()
        .find(|form| form.action.ends_with("/remove"))
        .unwrap();
    let page = browser.submit(&form, &[("reason", "test finished")]);
    assert_eq!(page.status, 200, "{}", page.body);
    wait_for("the machine to be cut off", || {
        (!machine.borrow().connected).then_some(())
    });
    let (exit, out, err) = spawn(Some(settings), &["--json", "ls", "--online"]);
    assert_eq!(exit, 0, "{err}");
    assert!(!out.contains("ANNA'S LAPTOP"), "{out}");
    let page = browser.submit(&home.form("code"), &[("code", code)]);
    assert_eq!(page.status, 409, "its code no longer connects anything");
    browser
}

// ------------------------------------------------- a dashboard to photograph

/// A dashboard with made-up computers, for the website's screenshots and
/// for videos. Real agents, all on this computer; nothing touches an
/// installed Spawn. It writes a sign-in link to `target/demo/link` and runs
/// until that file is deleted (or for an hour):
///
/// ```text
/// cargo test -p spawn-orchestrator --test dashboard demo -- --ignored
/// ```
///
/// `target/demo/config` is a settings folder with only Claude's key for the
/// demo, limited as setup's is. Claude Code started with `APPDATA` (Linux:
/// `XDG_CONFIG_HOME`) set to it reaches these computers and no others.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs until target/demo/link is deleted"]
async fn demo() {
    let data = tempfile::tempdir().unwrap();
    let codes = codes::code_directory().await;
    let (settings, nodes, _service) = control(data.path(), &codes, std::future::pending()).await;
    let data_dir = data.path().to_path_buf();
    let mut machines = Vec::new();
    for _ in 0..5 {
        machines.push(waiting_machine(&settings, nodes).await);
    }
    tokio::task::spawn_blocking(move || {
        let (address, path) = split_url(&dashboard_link(&settings).url);
        let mut browser = Browser::new(address);
        let home = browser.get(&path);
        // The last one stays waiting.
        let names = ["GRACE'S LAPTOP", "FRONT DESK", "STUDIO PC", "BUILD 01"];
        for (name, (code, _)) in names.iter().zip(&machines) {
            let confirm = wait_for("the machine to ask to join", || {
                let page = browser.submit(&home.form("code"), &[("code", code)]);
                page.path.starts_with("/connect/").then_some(page)
            });
            let page = browser.submit(&confirm.form("name"), &[("name", name)]);
            let page = wait_for("the machine to connect", || {
                let page = browser.get(&page.path);
                page.shows("Connected").then_some(page)
            });
            for command in DEMO_COMMANDS {
                let job = browser.submit(&page.form("command"), &[("command", command)]);
                wait_for("the command to finish", || {
                    browser.get(&job.path).shows("Finished").then_some(())
                });
            }
        }
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/demo");
        let config = dir.join("config");
        write_claude_conf(&config, &settings, &claude_token(&data_dir));
        // The code of the machine that is still waiting, to type in.
        std::fs::write(dir.join("code"), &machines[4].0).unwrap();
        let link = dir.join("link");
        std::fs::write(&link, dashboard_link(&settings).url).unwrap();
        let end = Instant::now() + Duration::from_secs(3600);
        let mut written = Instant::now();
        while link.exists() && Instant::now() < end {
            // A link works for a minute: keep one that still does.
            if written.elapsed() > Duration::from_secs(20) {
                let fresh = dashboard_link(&settings).url;
                if link.exists() {
                    std::fs::write(&link, fresh).unwrap();
                }
                written = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let _ = std::fs::remove_dir_all(&config);
    })
    .await
    .unwrap();
}

/// A key like the one setup gives Claude: the user `claude`, a technician
/// with the role's default scopes.
fn claude_token(data: &Path) -> String {
    let data = data.display().to_string();
    let (code, out, err) = spawn(
        None,
        &[
            "admin",
            "--data-dir",
            &data,
            "--json",
            "create-token",
            "--user",
            "claude",
            "--role",
            "technician",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let issued: serde_json::Value = serde_json::from_str(&out).unwrap();
    issued["token"].as_str().unwrap().to_owned()
}

/// This computer's own screen in the dashboard, with the real capture
/// program, to try and to measure. Whoever asks may control it, and the bar
/// at the top says so. It writes a sign-in link and the page to open to
/// `target/demo/screen` and runs until that file is deleted (or for ten
/// minutes). Build the window first:
///
/// ```text
/// cargo build --release -p spawn-tray
/// cargo test -p spawn-orchestrator --test dashboard own_screen -- --ignored
/// ```
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "captures this desktop until target/demo/screen is deleted"]
async fn own_screen() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target");
    let program = target
        .join("release/spawn-tray.exe")
        .canonicalize()
        .unwrap();
    let data = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let codes = codes::code_directory().await;
    let (settings, _, _service) = control(data.path(), &codes, std::future::pending()).await;
    let stranger = strangers_machine_with(elsewhere.path(), &codes, program);
    tokio::task::spawn_blocking(move || {
        let mut person = stranger.sits_down();
        let (address, path) = split_url(&dashboard_link(&settings).url);
        let mut browser = Browser::new(address);
        let home = browser.get(&path);
        let page = browser.submit(&home.form("code"), &[("code", &stranger.code)]);
        person.answers(true);
        let computer = wait_for("the call to lead to the computer", || {
            let page = browser.get(&page.path);
            page.path.starts_with("/computers/").then_some(page.path)
        });
        let file = target.join("demo/screen");
        std::fs::create_dir_all(target.join("demo")).unwrap();
        let link = dashboard_link(&settings).url;
        std::fs::write(&file, format!("{link}\n{computer}/screen\n")).unwrap();
        let end = Instant::now() + Duration::from_secs(600);
        let mut answered = None;
        while file.exists() && Instant::now() < end {
            // A tick, so that the wait for the next state can end.
            person.says(&WindowToAgent::Reading(false));
            let next = tokio::time::timeout(
                Duration::from_millis(300),
                read_frame::<_, AgentToWindow>(&mut person.window),
            );
            // Cancelled between messages only: the agent writes them whole.
            if let Ok(Ok(Some(AgentToWindow::State(state)))) = person.runtime.block_on(next)
                && let Some(ask) = state.screen_ask
                && answered.as_ref() != Some(&ask.request_id)
            {
                answered = Some(ask.request_id.clone());
                person.says(&WindowToAgent::AnswerScreen {
                    request_id: ask.request_id,
                    answer: ScreenAnswer::Control,
                });
            }
        }
    })
    .await
    .unwrap();
}

/// Writes `claude.conf` where `spawn` looks for it when `config` is the
/// user's settings folder.
fn write_claude_conf(config: &Path, settings: &Settings, token: &str) {
    let dir = config.join(if cfg!(windows) { "Spawn" } else { "spawn" });
    std::fs::create_dir_all(&dir).unwrap();
    let text = Conf::render(
        "Claude's key for the demo. It works only while the demo runs.",
        &[
            ("url", &settings.url),
            ("fingerprint", &settings.fingerprint.to_string()),
            ("token", token),
        ],
    );
    std::fs::write(dir.join(CLAUDE_CONF), text).unwrap();
}

/// Harmless, and nothing they print is private to this computer.
const DEMO_COMMANDS: [&str; 2] = if cfg!(windows) {
    [
        "Get-Date -Format 'dddd HH:mm'",
        "Get-Service Spooler, W32Time, Dnscache, Audiosrv | Format-Table Status, Name, DisplayName",
    ]
} else {
    ["date '+%A %H:%M'", "ls -l /etc/hosts"]
};

// ------------------------------------------------------- the real Spawn window

/// The same call answered in the real Spawn window, which the icon opens
/// when the question comes. The test presses its buttons through Windows UI
/// Automation, as a screen reader would. It opens windows on this desktop,
/// so it runs only when asked:
///
/// ```text
/// cargo build -p spawn-tray
/// cargo test -p spawn-orchestrator --test dashboard the_person -- --ignored
/// ```
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "opens the Spawn window on this desktop"]
async fn the_person_answers_in_the_spawn_window() {
    let program = Path::new(env!("CARGO_BIN_EXE_spawn")).with_file_name("spawn-tray.exe");
    assert!(
        program.exists(),
        "build the window first: cargo build -p spawn-tray"
    );
    let data = tempfile::tempdir().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let codes = codes::code_directory().await;
    let (settings, nodes, service) = control(data.path(), &codes, async {
        let _ = stopped.await;
    })
    .await;
    let (code, status) = waiting_machine(&settings, nodes).await;
    let elsewhere = tempfile::tempdir().unwrap();
    let stranger = strangers_machine(elsewhere.path(), &codes);
    tokio::task::spawn_blocking(move || {
        let mut browser = support(&settings, &code, &status);
        answer_in_the_window(&mut browser, &stranger, &program);
    })
    .await
    .unwrap();
    stop.send(()).unwrap();
    let _ = tokio::time::timeout(DEADLINE, service).await;
}

#[cfg(windows)]
fn answer_in_the_window(browser: &mut Browser, stranger: &Stranger, program: &Path) {
    let channel = stranger.window.path().display().to_string();
    // Its own output would keep the test's open after the test.
    let icon = Command::new(program)
        .args(["--background", "--channel", &channel])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let _open = Opened(icon);
    let home = browser.get("/");
    let dial = |browser: &mut Browser| {
        let page = browser.submit(&home.form("code"), &[("code", &stranger.code)]);
        assert!(page.path.starts_with("/calls/"), "{}", page.path);
        page.path
    };
    // The icon counts as someone there. The code may take a moment to be
    // published.
    let call = wait_for("the call to ring", || {
        let call = dial(browser);
        wait_for("an answer to the call", || {
            let page = browser.get(&call);
            if page.shows("Ask them to press Accept") {
                Some(true)
            } else {
                page.shows("Try again").then_some(false)
            }
        })
        .then_some(call)
    });

    // The icon opened the window, which shows who asks and the number.
    wait_for("the question in the window", || {
        window(See, "Let alex connect?", 0).then_some(())
    });
    // Accept works only once the question has been readable for a moment.
    wait_for("Accept to be pressed", || {
        window(Press, "Accept", 0).then_some(())
    });
    let computer = wait_for("the call to lead to the computer", || {
        let page = browser.get(&call);
        page.path.starts_with("/computers/").then_some(page.path)
    });
    wait_for("their computer to connect", || {
        browser.get(&computer).shows("Connected").then_some(())
    });
    wait_for("the window to say who is connected", || {
        window(See, "alex is connected", 0).then_some(())
    });

    // The person ends the access in the window: the second "End access",
    // after the one for the support team that made their setup file.
    wait_for("End access to be pressed", || {
        window(Press, "End access", 1).then_some(())
    });
    wait_for("their computer to be offline", || {
        browser.get(&computer).shows("Ask to connect").then_some(())
    });
    wait_for("the window to show they are gone", || {
        (window(See, "Nobody is connected", 0) && !window(See, "alex", 0)).then_some(())
    });
}

/// The icon, and the window it opened: closed however the test ends.
#[cfg(windows)]
struct Opened(std::process::Child);

#[cfg(windows)]
impl Drop for Opened {
    fn drop(&mut self) {
        window(Close, "Spawn", 0);
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(windows)]
#[derive(Debug, Clone, Copy)]
enum Do {
    See,
    Press,
    Close,
}
#[cfg(windows)]
use Do::{Close, Press, See};

/// Does `what` to the `index`th element called `name` in a window of the
/// Spawn window's program, through Windows UI Automation. `false` if it is
/// not there (yet), or a button cannot be pressed yet.
#[cfg(windows)]
fn window(what: Do, name: &str, index: usize) -> bool {
    let name = name.replace('\'', "''");
    let action = match what {
        Do::See => "exit 0",
        Do::Press => {
            "if (-not $e.Current.IsEnabled) { exit 1 }
             $e.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke(); exit 0"
        }
        Do::Close => {
            "$e.GetCurrentPattern([Windows.Automation.WindowPattern]::Pattern).Close(); exit 0"
        }
    };
    let scope = match what {
        Do::Close => "Element",
        Do::See | Do::Press => "Descendants",
    };
    let script = format!(
        "Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
         $A = [Windows.Automation.AutomationElement]
         $ids = @(Get-Process spawn-tray -ErrorAction SilentlyContinue | ForEach-Object {{ $_.Id }})
         $named = New-Object Windows.Automation.PropertyCondition($A::NameProperty, '{name}')
         $found = @()
         $all = $A::RootElement.FindAll([Windows.Automation.TreeScope]::Children,
             [Windows.Automation.Condition]::TrueCondition)
         foreach ($w in $all) {{
           if ($ids -contains $w.Current.ProcessId) {{
             $found += @($w.FindAll([Windows.Automation.TreeScope]::{scope}, $named))
           }}
         }}
         if ($found.Count -le {index}) {{ exit 1 }}
         $e = $found[{index}]
         {action}"
    );
    Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .is_ok_and(|output| output.status.success())
}
