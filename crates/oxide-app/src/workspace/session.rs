//! Persistence of the workspace for session restore (`oxide:session:v2` schema). What each
//! Terminal saves is in [`crate::terminal::saved_session`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::split_layout::Half;
use crate::storage::{UiStorage, keys};
use crate::terminal::saved_session::restore_session_enabled;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedTerminalTab {
    pub id: u32,
    pub project_id: Option<u32>,
    pub name: String,
    pub custom_name: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedTerminals {
    pub tabs: Vec<PersistedTerminalTab>,
    pub selected_id: Option<u32>,
    pub next_id: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSnapshot {
    pub terminals: PersistedTerminals,
    #[serde(default)]
    pub code: Vec<u32>,
    #[serde(default)]
    pub last_half: BTreeMap<u32, Half>,
    #[serde(default)]
    pub folded: Vec<u32>,
}

pub fn read_session(storage: &UiStorage) -> Option<SessionSnapshot> {
    if !restore_session_enabled(storage) {
        return None;
    }
    let mut snapshot = storage.read::<SessionSnapshot>(keys::SESSION)?;
    let mut seen_ids = BTreeSet::new();
    snapshot.terminals.tabs.retain(|tab| {
        tab.id > 0
            && tab.id < snapshot.terminals.next_id
            && !tab.name.trim().is_empty()
            && seen_ids.insert(tab.id)
    });
    if snapshot.terminals.tabs.is_empty() {
        storage.remove_with_prefix("oxide:terminal-session:");
        storage.remove_with_prefix_except("oxide:terminal-history:", keys::TERMINAL_HISTORY);
        return None;
    }
    if !snapshot
        .terminals
        .selected_id
        .is_some_and(|id| seen_ids.contains(&id))
    {
        snapshot.terminals.selected_id = snapshot.terminals.tabs.first().map(|t| t.id);
    }
    Some(snapshot)
}

pub fn write_session(storage: &UiStorage, snapshot: &SessionSnapshot) {
    if !restore_session_enabled(storage) {
        return;
    }
    storage.write(keys::SESSION, snapshot);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::saved_session::set_restore_session;

    #[test]
    fn disabling_session_restore_clears_saved_session() {
        let storage = UiStorage::in_memory();
        let snap = SessionSnapshot {
            terminals: PersistedTerminals {
                tabs: vec![PersistedTerminalTab {
                    id: 1,
                    project_id: None,
                    name: "Terminal 1".into(),
                    custom_name: false,
                }],
                selected_id: Some(1),
                next_id: 2,
            },
            code: vec![],
            last_half: BTreeMap::new(),
            folded: vec![],
        };
        write_session(&storage, &snap);
        storage.write(&keys::terminal_session("1"), &"session".to_string());
        storage.write(&keys::terminal_history("1"), &vec!["echo hi".to_string()]);
        storage.write(keys::TERMINAL_HISTORY, &vec!["echo global".to_string()]);
        assert!(read_session(&storage).is_some());

        set_restore_session(&storage, false);
        assert!(read_session(&storage).is_none());
        assert_eq!(storage.read::<String>(&keys::terminal_session("1")), None);
        assert_eq!(
            storage.read::<Vec<String>>(&keys::terminal_history("1")),
            None
        );
        assert_eq!(
            storage.read::<Vec<String>>(keys::TERMINAL_HISTORY),
            Some(vec!["echo global".to_string()])
        );
    }
}
