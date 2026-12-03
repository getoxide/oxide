//! Atomic, best-effort UI preference and session persistence (`~/.oxide/ui-state.json`).

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use oxide_core::{LockExt as _, diag};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Typed keys matching the persisted UI state schema.
pub mod keys {
    pub const APPEARANCE: &str = "oxide:appearance:v1";
    pub const CODE_EDITOR: &str = "oxide:code-editor:v1";
    pub const SPLIT_LAYOUTS: &str = "oxide:split-layouts:v1";
    pub const RESTORE_SESSION: &str = "oxide:restore-session:v1";
    pub const SESSION: &str = "oxide:session:v2";
    pub const SHORTCUTS: &str = "oxide:shortcuts:v1";
    pub const TERMINAL_HISTORY: &str = "oxide:terminal-history:global:v1";

    pub fn panel_size(panel: &str) -> String {
        format!("oxide.layout.{panel}")
    }

    pub fn code_tabs(context: &str) -> String {
        format!("oxide:code-tabs:{context}")
    }

    pub fn terminal_history(context: &str) -> String {
        format!("oxide:terminal-history:{context}")
    }

    pub fn terminal_session(context: &str) -> String {
        format!("oxide:terminal-session:{context}")
    }

    pub fn language_dismissed(language: &str) -> String {
        format!("oxide:language-dismissed:{language}")
    }
}

/// Thread-safe, best-effort JSON key-value store backed by a private file in Oxide's home.
#[derive(Clone)]
pub struct UiStorage {
    path: Option<PathBuf>,
    state: Arc<Mutex<BTreeMap<String, Value>>>,
}

impl UiStorage {
    /// Opens or creates the UI state file in `oxide_home`. Corrupt or missing files fall back to empty.
    pub fn open(oxide_home: &Path) -> Self {
        let path = oxide_home.join("ui-state.json");
        let state = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<BTreeMap<String, Value>>(&raw).ok())
            .unwrap_or_default();
        Self {
            path: Some(path),
            state: Arc::new(Mutex::new(state)),
        }
    }

    /// Creates an isolated in-memory store for tests.
    pub fn in_memory() -> Self {
        Self {
            path: None,
            state: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    /// Reads and deserializes a stored JSON value, returning `None` if absent or malformed.
    pub fn read<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let guard = self.state.lock_recover();
        let value = guard.get(key)?.clone();
        drop(guard);
        serde_json::from_value(value).ok()
    }

    /// Reads all stored values whose key begins with `prefix`.
    pub fn read_all_with_prefix<T: DeserializeOwned>(&self, prefix: &str) -> Vec<(String, T)> {
        let matches: Vec<(String, Value)> = {
            let guard = self.state.lock_recover();
            guard
                .iter()
                .filter(|(k, _)| k.starts_with(prefix))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        };
        matches
            .into_iter()
            .filter_map(|(k, v)| serde_json::from_value(v).ok().map(|parsed| (k, parsed)))
            .collect()
    }

    /// Reads a raw JSON value if present.
    pub fn read_value(&self, key: &str) -> Option<Value> {
        self.state.lock_recover().get(key).cloned()
    }

    /// Serializes and persists `value` under `key`.
    pub fn write<T: Serialize>(&self, key: &str, value: &T) {
        let Ok(json) = serde_json::to_value(value) else {
            return;
        };
        let snapshot = {
            let mut guard = self.state.lock_recover();
            guard.insert(key.to_string(), json);
            guard.clone()
        };
        self.flush(&snapshot);
    }

    /// Removes `key` if present.
    pub fn remove(&self, key: &str) {
        let snapshot = {
            let mut guard = self.state.lock_recover();
            if guard.remove(key).is_none() {
                return;
            }
            guard.clone()
        };
        self.flush(&snapshot);
    }

    /// Removes all keys starting with `prefix`.
    pub fn remove_with_prefix(&self, prefix: &str) {
        let snapshot = {
            let mut guard = self.state.lock_recover();
            let before = guard.len();
            guard.retain(|k, _| !k.starts_with(prefix));
            if guard.len() == before {
                return;
            }
            guard.clone()
        };
        self.flush(&snapshot);
    }

    fn flush(&self, snapshot: &BTreeMap<String, Value>) {
        let Some(path) = &self.path else {
            return;
        };
        let Ok(encoded) = serde_json::to_vec_pretty(snapshot) else {
            return;
        };
        let Some(parent) = path.parent() else {
            return;
        };
        let tmp_path = parent.join(format!(".ui-state-{}.tmp", std::process::id()));
        let write_result = (|| -> std::io::Result<()> {
            let mut file = oxide_platform::fs::create_private_file(&tmp_path)?;
            file.write_all(&encoded)?;
            file.sync_all()?;
            std::fs::rename(&tmp_path, path)?;
            Ok(())
        })();
        if let Err(err) = write_result {
            diag::best_effort(
                "remove stale ui-state temp",
                std::fs::remove_file(&tmp_path),
            );
            diag::best_effort("persist ui-state.json", Err::<(), _>(err));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_removes_prefixed_keys() {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = UiStorage::open(dir.path());
        storage.write(keys::RESTORE_SESSION, &true);
        storage.write(&keys::terminal_session("1"), &"abc".to_string());
        storage.write(&keys::terminal_session("2"), &"def".to_string());

        assert_eq!(storage.read::<bool>(keys::RESTORE_SESSION), Some(true));
        storage.remove_with_prefix("oxide:terminal-session:");
        assert_eq!(storage.read::<String>(&keys::terminal_session("1")), None);
        assert_eq!(storage.read::<bool>(keys::RESTORE_SESSION), Some(true));

        let reopened = UiStorage::open(dir.path());
        assert_eq!(reopened.read::<bool>(keys::RESTORE_SESSION), Some(true));
    }

    /// Every key and key prefix declared in `keys` has a row in `docs/data.md`.
    #[test]
    fn every_ui_state_key_is_listed_in_the_data_dictionary() {
        const DATA_DOC: &str =
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/data.md"));
        // Normalise line endings, then take the module body by matching braces, so neither a CRLF
        // checkout nor the formatting after the module changes what is parsed.
        let source = include_str!("storage.rs").replace("\r\n", "\n");
        let declaration = {
            let rest = source
                .split("pub mod keys {")
                .nth(1)
                .expect("the keys module");
            let mut depth = 1usize;
            let end = rest
                .char_indices()
                .find(|&(_, c)| {
                    match c {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                })
                .map(|(i, _)| i)
                .expect("the end of the keys module");
            &rest[..end]
        };
        // A constant is a whole key; a builder is a prefix, written `prefix<context>` in the doc.
        let mut names = Vec::new();
        for line in declaration.lines().map(str::trim) {
            let marker = if line.starts_with("pub const ") {
                line.split('"').nth(1).map(|key| format!("`{key}`"))
            } else if line.starts_with("format!(\"") {
                line.split('"')
                    .nth(1)
                    .and_then(|f| f.split('{').next())
                    .map(|prefix| format!("`{prefix}<"))
            } else {
                None
            };
            names.extend(marker);
        }
        assert!(names.len() >= 7, "parsed too few keys: {names:?}");
        let missing: Vec<&String> = names
            .iter()
            .filter(|marker| !DATA_DOC.contains(marker.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "docs/data.md has no row for ui-state.json key(s) {missing:?}"
        );
    }
}
