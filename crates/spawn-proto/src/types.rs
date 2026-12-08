//! Small value types shared by protocol messages. Enums are append-only.

use serde::{Deserialize, Serialize};

/// Operating system family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Os {
    /// Microsoft Windows.
    Windows,
    /// Linux.
    Linux,
    /// Apple macOS.
    Macos,
    /// Anything else.
    Other,
}

impl Os {
    /// Lower-case name (`windows`, `linux`, `macos`, `other`), as stored
    /// by the registry and used for the automatic `os` tag.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Macos => "macos",
            Self::Other => "other",
        }
    }

    /// The OS this binary was built for.
    #[must_use]
    pub fn current() -> Self {
        match std::env::consts::OS {
            "windows" => Self::Windows,
            "linux" => Self::Linux,
            "macos" => Self::Macos,
            _ => Self::Other,
        }
    }
}

/// CPU architecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Arch {
    /// x86-64.
    X86_64,
    /// 64-bit ARM.
    Aarch64,
    /// 32-bit ARM (boards).
    Arm,
    /// Anything else.
    Other,
}

impl Arch {
    /// Lower-case name (`x86_64`, `aarch64`, `arm`, `other`), as stored by
    /// the registry and used for the automatic `arch` tag.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
            Self::Arm => "arm",
            Self::Other => "other",
        }
    }

    /// The architecture this binary was built for.
    #[must_use]
    pub fn current() -> Self {
        match std::env::consts::ARCH {
            "x86_64" => Self::X86_64,
            "aarch64" => Self::Aarch64,
            "arm" => Self::Arm,
            _ => Self::Other,
        }
    }
}

/// Shell used to run an `Exec` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Shell {
    /// The node's default: `sh` on Unix, PowerShell on Windows.
    Default,
    /// POSIX `sh`.
    Sh,
    /// `bash`.
    Bash,
    /// PowerShell (`pwsh`, falling back to Windows PowerShell).
    Pwsh,
    /// Windows `cmd.exe`.
    Cmd,
}

/// Which output stream a chunk of job output came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OutputStream {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
}

/// Compact health data sent with every heartbeat (full health is on demand).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HealthSummary {
    /// Seconds since boot.
    pub uptime_s: u64,
    /// Overall CPU usage, 0–100.
    pub cpu_percent: f32,
    /// Used memory in bytes.
    pub mem_used_bytes: u64,
    /// Total memory in bytes.
    pub mem_total_bytes: u64,
}
