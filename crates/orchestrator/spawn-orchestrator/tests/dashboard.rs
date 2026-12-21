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
    identity::{NodeIdentity, connect_code},
    join,
};
use spawn_orch_relay::{EnrollToken, Relays};
use spawn_orchestrator::server::{self, ServeConfig};
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
};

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

/// Starts the control service; `dashboard` is its dashboard address.
async fn control(
    data: &Path,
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
        Some(nodes),
        vec![nodes.to_string()],
        Some(Relays::Disabled),
    )
    .unwrap();
    config.dashboard = Some(SocketAddr::from(([127, 0, 0, 1], 0)));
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
    let (settings, nodes, service) = control(data.path(), async {
        let _ = stopped.await;
    })
    .await;
    let (code, status) = waiting_machine(&settings, nodes).await;
    let (other_code, _other_status) = waiting_machine(&settings, nodes).await;
    let open_page = tokio::task::spawn_blocking(move || {
        let browser = support(&settings, &code, &status);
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
