//! How a Command block ended, said the same way in the block and in the history picker. Only a
//! command that exited with a non-zero status failed: leaving the shell with `exit` and stopping
//! a program with Ctrl+C are how the user ends them.

/// What Windows reports for a program stopped with Ctrl+C (`STATUS_CONTROL_C_EXIT`).
const WINDOWS_CTRL_C_EXIT: i32 = -1_073_741_510;
/// What a POSIX shell reports for a program stopped with Ctrl+C (128 + SIGINT).
const POSIX_CTRL_C_EXIT: i32 = 130;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOutcome {
    Succeeded,
    Failed(i32),
    /// Stopped with Ctrl+C.
    Interrupted,
    /// The shell itself ended (`exit`), so the command has no exit status.
    ShellExited,
}

impl CommandOutcome {
    /// The outcome of a finished command; `None` is a shell that went away before reporting one.
    pub fn of_exit(exit_code: Option<i32>) -> Self {
        match exit_code {
            Some(0) => Self::Succeeded,
            Some(POSIX_CTRL_C_EXIT | WINDOWS_CTRL_C_EXIT) => Self::Interrupted,
            Some(code) => Self::Failed(code),
            None => Self::ShellExited,
        }
    }

    /// What the history picker knows of an entry: no status is either a command that ended the
    /// shell, or one whose end Oxide never saw.
    pub fn of_history(command: &str, exit_code: Option<i32>) -> Option<Self> {
        if exit_code.is_some() {
            return Some(Self::of_exit(exit_code));
        }
        let program = command.split_whitespace().next()?;
        matches!(program, "exit" | "logout").then_some(Self::ShellExited)
    }

    pub fn is_failure(self) -> bool {
        matches!(self, Self::Failed(_))
    }

    /// The words shown next to the command; a success needs none.
    pub fn label(self) -> Option<String> {
        match self {
            Self::Succeeded => None,
            Self::Failed(code) => Some(format!("exit {code}")),
            Self::Interrupted => Some("interrupted".into()),
            Self::ShellExited => Some("shell exited".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_non_zero_exit_status_is_a_failure() {
        let cases = [
            (Some(0), CommandOutcome::Succeeded, None, false),
            (Some(2), CommandOutcome::Failed(2), Some("exit 2"), true),
            (
                Some(130),
                CommandOutcome::Interrupted,
                Some("interrupted"),
                false,
            ),
            (
                Some(-1_073_741_510),
                CommandOutcome::Interrupted,
                Some("interrupted"),
                false,
            ),
            (
                None,
                CommandOutcome::ShellExited,
                Some("shell exited"),
                false,
            ),
        ];
        for (code, outcome, label, failure) in cases {
            let got = CommandOutcome::of_exit(code);
            assert_eq!(got, outcome, "{code:?}");
            assert_eq!(got.label().as_deref(), label, "{code:?}");
            assert_eq!(got.is_failure(), failure, "{code:?}");
        }
    }

    #[test]
    fn history_reads_exit_as_the_shell_ending_and_knows_nothing_else_without_a_status() {
        assert_eq!(
            CommandOutcome::of_history("exit", None),
            Some(CommandOutcome::ShellExited)
        );
        assert_eq!(
            CommandOutcome::of_history("  exit 3", None),
            Some(CommandOutcome::ShellExited)
        );
        assert_eq!(
            CommandOutcome::of_history("logout", None),
            Some(CommandOutcome::ShellExited)
        );
        assert_eq!(CommandOutcome::of_history("exiftool a.jpg", None), None);
        assert_eq!(CommandOutcome::of_history("sleep 9", None), None);
        assert_eq!(
            CommandOutcome::of_history("sleep 9", Some(130)),
            Some(CommandOutcome::Interrupted)
        );
        assert_eq!(
            CommandOutcome::of_history("false", Some(1)),
            Some(CommandOutcome::Failed(1))
        );
    }
}
