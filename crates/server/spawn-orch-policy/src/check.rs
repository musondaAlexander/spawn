//! Decides whether a command the assistant wrote runs by itself. HUMAN-EYES
//! PATH (AGENT.md §3.3).
//!
//! Commands run, except things such as deletes and malformed commands (user
//! decision 2026-12-28). This **recognises** risky commands, it does not
//! contain them: a script or a program can delete things without a word that
//! stands here. When in doubt it holds, which costs a person one click.

use std::fmt;

use crate::read::{Language, Simple, read};

/// Why a command waits for a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// It deletes files, settings, users or other things.
    Deletes,
    /// It wipes, formats or divides disks.
    Disk,
    /// It removes programs.
    Uninstalls,
    /// It weakens the antivirus or the firewall, or stops Spawn.
    Protection,
    /// It adds a user, or gives somebody more rights.
    Accounts,
    /// It turns the computer off, or restarts it.
    TurnsOff,
    /// What it runs cannot be seen in it.
    Hidden,
    /// It does not make sense as written.
    Malformed,
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Deletes => "This command deletes something.",
            Self::Disk => "This command can erase a disk.",
            Self::Uninstalls => "This command removes a program.",
            Self::Protection => "This command changes the computer's protection or stops Spawn.",
            Self::Accounts => "This command adds a user or gives somebody more rights.",
            Self::TurnsOff => "This command turns the computer off or restarts it.",
            Self::Hidden => "This command hides what it runs.",
            Self::Malformed => "This command is not written correctly.",
        })
    }
}

/// What happens with a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// It runs by itself.
    Run,
    /// It waits until a person says so.
    Held(Why),
}

const MAX_LENGTH: usize = 8192;
const MAX_NESTED: usize = 4;

/// These delete, wherever they stand (`xargs rm`).
const DELETE: &[&str] = &[
    "rm",
    "del",
    "erase",
    "rd",
    "rmdir",
    "unlink",
    "shred",
    "srm",
    "userdel",
    "deluser",
    "groupdel",
    "delgroup",
    "clear-content",
    "clear-item",
    "clear-itemproperty",
    "clear-recyclebin",
    "clear-eventlog",
    "truncate",
    "rimraf",
];
/// These only as the command itself: they are ordinary words elsewhere.
const DELETE_COMMAND: &[&str] = &["ri", "rp", "clc", "cli"];
const DISK: &[&str] = &[
    "clear-disk",
    "initialize-disk",
    "format-volume",
    "new-partition",
    "resize-partition",
    "set-partition",
    "diskpart",
    "wipefs",
    "fdisk",
    "sfdisk",
    "gdisk",
    "sgdisk",
    "parted",
    "blkdiscard",
    "lvremove",
    "vgremove",
    "pvremove",
    "mkswap",
    "reset-physicaldisk",
];
const DISK_COMMAND: &[&str] = &["format", "mkfs"];
/// Programs that take a word for deleting or removing.
const MANAGERS: &[&str] = &[
    "apt", "apt-get", "aptitude", "dpkg", "dnf", "yum", "rpm", "zypper", "pacman", "apk", "snap",
    "flatpak", "brew", "pip", "pip3", "pipx", "npm", "winget", "choco", "scoop", "dism", "docker",
    "podman", "git", "wsl",
];
const REMOVING: &[&str] = &[
    "remove",
    "uninstall",
    "purge",
    "autoremove",
    "erase",
    "prune",
    "remove-package",
    "unregister",
    "clean",
    "rmi",
];
/// Package managers whose options for removing are letters.
const BY_LETTER: &[(&str, &[&str])] = &[
    ("pacman", &["r", "rs", "rn", "rns", "rsn"]),
    ("rpm", &["e"]),
    ("dpkg", &["r", "p"]),
];
const SHELLS: &[(&str, Language)] = &[
    ("powershell", Language::PowerShell),
    ("pwsh", Language::PowerShell),
    ("cmd", Language::Cmd),
    ("sh", Language::Posix),
    ("bash", Language::Posix),
    ("dash", Language::Posix),
    ("zsh", Language::Posix),
    ("ksh", Language::Posix),
    ("ash", Language::Posix),
    ("busybox", Language::Posix),
    ("su", Language::Posix),
    ("runuser", Language::Posix),
    ("ssh", Language::Posix),
    ("wsl", Language::Posix),
];
/// Run the command that follows them, after options of their own.
const WRAPPERS: &[&str] = &[
    "sudo",
    "doas",
    "env",
    "nohup",
    "time",
    "command",
    "builtin",
    "exec",
    "nice",
    "ionice",
    "timeout",
    "stdbuf",
    "xargs",
    "setsid",
    "start",
    "call",
    "start-process",
    "saps",
    "if",
    "then",
    "else",
    "elif",
    "do",
    "while",
    "until",
    "!",
    "busybox",
    "for",
    "forfiles",
    "watch",
];
/// Run text as code.
const EVAL: &[&str] = &["iex", "invoke-expression", "eval"];
/// Other languages, whose code given in the command is not read here.
const INTERPRETERS: &[&str] = &[
    "python", "python3", "py", "perl", "ruby", "node", "php", "mshta",
];
const GUARDS: &[&str] = &[
    "windefend",
    "wdnissvc",
    "wdfilter",
    "mpssvc",
    "securityhealthservice",
    "msmpeng",
    "defender",
    "firewalld",
    "ufw",
    "apparmor",
    "clamav",
    "auditd",
    "spawn",
];
const STOPPING: &[&str] = &[
    "stop",
    "disable",
    "mask",
    "config",
    "kill",
    "pkill",
    "killall",
    "taskkill",
    "stop-service",
    "set-service",
    "suspend-service",
    "stop-process",
    "spps",
    "sasv",
    "disable-scheduledtask",
];
const PROTECTION: &[&str] = &[
    "set-mppreference",
    "add-mppreference",
    "set-netfirewallprofile",
    "disable-netfirewallrule",
    "setenforce",
];

/// These add users, or people to groups, wherever they stand.
const ACCOUNTS: &[&str] = &[
    "new-localuser",
    "add-localgroupmember",
    "enable-localuser",
    "new-aduser",
    "add-adgroupmember",
    "add-adprincipalgroupmembership",
];
/// These only as the command itself: they also stand in logs and searches.
const ACCOUNTS_COMMAND: &[&str] = &[
    "useradd",
    "adduser",
    "newusers",
    "usermod",
    "gpasswd",
    "visudo",
    "dseditgroup",
    "sysadminctl",
];

/// These turn a computer off, wherever they stand.
const OFF: &[&str] = &[
    "shutdown",
    "reboot",
    "poweroff",
    "stop-computer",
    "restart-computer",
];
/// Words for it that `systemctl` and WMI take.
const OFF_WORDS: &[&str] = &[
    "reboot",
    "poweroff",
    "halt",
    "kexec",
    "suspend",
    "hibernate",
    "hybrid-sleep",
    "shutdown",
    "win32shutdown",
    "reboot.target",
    "poweroff.target",
    "rescue",
    "emergency",
];

/// Whether `command` runs by itself on a computer that reads `language`.
#[must_use]
pub fn check(language: Language, command: &str) -> Check {
    match held(language, command, 0) {
        Some(why) => Check::Held(why),
        None => Check::Run,
    }
}

fn held(language: Language, command: &str, nested: usize) -> Option<Why> {
    if command.trim().is_empty() || command.len() > MAX_LENGTH {
        return Some(Why::Malformed);
    }
    if command.contains(|c: char| c.is_control() && !matches!(c, '\t' | '\n' | '\r')) {
        return Some(Why::Malformed);
    }
    if command.contains(invisible) || nested > MAX_NESTED {
        return Some(Why::Hidden);
    }
    let Ok(commands) = read(language, command) else {
        return Some(Why::Malformed);
    };
    let text = command.to_lowercase();
    if [
        "delete from",
        "drop table",
        "drop database",
        "truncate table",
    ]
    .iter()
    .any(|sql| text.contains(sql))
    {
        return Some(Why::Deletes);
    }
    // Across a pipe too: `Get-Service Spawn* | Stop-Service`.
    let every: Vec<String> = commands
        .iter()
        .flat_map(|simple| &simple.words)
        .map(|word| word.to_lowercase())
        .collect();
    if every.iter().any(|w| STOPPING.contains(&base(w)))
        && every.iter().any(|w| GUARDS.iter().any(|g| w.contains(g)))
    {
        return Some(Why::Protection);
    }
    commands
        .iter()
        .find_map(|simple| simple_held(language, simple, nested))
}

/// Characters that are not seen, or that change the order of others.
fn invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// The program's name in a word: without its folder and `.exe`.
fn base(word: &str) -> &str {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    [".exe", ".com", ".cmd", ".bat"]
        .iter()
        .find_map(|end| name.strip_suffix(end))
        .unwrap_or(name)
}

/// An option without its dashes or slash, and without its value.
fn option(word: &str) -> &str {
    let word = word.trim_start_matches(['-', '/']);
    word.split([':', '=']).next().unwrap_or(word)
}

/// The words that may be the program that runs.
fn programs(language: Language, words: &[String]) -> Vec<&str> {
    let assigns = |word: &str| match language {
        Language::PowerShell => false,
        _ => word.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        }),
    };
    let mut rest = words
        .iter()
        .map(String::as_str)
        .skip_while(|word| assigns(word))
        .peekable();
    let Some(first) = rest.next() else {
        return Vec::new();
    };
    // `$x = command`
    if language == Language::PowerShell && first.starts_with('$') && rest.peek() == Some(&"=") {
        return rest.nth(1).into_iter().collect();
    }
    let mut found = vec![first];
    if WRAPPERS.contains(&base(first)) {
        found.extend(rest);
    }
    found
}

/// The name is put together from variables, except for a folder at its start
/// (`$HOME/bin/tool`, `%ProgramFiles%\tool`).
fn made_up(language: Language, word: &str) -> bool {
    let sign = if language == Language::Cmd { '%' } else { '$' };
    let after = match word.strip_prefix(sign) {
        Some(rest) => rest.find(['/', '\\']).map_or(word, |at| &rest[at..]),
        None => word,
    };
    after.contains(sign) || word.contains("$(") || (language == Language::Cmd && word.contains('!'))
}

fn simple_held(language: Language, simple: &Simple, nested: usize) -> Option<Why> {
    let words: Vec<String> = simple.words.iter().map(|w| w.to_lowercase()).collect();
    let programs = programs(language, &words);
    let first = *programs.first()?;
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&base(w)));
    let runs = |list: &[&str]| programs.iter().any(|w| list.contains(&base(w)));
    let asks = |list: &[&str]| words[1..].iter().any(|w| list.contains(&option(w)));
    let method = |name: &str| {
        words
            .iter()
            .any(|w| w.ends_with(&format!(".{name}")) || w.ends_with(&format!("::{name}")))
    };

    // cmd reads `del/q` and `rd\folder` as a command and what it is given.
    if language == Language::Cmd {
        for word in &programs {
            let word = word.trim_start_matches('@');
            let end = word.find(|c: char| !c.is_alphanumeric());
            if ["del", "erase", "rd", "rmdir"].contains(&&word[..end.unwrap_or(word.len())]) {
                return Some(Why::Deletes);
            }
        }
    }

    if has(DISK)
        || runs(DISK_COMMAND)
        || programs.iter().any(|w| base(w).starts_with("mkfs."))
        || (runs(&["dd"]) && words.iter().any(|w| w.starts_with("of=")))
        || (runs(&["cipher"]) && asks(&["w"]))
    {
        return Some(Why::Disk);
    }
    if has(DELETE)
        || runs(DELETE_COMMAND)
        || words.iter().any(|w| w.starts_with("remove-"))
        || words
            .iter()
            .any(|w| option(w) == "delete" || option(w).starts_with("delete-"))
        || method("delete")
        || (runs(&["robocopy"]) && asks(&["mir", "purge", "move", "mov"]))
        || (runs(&["wevtutil"]) && asks(&["cl", "clear-log"]))
        || (runs(&["crontab"]) && asks(&["r"]))
    {
        return Some(Why::Deletes);
    }
    if words.iter().any(|w| w.starts_with("uninstall-"))
        || programs.iter().any(|w| base(w).starts_with("unins"))
        || method("uninstall")
        || (runs(MANAGERS) && asks(REMOVING))
        || BY_LETTER
            .iter()
            .any(|(manager, letters)| runs(&[*manager]) && asks(letters))
        || (language == Language::PowerShell && words[1..].iter().any(|w| w == "uninstall"))
        || (runs(&["msiexec"])
            && words
                .iter()
                .any(|w| w.starts_with("/x") || w.starts_with("-x") || option(w) == "uninstall"))
    {
        return Some(Why::Uninstalls);
    }
    if has(ACCOUNTS)
        || runs(ACCOUNTS_COMMAND)
        || (runs(&["net", "net1"])
            && asks(&["user", "group", "localgroup"])
            && asks(&["add", "active"]))
        || (runs(&["dscl"]) && asks(&["create", "append"]))
        || (first != "cat" && words.iter().any(|w| w.starts_with("/etc/sudoers")))
    {
        return Some(Why::Accounts);
    }
    if (has(OFF) && base(first) != "last")
        || runs(&["halt"])
        || (runs(&["systemctl", "wmic", "invoke-cimmethod", "invoke-wmimethod"]) && asks(OFF_WORDS))
        || (runs(&["init", "telinit"]) && asks(&["0", "6"]))
        || method("reboot")
        || method("shutdown")
        || method("win32shutdown")
    {
        return Some(Why::TurnsOff);
    }
    if has(PROTECTION)
        || (runs(&["ufw"]) && asks(&["disable", "reset"]))
        || (runs(&["netsh"]) && asks(&["advfirewall", "firewall"]) && asks(&["off", "reset"]))
        || (runs(&["iptables", "ip6tables", "nft"]) && asks(&["f", "flush"]))
    {
        return Some(Why::Protection);
    }
    hidden(language, simple, &words, &programs, first, nested)
}

fn hidden(
    language: Language,
    simple: &Simple,
    words: &[String],
    programs: &[&str],
    first: &str,
    nested: usize,
) -> Option<Why> {
    let any = |list: &[&str]| words.iter().any(|w| list.contains(&base(w)));
    let part = |text: &str| words.iter().any(|w| w.contains(text));
    // `-c`, `-ne`, `--eval`, or `-` for what it is fed.
    let code = |w: &String| {
        w == "-"
            || w.starts_with("--eval")
            || w.strip_prefix('-').is_some_and(|letters| {
                letters.chars().all(|c| c.is_ascii_alphabetic())
                    && letters.contains(['c', 'e', 'r', 'p'])
            })
    };
    if any(EVAL)
        || (simple.fed && matches!(first, "." | "source"))
        || part("frombase64string")
        || part("[scriptblock]::create")
        || part("invokescript")
        || (any(&["base64", "certutil", "openssl"])
            && words
                .iter()
                .any(|w| ["d", "decode", "decodehex"].contains(&option(w))))
        || (programs.iter().any(|w| {
            INTERPRETERS
                .iter()
                .any(|i| base(w).trim_end_matches(|c: char| c.is_ascii_digit() || c == '.') == *i)
        }) && (simple.fed || words.iter().any(code)))
    {
        return Some(Why::Hidden);
    }
    let unclear = match language {
        // `$x` alone is a value; `& $x` and `. $x` run it.
        Language::PowerShell if simple.called => made_up(language, first),
        Language::PowerShell => first == "." && words.get(1).is_some_and(|w| made_up(language, w)),
        Language::Cmd => made_up(language, first),
        // `$'\x72m'` and `{rm,x}` are written out by the shell.
        Language::Posix => {
            made_up(language, first) || (first.starts_with('{') && first.contains(','))
        }
    };
    if unclear {
        return Some(Why::Hidden);
    }

    // What a shell is given is a command too.
    let (at, shell) = words.iter().enumerate().find_map(|(at, word)| {
        let (_, shell) = SHELLS.iter().find(|(name, _)| *name == base(word))?;
        Some((at, *shell))
    })?;
    if simple.fed && programs.contains(&words[at].as_str()) {
        return Some(Why::Hidden);
    }
    let given = &simple.words[at + 1..];
    if shell == Language::PowerShell
        && given.iter().any(|word| {
            word.split_whitespace().any(|word| {
                let word = word.to_lowercase();
                word.strip_prefix(['-', '/']).is_some_and(|w| {
                    !w.is_empty() && (w == "ec" || "encodedcommand".starts_with(w))
                })
            })
        })
    {
        return Some(Why::Hidden);
    }
    given
        .iter()
        .map(|word| after_options(word))
        .filter(|word| !word.is_empty())
        .find_map(|word| held(shell, word, nested + 1))
}

/// `/c del x`, given as one word, without the options at its start.
fn after_options(word: &str) -> &str {
    let mut rest = word.trim();
    loop {
        let (first, more) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        if !(first.starts_with('-') || (first.starts_with('/') && first.len() == 2)) {
            return rest;
        }
        rest = more.trim_start();
    }
}
