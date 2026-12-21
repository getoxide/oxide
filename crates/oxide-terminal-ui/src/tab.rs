//! A Terminal's tab, as the sidebar lists it, and the program running in it.

use oxide_core::TerminalSshHost;

use crate::agent_icons::CliAgent;
use crate::status::TerminalStatus;

/// Live connection state of a managed SSH host in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SshConnectionState {
    #[default]
    Connected,
    Reconnecting,
    Disconnected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalTab {
    pub id: u32,
    pub shell_id: Option<u32>,
    pub project_id: Option<u32>,
    pub folder: Option<String>,
    pub repository: Option<String>,
    pub ssh: Option<TerminalSshHost>,
    pub remote_session_id: Option<String>,
    pub name: String,
    pub custom_name: bool,
    pub running: Option<RunningProgram>,
    /// What the row's status mark says; an alert goes once the Terminal is seen (ADR-0029).
    pub status: Option<TerminalStatus>,
}

/// The command a Terminal runs, as its sidebar row shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningProgram {
    /// The command line as typed, an alias included.
    pub command: String,
    /// The agent CLI it is, from the command, its foreground process or what it printed so far.
    /// Cosmetic: it only picks the row's icon and name (ADR-0028).
    pub agent: Option<CliAgent>,
    /// The name of the session the agent is in, from the window title it set.
    pub session: Option<String>,
}
