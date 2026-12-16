//! What each server has been told about each open document.

use std::collections::HashMap;
use std::sync::Mutex;

use oxide_core::LockExt as _;
use serde_json::json;

use super::connection::Connection;

struct DocSyncState {
    version: i32,
    last_sent_text: String,
    pending_text: Option<String>,
}

impl DocSyncState {
    fn new(last_sent_text: String) -> Self {
        Self {
            version: 1,
            last_sent_text,
            pending_text: None,
        }
    }
}

#[derive(Default)]
pub(super) struct Documents(Mutex<HashMap<String, DocSyncState>>);

impl Documents {
    pub(super) fn open(&self, uri: &str, text: &str) {
        self.0
            .lock_recover()
            .insert(uri.to_string(), DocSyncState::new(text.to_string()));
    }

    /// Keeps `text` to be sent later. `false` when the server already has it.
    pub(super) fn queue(&self, uri: String, text: String) -> bool {
        let mut guard = self.0.lock_recover();
        let state = guard
            .entry(uri)
            .or_insert_with(|| DocSyncState::new(String::new()));
        if state.last_sent_text == text && state.pending_text.is_none() {
            return false;
        }
        state.pending_text = Some(text);
        true
    }

    /// Sends `current_text`, or else the queued text, when the server does not have it yet.
    pub(super) fn flush(&self, uri: &str, conn: &Connection, current_text: Option<&str>) {
        let mut guard = self.0.lock_recover();
        let state = guard
            .entry(uri.to_string())
            .or_insert_with(|| DocSyncState::new(String::new()));
        let next_text = match current_text {
            Some(text) if text != state.last_sent_text => Some(text.to_string()),
            _ => state
                .pending_text
                .take()
                .filter(|t| t != &state.last_sent_text),
        };
        let Some(text) = next_text else {
            state.pending_text = None;
            return;
        };
        state.version += 1;
        let version = state.version;
        state.last_sent_text.clone_from(&text);
        state.pending_text = None;
        drop(guard);

        conn.notify(
            "textDocument/didChange",
            &json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [{ "text": text }],
            }),
        );
    }

    pub(super) fn close(&self, uri: &str) {
        self.0.lock_recover().remove(uri);
    }

    pub(super) fn clear(&self) {
        self.0.lock_recover().clear();
    }
}
