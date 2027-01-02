//! Atomic, best-effort UI preference and session persistence (`~/.oxide/ui-state.json`).

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use oxide_core::{LockExt as _, diag};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Typed keys matching the persisted UI state schema.
pub mod keys {
    pub const APPEARANCE: &str = "oxide:appearance:v1";
    pub const CODE_EDITOR: &str = "oxide:code-editor:v1";
    pub const CURSOR_MOVEMENT: &str = "oxide:cursor-movement:v1";
    pub const LOCAL_SERVERS_OTHERS: &str = "oxide:local-servers-others:v1";
    pub const MERGED_PR_LINGER_SECS: &str = "oxide:merged-pr-linger-secs:v1";
    pub const OXYGEN: &str = "oxide:oxygen:v1";
    pub const OXYGEN_KEEP_DISPLAY_ON: &str = "oxide:oxygen-keep-display-on:v1";
    pub const PANEL_HOVER: &str = "oxide:panel-hover:v1";
    pub const SIDEBAR_VISIBLE: &str = "oxide:sidebar-visible:v1";
    pub const SPLIT_LAYOUTS: &str = "oxide:split-layouts:v1";
    pub const RESTORE_SESSION: &str = "oxide:restore-session:v1";
    pub const SESSION: &str = "oxide:session:v2";
    pub const SHORTCUTS: &str = "oxide:shortcuts:v1";
    pub const SHOW_CONDA_ENV: &str = "oxide:show-conda-env:v1";
    pub const SHOW_FOOTER: &str = "oxide:show-footer:v1";
    pub const TERMINAL_HISTORY: &str = "oxide:terminal-history:global:v1";
    pub const WINDOW: &str = "oxide:window:v1";
    pub const AUTO_OPEN_PULL_REQUESTS: &str = "oxide:auto-open-pull-requests:v1";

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

const COALESCE_WINDOW: Duration = Duration::from_millis(15);

#[derive(Default)]
struct WorkerSync {
    dirty_gen: u64,
    flushed_gen: u64,
    flush_now: bool,
    shutdown: bool,
    exited: bool,
}

struct PersistenceWorker {
    sync: Mutex<WorkerSync>,
    wake: Condvar,
    flushed: Condvar,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

struct UiStorageInner {
    path: Option<PathBuf>,
    state: Mutex<BTreeMap<String, Value>>,
    worker: Option<Arc<PersistenceWorker>>,
}

impl Drop for UiStorageInner {
    fn drop(&mut self) {
        let Some(worker) = self.worker.as_ref() else {
            return;
        };
        {
            let mut sync = worker.sync.lock_recover();
            sync.shutdown = true;
            sync.flush_now = true;
            worker.wake.notify_all();
        }
        if let Some(handle) = worker.handle.lock_recover().take() {
            drop(handle.join());
        }
    }
}

/// Thread-safe, best-effort JSON key-value store backed by a private file in Oxide's home.
#[derive(Clone)]
pub struct UiStorage {
    inner: Arc<UiStorageInner>,
}

impl UiStorage {
    /// Opens or creates the UI state file in `oxide_home`. Corrupt or missing files fall back to empty.
    pub fn open(oxide_home: &Path) -> Self {
        let path = oxide_home.join("ui-state.json");
        let state = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<BTreeMap<String, Value>>(&raw).ok())
            .unwrap_or_default();
        let worker = Arc::new(PersistenceWorker {
            sync: Mutex::new(WorkerSync::default()),
            wake: Condvar::new(),
            flushed: Condvar::new(),
            handle: Mutex::new(None),
        });
        let inner = Arc::new(UiStorageInner {
            path: Some(path),
            state: Mutex::new(state),
            worker: Some(Arc::clone(&worker)),
        });
        let weak_inner = Arc::downgrade(&inner);
        let worker_for_thread = Arc::clone(&worker);
        match std::thread::Builder::new()
            .name("oxide-ui-storage".to_string())
            .spawn(move || {
                Self::writer_loop(&weak_inner, &worker_for_thread);
            }) {
            Ok(handle) => {
                *worker.handle.lock_recover() = Some(handle);
            }
            Err(err) => {
                diag::best_effort("spawn ui-storage writer", Err::<(), _>(err));
                let mut sync = worker.sync.lock_recover();
                sync.exited = true;
                worker.flushed.notify_all();
            }
        }
        Self { inner }
    }

    /// Creates an isolated in-memory store for tests.
    pub fn in_memory() -> Self {
        Self {
            inner: Arc::new(UiStorageInner {
                path: None,
                state: Mutex::new(BTreeMap::new()),
                worker: None,
            }),
        }
    }

    fn writer_loop(weak_inner: &std::sync::Weak<UiStorageInner>, worker: &Arc<PersistenceWorker>) {
        loop {
            let target_gen = {
                let mut sync = worker.sync.lock_recover();
                while sync.dirty_gen == sync.flushed_gen && !sync.shutdown {
                    sync = worker.wake.wait(sync).unwrap_or_else(|e| e.into_inner());
                }
                if sync.dirty_gen == sync.flushed_gen && sync.shutdown {
                    sync.exited = true;
                    worker.flushed.notify_all();
                    break;
                }
                if !sync.flush_now && !sync.shutdown {
                    let (guard, _) = worker
                        .wake
                        .wait_timeout_while(sync, COALESCE_WINDOW, |s| !s.flush_now && !s.shutdown)
                        .unwrap_or_else(|e| e.into_inner());
                    sync = guard;
                }
                sync.dirty_gen
            };

            let Some(inner) = weak_inner.upgrade() else {
                let mut sync = worker.sync.lock_recover();
                sync.exited = true;
                worker.flushed.notify_all();
                break;
            };
            if let Some(path) = &inner.path {
                let snapshot = inner.state.lock_recover().clone();
                Self::persist_snapshot(path, &snapshot);
            }
            drop(inner);

            let mut sync = worker.sync.lock_recover();
            sync.flushed_gen = sync.flushed_gen.max(target_gen);
            if sync.dirty_gen == sync.flushed_gen {
                sync.flush_now = false;
            }
            worker.flushed.notify_all();
        }
    }

    /// Reads and deserializes a stored JSON value, returning `None` if absent or malformed.
    pub fn read<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let guard = self.inner.state.lock_recover();
        let value = guard.get(key)?.clone();
        drop(guard);
        serde_json::from_value(value).ok()
    }

    /// Reads all stored values whose key begins with `prefix`.
    pub fn read_all_with_prefix<T: DeserializeOwned>(&self, prefix: &str) -> Vec<(String, T)> {
        let matches: Vec<(String, Value)> = {
            let guard = self.inner.state.lock_recover();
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
        self.inner.state.lock_recover().get(key).cloned()
    }

    /// Serializes and schedules persistence of `value` under `key`.
    pub fn write<T: Serialize>(&self, key: &str, value: &T) {
        let Ok(json) = serde_json::to_value(value) else {
            return;
        };
        {
            let mut guard = self.inner.state.lock_recover();
            guard.insert(key.to_string(), json);
        }
        self.notify_dirty();
    }

    /// Removes `key` if present.
    pub fn remove(&self, key: &str) {
        {
            let mut guard = self.inner.state.lock_recover();
            if guard.remove(key).is_none() {
                return;
            }
        }
        self.notify_dirty();
    }

    /// Removes all keys starting with `prefix`.
    pub fn remove_with_prefix(&self, prefix: &str) {
        {
            let mut guard = self.inner.state.lock_recover();
            let before = guard.len();
            guard.retain(|k, _| !k.starts_with(prefix));
            if guard.len() == before {
                return;
            }
        }
        self.notify_dirty();
    }

    /// Removes all keys starting with `prefix`, keeping `keep` if present.
    pub fn remove_with_prefix_except(&self, prefix: &str, keep: &str) {
        {
            let mut guard = self.inner.state.lock_recover();
            let before = guard.len();
            guard.retain(|k, _| k == keep || !k.starts_with(prefix));
            if guard.len() == before {
                return;
            }
        }
        self.notify_dirty();
    }

    fn notify_dirty(&self) {
        let Some(worker) = self.inner.worker.as_ref() else {
            return;
        };
        let mut sync = worker.sync.lock_recover();
        sync.dirty_gen = sync.dirty_gen.wrapping_add(1);
        worker.wake.notify_one();
    }

    /// Synchronously waits until all prior mutations have been flushed to disk.
    pub fn flush_sync(&self) {
        let Some(worker) = self.inner.worker.as_ref() else {
            return;
        };
        let mut sync = worker.sync.lock_recover();
        let target = sync.dirty_gen;
        if sync.flushed_gen >= target || sync.exited {
            return;
        }
        sync.flush_now = true;
        worker.wake.notify_all();
        while sync.flushed_gen < target && !sync.exited {
            sync = worker.flushed.wait(sync).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn persist_snapshot(path: &Path, snapshot: &BTreeMap<String, Value>) {
        let Ok(encoded) = serde_json::to_vec(snapshot) else {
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
            drop(file);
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

        storage.flush_sync();
        let reopened = UiStorage::open(dir.path());
        assert_eq!(reopened.read::<bool>(keys::RESTORE_SESSION), Some(true));
    }

    #[test]
    fn remove_with_prefix_except_preserves_excluded_key() {
        let storage = UiStorage::in_memory();
        storage.write(keys::TERMINAL_HISTORY, &vec!["global".to_string()]);
        storage.write(&keys::terminal_history("1"), &vec!["tab1".to_string()]);
        storage.write(&keys::terminal_history("2"), &vec!["tab2".to_string()]);

        storage.remove_with_prefix_except("oxide:terminal-history:", keys::TERMINAL_HISTORY);

        assert_eq!(
            storage.read::<Vec<String>>(keys::TERMINAL_HISTORY),
            Some(vec!["global".to_string()])
        );
        assert_eq!(
            storage.read::<Vec<String>>(&keys::terminal_history("1")),
            None
        );
        assert_eq!(
            storage.read::<Vec<String>>(&keys::terminal_history("2")),
            None
        );
    }

    #[test]
    fn write_is_non_blocking_for_1mib_state_and_flushes_durably_on_shutdown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = UiStorage::open(dir.path());

        let payload = "x".repeat(16 * 1024);
        for tab in 0..6 {
            for blk in 0..10 {
                storage.write(
                    &format!("oxide:terminal-session:seed-{tab}-{blk}"),
                    &payload,
                );
            }
        }
        storage.flush_sync();

        let mut max_write = Duration::ZERO;
        let start_all = std::time::Instant::now();
        for i in 0..20 {
            let t0 = std::time::Instant::now();
            storage.write(
                &format!("oxide:terminal-session:hot-{i}"),
                &format!("val-{i}"),
            );
            max_write = max_write.max(t0.elapsed());
        }
        let total_20 = start_all.elapsed();
        eprintln!(
            "PERF-04 20 writes on ~1 MiB UiStorage: total={:.3} ms, max_single={:.3} ms",
            total_20.as_secs_f64() * 1000.0,
            max_write.as_secs_f64() * 1000.0
        );
        #[cfg(not(debug_assertions))]
        assert!(
            max_write < Duration::from_millis(1),
            "UiStorage::write stalled caller for {max_write:?}, expected < 1ms"
        );

        storage.flush_sync();
        let reopened = UiStorage::open(dir.path());
        for i in 0..20 {
            assert_eq!(
                reopened.read::<String>(&format!("oxide:terminal-session:hot-{i}")),
                Some(format!("val-{i}"))
            );
        }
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
