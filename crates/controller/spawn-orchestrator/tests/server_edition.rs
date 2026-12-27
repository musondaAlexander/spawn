//! The server edition with the real programs: a server and a controller,
//! each a `spawn serve` of its own, and a real agent. The controller joins
//! by the server's number, waits for approval, opens the server's dashboard
//! through its own computer, runs a command on a computer that joined the
//! same way, and loses all of it when it is removed.
//!
//! Draft for the user's review (AGENT.md §3.3): "nobody works through a
//! server without approval, and removal works at once" is proposed as a
//! guard.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream, UdpSocket},
    path::Path,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use spawn_agent::{AgentConfig, Status, console};
use spawn_core::{
    codes::CodeDirectory,
    identity::{NodeIdentity, connect_code},
    ipc::Address,
    net::Relays,
};
use tokio::sync::watch;

#[path = "../../../client/spawn-agent/tests/common/codes.rs"]
mod codes;

const DEADLINE: Duration = Duration::from_secs(40);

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

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// One installation of Spawn Control: its data folder and its service.
struct Machine {
    data: tempfile::TempDir,
    service: Child,
    api: u16,
    token: String,
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = self.service.kill();
        let _ = self.service.wait();
    }
}

fn admin(data: &Path, args: &[&str]) -> (bool, serde_json::Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_spawn"))
        .args(["--json", "admin", "--data-dir"])
        .arg(data)
        .args(args)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    (
        output.status.success(),
        serde_json::from_str(text.trim()).unwrap_or_default(),
    )
}

impl Machine {
    fn start(codes: &CodeDirectory, server_mode: &str) -> Self {
        let data = tempfile::tempdir().unwrap();
        let (api, dashboard) = (free_port(), free_port());
        let nodes = UdpSocket::bind("127.0.0.1:0").unwrap();
        let quic = nodes.local_addr().unwrap().port();
        drop(nodes);
        std::fs::write(
            data.path().join("control.conf"),
            format!(
                "listen = 127.0.0.1:{api}\nquic_listen = 0.0.0.0:{quic}\n\
                 advertise = 127.0.0.1:{quic}\nrelay = disabled\ncode_directory = {codes}\n\
                 dashboard_port = {dashboard}\nserver_port = {}\nserver_mode = {server_mode}\n",
                free_port()
            ),
        )
        .unwrap();
        let service = Command::new(env!("CARGO_BIN_EXE_spawn"))
            .args(["serve", "--data-dir"])
            .arg(data.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut args = vec!["create-token", "--user", "alex", "--role", "admin"];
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
        let token = wait_for("a token", || {
            let (ok, issued) = admin(data.path(), &args);
            ok.then(|| issued["token"].as_str().unwrap().to_owned())
        });
        Self {
            data,
            service,
            api,
            token,
        }
    }

    fn admin(&self, args: &[&str]) -> (bool, serde_json::Value) {
        admin(self.data.path(), args)
    }

    /// A browser signed in to this machine's own dashboard.
    fn browser(&self) -> Browser {
        let fingerprint = wait_for("the control key", || {
            std::fs::read_to_string(self.data.path().join("orchestrator.fingerprint")).ok()
        });
        let link = wait_for("a login link", || {
            let output = Command::new(env!("CARGO_BIN_EXE_spawn"))
                .args(["--json", "dashboard", "--no-open"])
                .env("SPAWN_URL", format!("https://127.0.0.1:{}", self.api))
                .env("SPAWN_FINGERPRINT", fingerprint.trim())
                .env("SPAWN_TOKEN", &self.token)
                .output()
                .unwrap();
            let link: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
            Some(link["url"].as_str()?.to_owned())
        });
        Browser::sign_in(&link)
    }
}

struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then_some(value.trim())
        })
    }
}

/// Just enough of a browser: one host, one cookie, forms.
struct Browser {
    host: SocketAddr,
    cookie: String,
}

fn send(host: SocketAddr, named: &str, cookie: &str, request: &str, body: &str) -> Option<Answer> {
    let mut stream = TcpStream::connect(host).ok()?;
    stream.set_read_timeout(Some(DEADLINE)).unwrap();
    write!(
        stream,
        "{request} HTTP/1.1\r\nHost: {named}\r\nCookie: spawn_session={cookie}\r\n\
         Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
    .ok()?;
    let mut text = Vec::new();
    stream.read_to_end(&mut text).ok()?;
    let text = String::from_utf8_lossy(&text).into_owned();
    let (head, body) = text.split_once("\r\n\r\n")?;
    Some(Answer {
        status: head.split(' ').nth(1)?.parse().ok()?,
        head: head.to_owned(),
        body: body.to_owned(),
    })
}

fn split(url: &str) -> (SocketAddr, String) {
    let (host, path) = url
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    (host.parse().unwrap(), format!("/{path}"))
}

impl Browser {
    fn sign_in(url: &str) -> Self {
        let (host, path) = split(url);
        let request = format!("GET {path}");
        let answer = send(host, &host.to_string(), "", &request, "").unwrap();
        let cookie = answer.header("set-cookie").expect(&answer.body);
        let cookie = cookie.split(['=', ';']).nth(1).unwrap().to_owned();
        Self { host, cookie }
    }

    fn get(&self, path: &str) -> Option<Answer> {
        let named = self.host.to_string();
        send(self.host, &named, &self.cookie, &format!("GET {path}"), "")
    }

    /// Sends the form for `action` that `page` shows, with `fields` added.
    fn submit(&self, page: &str, action: &str, fields: &str) -> Answer {
        let html = self.get(page).unwrap().body;
        assert!(html.contains(&format!("action=\"{action}\"")), "{html}");
        let csrf = html.split("name=\"csrf\" value=\"").nth(1).unwrap();
        let csrf = &csrf[..csrf.find('"').unwrap()];
        let named = self.host.to_string();
        let body = format!("csrf={csrf}&{fields}");
        send(
            self.host,
            &named,
            &self.cookie,
            &format!("POST {action}"),
            &body,
        )
        .unwrap()
    }

    fn sees(&self, page: &str, words: &str) -> Answer {
        wait_for(words, || {
            let answer = self.get(page)?;
            answer.body.contains(words).then_some(answer)
        })
    }
}

/// The id of the only link to `prefix…` on a page.
fn id_after<'a>(html: &'a str, prefix: &str) -> &'a str {
    let rest = &html[html.find(prefix).expect(html) + prefix.len()..];
    &rest[..rest.find(['"', '/']).unwrap()]
}

/// A computer with the public client setup: nobody has access to it.
fn client(dir: &Path, codes: &CodeDirectory) -> (Address, String, watch::Receiver<Status>) {
    let mut config = AgentConfig::by_code(dir.join("node.key"));
    config.relays = Relays::Disabled;
    config.codes = codes.clone();
    config.backoff_max = Duration::from_millis(500);
    let name = format!("spawn-test-server-{}", std::process::id());
    let window = if cfg!(windows) {
        Address::custom(&name)
    } else {
        Address::custom(&dir.join(name).display().to_string())
    };
    config.window = Some(window.clone());
    let (identity, _) = NodeIdentity::load_or_create(&config.key_file).unwrap();
    let code = connect_code(&identity.public_key());
    let (status, seen) = watch::channel(Status::default());
    tokio::spawn(spawn_agent::run(
        config,
        Arc::new(identity),
        status,
        std::future::pending(),
    ));
    (window, code, seen)
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    target_os = "macos",
    ignore = "macOS has no 127.0.0.2, where a controller opens its server"
)]
async fn a_controller_and_a_computer_work_through_a_server_until_removed() {
    let codes = codes::code_directory().await;
    let dir = tempfile::tempdir().unwrap();
    let (window, code, _status) = client(dir.path(), &codes);
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let server = Machine::start(&codes, "on");
        let controller = Machine::start(&codes, "off");
        let (ok, shown) = server.admin(&["server-number"]);
        let number = shown["server_number"].as_str().unwrap().to_owned();
        assert!(ok && number.len() == 24, "{number}");
        assert!(!controller.admin(&["server-number"]).0, "not a server");

        // The person at the server sees its number, and no way to join one.
        let boss = server.browser();
        assert!(boss.get("/controllers").unwrap().body.contains(&number));
        assert_eq!(boss.get("/server").unwrap().status, 404);
        let alex = controller.browser();
        assert_eq!(alex.get("/controllers").unwrap().status, 404);

        // Numbers that lead nowhere join nothing.
        let wrong = alex.submit("/server", "/server/join", "number=123");
        assert_eq!(wrong.status, 422);
        let typed = "number=0000-0000-0000-0000-0000";
        alex.submit("/server", "/server/join", typed);
        alex.sees("/server", "No server has that number");

        // Joining is only asking.
        let typed = format!("number={}", number.replace(' ', "+"));
        assert_eq!(alex.submit("/server", "/server/join", &typed).status, 303);
        let page = alex.sees("/server", "Waiting for approval").body;
        assert!(!page.contains("/server/open"), "{page}");
        let (_, list) = server.admin(&["controllers"]);
        let asked = &list["controllers"][0];
        assert_eq!(asked["status"], "pending");
        assert_eq!(asked["who"], "alex");
        // Both sides show the same code to compare.
        let own_code = asked["code"].as_str().unwrap();
        assert!(page.contains(own_code), "{page}");
        let id = asked["controller_id"].as_str().unwrap().to_owned();

        // Approved, it opens the server's dashboard on its own computer.
        let approve = format!("/controllers/{id}/approve");
        assert_eq!(boss.submit("/controllers", &approve, "").status, 303);
        alex.sees("/server", "/server/open");
        let opened = alex.submit("/server", "/server/open", "");
        assert_eq!(opened.status, 303, "{}", opened.body);
        let there = opened.header("location").unwrap();
        assert!(there.starts_with("http://127.0.0.2:"), "{there}");
        let policy = opened.header("content-security-policy").unwrap();
        let (address, _) = split(there);
        assert!(policy.contains(&format!("form-action 'self' http://{address};")));
        let through = Browser::sign_in(there);
        let again = send(
            address,
            &address.to_string(),
            "",
            &format!("GET {}", split(there).1),
            "",
        );
        assert_eq!(again.unwrap().status, 401, "the code works once");

        // As a technician: no say in who joins, and not by another name.
        let home = through.get("/").unwrap();
        assert_eq!(home.status, 200, "{}", home.body);
        assert!(
            !home.body.contains("href=\"/controllers\""),
            "{}",
            home.body
        );
        assert_eq!(through.get("/controllers").unwrap().status, 403);
        let named = send(address, "evil.example:80", &through.cookie, "GET /", "");
        assert_eq!(named.unwrap().status, 403, "DNS rebinding");
        // A session of one dashboard is nothing to the other.
        let own = boss.host.to_string();
        let crossed = send(boss.host, &own, &through.cookie, "GET /", "").unwrap();
        assert_eq!(crossed.status, 401);

        // A computer joins with the same number, and also has to wait.
        let joined = runtime
            .block_on(console::join_at(&window, &number))
            .unwrap();
        assert!(joined.contains(&code), "{joined}");
        let waiting = through.sees("/", &code).body;
        assert!(!waiting.contains("href=\"/connect/"), "{waiting}");
        let page = boss.sees("/", &code).body;
        let node = id_after(&page, "href=\"/connect/").to_owned();
        let connect = format!("/connect/{node}");
        let details = "name=FRONT+DESK&owner=&device_type=laptop&purpose=support";
        let answer = boss.submit(&connect, &connect, details);
        assert_eq!(answer.status, 303, "{}", answer.body);

        // The controller runs a command on it through the server.
        let computer = format!("/computers/{node}");
        through.sees(&computer, "Processor");
        let run = format!("{computer}/run");
        let ran = through.submit(
            &computer,
            &run,
            "command=echo+through-the-server&shell=&limit=60",
        );
        assert_eq!(ran.status, 303, "{}", ran.body);
        let job = ran.header("location").unwrap().to_owned();
        through.sees(&job, "Finished");
        let output = through
            .get(&format!("{job}/output?stream=stdout&computer={node}"))
            .unwrap();
        assert!(
            output.body.contains("through-the-server"),
            "{}",
            output.body
        );
        // On record under the controller's own name, for the server's people.
        assert!(boss.get(&job).unwrap().body.contains("alex on "));

        // Nobody is removed without a reason.
        assert!(!server.admin(&["remove-controller", &id]).0);
        // Removed: its open pages stop working at once, and so does the link.
        assert!(
            server
                .admin(&["remove-controller", &id, "--reason", "left the team"])
                .0
        );
        if let Some(page) = through.get("/") {
            assert_eq!(page.status, 401, "{}", page.body);
        }
        alex.sees("/server", "The server refused this controller");
        assert!(through.get("/").is_none(), "the link is closed");
        assert_eq!(alex.submit("/server", "/server/leave", "").status, 303);
        alex.sees("/server", "Type the server");
        // Asking again changes nothing until someone on the server does.
        alex.submit("/server", "/server/join", &typed);
        alex.sees("/server", "The server refused this controller");
        assert_eq!(
            server.admin(&["controllers"]).1["controllers"][0]["status"],
            "removed"
        );
    })
    .await
    .unwrap();
}
