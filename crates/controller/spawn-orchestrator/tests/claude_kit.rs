//! What setup gives Claude Code (`spawn_orchestrator::claude`) stays in
//! step with the CLI: every command the skill names or the permissions
//! allow exists, every command meant for people is blocked, and every
//! command the CLI has is either allowed or blocked, so a new command needs
//! a decision.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{collections::BTreeSet, process::Command};

use spawn_orchestrator::claude::{self, ALLOWED, FOR_PEOPLE, SKILL};

/// Commands for people that do not exist yet (SPAWN.md §9), blocked before
/// they arrive. Any other blocked command must exist, so a typo shows.
const PLANNED_FOR_PEOPLE: &[&str] = &["approve", "deny", "revoke", "kill", "node revoke"];

/// Whether `spawn <words> --help` succeeds. Never runs `spawn` alone, which
/// would install it.
fn exists(command: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    assert!(!words.is_empty());
    Command::new(env!("CARGO_BIN_EXE_spawn"))
        .args(&words)
        .arg("--help")
        .output()
        .unwrap()
        .status
        .success()
}

/// The subcommands `spawn <words> --help` lists.
fn subcommands(words: &[&str]) -> Vec<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_spawn"))
        .args(words)
        .arg("--help")
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .skip_while(|line| !line.starts_with("Commands:"))
        .skip(1)
        .take_while(|line| !line.trim().is_empty())
        .filter_map(|line| line.split_whitespace().next().map(str::to_owned))
        .filter(|name| name != "help")
        .collect()
}

#[test]
fn allowed_commands_exist() {
    for command in ALLOWED.iter().filter(|command| **command != "help") {
        assert!(
            exists(command),
            "`spawn {command}` is allowed but does not exist"
        );
    }
}

#[test]
fn commands_for_people_are_blocked_in_every_form() {
    let deny: BTreeSet<String> =
        claude::deny_rules(std::path::Path::new("/home/alex/.config/spawn"))
            .into_iter()
            .collect();
    for command in FOR_PEOPLE {
        assert!(
            exists(command) || PLANNED_FOR_PEOPLE.contains(command),
            "`spawn {command}` does not exist: update FOR_PEOPLE"
        );
        for form in claude::forms(command) {
            assert!(deny.contains(&form), "missing deny rule {form}");
        }
        assert!(deny.contains(&format!("Bash(spawn --json {command} *)")));
    }
    for command in PLANNED_FOR_PEOPLE {
        assert!(FOR_PEOPLE.contains(command), "`{command}` is not blocked");
    }
}

#[test]
fn every_command_is_allowed_or_blocked() {
    let decided: BTreeSet<String> = ALLOWED
        .iter()
        .chain(FOR_PEOPLE)
        .map(|command| (*command).to_owned())
        .collect();
    let mut undecided = Vec::new();
    for top in subcommands(&[]) {
        let nested = subcommands(&[top.as_str()]);
        // A group such as `node` or `job` is decided as a whole or one
        // subcommand at a time.
        if nested.is_empty() || decided.contains(&top) {
            if !decided.contains(&top) {
                undecided.push(top);
            }
            continue;
        }
        for sub in nested {
            let command = format!("{top} {sub}");
            if !decided.contains(&command) {
                undecided.push(command);
            }
        }
    }
    assert!(
        undecided.is_empty(),
        "decide in spawn_orchestrator::claude whether Claude may run: {undecided:?}"
    );
}

#[test]
fn the_skill_names_only_real_commands() {
    let mut named = BTreeSet::new();
    for quoted in SKILL.split('`').skip(1).step_by(2) {
        let Some(rest) = quoted.strip_prefix("spawn ") else {
            continue;
        };
        let words: Vec<&str> = rest
            .split_whitespace()
            .filter(|word| *word != "--json")
            .take_while(|word| !word.starts_with(['-', '<', '[', '\'']))
            .collect();
        if !words.is_empty() {
            named.insert(words.join(" "));
        }
    }
    assert!(named.len() >= 8, "found only {named:?}");
    for command in named {
        assert!(
            exists(&command),
            "the skill names `spawn {command}`, which does not exist"
        );
    }
}
