//! Files between the dashboard and a computer, end to end: the real control
//! service, the real `spawn` program and a real agent, driven over HTTP as
//! the page's script does it.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{
    fmt::Write as _,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

use spawn_agent::{AgentConfig, Status};
use spawn_cli::Settings;
use spawn_core::{identity::NodeIdentity, join};
use spawn_orch_relay::{EnrollToken, Relays};
use spawn_orchestrator::server::{self, ServeConfig};
use tokio::sync::watch;

#[path = "../../../client/spawn-agent/tests/common/codes.rs"]
mod codes;

const DEADLINE: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------- browser

struct Answer {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Answer {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

struct Browser {
    address: SocketAddr,
    cookie: String,
    csrf: String,
    computer: String,
}

/// What a request to send a file has besides the file.
struct Post<'a> {
    query: String,
    csrf: Option<&'a str>,
    origin: Option<String>,
    size: usize,
}

impl Browser {
    /// Signs in with a link for this computer.
    fn sign_in(settings: &Settings) -> Self {
        let (code, out, err) = spawn(Some(settings), &["--json", "dashboard", "--no-open"]);
        assert_eq!(code, 0, "{out}{err}");
        let link: serde_json::Value = serde_json::from_str(&out).unwrap();
        let url = link["url"].as_str().unwrap();
        let (address, path) = url
            .strip_prefix("http://")
            .unwrap()
            .split_once('/')
            .unwrap();
        let mut browser = Self {
            address: address.parse().unwrap(),
            cookie: String::new(),
            csrf: String::new(),
            computer: String::new(),
        };
        let answer = browser.get(&format!("/{path}"));
        let cookie = answer.header("set-cookie").unwrap();
        browser.cookie = cookie.split(';').next().unwrap().to_owned();
        browser
    }

    fn open(&self) -> TcpStream {
        let stream = TcpStream::connect(self.address).unwrap();
        stream.set_read_timeout(Some(DEADLINE)).unwrap();
        stream
    }

    fn get(&self, path: &str) -> Answer {
        let mut stream = self.open();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: {}\r\nCookie: {}\r\nConnection: close\r\n\r\n",
            self.address, self.cookie
        )
        .unwrap();
        answer(&mut stream)
    }

    /// The page of a folder, or of the shared one.
    fn folder(&self, folder: Option<&Path>) -> Answer {
        let query = folder.map_or_else(String::new, |folder| {
            format!("?folder={}", percent(folder.to_str().unwrap()))
        });
        self.get(&format!("{}/files{query}", self.computer))
    }

    fn fetch(&self, path: &Path) -> Answer {
        let path = percent(path.to_str().unwrap());
        self.get(&format!("{}/files/fetch?path={path}", self.computer))
    }

    /// A request as the page's script makes it.
    fn post(&self, folder: Option<&Path>, name: &str, size: usize) -> Post<'_> {
        let folder = folder.map_or_else(String::new, |folder| percent(folder.to_str().unwrap()));
        Post {
            query: format!("folder={folder}&name={}", percent(name)),
            csrf: Some(&self.csrf),
            origin: Some(format!("http://{}", self.address)),
            size,
        }
    }

    fn start(&self, post: &Post<'_>) -> TcpStream {
        let mut stream = self.open();
        let mut head = format!(
            "POST {}/files/send?{} HTTP/1.1\r\nHost: {}\r\nCookie: {}\r\nConnection: close\r\n\
             Content-Type: application/octet-stream\r\nContent-Length: {}\r\n",
            self.computer, post.query, self.address, self.cookie, post.size
        );
        if let Some(csrf) = post.csrf {
            let _ = write!(head, "X-Spawn-Csrf: {csrf}\r\n");
        }
        if let Some(origin) = &post.origin {
            let _ = write!(head, "Origin: {origin}\r\n");
        }
        stream.write_all(format!("{head}\r\n").as_bytes()).unwrap();
        stream
    }

    fn send(&self, folder: Option<&Path>, name: &str, bytes: &[u8]) -> Answer {
        let mut stream = self.start(&self.post(folder, name, bytes.len()));
        stream.write_all(bytes).unwrap();
        answer(&mut stream)
    }
}

/// Reads a whole answer. One that is cut off keeps what came.
fn answer(stream: &mut TcpStream) -> Answer {
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n");
    let end = end.unwrap_or_else(|| panic!("no answer: {}", String::from_utf8_lossy(&raw)));
    let head = String::from_utf8_lossy(&raw[..end]).into_owned();
    Answer {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        head,
        body: raw.split_off(end + 4),
    }
}

fn percent(text: &str) -> String {
    text.bytes().fold(String::new(), |mut out, b| {
        let _ = write!(out, "%{b:02X}");
        out
    })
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

fn token(data: &Path, user: &str, role: &str, scopes: &[&str]) -> String {
    let data = data.display().to_string();
    let mut args = vec!["admin", "--data-dir", &data, "--json", "create-token"];
    args.extend(["--user", user, "--role", role]);
    args.extend(scopes.iter().flat_map(|scope| ["--scope", scope]));
    let (code, out, err) = spawn(None, &args);
    assert_eq!(code, 0, "{err}");
    let issued: serde_json::Value = serde_json::from_str(&out).unwrap();
    issued["token"].as_str().unwrap().to_owned()
}

/// A control service and one computer with access, whose folders are in
/// `dir`: `node` is Spawn's own, `shared` the shared one.
async fn office(dir: &Path) -> Settings {
    let codes = codes::code_directory().await;
    let listen = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let nodes = UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let data = dir.join("control");
    let mut config = ServeConfig::resolve(
        Some(data.clone()),
        Some(listen),
        Some(nodes),
        vec![nodes.to_string()],
        Some(Relays::Disabled),
    )
    .unwrap();
    config.dashboard = Some(SocketAddr::from(([127, 0, 0, 1], 0)));
    config.codes = codes;
    tokio::spawn(server::serve(config, std::future::pending()));
    let (settings, created) = tokio::task::spawn_blocking(move || {
        let fingerprint = wait_for("the control key", || {
            let text = std::fs::read_to_string(data.join("orchestrator.fingerprint"));
            text.ok()?.trim().parse().ok()
        });
        let settings = Settings {
            url: format!("https://{listen}"),
            fingerprint,
            token: token(
                &data,
                "alex",
                "admin",
                &["node:read", "node:enroll", "node:approve", "node:exec"],
            ),
        };
        wait_for("the API", || {
            (spawn(Some(&settings), &["whoami"]).0 == 0).then_some(())
        });
        // Known by name already, so it needs no approval.
        let args = [
            "--json",
            "enroll-token",
            "--name",
            "FRONT DESK",
            "--device-type",
            "laptop",
            "--purpose",
            "support",
        ];
        let (code, out, err) = spawn(Some(&settings), &args);
        assert_eq!(code, 0, "{out}{err}");
        let created: serde_json::Value = serde_json::from_str(&out).unwrap();
        (settings, created)
    })
    .await
    .unwrap();

    let node = dir.join("node");
    std::fs::create_dir(&node).unwrap();
    let key = join::parse_key(created["join"]["key"].as_str().unwrap()).unwrap();
    let mut agent = AgentConfig::new(key, nodes.to_string(), node.join("node.key"));
    agent.relays = Relays::Disabled;
    agent.enroll_token = Some(EnrollToken::new(
        created["token"].as_str().unwrap().to_owned(),
    ));
    agent.shared_files = dir.join("shared");
    let (identity, _) = NodeIdentity::load_or_create(&agent.key_file).unwrap();
    let (status, _) = watch::channel(Status::default());
    let run = spawn_agent::run(agent, Arc::new(identity), status, std::future::pending());
    tokio::spawn(run);
    settings
}

/// Signs in and opens the only computer's files.
fn at_the_files_page(settings: &Settings) -> Browser {
    let mut browser = Browser::sign_in(settings);
    browser.computer = wait_for("the computer", || {
        let page = browser.get("/").text();
        let (_, rest) = page.split_once("href=\"/computers/n_")?;
        Some(format!("/computers/n_{}", rest.split('"').next()?))
    });
    let page = wait_for("its files", || {
        let page = browser.folder(None);
        (page.status == 200).then(|| page.text())
    });
    let (_, rest) = page.split_once("data-csrf=\"").unwrap();
    browser.csrf = rest.split('"').next().unwrap().to_owned();
    browser
}

/// The audit rows about files: action, and detail.
async fn audited(data: &Path) -> Vec<(String, serde_json::Value)> {
    let file = std::fs::read_dir(data)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "db"))
        .unwrap();
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(file)
        .read_only(true);
    let pool = sqlx::SqlitePool::connect_with(options).await.unwrap();
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT actor, action, detail FROM audit WHERE action LIKE 'file.%' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    rows.into_iter()
        .map(|(actor, action, detail)| {
            assert!(actor.starts_with("u_"), "{actor}");
            (action, serde_json::from_str(&detail).unwrap())
        })
        .collect()
}

/// Bytes that do not repeat in step with any buffer.
fn pattern(size: usize) -> Vec<u8> {
    (0..size)
        .map(|i| u8::try_from(i * 7 % 251).unwrap())
        .collect()
}

fn leftovers(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).unwrap();
    let paths = entries.map(|entry| entry.unwrap().path());
    paths
        .filter(|path| path.to_string_lossy().contains("spawn-part"))
        .collect()
}

// ---------------------------------------------------------------- the flow

#[tokio::test(flavor = "multi_thread")]
async fn files_go_both_ways_and_nothing_else_gets_in() {
    let dir = tempfile::tempdir().unwrap();
    // Short names (RUNNER~1) are not what the computer lists.
    let root = dunce(dir.path());
    let settings = office(&root).await;
    let (at, data) = (root.clone(), root.join("control"));
    tokio::task::spawn_blocking(move || {
        let browser = at_the_files_page(&settings);
        there_and_back(&browser, &at);
        only_the_page_can_send(&browser, &at);
        what_is_closed(&browser, &at);
        cut_off(&browser, &at);
        claude_moves_no_files(&settings, &at, &browser.computer);
    })
    .await
    .unwrap();
    let rows = audited(&data).await;
    let text = format!("{rows:?}");
    assert!(
        !text.contains("claude.txt"),
        "refused before it is written down"
    );
    let of = |action: &'static str| rows.iter().filter(move |row| row.0 == action);
    assert!(of("file.list").count() >= 2 && of("file.fetch").count() >= 1);
    let whole = of("file.end").find(|row| row.1["what"] == "send" && row.1["whole"] == true);
    let detail = &whole.unwrap().1;
    assert_eq!(detail["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(detail["size"], detail["moved"]);
    let cut = of("file.end").any(|row| row.1["whole"] == false && row.1["path"] == "cut.bin");
    assert!(cut, "a file that was cut off is written down too: {rows:?}");
}

/// The real path, without the `\\?\` that Windows puts before it.
fn dunce(path: &Path) -> PathBuf {
    let real = std::fs::canonicalize(path).unwrap();
    let text = real.to_str().unwrap();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text))
}

fn there_and_back(browser: &Browser, root: &Path) {
    let shared = root.join("shared");
    // More than any buffer on the way, and not a multiple of one.
    let big = pattern(20 * 1024 * 1024 + 17);
    let sent = browser.send(None, "Über uns/plan <1>.bin", &big);
    if cfg!(windows) {
        assert_eq!(sent.status, 409, "not a name on Windows: {}", sent.text());
    }
    let sent = browser.send(None, "Über uns/plan 1.bin", &big);
    assert_eq!(sent.status, 200, "{}", sent.text());
    let saved = shared.join("Über uns").join("plan 1.bin");
    let said: serde_json::Value = serde_json::from_str(&sent.text()).unwrap();
    assert_eq!(said["path"], saved.to_str().unwrap());
    assert!(
        std::fs::read(&saved).unwrap() == big,
        "it arrived as it was"
    );

    let fetched = browser.fetch(&saved);
    assert_eq!(fetched.status, 200);
    assert_eq!(
        fetched.header("content-length").unwrap(),
        big.len().to_string()
    );
    assert!(fetched.body == big, "and came back as it was");
    let kind = fetched.header("content-disposition").unwrap();
    assert!(kind.starts_with("attachment;"), "{kind}");

    // The same name again, an empty file, and into another folder.
    let docs = root.join("docs & <b>");
    let (name, text) = ("a.txt", b"first".as_slice());
    if cfg!(windows) {
        std::fs::create_dir(root.join("docs & b")).unwrap();
    } else {
        std::fs::create_dir(&docs).unwrap();
    }
    let docs = if cfg!(windows) {
        root.join("docs & b")
    } else {
        docs
    };
    for (bytes, expected) in [(text, "a.txt"), (b"", "a (1).txt")] {
        assert_eq!(browser.send(Some(&docs), name, bytes).status, 200);
        assert_eq!(std::fs::read(docs.join(expected)).unwrap(), bytes);
    }
    assert_eq!(
        std::fs::read(docs.join(name)).unwrap(),
        text,
        "not replaced"
    );
    assert!(browser.fetch(&docs.join("a (1).txt")).body.is_empty());
    let page = browser.folder(Some(&docs));
    assert!(page.text().contains("a (1).txt") && page.text().contains("5 bytes"));
    assert!(!page.text().contains("docs & "), "names are escaped");
}

fn only_the_page_can_send(browser: &Browser, root: &Path) {
    let refused = |post: &Post<'_>| {
        let mut stream = browser.start(post);
        stream.write_all(b"evil").unwrap();
        answer(&mut stream).status
    };
    let mut post = browser.post(None, "evil.txt", 4);
    post.csrf = None;
    assert_eq!(refused(&post), 403, "without the page's value");
    post.csrf = Some("0000000000000000000000000000000000000000000000000000000000000000");
    assert_eq!(refused(&post), 403, "with a wrong one");
    post.csrf = Some(&browser.csrf);
    post.origin = Some("http://127.0.0.1:9".into());
    assert_eq!(refused(&post), 403, "from another site");

    let stranger = Browser {
        address: browser.address,
        cookie: String::new(),
        csrf: browser.csrf.clone(),
        computer: browser.computer.clone(),
    };
    let file = root.join("shared/Über uns/plan 1.bin");
    assert_ne!(stranger.fetch(&file).status, 200, "not signed in");
    assert_ne!(stranger.send(None, "evil.txt", b"evil").status, 200);
    assert!(!root.join("shared/evil.txt").exists());
}

fn what_is_closed(browser: &Browser, root: &Path) {
    let node = root.join("node");
    for folder in [&node, &root.join("control")] {
        // The control machine's folder is closed only where it is installed;
        // here it is an ordinary folder beside.
        if *folder == node {
            let page = browser.folder(Some(folder));
            assert_eq!(page.status, 409);
            assert!(page.text().contains("this folder is closed"));
        }
    }
    let key = browser.fetch(&node.join("node.key"));
    assert_eq!(key.status, 409);
    let planted = browser.send(Some(root), "node/controls/x.conf", b"key = 1");
    assert_eq!(planted.status, 409, "{}", planted.text());
    assert!(planted.text().contains("keeps its own keys"));
    assert!(!node.join("controls").join("x.conf").exists());
    for name in ["../up.txt", "a/../../up.txt", "", "/etc/x"] {
        let sent = browser.send(None, name, b"x");
        assert!([409, 422].contains(&sent.status), "{name}: {}", sent.status);
    }
    assert!(!root.join("up.txt").exists());
    assert_eq!(browser.fetch(&root.join("nothing.txt")).status, 409);
}

/// The browser goes away in the middle: nothing half stays behind.
fn cut_off(browser: &Browser, root: &Path) {
    let shared = root.join("shared");
    let mut stream = browser.start(&browser.post(None, "cut.bin", 50_000_000));
    stream.write_all(&pattern(3_000_000)).unwrap();
    wait_for("the file to start arriving", || {
        (!leftovers(&shared).is_empty()).then_some(())
    });
    drop(stream);
    wait_for("the rest of it to be deleted", || {
        leftovers(&shared).is_empty().then_some(())
    });
    assert!(!shared.join("cut.bin").exists());
}

/// Claude's key runs commands, where the policy sees them, and nothing here.
fn claude_moves_no_files(settings: &Settings, root: &Path, computer: &str) {
    let claude = Settings {
        token: token(&root.join("control"), "claude", "technician", &[]),
        ..settings.clone()
    };
    let mut browser = Browser::sign_in(&claude);
    computer.clone_into(&mut browser.computer);
    let page = browser.get(computer);
    assert_eq!(page.status, 200);
    assert!(!page.text().contains(&format!("{computer}/files")));
    assert_eq!(browser.folder(None).status, 403);
    assert_eq!(browser.fetch(&root.join("shared/a.txt")).status, 403);
    let text = page.text();
    let (_, rest) = text.split_once("name=\"csrf\" value=\"").unwrap();
    browser.csrf = rest.split('"').next().unwrap().to_owned();
    assert_eq!(browser.send(None, "claude.txt", b"x").status, 403);
    assert!(!root.join("shared/claude.txt").exists());
}

// ---------------------------------------------------------------- to try it

/// A computer to try the Files page on. It writes a sign-in link and the
/// computer's page to `target/demo/files` and runs until that file is
/// deleted, or for five minutes:
///
/// ```text
/// cargo test --release -p spawn-orchestrator --test files demo -- --ignored
/// ```
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs until target/demo/files is deleted"]
async fn demo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce(dir.path());
    let settings = office(&root).await;
    let docs = root.join("Invoices 2026");
    std::fs::create_dir_all(docs.join("Archive")).unwrap();
    for (name, size) in [
        ("October.pdf", 184_320),
        ("November.pdf", 2_411_724),
        ("notes.txt", 812),
    ] {
        std::fs::write(docs.join(name), pattern(size)).unwrap();
    }
    tokio::task::spawn_blocking(move || {
        let browser = at_the_files_page(&settings);
        let (_, out, _) = spawn(Some(&settings), &["--json", "dashboard", "--no-open"]);
        let link: serde_json::Value = serde_json::from_str(&out).unwrap();
        let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/demo");
        std::fs::create_dir_all(&demo).unwrap();
        let file = demo.join("files");
        let url = link["url"].as_str().unwrap();
        let words = format!("{url}\n{}\n{}\n", browser.computer, root.display());
        std::fs::write(&file, words).unwrap();
        let end = Instant::now() + Duration::from_secs(300);
        while file.exists() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(200));
        }
        let _ = std::fs::remove_file(&file);
    })
    .await
    .unwrap();
}
