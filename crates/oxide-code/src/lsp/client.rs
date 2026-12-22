//! The protocol state of one Project's language servers: at most one per language.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

use lsp_types::{
    Diagnostic, DocumentSymbolResponse, Position, PrepareRenameResponse, TextEdit, WorkspaceEdit,
    WorkspaceSymbolResponse,
};
use oxide_core::LockExt as _;
use serde_json::{Value, json};

use super::capabilities::{ServerCapabilitiesInfo, client_capabilities};
use super::connection::{Connection, PendingResponses, Reply};
use super::documents::Documents;
use super::messages;
use super::session::DocumentSession;
use super::state::{
    LanguageServerState, LanguageServerStatus, classify_server_failure, not_installed_state,
    rust_analyzer_settings,
};
use super::uri::{canonical_uri_key, path_uri};
use crate::navigation::{DocumentSymbolItem, flatten_document_symbols};

#[derive(Debug, Clone)]
pub struct FileDiagnostic {
    pub path: String,
    pub diagnostic: Diagnostic,
}

#[derive(Debug, Clone, Copy)]
pub struct FormatOptions {
    pub tab_size: u32,
    pub insert_spaces: bool,
}

/// How the answer to `initialize` left a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Startup {
    Ready,
    /// The server is gone from the client; the process `stop` names is still to be stopped.
    Failed {
        stop: Option<u32>,
    },
    /// The server was restarted or stopped in the meantime.
    Stale,
}

struct Opening {
    uri: String,
    language_id: String,
    text: String,
}

fn did_open(conn: &Connection, uri: &str, language_id: &str, text: &str) {
    conn.notify(
        "textDocument/didOpen",
        &json!({
            "textDocument": {
                "uri": uri,
                "languageId": language_id,
                "version": 1,
                "text": text,
            }
        }),
    );
}

/// Servers are keyed by their language. Each start has a generation: what an earlier start, or
/// its server, still says is ignored.
pub struct Client {
    root_path: String,
    connections: HashMap<String, Arc<Connection>>,
    capabilities: HashMap<String, Arc<ServerCapabilitiesInfo>>,
    generations: HashMap<String, u64>,
    states: BTreeMap<String, LanguageServerState>,
    diagnostics: Arc<Mutex<BTreeMap<String, Vec<Diagnostic>>>>,
    diagnostic_paths: HashMap<String, String>,
    pending_opens: HashMap<String, Vec<Opening>>,
    open_doc_languages: HashMap<String, String>,
    documents: Arc<Documents>,
}

fn diagnostic_severity_rank(severity: Option<lsp_types::DiagnosticSeverity>) -> u8 {
    match severity {
        Some(lsp_types::DiagnosticSeverity::ERROR) => 0,
        Some(lsp_types::DiagnosticSeverity::WARNING) => 1,
        Some(lsp_types::DiagnosticSeverity::INFORMATION) => 2,
        Some(lsp_types::DiagnosticSeverity::HINT) => 3,
        _ => 4,
    }
}

/// Sorts diagnostics deterministically by span start, span end, severity (most severe first),
/// then message, normalizing any reversed range where `end < start`.
pub fn sort_diagnostics_by_span(diags: &mut [Diagnostic]) {
    for diag in diags.iter_mut() {
        let start = (diag.range.start.line, diag.range.start.character);
        let end = (diag.range.end.line, diag.range.end.character);
        if end < start {
            std::mem::swap(&mut diag.range.start, &mut diag.range.end);
        }
    }
    diags.sort_by(|a, b| {
        (
            a.range.start.line,
            a.range.start.character,
            a.range.end.line,
            a.range.end.character,
            diagnostic_severity_rank(a.severity),
            a.message.as_str(),
        )
            .cmp(&(
                b.range.start.line,
                b.range.start.character,
                b.range.end.line,
                b.range.end.character,
                diagnostic_severity_rank(b.severity),
                b.message.as_str(),
            ))
    });
}

impl Client {
    pub fn new(root_path: String) -> Self {
        Self {
            root_path,
            connections: HashMap::new(),
            capabilities: HashMap::new(),
            generations: HashMap::new(),
            states: BTreeMap::new(),
            diagnostics: Arc::default(),
            diagnostic_paths: HashMap::new(),
            pending_opens: HashMap::new(),
            open_doc_languages: HashMap::new(),
            documents: Arc::default(),
        }
    }

    pub fn root_path(&self) -> &str {
        &self.root_path
    }

    pub fn capabilities_for(&self, language: &str) -> Option<&ServerCapabilitiesInfo> {
        self.capabilities.get(language).map(Arc::as_ref)
    }

    pub fn states(&self) -> &BTreeMap<String, LanguageServerState> {
        &self.states
    }

    pub fn state_for(&self, language: &str) -> LanguageServerState {
        self.states
            .get(language)
            .cloned()
            .unwrap_or(LanguageServerState {
                status: LanguageServerStatus::Stopped,
                message: None,
            })
    }

    pub fn clear_diagnostics_for_uri(&mut self, uri: &str) {
        let key = canonical_uri_key(uri);
        self.diagnostics.lock_recover().remove(&key);
        self.diagnostic_paths.remove(&key);
    }

    pub fn diagnostics_for_uri(&self, uri: &str) -> Vec<Diagnostic> {
        self.diagnostics
            .lock_recover()
            .get(&canonical_uri_key(uri))
            .cloned()
            .unwrap_or_default()
    }

    pub fn all_diagnostics(&self) -> Vec<FileDiagnostic> {
        let mut out = Vec::new();
        for (uri, list) in self.diagnostics.lock_recover().iter() {
            let path = self.diagnostic_paths.get(uri).unwrap_or(uri);
            for diag in list {
                out.push(FileDiagnostic {
                    path: path.clone(),
                    diagnostic: diag.clone(),
                });
            }
        }
        out
    }

    pub fn file_uri(&self, rel_path: &str) -> String {
        path_uri(&Path::new(&self.root_path).join(rel_path))
    }

    fn next_generation(&mut self, language: &str) -> u64 {
        let next = self.generations.get(language).copied().unwrap_or(0) + 1;
        self.generations.insert(language.to_string(), next);
        next
    }

    pub fn is_current(&self, language: &str, generation: u64) -> bool {
        self.generations.get(language).copied() == Some(generation)
    }

    /// Marks the server as connecting and returns the generation of this start.
    pub fn begin_start(&mut self, language: &str) -> u64 {
        let generation = self.next_generation(language);
        self.states.insert(
            language.to_string(),
            LanguageServerState {
                status: LanguageServerStatus::Connecting,
                message: None,
            },
        );
        generation
    }

    fn set_state(&mut self, language: &str, generation: u64, state: LanguageServerState) -> bool {
        let current = self.is_current(language, generation);
        if current {
            self.states.insert(language.to_string(), state);
        }
        current
    }

    /// `false` when a later start replaced this one.
    pub fn not_installed(&mut self, language: &str, generation: u64) -> bool {
        self.set_state(language, generation, not_installed_state(language))
    }

    /// The server process could not be started. `false` when a later start replaced this one.
    pub fn start_failed(&mut self, language: &str, generation: u64, error: &str) -> bool {
        let state = classify_server_failure(language, Some(error));
        self.set_state(language, generation, state)
    }

    /// Takes a started server and asks it to initialize. Give the answer to
    /// [`Self::finish_start`].
    pub fn connect(
        &mut self,
        language: &str,
        connection: Connection,
        initialization_options: &Value,
        process_id: u32,
    ) -> Reply<Value> {
        let connection = Arc::new(connection);
        self.connections
            .insert(language.to_string(), Arc::clone(&connection));
        connection.request(
            "initialize",
            &json!({
                "processId": process_id,
                "rootUri": path_uri(Path::new(&self.root_path)),
                "initializationOptions": initialization_options,
                "capabilities": client_capabilities()
            }),
            Ok,
        )
    }

    pub fn finish_start(
        &mut self,
        language: &str,
        generation: u64,
        result: Result<Value, String>,
    ) -> Startup {
        if !self.is_current(language, generation) {
            return Startup::Stale;
        }
        match result {
            Ok(init_result) => {
                let capabilities = ServerCapabilitiesInfo::from_initialize_result(&init_result);
                self.capabilities
                    .insert(language.to_string(), Arc::new(capabilities));
                let connection = self.connections.get(language);
                if let Some(conn) = connection {
                    conn.notify("initialized", &json!({}));
                }
                self.states.insert(
                    language.to_string(),
                    LanguageServerState {
                        status: LanguageServerStatus::Ready,
                        message: None,
                    },
                );
                if let Some(pending) = self.pending_opens.remove(language)
                    && let Some(conn) = self.connections.get(language)
                {
                    for opening in pending {
                        did_open(conn, &opening.uri, &opening.language_id, &opening.text);
                    }
                }
                Startup::Ready
            }
            Err(err) => {
                let stop = self.disconnect(language);
                self.capabilities.remove(language);
                let state = classify_server_failure(language, Some(&err));
                self.states.insert(language.to_string(), state);
                Startup::Failed { stop }
            }
        }
    }

    /// Forgets a server's connection and returns the process still to be stopped.
    pub fn disconnect(&mut self, language: &str) -> Option<u32> {
        self.connections.remove(language).map(|conn| {
            conn.shutdown_and_exit();
            conn.server_id()
        })
    }

    /// Forgets every server and document, and returns the processes still to be stopped.
    pub fn reset(&mut self) -> Vec<u32> {
        let ids = self
            .connections
            .drain()
            .map(|(_, c)| {
                c.shutdown_and_exit();
                c.server_id()
            })
            .collect();
        let langs: Vec<String> = self
            .generations
            .keys()
            .chain(self.states.keys())
            .cloned()
            .collect();
        for lang in langs {
            self.next_generation(&lang);
        }
        self.states.clear();
        self.capabilities.clear();
        self.diagnostics.lock_recover().clear();
        self.diagnostic_paths.clear();
        self.pending_opens.clear();
        self.open_doc_languages.clear();
        self.documents.clear();
        ids
    }

    /// Returns whether any document is currently open for `server_lang`.
    pub fn has_open_documents(&self, server_lang: &str) -> bool {
        self.open_doc_languages
            .values()
            .any(|lang| lang == server_lang)
    }

    /// Tells the server about an opened document, or keeps it until the server is ready.
    /// `true` means no server runs or is starting for it: start one.
    pub fn did_open(
        &mut self,
        rel_path: &str,
        editor_lang: &str,
        server_lang: &str,
        text: String,
    ) -> bool {
        let uri = self.file_uri(rel_path);
        self.open_doc_languages
            .insert(canonical_uri_key(&uri), server_lang.to_string());
        self.documents.open(&uri, &text);
        let language_id = if rel_path.ends_with(".tsx") {
            "typescriptreact"
        } else if rel_path.ends_with(".jsx") {
            "javascriptreact"
        } else {
            editor_lang
        };

        if let Some(conn) = self.connections.get(server_lang) {
            did_open(conn, &uri, language_id, &text);
            return false;
        }

        let is_connecting = self
            .states
            .get(server_lang)
            .is_some_and(|s| s.status == LanguageServerStatus::Connecting);
        self.pending_opens
            .entry(server_lang.to_string())
            .or_default()
            .push(Opening {
                uri,
                language_id: language_id.to_string(),
                text,
            });
        !is_connecting
    }

    /// Keeps an edit for [`Self::flush_change`]. `false` when there is nothing to send.
    pub fn queue_change(&mut self, rel_path: &str, text: String) -> bool {
        self.documents.queue(self.file_uri(rel_path), text)
    }

    pub fn flush_change(&self, server_lang: &str, uri: &str) {
        if let Some(conn) = self.connections.get(server_lang) {
            self.documents.flush(uri, conn, None);
        }
    }

    pub fn did_save(&self, rel_path: &str, server_lang: &str, text: &str) {
        let Some(conn) = self.connections.get(server_lang) else {
            return;
        };
        let uri = self.file_uri(rel_path);
        self.documents.flush(&uri, conn, Some(text));
        conn.notify(
            "textDocument/didSave",
            &json!({
                "textDocument": { "uri": uri },
                "text": text,
            }),
        );
    }

    pub fn did_close(&mut self, rel_path: &str, server_lang: Option<&str>) {
        let uri = self.file_uri(rel_path);
        let key = canonical_uri_key(&uri);
        self.open_doc_languages.remove(&key);
        self.documents.close(&uri);
        self.diagnostics.lock_recover().remove(&key);
        self.diagnostic_paths.remove(&key);
        if let Some(conn) = server_lang.and_then(|lang| self.connections.get(lang)) {
            conn.notify(
                "textDocument/didClose",
                &json!({ "textDocument": { "uri": uri } }),
            );
        }
    }

    /// Routes one message from the server of start `generation`: answers go to their
    /// [`Reply`], server-to-client requests are answered, and an exit or diagnostics change the
    /// client. `locate` turns a new document URI into the path to list it under. Returns whether
    /// state or diagnostics changed.
    pub fn handle_server_message(
        &mut self,
        language: &str,
        generation: u64,
        pending: &PendingResponses,
        raw: &str,
        locate: impl FnOnce(&str) -> String,
    ) -> bool {
        if !self.is_current(language, generation) {
            return false;
        }
        let Ok(value) = serde_json::from_str::<Value>(raw) else {
            return false;
        };
        let method = value.get("method").and_then(Value::as_str);
        // Server-to-client requests carry both `id` and `method`; respond without touching
        // `PendingResponses`.
        if let (Some(id), Some(method)) = (value.get("id"), method) {
            if let Some(conn) = self.connections.get(language) {
                let result = match method {
                    "workspace/configuration" => {
                        let items = value
                            .pointer("/params/items")
                            .and_then(Value::as_array)
                            .map(|items| {
                                items
                                    .iter()
                                    .map(|item| {
                                        if item.get("section").and_then(Value::as_str)
                                            == Some("rust-analyzer")
                                        {
                                            rust_analyzer_settings()
                                        } else {
                                            Value::Null
                                        }
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        Value::Array(items)
                    }
                    _ => Value::Null,
                };
                conn.respond(id, &result);
            }
            return false;
        }
        if method.is_none()
            && let Some(id) = value.get("id").and_then(Value::as_i64)
        {
            let result = match value.get("error") {
                Some(err) => Err(err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("LSP error")
                    .to_string()),
                None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
            };
            pending.resolve(id, result);
            return false;
        }

        let Some(method) = method else {
            return false;
        };
        if method == "$/oxide/serverExited" {
            let reason = value.pointer("/params/message").and_then(Value::as_str);
            self.next_generation(language);
            pending.fail_all("Language server exited");
            self.connections.remove(language);
            self.capabilities.remove(language);
            let state = classify_server_failure(language, reason);
            self.states.insert(language.to_string(), state);
            return true;
        }
        if method == "textDocument/publishDiagnostics"
            && let Some(params) = value.get("params")
            && let Some(uri) = params.get("uri").and_then(Value::as_str)
            && let Some(diags_val) = params.get("diagnostics")
            && let Ok(mut diags) = serde_json::from_value::<Vec<Diagnostic>>(diags_val.clone())
        {
            sort_diagnostics_by_span(&mut diags);
            let key = canonical_uri_key(uri);
            self.diagnostic_paths
                .entry(key.clone())
                .or_insert_with(|| locate(uri));
            self.diagnostics.lock_recover().insert(key, diags);
            return true;
        }
        false
    }

    pub fn session(&self, server_lang: &str, rel_path: &str) -> Option<DocumentSession> {
        let conn = Arc::clone(self.connections.get(server_lang)?);
        Some(DocumentSession {
            conn,
            uri: self.file_uri(rel_path),
            capabilities: self
                .capabilities
                .get(server_lang)
                .cloned()
                .unwrap_or_default(),
            documents: Arc::clone(&self.documents),
            diagnostics: Arc::clone(&self.diagnostics),
        })
    }

    fn offers(&self, server_lang: &str, offer: fn(&ServerCapabilitiesInfo) -> bool) -> bool {
        self.connections.contains_key(server_lang)
            && self.capabilities.get(server_lang).is_some_and(|c| offer(c))
    }

    pub fn supports_document_symbols(&self, server_lang: &str) -> bool {
        self.offers(server_lang, |c| c.document_symbol_provider)
    }

    pub fn supports_references(&self, server_lang: &str) -> bool {
        self.offers(server_lang, |c| c.references_provider)
    }

    pub fn supports_implementation(&self, server_lang: &str) -> bool {
        self.offers(server_lang, |c| c.implementation_provider)
    }

    pub fn supports_type_definition(&self, server_lang: &str) -> bool {
        self.offers(server_lang, |c| c.type_definition_provider)
    }

    pub fn supports_workspace_symbols(&self, server_lang: &str) -> bool {
        self.offers(server_lang, |c| c.workspace_symbol_provider)
    }

    pub fn workspace_symbols(
        &self,
        server_lang: &str,
        query: &str,
    ) -> Result<Reply<Option<WorkspaceSymbolResponse>>, String> {
        let Some(conn) = self.connections.get(server_lang) else {
            return Err("No active language server for this file.".to_string());
        };
        if !self.supports_workspace_symbols(server_lang) {
            return Err("Active language server does not support workspace symbols.".to_string());
        }
        Ok(
            conn.request("workspace/symbol", &json!({ "query": query }), |val| {
                messages::optional(val)
                    .map_err(|e| format!("Invalid workspace/symbol response: {e}"))
            }),
        )
    }

    /// Queries `workspace/symbol` across all currently ready language servers that advertise
    /// `workspaceSymbolProvider`.
    pub fn ready_workspace_symbol_languages(&self) -> Vec<String> {
        self.connections
            .keys()
            .filter(|lang| self.supports_workspace_symbols(lang))
            .cloned()
            .collect()
    }

    pub fn supports_formatting(&self, server_lang: &str) -> bool {
        self.offers(server_lang, |c| c.document_formatting_provider)
    }

    pub fn supports_range_formatting(&self, server_lang: &str) -> bool {
        self.offers(server_lang, |c| c.document_range_formatting_provider)
    }

    pub fn supports_inlay_hints(&self, server_lang: &str) -> bool {
        self.offers(server_lang, |c| c.inlay_hint_provider)
    }

    pub fn supports_document_highlights(&self, server_lang: &str) -> bool {
        self.offers(server_lang, |c| c.document_highlight_provider)
    }

    pub fn rename_support(&self, server_lang: &str) -> Option<(bool, bool)> {
        if !self.connections.contains_key(server_lang) {
            return None;
        }
        let caps = self.capabilities.get(server_lang)?;
        Some((caps.rename_provider, caps.rename_prepare_provider))
    }

    fn flush_and_request<T>(
        &self,
        server_lang: &str,
        uri: &str,
        current_text: Option<&str>,
        method: &str,
        params: &Value,
        parse: impl FnOnce(Value) -> Result<T, String> + Send + 'static,
    ) -> Option<Reply<T>> {
        let conn = self.connections.get(server_lang)?;
        self.documents.flush(uri, conn, current_text);
        Some(conn.request(method, params, parse))
    }

    pub fn document_symbols(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: Option<&str>,
    ) -> Result<Reply<Vec<DocumentSymbolItem>>, String> {
        let no_server = || "No active language server for this file.".to_string();
        if !self.connections.contains_key(server_lang) {
            return Err(no_server());
        }
        if !self.supports_document_symbols(server_lang) {
            return Err("Active language server does not support document symbols.".to_string());
        }
        let uri = self.file_uri(rel_path);
        self.flush_and_request(
            server_lang,
            &uri,
            current_text,
            "textDocument/documentSymbol",
            &json!({ "textDocument": { "uri": uri } }),
            |val| {
                let response: Option<DocumentSymbolResponse> = messages::optional(val)?;
                Ok(response.map(flatten_document_symbols).unwrap_or_default())
            },
        )
        .ok_or_else(no_server)
    }

    pub fn format_document(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: &str,
        options: FormatOptions,
    ) -> Option<Reply<Vec<TextEdit>>> {
        if !self.supports_formatting(server_lang) {
            return None;
        }
        let uri = self.file_uri(rel_path);
        self.flush_and_request(
            server_lang,
            &uri,
            Some(current_text),
            "textDocument/formatting",
            &json!({
                "textDocument": { "uri": uri },
                "options": {
                    "tabSize": options.tab_size,
                    "insertSpaces": options.insert_spaces,
                },
            }),
            |val| {
                messages::optional(val)
                    .map(Option::unwrap_or_default)
                    .map_err(|e| format!("Invalid formatting response: {e}"))
            },
        )
    }

    pub fn format_range(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: &str,
        range: lsp_types::Range,
        options: FormatOptions,
    ) -> Option<Reply<Vec<TextEdit>>> {
        if !self.supports_range_formatting(server_lang) {
            return None;
        }
        let uri = self.file_uri(rel_path);
        self.flush_and_request(
            server_lang,
            &uri,
            Some(current_text),
            "textDocument/rangeFormatting",
            &json!({
                "textDocument": { "uri": uri },
                "range": range,
                "options": {
                    "tabSize": options.tab_size,
                    "insertSpaces": options.insert_spaces,
                },
            }),
            |val| {
                messages::optional(val)
                    .map(Option::unwrap_or_default)
                    .map_err(|e| format!("Invalid rangeFormatting response: {e}"))
            },
        )
    }

    pub fn prepare_rename(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: &str,
        position: Position,
    ) -> Option<Reply<Option<PrepareRenameResponse>>> {
        if self.rename_support(server_lang)? != (true, true) {
            return None;
        }
        let uri = self.file_uri(rel_path);
        self.flush_and_request(
            server_lang,
            &uri,
            Some(current_text),
            "textDocument/prepareRename",
            &json!({
                "textDocument": { "uri": uri },
                "position": position,
            }),
            |val| {
                messages::optional(val).map_err(|e| format!("Invalid prepareRename response: {e}"))
            },
        )
    }

    pub fn rename(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: &str,
        position: Position,
        new_name: &str,
    ) -> Option<Reply<Option<WorkspaceEdit>>> {
        if !self.rename_support(server_lang)?.0 {
            return None;
        }
        let uri = self.file_uri(rel_path);
        self.flush_and_request(
            server_lang,
            &uri,
            Some(current_text),
            "textDocument/rename",
            &json!({
                "textDocument": { "uri": uri },
                "position": position,
                "newName": new_name,
            }),
            |val| messages::optional(val).map_err(|e| format!("Invalid rename response: {e}")),
        )
    }
}
