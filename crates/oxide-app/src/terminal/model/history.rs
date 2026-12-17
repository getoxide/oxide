//! What was run before: the Terminal's own history, the shared one, and stepping through it.

use std::collections::HashSet;

use super::TerminalModel;
use crate::terminal::history::{CommandHistory, history_matches};
use crate::terminal::history_modal::deduplicate_history;
use crate::terminal::saved_session::TerminalSession as PersistedTerminalSession;
use oxide_ui::preferences;
use oxide_ui::storage::{UiStorage, keys};

pub(super) const MAX_COMMAND_HISTORY: usize = 300;
const LEGACY_TERMINAL_HISTORY_PREFIX: &str = "oxide:terminal-history:";

fn merge_command_history(base: &[CommandHistory], extra: &[CommandHistory]) -> Vec<CommandHistory> {
    let mut merged = Vec::with_capacity(base.len() + extra.len());
    let mut seen = HashSet::with_capacity(base.len() + extra.len());
    for entry in base.iter().chain(extra.iter()) {
        if seen.insert((entry.at, entry.command.clone())) {
            merged.push(entry.clone());
        }
    }
    merged.sort_by_key(|entry| entry.at);
    if merged.len() > MAX_COMMAND_HISTORY {
        let excess = merged.len() - MAX_COMMAND_HISTORY;
        merged.drain(..excess);
    }
    merged
}

pub(in crate::terminal) fn load_shared_history(storage: &UiStorage) -> Vec<CommandHistory> {
    if let Some(mut global) = storage.read::<Vec<CommandHistory>>(keys::TERMINAL_HISTORY) {
        if global.len() > MAX_COMMAND_HISTORY {
            let excess = global.len() - MAX_COMMAND_HISTORY;
            global.drain(..excess);
        }
        return global;
    }
    let legacy =
        storage.read_all_with_prefix::<Vec<CommandHistory>>(LEGACY_TERMINAL_HISTORY_PREFIX);
    let mut merged = Vec::new();
    for (key, entries) in legacy {
        if key == keys::TERMINAL_HISTORY {
            continue;
        }
        merged = merge_command_history(&merged, &entries);
    }
    merged
}

pub(super) fn load_terminal_history(
    storage: &UiStorage,
    tab_key: &str,
    restored: Option<&PersistedTerminalSession>,
) -> Vec<CommandHistory> {
    if let Some(mut entries) = storage.read::<Vec<CommandHistory>>(&keys::terminal_history(tab_key))
    {
        if entries.len() > MAX_COMMAND_HISTORY {
            let excess = entries.len() - MAX_COMMAND_HISTORY;
            entries.drain(..excess);
        }
        return entries;
    }
    if let Some(session) = restored
        && !session.blocks.is_empty()
    {
        return session
            .blocks
            .iter()
            .map(|block| CommandHistory {
                command: block.command.clone(),
                at: block.at,
                exit_code: block.exit_code,
            })
            .collect();
    }
    load_shared_history(storage)
}

pub(in crate::terminal) fn record_shared_history_entry(storage: &UiStorage, entry: CommandHistory) {
    let mut shared = load_shared_history(storage);
    let needs_sort = shared.last().is_some_and(|last| last.at > entry.at);
    shared.push(entry);
    if needs_sort {
        shared.sort_by_key(|e| e.at);
    }
    if shared.len() > MAX_COMMAND_HISTORY {
        let excess = shared.len() - MAX_COMMAND_HISTORY;
        shared.drain(..excess);
    }
    storage.write(keys::TERMINAL_HISTORY, &shared);
}

pub(super) fn update_shared_history_exit_code(
    storage: &UiStorage,
    at: i64,
    command: &str,
    exit_code: i32,
) {
    let mut shared = load_shared_history(storage);
    if let Some(entry) = shared
        .iter_mut()
        .rev()
        .find(|e| e.at == at && e.command == command && e.exit_code.is_none())
    {
        entry.exit_code = Some(exit_code);
        storage.write(keys::TERMINAL_HISTORY, &shared);
    }
}

/// What a new Terminal's Up arrow goes through: what it had before, else what every Terminal ran.
pub(super) fn initial_history(
    storage: &UiStorage,
    tab_key: &str,
    restored: Option<&PersistedTerminalSession>,
) -> Vec<CommandHistory> {
    if preferences::restore_session(storage) {
        load_terminal_history(storage, tab_key, restored)
    } else {
        load_shared_history(storage)
    }
}

impl TerminalModel {
    /// This Terminal's history merged with what every Terminal ran, for history search.
    pub(in crate::terminal) fn shared_history(&self) -> Vec<CommandHistory> {
        let shared = load_shared_history(&self.storage);
        if shared.is_empty() {
            self.history.clone()
        } else {
            merge_command_history(&self.history, &shared)
        }
    }

    /// The newest command that starts with `line`, offered after the caret.
    pub(in crate::terminal) fn suggestion(&self, line: &str) -> Option<String> {
        if line.is_empty() || line.contains('\n') {
            return None;
        }
        self.history
            .iter()
            .rev()
            .find(|entry| history_matches(&entry.command, line, true) && entry.command != line)
            .map(|entry| entry.command.clone())
    }

    /// The command line is no longer showing an entry of the history.
    pub(in crate::terminal) fn leave_history(&mut self) {
        self.history_cursor = None;
        self.history_draft = None;
    }

    /// Whether the command line shows an entry of the history.
    pub(in crate::terminal) fn is_navigating_history(&self) -> bool {
        self.history_cursor.is_some()
    }

    /// The older entry to show in place of `line`; `line` is kept to come back to.
    pub(in crate::terminal) fn history_up(&mut self, line: &str) -> Option<String> {
        let entries = deduplicate_history(&self.history);
        if entries.is_empty() {
            return None;
        }
        let next = match self.history_cursor {
            None => {
                self.history_draft = Some(line.to_string());
                0
            }
            Some(ix) => (ix + 1).min(entries.len() - 1),
        };
        self.history_cursor = Some(next);
        Some(entries[next].command.clone())
    }

    /// The newer entry to show, or the kept line after the newest one. `None` when the history
    /// is not being shown.
    pub(in crate::terminal) fn history_down(&mut self) -> Option<String> {
        let ix = self.history_cursor?;
        if ix > 0 {
            let entries = deduplicate_history(&self.history);
            let next = ix - 1;
            self.history_cursor = Some(next);
            entries.get(next).map(|entry| entry.command.clone())
        } else {
            self.history_cursor = None;
            Some(self.history_draft.take().unwrap_or_default())
        }
    }
}
