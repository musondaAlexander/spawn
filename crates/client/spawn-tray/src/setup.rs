//! A setup file, as the person who opens it sees it: this program with the
//! agent appended, and either a join code (a node setup file, made by a
//! control machine) or the client mark (the public download). HUMAN-EYES PATH: it installs a
//! service with administrator rights.
//!
//! The window explains what setup does and starts it. Windows then asks for
//! permission once, and the elevated copy of this program puts the pieces
//! together as the agent's own setup file and runs that (`spawn-agent`'s
//! `setup` does the actual work), in Program Files, where only
//! administrators can change it.

use std::{
    io::{BufRead, BufReader},
    os::windows::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    sync::{Arc, Mutex, PoisonError},
};

use eframe::egui::{self, Ui, ViewportCommand};
use spawn_core::{
    bundle::Bundle,
    install::{self, Invoker, Progress},
    join, paths,
};

use crate::{
    look::{self, Kind},
    window,
};

/// How both setup programs report a failure.
const FAILED: &str = "Setup did not finish: ";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Whether this program is a setup file.
pub(crate) fn is_setup_file() -> bool {
    Bundle::read_own()
        .is_ok_and(|own| own.get(join::AGENT_ENTRY).is_some() && purpose(&own).is_some())
}

/// The entry that says what the computer is set up for, passed on to the
/// agent's setup as it is.
fn purpose(own: &Bundle) -> Option<(&'static str, &[u8])> {
    [join::BUNDLE_ENTRY, join::CLIENT_ENTRY]
        .into_iter()
        .find_map(|entry| Some((entry, own.get(entry)?)))
}

/// Shows the setup window; returns the exit code.
pub(crate) fn run() -> i32 {
    let client = Bundle::read_own()
        .is_ok_and(|own| purpose(&own).is_some_and(|(entry, _)| entry == join::CLIENT_ENTRY));
    let setup = Setup {
        client,
        ..Setup::default()
    };
    let opened = window::open("Spawn setup", |_| Ok(Box::new(setup)));
    i32::from(!opened)
}

// ---- the work, as administrator --------------------------------------------

/// Installs. Started by [`run`] through Windows' permission prompt, it
/// reports through the request's progress file; run as `install` by an
/// administrator or the system (an update over Spawn itself), it needs no
/// window. Returns the exit code.
pub(crate) fn install(request: Option<&Path>) -> i32 {
    install::with_admin_rights(&["install"], request, unpack)
}

fn unpack(_invoker: &Invoker, progress: &mut Progress) -> Result<(), String> {
    let own = Bundle::read_own().map_err(|err| err.to_string())?;
    let (Some(agent), Some(purpose)) = (own.get(join::AGENT_ENTRY), purpose(&own)) else {
        return Err("this file is not a setup file".into());
    };
    let setup = Bundle::assemble(agent, &[purpose, (join::WINDOW_ENTRY, &own.exe)]);
    let program = paths::agent_install_dir().join("spawn-agent-setup.exe");
    install::install_file(&setup, &program, true).map_err(|err| err.to_string())?;
    let result = run_agent_setup(&program, progress);
    // It holds the enrolment token.
    if std::fs::remove_file(&program).is_err() {
        progress.say(format!(
            "  warning        delete {} by hand",
            program.display()
        ));
    }
    result
}

fn run_agent_setup(program: &Path, progress: &mut Progress) -> Result<(), String> {
    let cannot = |err: std::io::Error| format!("cannot run {}: {err}", program.display());
    let mut child = Command::new(program)
        .arg("install")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(cannot)?;
    let mut failure = None;
    if let Some(output) = child.stdout.take() {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            match line.strip_prefix(FAILED) {
                Some(reason) => failure = Some(reason.to_owned()),
                None => progress.say(line),
            }
        }
    }
    let status = child.wait().map_err(cannot)?;
    match failure {
        Some(reason) => Err(reason),
        None if status.success() => Ok(()),
        None => Err(format!("the setup program ended with {status}")),
    }
}

// ---- the window -------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Start,
    Working,
    Done,
    /// What went wrong, in words for the person.
    Failed(String),
}

#[derive(Default)]
struct Setup {
    stage: Arc<Mutex<Stage>>,
    /// The public download: no support team is behind this file.
    client: bool,
}

/// Runs the installation; blocks until it is over.
fn work() -> Stage {
    let mut said = String::new();
    let result = install::current_invoker().and_then(|invoker| {
        install::run_elevated(&["install"], &invoker, &mut |text| said.push_str(text))
    });
    match result {
        Ok(0) => Stage::Done,
        Ok(_) => Stage::Failed(reason(&said)),
        Err(install::InstallError::Declined) => Stage::Failed(
            "Windows was not given permission. Press the button again and choose Yes.".into(),
        ),
        Err(err) => Stage::Failed(sentence(&err.to_string())),
    }
}

/// The reason in the elevated copy's report.
fn reason(said: &str) -> String {
    said.lines()
        .rev()
        .find_map(|line| line.strip_prefix(FAILED))
        .map_or_else(
            || "Something stopped it. Try again, or ask for a new setup file.".to_owned(),
            sentence,
        )
}

/// `cannot …` as a sentence.
fn sentence(text: &str) -> String {
    let text = text.trim().trim_end_matches('.');
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| {
        format!("{}{}.", first.to_uppercase(), letters.as_str())
    })
}

impl eframe::App for Setup {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.stage() == Stage::Done {
            // From here on it is the installed program that the person sees.
            window::start_installed(&["--background"]);
            window::start_installed(&[]);
            ctx.send_viewport_cmd(ViewportCommand::Close);
            self.set(Stage::Working);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ground = look::colours(ui).ground;
        let start = egui::Frame::new()
            .fill(ground)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.spacing_mut().item_spacing.y = 0.0;
                screen(ui, &self.stage(), self.client)
            })
            .inner;
        if start {
            self.set(Stage::Working);
            let (stage, ctx) = (Arc::clone(&self.stage), ui.ctx().clone());
            std::thread::spawn(move || {
                let end = work();
                *stage.lock().unwrap_or_else(PoisonError::into_inner) = end;
                ctx.request_repaint();
            });
        }
    }
}

impl Setup {
    fn stage(&self) -> Stage {
        self.stage
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set(&self, stage: Stage) {
        *self.stage.lock().unwrap_or_else(PoisonError::into_inner) = stage;
    }
}

/// Returns whether the person pressed the button.
fn screen(ui: &mut Ui, stage: &Stage, client: bool) -> bool {
    let mut start = false;
    look::display(ui, 150.0, |ui| {
        look::title(ui, "Spawn setup");
        look::number(ui, "Get help");
        look::text(
            ui,
            if client {
                "from someone you trust, wherever they are."
            } else {
                "from your support team, wherever they are."
            },
        );
    });
    look::body(ui, |ui| match stage {
        Stage::Start => {
            look::heading(ui, "Set up this computer");
            for words in explanation(client) {
                look::text(ui, words);
            }
            ui.add_space(10.0);
            let width = ui.available_width();
            start = look::button(ui, Kind::Main, "Set up", width, true).clicked();
            look::small(ui, "Windows will ask for permission. Choose Yes.");
        }
        Stage::Working | Stage::Done => {
            look::heading(ui, "Setting up…");
            look::text(
                ui,
                "If Windows asks for permission, choose Yes. This takes about a minute.",
            );
            ui.add_space(10.0);
            let colour = look::colours(ui).ink;
            ui.add(egui::Spinner::new().size(28.0).color(colour));
        }
        Stage::Failed(reason) => {
            look::heading(ui, "Setup did not finish");
            look::text(ui, reason);
            ui.add_space(10.0);
            let width = ui.available_width();
            start = look::button(ui, Kind::Main, "Try again", width, true).clicked();
        }
    });
    start
}

/// What the person agrees to.
fn explanation(client: bool) -> [&'static str; 2] {
    if client {
        [
            "This computer gets a code. When you need help, read it to the person who helps \
             you. Nobody can connect until you accept them.",
            "Someone you accept can open files, run programs and change settings, also while \
             you are away. You can end their access at any time.",
        ]
    } else {
        [
            "The support team that sent you this file will be able to work on this computer: \
             open files, run programs and change settings, also while you are away.",
            "You will see when they are connected, and you can end their access at any time.",
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_says_what_it_sets_the_computer_up_for() {
        let bundle = |entries: &[(&str, &[u8])]| {
            Bundle::parse(&Bundle::assemble(b"window", entries)).unwrap()
        };
        let client = bundle(&[(join::AGENT_ENTRY, b"agent"), (join::CLIENT_ENTRY, b"")]);
        assert_eq!(purpose(&client), Some((join::CLIENT_ENTRY, &b""[..])));
        // A join code wins, so a support team's file never loses its purpose.
        let both = bundle(&[(join::CLIENT_ENTRY, b""), (join::BUNDLE_ENTRY, b"code")]);
        assert_eq!(purpose(&both), Some((join::BUNDLE_ENTRY, &b"code"[..])));
        assert_eq!(purpose(&bundle(&[(join::AGENT_ENTRY, b"agent")])), None);
        assert!(explanation(true)[0].contains("until you accept"));
    }

    #[test]
    fn failures_are_told_in_a_sentence() {
        let said = "Installing…\n  program  x\n\nSetup did not finish: cannot start the service\n";
        assert_eq!(reason(said), "Cannot start the service.");
        assert!(reason("Installing…\n").contains("Try again"));
        assert_eq!(sentence("done."), "Done.");
    }
}
