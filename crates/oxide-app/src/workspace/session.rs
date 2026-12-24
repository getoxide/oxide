//! Persistence of the workspace for session restore (`oxide:session:v2` schema). What each
//! Terminal saves is in [`oxide_terminal_ui::saved_session`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::split_layout::Half;
use oxide_ui::preferences;
use oxide_ui::storage::{UiStorage, keys};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedSshHost {
    pub connection_key: String,
    pub alias: String,
    pub endpoint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedTerminalTab {
    pub id: u32,
    pub project_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<PersistedSshHost>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_session_id: Option<String>,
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
    pub last_half: BTreeMap<u32, Half>,
    #[serde(default)]
    pub folded: Vec<u32>,
    #[serde(default)]
    pub folded_ssh: Vec<String>,
}

pub fn read_session(storage: &UiStorage) -> Option<SessionSnapshot> {
    if !preferences::restore_session(storage) {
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
    if !preferences::restore_session(storage) {
        return;
    }
    storage.write(keys::SESSION, snapshot);
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_ui::preferences::set_restore_session;

    #[test]
    fn disabling_session_restore_clears_saved_session() {
        let storage = UiStorage::in_memory();
        let snap = SessionSnapshot {
            terminals: PersistedTerminals {
                tabs: vec![PersistedTerminalTab {
                    id: 1,
                    project_id: None,
                    ssh: None,
                    remote_session_id: None,
                    name: "Terminal 1".into(),
                    custom_name: false,
                }],
                selected_id: Some(1),
                next_id: 2,
            },
            last_half: BTreeMap::new(),
            folded: vec![],
            folded_ssh: vec![],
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

    #[test]
    fn session_snapshot_roundtrips_ssh_host_groups_and_folded_ssh_hosts() {
        let storage = UiStorage::in_memory();
        let snap = SessionSnapshot {
            terminals: PersistedTerminals {
                tabs: vec![
                    PersistedTerminalTab {
                        id: 1,
                        project_id: None,
                        ssh: Some(PersistedSshHost {
                            connection_key: "oxide:prod".into(),
                            alias: "prod".into(),
                            endpoint: "alice@10.0.0.1".into(),
                        }),
                        remote_session_id: Some("oxide-pty-1".into()),
                        name: "API logs".into(),
                        custom_name: true,
                    },
                    PersistedTerminalTab {
                        id: 2,
                        project_id: None,
                        ssh: Some(PersistedSshHost {
                            connection_key: "oxide:prod".into(),
                            alias: "prod".into(),
                            endpoint: "alice@10.0.0.1".into(),
                        }),
                        remote_session_id: None,
                        name: "Terminal 2".into(),
                        custom_name: false,
                    },
                ],
                selected_id: Some(1),
                next_id: 3,
            },
            last_half: BTreeMap::new(),
            folded: vec![],
            folded_ssh: vec!["oxide:prod".into()],
        };
        write_session(&storage, &snap);
        assert_eq!(read_session(&storage), Some(snap));
    }

    /// What v1.0.7 wrote: it also has `code`, a list of Projects nothing reads anymore.
    #[test]
    fn a_session_saved_by_the_previous_release_is_read_back_whole() {
        let storage = UiStorage::in_memory();
        let saved: serde_json::Value = serde_json::from_str(
            r#"{
                "terminals": {
                    "tabs": [
                        {"id": 2, "projectId": 7, "name": "build", "customName": true},
                        {"id": 1, "projectId": null, "name": "Terminal 1", "customName": false}
                    ],
                    "selectedId": 1,
                    "nextId": 3
                },
                "code": [],
                "lastHalf": {"7": "code"},
                "folded": [7]
            }"#,
        )
        .unwrap();
        storage.write(keys::SESSION, &saved);

        let session = read_session(&storage).unwrap();
        let tabs: Vec<_> = session
            .terminals
            .tabs
            .iter()
            .map(|tab| (tab.id, tab.project_id, tab.name.as_str(), tab.custom_name))
            .collect();
        assert_eq!(
            tabs,
            [(2, Some(7), "build", true), (1, None, "Terminal 1", false)]
        );
        assert_eq!(session.terminals.selected_id, Some(1));
        assert_eq!(session.terminals.next_id, 3);
        assert_eq!(session.last_half, BTreeMap::from([(7, Half::Code)]));
        assert_eq!(session.folded, [7]);
        assert!(session.folded_ssh.is_empty());
    }
}
