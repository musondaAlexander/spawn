//! CLI process exit codes (SPAWN.md §4.4). Part of the external contract:
//! Claude Code and scripts branch on these values, so they never change.

/// Exit code of the `spawn` CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ExitCode {
    /// Success on every targeted node.
    Ok = 0,
    /// The command failed on at least one node, or the request failed for a
    /// reason with no dedicated code (auth, server error, rate limit).
    Failed = 1,
    /// Usage error: bad arguments, unknown or ambiguous node selector.
    Usage = 2,
    /// The action needs a technician's approval (`spawn approve <id>`).
    ApprovalRequired = 3,
    /// The action is denied by policy.
    PolicyDenied = 4,
    /// The target node is offline.
    NodeOffline = 5,
}

impl ExitCode {
    /// Numeric process exit status.
    #[must_use]
    pub const fn code(self) -> u8 {
        self as u8
    }
}

impl From<ExitCode> for std::process::ExitCode {
    fn from(code: ExitCode) -> Self {
        Self::from(code.code())
    }
}

#[cfg(test)]
mod tests {
    use super::ExitCode;

    #[test]
    fn values_match_spec_section_4_4() {
        let expected = [
            (ExitCode::Ok, 0),
            (ExitCode::Failed, 1),
            (ExitCode::Usage, 2),
            (ExitCode::ApprovalRequired, 3),
            (ExitCode::PolicyDenied, 4),
            (ExitCode::NodeOffline, 5),
        ];
        for (code, value) in expected {
            assert_eq!(code.code(), value, "{code:?}");
        }
    }
}
