//! What a Terminal saves for session restore (`oxide:terminal-session:` schema), and the
//! setting that turns session restore on and off.

use serde::{Deserialize, Serialize};

use crate::storage::{UiStorage, keys};

/// The most Command blocks saved for one Terminal.
pub const SESSION_BLOCKS: usize = 10;
/// The most bytes of output saved for one Command block.
pub const SESSION_OUTPUT: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSessionBlock {
    pub command: String,
    pub output: String,
    pub exit_code: Option<i32>,
    pub at: i64,
    pub completed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSession {
    pub cwd: Option<String>,
    pub blocks: Vec<TerminalSessionBlock>,
}

pub fn restore_session_enabled(storage: &UiStorage) -> bool {
    storage.read::<bool>(keys::RESTORE_SESSION) != Some(false)
}

pub fn set_restore_session(storage: &UiStorage, enabled: bool) {
    storage.write(keys::RESTORE_SESSION, &enabled);
    if !enabled {
        storage.remove(keys::SESSION);
        storage.remove_with_prefix("oxide:terminal-session:");
        storage.remove_with_prefix_except("oxide:terminal-history:", keys::TERMINAL_HISTORY);
    }
}

/// The folder a restored Terminal was last in, so the sidebar can show it before its shell starts.
pub fn read_terminal_cwd(storage: &UiStorage, tab_id: u32) -> Option<String> {
    storage
        .read::<TerminalSession>(&keys::terminal_session(&tab_id.to_string()))?
        .cwd
        .filter(|cwd| !cwd.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_terminal_cwd_is_read_from_its_saved_session() {
        let storage = UiStorage::in_memory();
        assert_eq!(read_terminal_cwd(&storage, 3), None);

        storage.write(
            &keys::terminal_session("3"),
            &TerminalSession {
                cwd: Some("/Users/me/code".into()),
                blocks: vec![],
            },
        );
        assert_eq!(
            read_terminal_cwd(&storage, 3).as_deref(),
            Some("/Users/me/code")
        );

        storage.write(
            &keys::terminal_session("4"),
            &TerminalSession {
                cwd: Some("  ".into()),
                blocks: vec![],
            },
        );
        assert_eq!(read_terminal_cwd(&storage, 4), None);
    }
}
