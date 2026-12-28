//! What may reach a computer. HUMAN-EYES PATH (AGENT.md §3.3).

use spawn_orch_policy::{Check, Language, Why, check};

/// A computer the person can reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Computer {
    /// Its id (`n_…`).
    pub node_id: String,
    /// Its name.
    pub name: String,
    /// Its short name.
    pub alias: String,
    /// Its system, `windows` or `linux`.
    pub os: String,
    /// Connected now.
    pub online: bool,
}

impl Computer {
    /// What its own shell reads.
    fn language(&self) -> Language {
        if self.os == "windows" {
            Language::PowerShell
        } else {
            Language::Posix
        }
    }

    /// Whether `name` names it, in full.
    pub(crate) fn is_called(&self, name: &str) -> bool {
        let name = name.trim().to_lowercase();
        [&self.node_id, &self.name, &self.alias]
            .iter()
            .any(|own| own.to_lowercase() == name)
    }
}

/// A command that may run. Only this module makes one: after the check, or
/// after a person said so. [`crate::Hands::run`] takes nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cleared {
    computer: Computer,
    command: String,
    held: Option<Why>,
}

impl Cleared {
    /// Clears a command that runs by itself; otherwise says why not.
    pub(crate) fn by_check(computer: &Computer, command: &str) -> Result<Self, Why> {
        match check(computer.language(), command) {
            Check::Run => Ok(Self {
                computer: computer.clone(),
                command: command.to_owned(),
                held: None,
            }),
            Check::Held(why) => Err(why),
        }
    }

    /// Clears a command that was held for `why`: a person pressed *Run*.
    pub(crate) fn by_person(computer: &Computer, command: &str, why: Why) -> Self {
        Self {
            computer: computer.clone(),
            command: command.to_owned(),
            held: Some(why),
        }
    }

    /// Where it runs.
    #[must_use]
    pub fn computer(&self) -> &Computer {
        &self.computer
    }

    /// The command line, for the computer's own shell.
    #[must_use]
    pub fn command(&self) -> &str {
        &self.command
    }

    /// Why it was held, if a person had to clear it.
    #[must_use]
    pub fn held(&self) -> Option<Why> {
        self.held
    }
}
