//! The connection to the agent on this computer: a thread that keeps the
//! latest state for the window or icon and carries the person's answers.

use std::{
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use spawn_core::{
    install,
    ipc::{self, Address},
};
use spawn_proto::{
    PublicKeyBytes, RequestId,
    ipc::{AgentToWindow, ClientKind, DeskState, IPC_VER, WindowToAgent},
    read_frame, write_frame,
};
use tokio::{sync::mpsc, time::timeout};

/// Between attempts while the agent does not answer.
const RETRY: Duration = Duration::from_secs(2);
/// How long the agent may be away (it restarts for a new code or an update)
/// before the window says that Spawn is not running.
const PATIENCE: Duration = Duration::from_secs(6);
/// Time allowed for one action as administrator.
const ACT_TIME: Duration = Duration::from_secs(15);

/// What is known about the agent.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum View {
    /// Not heard from yet, but only just started asking.
    Waiting,
    /// Its latest state, and when that came.
    State(Box<DeskState>, Instant),
    /// It does not answer.
    NotRunning,
    /// Another window or icon has taken over: this one closes.
    Replaced,
    /// The installed program is another one: start that instead. The
    /// agent's version, if it said so.
    Outdated(Option<String>),
}

/// The connection. Dropping it closes it.
pub(crate) struct Link {
    view: Arc<Mutex<View>>,
    say: mpsc::UnboundedSender<WindowToAgent>,
}

impl Link {
    /// Connects to the agent at `address` and stays connected; `changed` is
    /// called after every change of [`Link::view`].
    pub(crate) fn start(
        address: Address,
        kind: ClientKind,
        changed: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let view = Arc::new(Mutex::new(View::Waiting));
        let (say, said) = mpsc::unbounded_channel();
        let shown = Arc::clone(&view);
        std::thread::Builder::new()
            .name("agent".into())
            .spawn(move || {
                let show = move |now: View| {
                    let mut view = shown.lock().unwrap_or_else(PoisonError::into_inner);
                    if *view != now {
                        *view = now;
                        drop(view);
                        changed();
                    }
                };
                runtime.block_on(keep_connected(&address, kind, said, show));
            })?;
        Ok(Self { view, say })
    }

    /// The latest view.
    pub(crate) fn view(&self) -> View {
        self.view
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Passes on what the person did.
    pub(crate) fn say(&self, message: WindowToAgent) {
        let _ = self.say.send(message);
    }
}

/// Given to a window that starts because the agent has another version: the
/// agent's version then. If the installed window is not of that version
/// either, starting it over and over would not help.
pub(crate) const STARTED_FOR: &str = "--started-for";

fn outdated(state: &DeskState) -> bool {
    let for_version = std::env::args().skip_while(|arg| arg != STARTED_FOR).nth(1);
    other_version(&state.version, for_version.as_deref())
}

fn other_version(agent: &str, started_for: Option<&str>) -> bool {
    agent != env!("CARGO_PKG_VERSION") && started_for != Some(agent)
}

/// The arguments for starting the installed program because this one is
/// outdated.
pub(crate) fn hello_again(version: Option<&str>) -> Vec<&str> {
    version.map_or_else(Vec::new, |version| vec![STARTED_FOR, version])
}

fn hello(kind: ClientKind) -> WindowToAgent {
    WindowToAgent::Hello {
        ipc_ver: IPC_VER,
        kind,
    }
}

async fn keep_connected(
    address: &Address,
    kind: ClientKind,
    mut said: mpsc::UnboundedReceiver<WindowToAgent>,
    show: impl Fn(View),
) {
    let mut away_since = Instant::now();
    loop {
        if let Ok(stream) = ipc::connect(address).await {
            let (read, mut write) = tokio::io::split(stream);
            if write_frame(&mut write, &hello(kind)).await.is_ok() {
                // Reading may not be interrupted halfway, so it has a task.
                let (heard, mut messages) = mpsc::channel(8);
                let reader = tokio::spawn(async move {
                    let mut read = read;
                    while let Ok(Some(message)) = read_frame::<_, AgentToWindow>(&mut read).await {
                        if heard.send(message).await.is_err() {
                            return;
                        }
                    }
                });
                loop {
                    tokio::select! {
                        message = messages.recv() => match message {
                            // The agent was updated: the installed window is new too.
                            Some(AgentToWindow::State(state)) if outdated(&state) => {
                                return show(View::Outdated(Some(state.version)));
                            }
                            Some(AgentToWindow::State(state)) => {
                                show(View::State(Box::new(state), Instant::now()));
                            }
                            // The window asks for an administrator itself.
                            Some(AgentToWindow::AdminNeeded) => {}
                            Some(AgentToWindow::Replaced) => return show(View::Replaced),
                            Some(AgentToWindow::Outdated) => return show(View::Outdated(None)),
                            None => break,
                        },
                        message = said.recv() => match message {
                            Some(message) => {
                                if write_frame(&mut write, &message).await.is_err() {
                                    break;
                                }
                            }
                            // The window is gone.
                            None => return,
                        },
                    }
                }
                reader.abort();
                away_since = Instant::now();
            }
        }
        // What was said to an agent that is gone is not for the next one.
        while said.try_recv().is_ok() {}
        if away_since.elapsed() >= PATIENCE {
            show(View::NotRunning);
        }
        tokio::time::sleep(RETRY).await;
    }
}

// ---- what needs an administrator ------------------------------------------

/// Something only an administrator may do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Act {
    /// Accept this request to connect.
    Accept(RequestId),
    /// Get a new code.
    NewCode,
    /// Join the server with this number.
    JoinServer(String),
    /// Let this control machine see the screen without asking.
    AlwaysAllow(PublicKeyBytes),
}

/// Does `act` through Windows' administrator prompt, for a person who is not
/// an administrator: someone who is confirms it or types their password.
pub(crate) fn ask_administrator(act: Act) {
    let args = match act {
        // It goes on a command line, so it must be the plain id it looks like.
        Act::Accept(RequestId(id)) if id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => {
            vec!["accept".to_owned(), id]
        }
        Act::Accept(_) => return,
        Act::NewCode => vec!["new-code".to_owned()],
        Act::AlwaysAllow(key) => vec!["always-allow".to_owned(), key.to_hex()],
        Act::JoinServer(number) => match codes_digits(&number) {
            Some(digits) => vec!["join-server".to_owned(), digits],
            None => return,
        },
    };
    std::thread::spawn(move || {
        let Ok(invoker) = install::current_invoker() else {
            return;
        };
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        // Refusing the prompt changes nothing: the question stays.
        let _ = install::run_elevated(&args, &invoker, &mut |_| {});
    });
}

/// The digits of a server's number, and nothing else: they go on a command
/// line.
fn codes_digits(number: &str) -> Option<String> {
    let digits: String = number.chars().filter(char::is_ascii_digit).collect();
    (digits.len() == 20).then_some(digits)
}

/// The copy of this program that runs as administrator: tells the agent and
/// ends. Returns the exit code.
pub(crate) fn act_as_administrator(address: &Address, act: Act) -> i32 {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return 1;
    };
    let allowed = match &act {
        Act::AlwaysAllow(key) => Some(*key),
        _ => None,
    };
    let done = runtime.block_on(timeout(ACT_TIME, async {
        let mut stream = ipc::connect(address).await.ok()?;
        write_frame(&mut stream, &hello(ClientKind::Console))
            .await
            .ok()?;
        let message = match act {
            Act::Accept(request_id) => WindowToAgent::Answer {
                request_id,
                accept: true,
            },
            Act::NewCode => WindowToAgent::NewCode,
            Act::AlwaysAllow(control) => WindowToAgent::AlwaysAllow { control, on: true },
            Act::JoinServer(number) => {
                return join_server(&mut stream, number).await;
            }
        };
        write_frame(&mut stream, &message).await.ok()?;
        // Until the agent has acted on it: the state changes, or it leaves.
        loop {
            match read_frame::<_, AgentToWindow>(&mut stream).await {
                Ok(Some(AgentToWindow::State(state)))
                    if match &allowed {
                        Some(key) => state.controls.iter().any(|c| c.key == *key && c.always),
                        None => state.ask.is_none(),
                    } =>
                {
                    return Some(());
                }
                Ok(Some(AgentToWindow::State(_))) => {}
                Ok(Some(_)) => return None,
                Ok(None) | Err(_) => return Some(()),
            }
        }
    }));
    i32::from(!matches!(done, Ok(Some(()))))
}

/// Asks the agent to join, and waits until it has started to: the window
/// shows how it goes.
async fn join_server(stream: &mut impl ipc::Stream, number: String) -> Option<()> {
    let Ok(Some(AgentToWindow::State(state))) = read_frame::<_, AgentToWindow>(stream).await else {
        return None;
    };
    write_frame(stream, &WindowToAgent::JoinServer { number })
        .await
        .ok()?;
    loop {
        match read_frame::<_, AgentToWindow>(stream).await {
            Ok(Some(AgentToWindow::State(now))) if now.joining.attempt > state.joining.attempt => {
                return Some(());
            }
            Ok(Some(AgentToWindow::State(_))) => {}
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_starts_again_once_for_another_version() {
        let own = env!("CARGO_PKG_VERSION");
        assert!(!other_version(own, None));
        assert!(other_version("99.0.0", None));
        assert!(
            !other_version("99.0.0", Some("99.0.0")),
            "not over and over"
        );
        assert!(
            other_version("99.1.0", Some("99.0.0")),
            "but for the next one"
        );
        assert_eq!(hello_again(Some("9.0.0")), [STARTED_FOR, "9.0.0"]);
        assert!(hello_again(None).is_empty());
    }
}
