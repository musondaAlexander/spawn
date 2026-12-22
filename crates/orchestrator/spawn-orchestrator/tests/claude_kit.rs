//! The Claude operator kit (`claude/` at the repository root) stays in step
//! with the CLI: every command its guide names or its settings allow exists,
//! every command meant for people is blocked in both usual forms, and every
//! command the CLI has is either allowed or blocked, so a new command needs
//! a decision.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{collections::BTreeSet, path::PathBuf, process::Command};

use serde_json::Value;

/// Commands for people only. Some exist today; the rest are planned
/// (SPAWN.md §9) and blocked before they arrive.
const FOR_PEOPLE: &[&str] = &[
    "node approve",
    "node deny",
    "admin",
    "enroll-token",
    "node-installer",
    "dashboard",
    "install",
    "uninstall",
    "serve",
];
const PLANNED_FOR_PEOPLE: &[&str] = &["approve", "deny", "revoke", "kill", "node revoke"];

fn kit() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../claude")
}

fn settings() -> Value {
    let text = std::fs::read_to_string(kit().join(".claude/settings.json")).unwrap();
    serde_json::from_str(&text).expect("claude/.claude/settings.json is JSON")
}

fn rules(kind: &str) -> Vec<String> {
    settings()["permissions"][kind]
        .as_array()
        .unwrap_or_else(|| panic!("no {kind} list"))
        .iter()
        .map(|rule| rule.as_str().unwrap().to_owned())
        .collect()
}

/// The command a `Bash(spawn [--json] <command> *)` rule is about.
fn command_of(rule: &str) -> Option<String> {
    let inner = rule.strip_prefix("Bash(")?.strip_suffix(')')?;
    let rest = inner.strip_prefix("spawn ")?;
    let rest = rest.strip_prefix("--json ").unwrap_or(rest);
    Some(rest.strip_suffix(" *").unwrap_or(rest).to_owned())
}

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
fn allowed_commands_exist_and_are_not_for_people() {
    for rule in rules("allow") {
        let command = command_of(&rule).unwrap_or_else(|| panic!("unexpected rule {rule}"));
        if command != "help" {
            assert!(exists(&command), "{rule}: no such command");
        }
        for blocked in FOR_PEOPLE.iter().chain(PLANNED_FOR_PEOPLE) {
            assert!(
                command != *blocked && !blocked.starts_with(&format!("{command} ")),
                "{rule} would allow `{blocked}`"
            );
        }
    }
}

#[test]
fn commands_for_people_are_blocked_in_both_forms() {
    let deny: BTreeSet<String> = rules("deny").into_iter().collect();
    for command in FOR_PEOPLE {
        assert!(exists(command), "`spawn {command}` is gone: update the kit");
    }
    for command in FOR_PEOPLE.iter().chain(PLANNED_FOR_PEOPLE) {
        for form in [
            format!("Bash(spawn {command} *)"),
            format!("Bash(spawn --json {command} *)"),
        ] {
            assert!(deny.contains(&form), "missing deny rule {form}");
        }
    }
    // It holds Claude's token.
    assert!(
        deny.contains("Read(./.claude/settings.local.json)"),
        "Claude may read its own token file"
    );
}

#[test]
fn every_command_is_allowed_or_blocked() {
    let decided: BTreeSet<String> = rules("allow")
        .iter()
        .chain(rules("deny").iter())
        .filter_map(|rule| command_of(rule))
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
        "decide in claude/.claude/settings.json whether Claude may run: {undecided:?}"
    );
}

#[test]
fn the_guide_names_only_real_commands() {
    let guide = std::fs::read_to_string(kit().join("CLAUDE.md")).unwrap();
    let mut named = BTreeSet::new();
    for quoted in guide.split('`').skip(1).step_by(2) {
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
            "the guide names `spawn {command}`, which does not exist"
        );
    }
}
