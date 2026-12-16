//! Native per-Project LSP client manager backed by `oxide-core`'s language server process bridge.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::component::input::{
    CodeActionProvider, CompletionProvider, DefinitionProvider, DocumentColorProvider,
    DocumentRangeSemanticTokensProvider, EditorState, HoverProvider, Rope, RopeExt as _,
};
use gpui_kit::{App, AsyncApp, Context, Entity, SharedString, Task, Window};
use lsp_types::{
    CodeAction, CodeActionOrCommand, ColorInformation, CompletionContext, CompletionItem,
    CompletionResponse, Diagnostic, DocumentSymbolResponse, Hover, InlineCompletionContext,
    InlineCompletionResponse, Location, LocationLink, Position, PrepareRenameResponse,
    Range as LspRange, SemanticTokens, SemanticTokensLegend, SignatureHelp,
    SignatureHelpTriggerKind, TextEdit, WorkspaceEdit,
};
use oxide_code::navigation::{DocumentSymbolItem, flatten_document_symbols};
use oxide_code::workspace_edit;
use oxide_core::{Core, LockExt as _};
use serde_json::{Value, json};
use url::Url;

pub use oxide_code::lsp::{
    LanguageServerState, LanguageServerStatus, ServerCapabilitiesInfo, active_parameter_byte_range,
    canonical_uri_key, classify_server_failure, not_installed_state, server_binary_display_name,
    server_language_display_name, should_trigger_signature_help,
};
use oxide_code::lsp::{
    client_capabilities, filter_semantic_tokens_to_range, normalize_completion_context,
    should_trigger_completion, simplify_verbatim_path,
};

use crate::bridge::{CoreGlobal, bridge_channel};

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

#[derive(Debug, Clone)]
pub struct SignatureHelpRequest<'a> {
    pub trigger_kind: SignatureHelpTriggerKind,
    pub trigger_character: Option<&'a str>,
    pub is_retrigger: bool,
    pub active_signature_help: Option<&'a SignatureHelp>,
}

#[derive(Debug, Clone)]
struct DocSyncState {
    version: i32,
    last_sent_text: String,
    pending_text: Option<String>,
}

type DocSyncMap = Arc<Mutex<HashMap<String, DocSyncState>>>;
struct ResponseSlot {
    value: Mutex<Option<Result<Value, String>>>,
    waker: Mutex<Option<std::task::Waker>>,
}

impl ResponseSlot {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            value: Mutex::new(None),
            waker: Mutex::new(None),
        })
    }

    fn resolve(&self, res: Result<Value, String>) {
        *self.value.lock_recover() = Some(res);
        if let Some(waker) = self.waker.lock_recover().take() {
            waker.wake();
        }
    }
}

struct ResponseFuture {
    slot: Arc<ResponseSlot>,
}

impl Future for ResponseFuture {
    type Output = Result<Value, String>;

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        if let Some(res) = self.slot.value.lock_recover().take() {
            return std::task::Poll::Ready(res);
        }
        *self.slot.waker.lock_recover() = Some(cx.waker().clone());
        if let Some(res) = self.slot.value.lock_recover().take() {
            return std::task::Poll::Ready(res);
        }
        std::task::Poll::Pending
    }
}

async fn await_response(
    slot: Arc<ResponseSlot>,
    timeout: Duration,
    executor: gpui_kit::BackgroundExecutor,
) -> Result<Value, String> {
    let mut timer = std::pin::pin!(executor.timer(timeout));
    let mut resp = std::pin::pin!(ResponseFuture { slot });
    std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(res) = resp.as_mut().poll(cx) {
            return std::task::Poll::Ready(res);
        }
        if timer.as_mut().poll(cx).is_ready() {
            return std::task::Poll::Ready(Err("LSP request timed out".to_string()));
        }
        std::task::Poll::Pending
    })
    .await
}

type PendingMap = Arc<Mutex<HashMap<i64, Arc<ResponseSlot>>>>;

struct ServerConnection {
    server_id: u32,
    next_id: AtomicI64,
    pending: PendingMap,
    _reader_task: Task<()>,
}

impl ServerConnection {
    fn send_raw(&self, core: &Core, msg: &Value) -> Result<(), String> {
        let encoded = serde_json::to_string(msg).map_err(|e| e.to_string())?;
        core.language_server_message(self.server_id, &encoded)
            .map_err(|e| e.to_string())
    }

    fn notify(&self, core: &Core, method: &str, params: &Value) -> Result<(), String> {
        self.send_raw(
            core,
            &json!({
                "jsonrpc": "2.0",
                "method": method,
                "params": params,
            }),
        )
    }

    fn request_async(&self, core: &Core, method: &str, params: &Value) -> Arc<ResponseSlot> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let slot = ResponseSlot::new();
        self.pending.lock_recover().insert(id, Arc::clone(&slot));
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = self.send_raw(core, &msg)
            && let Some(slot) = self.pending.lock_recover().remove(&id)
        {
            slot.resolve(Err(err));
        }
        slot
    }
}

/// Manages up to one language server per managed language for a single Project checkout.
pub struct LspManager {
    project_id: u32,
    root_path: String,
    connections: HashMap<String, Arc<ServerConnection>>,
    capabilities: HashMap<String, Arc<ServerCapabilitiesInfo>>,
    generations: HashMap<String, u64>,
    states: BTreeMap<String, LanguageServerState>,
    diagnostics: BTreeMap<String, Vec<Diagnostic>>,
    diagnostic_paths: HashMap<String, String>,
    shared_diagnostics: Arc<Mutex<BTreeMap<String, Vec<Diagnostic>>>>,
    opened_uris: HashMap<String, String>,
    pending_opens: HashMap<String, Vec<(String, String, String)>>,
    doc_sync: DocSyncMap,
    debounce_tasks: HashMap<String, Task<()>>,
    /// Called whenever server state or diagnostics change, always while the view that owns this
    /// `LspManager` is being updated, so it must not update that view synchronously: defer the
    /// update with `cx.defer`.
    on_update: Arc<dyn Fn(&mut App)>,
}

impl LspManager {
    pub fn new(project_id: u32, root_path: String, on_update: Arc<dyn Fn(&mut App)>) -> Self {
        Self {
            project_id,
            root_path,
            connections: HashMap::new(),
            capabilities: HashMap::new(),
            generations: HashMap::new(),
            states: BTreeMap::new(),
            diagnostics: BTreeMap::new(),
            diagnostic_paths: HashMap::new(),
            shared_diagnostics: Arc::new(Mutex::new(BTreeMap::new())),
            opened_uris: HashMap::new(),
            pending_opens: HashMap::new(),
            doc_sync: Arc::new(Mutex::new(HashMap::new())),
            debounce_tasks: HashMap::new(),
            on_update,
        }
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

    pub fn diagnostics_for_uri(&self, uri: &str) -> &[Diagnostic] {
        let key = canonical_uri_key(uri);
        self.diagnostics.get(&key).map(Vec::as_slice).unwrap_or(&[])
    }

    fn resolve_diagnostic_path(&self, uri: &str) -> String {
        uri.parse::<lsp_types::Uri>()
            .ok()
            .and_then(|parsed| Self::resolve_project_file_uri(&self.root_path, &parsed).ok())
            .unwrap_or_else(|| {
                let canonical_root = std::fs::canonicalize(&self.root_path);
                Url::parse(uri)
                    .ok()
                    .and_then(|u| u.to_file_path().ok())
                    .map(|p| {
                        let simplified_p = simplify_verbatim_path(&p);
                        let rel = canonical_root
                            .as_ref()
                            .ok()
                            .and_then(|root| {
                                simplified_p.strip_prefix(simplify_verbatim_path(root)).ok()
                            })
                            .or_else(|| simplified_p.strip_prefix(&self.root_path).ok())
                            .unwrap_or(&simplified_p);
                        rel.to_string_lossy().replace('\\', "/")
                    })
                    .unwrap_or_else(|| uri.to_string())
            })
    }

    pub fn all_diagnostics(&self) -> Vec<FileDiagnostic> {
        let mut out = Vec::new();
        for (uri, list) in &self.diagnostics {
            if list.is_empty() {
                continue;
            }
            let path = self
                .diagnostic_paths
                .get(uri)
                .cloned()
                .unwrap_or_else(|| self.resolve_diagnostic_path(uri));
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
        let full = Path::new(&self.root_path).join(rel_path);
        let simplified = simplify_verbatim_path(&full);
        Url::from_file_path(&simplified)
            .map(|u| canonical_uri_key(u.as_str()))
            .unwrap_or_else(|()| {
                let raw = simplified.to_string_lossy().replace('\\', "/");
                if raw.starts_with('/') {
                    format!("file://{raw}")
                } else {
                    format!("file:///{raw}")
                }
            })
    }

    /// Resolves a `file://` URI to a relative path inside `root_path`.
    ///
    /// Delegates to [`workspace_edit::resolve_project_uri`] so ADR-0016
    /// path containment and regular-file checks live in one place.
    pub fn resolve_project_file_uri(
        root_path: &str,
        uri: &lsp_types::Uri,
    ) -> Result<String, String> {
        workspace_edit::resolve_project_uri(root_path, uri)
    }

    fn next_generation(&mut self, language: &str) -> u64 {
        let next = self.generations.get(language).copied().unwrap_or(0) + 1;
        self.generations.insert(language.to_string(), next);
        next
    }

    pub fn did_open<V: 'static>(
        &mut self,
        rel_path: &str,
        editor_lang: &str,
        server_lang: Option<&str>,
        text: String,
        cx: &mut Context<V>,
        get_mgr: impl Fn(&mut V) -> &mut LspManager + Copy + 'static,
    ) {
        if !CoreGlobal::read(cx)
            .core
            .project_trusted(self.project_id)
            .unwrap_or(false)
        {
            return;
        }
        let Some(server_lang) = server_lang else {
            return;
        };
        let uri = self.file_uri(rel_path);
        self.opened_uris
            .insert(uri.clone(), server_lang.to_string());
        self.doc_sync.lock_recover().insert(
            uri.clone(),
            DocSyncState {
                version: 1,
                last_sent_text: text.clone(),
                pending_text: None,
            },
        );
        let lsp_lang_id = if rel_path.ends_with(".tsx") {
            "typescriptreact"
        } else if rel_path.ends_with(".jsx") {
            "javascriptreact"
        } else {
            editor_lang
        }
        .to_string();

        if let Some(conn) = self.connections.get(server_lang) {
            let core = &CoreGlobal::read(cx).core;
            let _notified = conn.notify(
                core,
                "textDocument/didOpen",
                &json!({
                    "textDocument": {
                        "uri": uri,
                        "languageId": lsp_lang_id,
                        "version": 1,
                        "text": text,
                    }
                }),
            );
            return;
        }

        let is_connecting = self
            .states
            .get(server_lang)
            .is_some_and(|s| s.status == LanguageServerStatus::Connecting);
        self.pending_opens
            .entry(server_lang.to_string())
            .or_default()
            .push((uri, lsp_lang_id, text));
        if is_connecting {
            return;
        }

        let srv_for_ready = server_lang.to_string();
        self.start_server(server_lang.to_string(), cx, get_mgr, move |conn, core| {
            // Note: `pending_opens` for `srv_for_ready` will also be flushed in `start_server` on_ready.
            let _ = (&conn, &core, &srv_for_ready);
        });
    }

    pub fn did_change<V: 'static>(
        &mut self,
        rel_path: &str,
        server_lang: Option<&str>,
        text: String,
        cx: &mut Context<V>,
        get_mgr: impl Fn(&mut V) -> &mut LspManager + Copy + 'static,
    ) {
        let Some(server_lang) = server_lang else {
            return;
        };
        let uri = self.file_uri(rel_path);
        {
            let mut guard = self.doc_sync.lock_recover();
            let state = guard.entry(uri).or_insert_with(|| DocSyncState {
                version: 1,
                last_sent_text: String::new(),
                pending_text: None,
            });
            if state.last_sent_text == text && state.pending_text.is_none() {
                return;
            }
            state.pending_text = Some(text);
        }
        self.did_change_debounced(rel_path, Some(server_lang), 0, String::new(), cx, get_mgr);
    }

    pub fn did_change_debounced<V: 'static>(
        &mut self,
        rel_path: &str,
        server_lang: Option<&str>,
        _version: i32,
        _text: String,
        cx: &mut Context<V>,
        get_mgr: impl Fn(&mut V) -> &mut LspManager + Copy + 'static,
    ) {
        let Some(server_lang) = server_lang.map(str::to_string) else {
            return;
        };
        let uri = self.file_uri(rel_path);
        let task = cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(Duration::from_millis(180))
                .await;
            let _updated = this.update(cx, |view, cx| {
                let core = Arc::clone(&CoreGlobal::read(cx).core);
                let mgr = get_mgr(view);
                if let Some(conn) = mgr.connections.get(&server_lang) {
                    flush_doc_sync(&mgr.doc_sync, &uri, conn, &core, None);
                }
            });
        });
        self.debounce_tasks.insert(rel_path.to_string(), task);
    }

    pub fn did_save(&self, rel_path: &str, server_lang: Option<&str>, text: &str, cx: &App) {
        let Some(server_lang) = server_lang else {
            return;
        };
        let Some(conn) = self.connections.get(server_lang) else {
            return;
        };
        let uri = self.file_uri(rel_path);
        let core = &CoreGlobal::read(cx).core;
        flush_doc_sync(&self.doc_sync, &uri, conn, core, Some(text));
        let _notified = conn.notify(
            core,
            "textDocument/didSave",
            &json!({
                "textDocument": { "uri": uri },
                "text": text,
            }),
        );
    }

    pub fn did_close(&mut self, rel_path: &str, server_lang: Option<&str>, cx: &App) {
        self.debounce_tasks.remove(rel_path);
        let uri = self.file_uri(rel_path);
        let key = canonical_uri_key(&uri);
        self.doc_sync.lock_recover().remove(&uri);
        self.opened_uris.remove(&uri);
        self.diagnostics.remove(&key);
        self.diagnostic_paths.remove(&key);
        self.shared_diagnostics.lock_recover().remove(&key);
        let Some(server_lang) = server_lang else {
            return;
        };
        if let Some(conn) = self.connections.get(server_lang) {
            let core = &CoreGlobal::read(cx).core;
            let _notified = conn.notify(
                core,
                "textDocument/didClose",
                &json!({ "textDocument": { "uri": uri } }),
            );
        }
    }

    pub fn restart_server<V: 'static>(
        &mut self,
        language: &str,
        cx: &mut Context<V>,
        get_mgr: impl Fn(&mut V) -> &mut LspManager + Copy + 'static,
    ) {
        if !CoreGlobal::read(cx)
            .core
            .project_trusted(self.project_id)
            .unwrap_or(false)
        {
            return;
        }
        if let Some(old) = self.connections.remove(language) {
            let core = Arc::clone(&CoreGlobal::read(cx).core);
            cx.background_executor()
                .spawn(async move {
                    core.stop_language_server(old.server_id);
                })
                .detach();
        }
        self.start_server(language.to_string(), cx, get_mgr, |_, _| {});
    }

    pub fn stop_all(&mut self, cx: &App) {
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let ids: Vec<u32> = self.connections.drain().map(|(_, c)| c.server_id).collect();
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
        self.diagnostics.clear();
        self.diagnostic_paths.clear();
        self.shared_diagnostics.lock_recover().clear();
        self.opened_uris.clear();
        self.pending_opens.clear();
        self.doc_sync.lock_recover().clear();
        self.debounce_tasks.clear();
        if ids.is_empty() {
            return;
        }
        cx.background_executor()
            .spawn(async move {
                for id in ids {
                    core.stop_language_server(id);
                }
            })
            .detach();
    }

    fn start_server<V: 'static>(
        &mut self,
        language: String,
        cx: &mut Context<V>,
        get_mgr: impl Fn(&mut V) -> &mut LspManager + Copy + 'static,
        on_ready: impl FnOnce(&ServerConnection, &Core) + 'static,
    ) {
        let generation = self.next_generation(&language);
        self.states.insert(
            language.clone(),
            LanguageServerState {
                status: LanguageServerStatus::Connecting,
                message: None,
            },
        );
        (self.on_update)(cx);

        let project_id = self.project_id;
        let root_simplified = simplify_verbatim_path(Path::new(&self.root_path));
        let root_uri = Url::from_file_path(&root_simplified)
            .map(|u| canonical_uri_key(u.as_str()))
            .unwrap_or_else(|()| {
                let raw = root_simplified.to_string_lossy().replace('\\', "/");
                if raw.starts_with('/') {
                    format!("file://{raw}")
                } else {
                    format!("file:///{raw}")
                }
            });
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let lang_for_bg = language.clone();

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let tools = core.language_tools();
            let installed = tools
                .iter()
                .any(|t| t.language == lang_for_bg && t.installed);
            if !installed {
                let _updated = this.update(cx, |view, cx| {
                    let mgr = get_mgr(view);
                    if mgr.generations.get(&language).copied() == Some(generation) {
                        let state = not_installed_state(&language);
                        mgr.states.insert(language, state);
                        (mgr.on_update)(cx);
                    }
                });
                return;
            }

            let start_result = cx
                .background_executor()
                .spawn({
                    let core = Arc::clone(&core);
                    let lang = lang_for_bg.clone();
                    async move { core.start_language_server(project_id, &lang) }
                })
                .await;

            match start_result {
                Ok((summary, rx)) => {
                    let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
                    let pending_reader = Arc::clone(&pending);
                    let lang_reader = language.clone();

                    let _updated = this.update(cx, |view, cx| {
                        let server_id = summary.id;
                        let init_options: Value =
                            serde_json::from_str(&summary.initialization_options)
                                .unwrap_or_else(|_| json!({}));
                        let mgr = get_mgr(view);
                        if mgr.generations.get(&language).copied() != Some(generation) {
                            let core_stop = Arc::clone(&core);
                            cx.background_executor()
                                .spawn(async move {
                                    core_stop.stop_language_server(server_id);
                                })
                                .detach();
                            return;
                        }

                        let reader_task = bridge_channel(rx, cx, move |view, messages, cx| {
                            let mgr = get_mgr(view);
                            if mgr.generations.get(&lang_reader).copied() != Some(generation) {
                                return;
                            }
                            for raw in messages {
                                mgr.handle_server_message(&lang_reader, &raw, &pending_reader, cx);
                            }
                        });

                        let conn = Arc::new(ServerConnection {
                            server_id,
                            next_id: AtomicI64::new(1),
                            pending,
                            _reader_task: reader_task,
                        });

                        let mgr = get_mgr(view);
                        mgr.connections.insert(language.clone(), Arc::clone(&conn));

                        let init_slot = conn.request_async(
                            &core,
                            "initialize",
                            &json!({
                                "processId": std::process::id(),
                                "rootUri": root_uri,
                                "initializationOptions": init_options,
                                "capabilities": client_capabilities()
                            }),
                        );
                        let conn_init = Arc::clone(&conn);
                        let core_init = Arc::clone(&core);
                        let lang_init = language.clone();
                        cx.spawn(async move |this, cx: &mut AsyncApp| {
                            let executor = cx.background_executor().clone();
                            let res =
                                await_response(init_slot, Duration::from_secs(15), executor).await;
                            let _updated = this.update(cx, |view, cx| {
                                let mgr = get_mgr(view);
                                if mgr.generations.get(&lang_init).copied() != Some(generation) {
                                    return;
                                }
                                match res {
                                    Ok(init_result) => {
                                        let caps = Arc::new(
                                            ServerCapabilitiesInfo::from_initialize_result(
                                                &init_result,
                                            ),
                                        );
                                        mgr.capabilities.insert(lang_init.clone(), caps);
                                        let _notified =
                                            conn_init.notify(&core_init, "initialized", &json!({}));
                                        mgr.states.insert(
                                            lang_init.clone(),
                                            LanguageServerState {
                                                status: LanguageServerStatus::Ready,
                                                message: None,
                                            },
                                        );
                                        if let Some(pending) = mgr.pending_opens.remove(&lang_init)
                                        {
                                            for (uri, lsp_lang_id, text) in pending {
                                                let _notified = conn_init.notify(
                                                    &core_init,
                                                    "textDocument/didOpen",
                                                    &json!({
                                                        "textDocument": {
                                                            "uri": uri,
                                                            "languageId": lsp_lang_id,
                                                            "version": 1,
                                                            "text": text,
                                                        }
                                                    }),
                                                );
                                            }
                                        }
                                        on_ready(&conn_init, &core_init);
                                    }
                                    Err(err) => {
                                        if let Some(old) = mgr.connections.remove(&lang_init) {
                                            let core_stop = Arc::clone(&core_init);
                                            cx.background_executor()
                                                .spawn(async move {
                                                    core_stop.stop_language_server(old.server_id);
                                                })
                                                .detach();
                                        }
                                        mgr.capabilities.remove(&lang_init);
                                        let state = classify_server_failure(&lang_init, Some(&err));
                                        mgr.states.insert(lang_init, state);
                                    }
                                }
                                (mgr.on_update)(cx);
                            });
                        })
                        .detach();
                    });
                }
                Err(err) => {
                    let _updated = this.update(cx, |view, cx| {
                        let mgr = get_mgr(view);
                        if mgr.generations.get(&language).copied() == Some(generation) {
                            let state = classify_server_failure(&language, Some(&err.to_string()));
                            mgr.states.insert(language, state);
                            (mgr.on_update)(cx);
                        }
                    });
                }
            }
        })
        .detach();
    }

    fn handle_server_message(
        &mut self,
        language: &str,
        raw: &str,
        pending: &PendingMap,
        cx: &mut App,
    ) {
        let Ok(value) = serde_json::from_str::<Value>(raw) else {
            return;
        };
        if let Some(id) = value.get("id").and_then(Value::as_i64) {
            if let Some(slot) = pending.lock_recover().remove(&id) {
                if let Some(err) = value.get("error") {
                    let msg = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("LSP error")
                        .to_string();
                    slot.resolve(Err(msg));
                } else {
                    let result = value.get("result").cloned().unwrap_or(Value::Null);
                    slot.resolve(Ok(result));
                }
            }
            return;
        }

        let Some(method) = value.get("method").and_then(Value::as_str) else {
            return;
        };
        if method == "$/oxide/serverExited" {
            let reason = value
                .pointer("/params/message")
                .and_then(Value::as_str)
                .map(str::to_string);
            self.next_generation(language);
            for (_, slot) in pending.lock_recover().drain() {
                slot.resolve(Err("Language server exited".to_string()));
            }
            self.connections.remove(language);
            self.capabilities.remove(language);
            let state = classify_server_failure(language, reason.as_deref());
            self.states.insert(language.to_string(), state);
            (self.on_update)(cx);
            return;
        }
        if method == "textDocument/publishDiagnostics"
            && let Some(params) = value.get("params")
            && let Some(uri) = params.get("uri").and_then(Value::as_str)
            && let Some(diags_val) = params.get("diagnostics")
            && let Ok(diags) = serde_json::from_value::<Vec<Diagnostic>>(diags_val.clone())
        {
            let key = canonical_uri_key(uri);
            if !self.diagnostic_paths.contains_key(&key) {
                let resolved = self.resolve_diagnostic_path(uri);
                self.diagnostic_paths.insert(key.clone(), resolved);
            }
            self.diagnostics.insert(key.clone(), diags.clone());
            self.shared_diagnostics.lock_recover().insert(key, diags);
            (self.on_update)(cx);
        }
    }

    pub fn provider_for(
        &self,
        server_lang: &str,
        rel_path: &str,
        apply_workspace_edit: Option<WorkspaceEditApplier>,
    ) -> Option<OxideLspProvider> {
        let conn = self.connections.get(server_lang)?.clone();
        let capabilities = self
            .capabilities
            .get(server_lang)
            .cloned()
            .unwrap_or_else(|| Arc::new(ServerCapabilitiesInfo::default()));
        Some(OxideLspProvider {
            conn,
            uri: self.file_uri(rel_path),
            capabilities,
            doc_sync: Arc::clone(&self.doc_sync),
            diagnostics: Arc::clone(&self.shared_diagnostics),
            apply_workspace_edit,
        })
    }

    pub fn supports_document_symbols(&self, server_lang: &str) -> bool {
        self.connections.contains_key(server_lang)
            && self
                .capabilities
                .get(server_lang)
                .is_some_and(|c| c.document_symbol_provider)
    }

    pub fn request_document_symbols(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: Option<&str>,
        cx: &App,
    ) -> Task<Result<Vec<DocumentSymbolItem>, String>> {
        let Some(conn) = self.connections.get(server_lang).cloned() else {
            return Task::ready(Err("No active language server for this file.".to_string()));
        };
        let supports = self
            .capabilities
            .get(server_lang)
            .is_some_and(|c| c.document_symbol_provider);
        if !supports {
            return Task::ready(Err(
                "Active language server does not support document symbols.".to_string(),
            ));
        }

        let uri = self.file_uri(rel_path);
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        flush_doc_sync(&self.doc_sync, &uri, &conn, &core, current_text);
        let slot = conn.request_async(
            &core,
            "textDocument/documentSymbol",
            &json!({ "textDocument": { "uri": uri } }),
        );
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            let val = await_response(slot, Duration::from_secs(5), executor).await?;
            if val.is_null() {
                return Ok(Vec::new());
            }
            let response: DocumentSymbolResponse =
                serde_json::from_value(val).map_err(|e| e.to_string())?;
            Ok(flatten_document_symbols(response))
        })
    }

    pub fn supports_formatting(&self, server_lang: &str) -> bool {
        self.connections.contains_key(server_lang)
            && self
                .capabilities
                .get(server_lang)
                .is_some_and(|c| c.document_formatting_provider)
    }

    pub fn rename_support(&self, server_lang: &str) -> Option<(bool, bool)> {
        if !self.connections.contains_key(server_lang) {
            return None;
        }
        let caps = self.capabilities.get(server_lang)?;
        Some((caps.rename_provider, caps.rename_prepare_provider))
    }

    fn flush_and_request_for_file(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: &str,
        method: &str,
        params: &Value,
        core: &Core,
    ) -> Option<Arc<ResponseSlot>> {
        let conn = self.connections.get(server_lang)?;
        let uri = self.file_uri(rel_path);
        flush_doc_sync(&self.doc_sync, &uri, conn, core, Some(current_text));
        Some(conn.request_async(core, method, params))
    }

    pub fn format_document(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: &str,
        options: FormatOptions,
        timeout: Duration,
        cx: &App,
    ) -> Option<Task<Result<Vec<TextEdit>, String>>> {
        if !self.supports_formatting(server_lang) {
            return None;
        }
        let uri = self.file_uri(rel_path);
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let slot = self.flush_and_request_for_file(
            server_lang,
            rel_path,
            current_text,
            "textDocument/formatting",
            &json!({
                "textDocument": { "uri": uri },
                "options": {
                    "tabSize": options.tab_size,
                    "insertSpaces": options.insert_spaces,
                },
            }),
            &core,
        )?;
        let executor = cx.background_executor().clone();
        Some(cx.background_executor().spawn(async move {
            let val = await_response(slot, timeout, executor).await?;
            if val.is_null() {
                return Ok(Vec::new());
            }
            serde_json::from_value::<Vec<TextEdit>>(val)
                .map_err(|e| format!("Invalid formatting response: {e}"))
        }))
    }

    pub fn prepare_rename(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: &str,
        position: Position,
        cx: &App,
    ) -> Option<Task<Result<Option<PrepareRenameResponse>, String>>> {
        let (rename_ok, prepare_ok) = self.rename_support(server_lang)?;
        if !rename_ok || !prepare_ok {
            return None;
        }
        let uri = self.file_uri(rel_path);
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let slot = self.flush_and_request_for_file(
            server_lang,
            rel_path,
            current_text,
            "textDocument/prepareRename",
            &json!({
                "textDocument": { "uri": uri },
                "position": position,
            }),
            &core,
        )?;
        let executor = cx.background_executor().clone();
        Some(cx.background_executor().spawn(async move {
            let val = await_response(slot, Duration::from_secs(5), executor).await?;
            if val.is_null() {
                return Ok(None);
            }
            serde_json::from_value::<PrepareRenameResponse>(val)
                .map(Some)
                .map_err(|e| format!("Invalid prepareRename response: {e}"))
        }))
    }

    pub fn rename(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: &str,
        position: Position,
        new_name: &str,
        cx: &App,
    ) -> Option<Task<Result<Option<WorkspaceEdit>, String>>> {
        let (rename_ok, _) = self.rename_support(server_lang)?;
        if !rename_ok {
            return None;
        }
        let uri = self.file_uri(rel_path);
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let slot = self.flush_and_request_for_file(
            server_lang,
            rel_path,
            current_text,
            "textDocument/rename",
            &json!({
                "textDocument": { "uri": uri },
                "position": position,
                "newName": new_name,
            }),
            &core,
        )?;
        let executor = cx.background_executor().clone();
        Some(cx.background_executor().spawn(async move {
            let val = await_response(slot, Duration::from_secs(5), executor).await?;
            if val.is_null() {
                return Ok(None);
            }
            serde_json::from_value::<WorkspaceEdit>(val)
                .map(Some)
                .map_err(|e| format!("Invalid rename response: {e}"))
        }))
    }
}

/// Callback that applies a `WorkspaceEdit` within the active Project's `CodeWorkbenchView`.
pub type WorkspaceEditApplier =
    Arc<dyn Fn(WorkspaceEdit, &mut Window, &mut App) -> Task<Result<(), String>>>;

fn flush_doc_sync(
    doc_sync: &DocSyncMap,
    uri: &str,
    conn: &ServerConnection,
    core: &Core,
    current_text: Option<&str>,
) {
    let mut guard = doc_sync.lock_recover();
    let state = guard
        .entry(uri.to_string())
        .or_insert_with(|| DocSyncState {
            version: 1,
            last_sent_text: String::new(),
            pending_text: None,
        });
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

    let _notified = conn.notify(
        core,
        "textDocument/didChange",
        &json!({
            "textDocument": { "uri": uri, "version": version },
            "contentChanges": [{ "text": text }],
        }),
    );
}

/// Bridges `gpui-kit` `EditorState` LSP traits to a live `ServerConnection`.
#[derive(Clone)]
pub struct OxideLspProvider {
    conn: Arc<ServerConnection>,
    uri: String,
    capabilities: Arc<ServerCapabilitiesInfo>,
    doc_sync: DocSyncMap,
    diagnostics: Arc<Mutex<BTreeMap<String, Vec<Diagnostic>>>>,
    apply_workspace_edit: Option<WorkspaceEditApplier>,
}

/// Resolves documentation and extra details for top completion items after filtering.
#[derive(Clone)]
pub struct LspCompletionResolver {
    conn: Arc<ServerConnection>,
    core: Arc<Core>,
    executor: gpui_kit::BackgroundExecutor,
}

impl LspCompletionResolver {
    pub async fn resolve_items(&self, items: &mut [CompletionItem], indices: &[usize]) {
        for &idx in indices {
            let Some(item) = items.get_mut(idx) else {
                continue;
            };
            if item.documentation.is_some() {
                continue;
            }
            if let Ok(item_val) = serde_json::to_value(&*item) {
                let resolve_slot =
                    self.conn
                        .request_async(&self.core, "completionItem/resolve", &item_val);
                if let Ok(resolved_val) = await_response(
                    resolve_slot,
                    Duration::from_millis(500),
                    self.executor.clone(),
                )
                .await
                    && let Ok(resolved) = serde_json::from_value::<CompletionItem>(resolved_val)
                {
                    *item = resolved;
                }
            }
        }
    }
}

impl OxideLspProvider {
    pub fn capabilities(&self) -> &ServerCapabilitiesInfo {
        &self.capabilities
    }

    pub fn resolve_handle(&self, cx: &App) -> Option<LspCompletionResolver> {
        self.capabilities
            .completion_resolve_provider
            .then(|| LspCompletionResolver {
                conn: Arc::clone(&self.conn),
                core: Arc::clone(&CoreGlobal::read(cx).core),
                executor: cx.background_executor().clone(),
            })
    }

    pub fn fetch_raw_completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: &CompletionContext,
        cx: &App,
    ) -> Task<gpui_kit::Result<CompletionResponse>> {
        let pos = offset_to_lsp_position(text, offset);
        let normalized_trigger = normalize_completion_context(
            text.chars_at(offset.min(text.len())).reversed(),
            trigger,
            &self.capabilities,
        );
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let slot = self.flush_and_request(
            &core,
            text,
            "textDocument/completion",
            &json!({
                "textDocument": { "uri": self.uri },
                "position": pos,
                "context": normalized_trigger,
            }),
        );
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            let val = await_response(slot, Duration::from_secs(5), executor)
                .await
                .map_err(std::io::Error::other)?;
            if val.is_null() {
                return Ok(CompletionResponse::Array(vec![]));
            }
            serde_json::from_value(val).map_err(|e| std::io::Error::other(e.to_string()).into())
        })
    }

    pub fn signature_help(
        &self,
        text: &Rope,
        offset: usize,
        request: &SignatureHelpRequest<'_>,
        cx: &App,
    ) -> Task<gpui_kit::Result<Option<SignatureHelp>>> {
        if !self.capabilities.signature_help_provider {
            return Task::ready(Ok(None));
        }
        let pos = offset_to_lsp_position(text, offset);
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let context = json!({
            "triggerKind": request.trigger_kind,
            "triggerCharacter": request.trigger_character,
            "isRetrigger": request.is_retrigger,
            "activeSignatureHelp": request.active_signature_help,
        });
        let slot = self.flush_and_request(
            &core,
            text,
            "textDocument/signatureHelp",
            &json!({
                "textDocument": { "uri": self.uri },
                "position": pos,
                "context": context,
            }),
        );
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            let val = await_response(slot, Duration::from_secs(5), executor)
                .await
                .map_err(std::io::Error::other)?;
            if val.is_null() {
                return Ok(None);
            }
            Ok(serde_json::from_value(val).ok())
        })
    }

    fn flush_and_request(
        &self,
        core: &Core,
        text: &Rope,
        method: &str,
        params: &Value,
    ) -> Arc<ResponseSlot> {
        let current = text.to_string();
        flush_doc_sync(&self.doc_sync, &self.uri, &self.conn, core, Some(&current));
        self.conn.request_async(core, method, params)
    }
}

fn offset_to_lsp_position(text: &Rope, offset: usize) -> Position {
    text.offset_to_position(offset.min(text.len()))
}

impl CompletionProvider for OxideLspProvider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<CompletionResponse>> {
        let task = self.fetch_raw_completions(text, offset, &trigger, cx);
        let resolver = self.resolve_handle(cx);
        cx.background_executor().spawn(async move {
            let mut response = task.await?;
            if let Some(resolver) = resolver {
                let items = match &mut response {
                    CompletionResponse::Array(items) => items,
                    CompletionResponse::List(list) => &mut list.items,
                };
                let indices: Vec<usize> = (0..items.len().min(5)).collect();
                resolver.resolve_items(items, &indices).await;
            }
            Ok(response)
        })
    }

    fn inline_completion(
        &self,
        _rope: &Rope,
        _offset: usize,
        _trigger: InlineCompletionContext,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<gpui_kit::Result<InlineCompletionResponse>> {
        Task::ready(Ok(InlineCompletionResponse::Array(vec![])))
    }

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        should_trigger_completion(new_text, &self.capabilities)
    }
}

impl HoverProvider for OxideLspProvider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<Option<Hover>>> {
        let pos = offset_to_lsp_position(text, offset);
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let slot = self.flush_and_request(
            &core,
            text,
            "textDocument/hover",
            &json!({
                "textDocument": { "uri": self.uri },
                "position": pos,
            }),
        );
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            let val = await_response(slot, Duration::from_secs(5), executor)
                .await
                .map_err(std::io::Error::other)?;
            if val.is_null() {
                return Ok(None);
            }
            serde_json::from_value(val).map_err(|e| std::io::Error::other(e.to_string()).into())
        })
    }
}

impl DefinitionProvider for OxideLspProvider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<Vec<LocationLink>>> {
        let pos = offset_to_lsp_position(text, offset);
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let slot = self.flush_and_request(
            &core,
            text,
            "textDocument/definition",
            &json!({
                "textDocument": { "uri": self.uri },
                "position": pos,
            }),
        );
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            let val = await_response(slot, Duration::from_secs(5), executor)
                .await
                .map_err(std::io::Error::other)?;
            if val.is_null() {
                return Ok(vec![]);
            }
            if let Ok(links) = serde_json::from_value::<Vec<LocationLink>>(val.clone()) {
                return Ok(links);
            }
            if let Ok(locs) = serde_json::from_value::<Vec<Location>>(val.clone()) {
                return Ok(locs
                    .into_iter()
                    .map(|l| LocationLink {
                        origin_selection_range: None,
                        target_uri: l.uri,
                        target_range: l.range,
                        target_selection_range: l.range,
                    })
                    .collect());
            }
            if let Ok(loc) = serde_json::from_value::<Location>(val) {
                return Ok(vec![LocationLink {
                    origin_selection_range: None,
                    target_uri: loc.uri,
                    target_range: loc.range,
                    target_selection_range: loc.range,
                }]);
            }
            Ok(vec![])
        })
    }
}

fn lsp_ranges_overlap(a: LspRange, b: LspRange) -> bool {
    a.start <= b.end && b.start <= a.end
}

impl CodeActionProvider for OxideLspProvider {
    fn id(&self) -> SharedString {
        "oxide-lsp".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: std::ops::Range<usize>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<Vec<CodeAction>>> {
        if !self.capabilities.code_action_provider {
            return Task::ready(Ok(Vec::new()));
        }

        let text = state.read(cx).text().clone();
        let lsp_range = LspRange::new(
            offset_to_lsp_position(&text, range.start),
            offset_to_lsp_position(&text, range.end),
        );
        let key = canonical_uri_key(&self.uri);
        let overlapping_diagnostics: Vec<Diagnostic> = self
            .diagnostics
            .lock_recover()
            .get(&key)
            .map(|diags| {
                diags
                    .iter()
                    .filter(|d| lsp_ranges_overlap(d.range, lsp_range))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let slot = self.flush_and_request(
            &core,
            &text,
            "textDocument/codeAction",
            &json!({
                "textDocument": { "uri": self.uri },
                "range": lsp_range,
                "context": {
                    "diagnostics": overlapping_diagnostics,
                },
            }),
        );
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            let val = await_response(slot, Duration::from_secs(5), executor)
                .await
                .map_err(std::io::Error::other)?;
            if val.is_null() {
                return Ok(Vec::new());
            }
            let items: Vec<CodeActionOrCommand> =
                serde_json::from_value(val).map_err(|e| std::io::Error::other(e.to_string()))?;
            let actions = items
                .into_iter()
                .map(|item| match item {
                    CodeActionOrCommand::CodeAction(ca) => ca,
                    CodeActionOrCommand::Command(cmd) => CodeAction {
                        title: cmd.title.clone(),
                        command: Some(cmd),
                        ..Default::default()
                    },
                })
                .collect();
            Ok(actions)
        })
    }

    fn perform_code_action(
        &self,
        _state: Entity<EditorState>,
        action: CodeAction,
        _push_to_history: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<()>> {
        let conn = Arc::clone(&self.conn);
        let resolve_provider = self.capabilities.code_action_resolve_provider;
        let apply_workspace_edit = self.apply_workspace_edit.clone();
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let executor = cx.background_executor().clone();

        window.spawn(cx, async move |cx| {
            let mut resolved = action;
            if resolved.edit.is_none() && resolved.command.is_none() && resolve_provider {
                let Ok(params) = serde_json::to_value(&resolved) else {
                    return Ok(());
                };
                let slot = conn.request_async(&core, "codeAction/resolve", &params);
                if let Ok(val) =
                    await_response(slot, Duration::from_secs(5), executor.clone()).await
                    && !val.is_null()
                    && let Ok(ca) = serde_json::from_value::<CodeAction>(val)
                {
                    resolved = ca;
                }
            }

            if let Some(edit) = resolved.edit {
                let task = cx.update(|window, cx| {
                    apply_workspace_edit
                        .as_ref()
                        .map(|applier| applier(edit, window, cx))
                })?;
                if let Some(task) = task {
                    task.await.map_err(std::io::Error::other)?;
                }
            }

            if let Some(cmd) = resolved.command {
                let slot = conn.request_async(
                    &core,
                    "workspace/executeCommand",
                    &json!({
                        "command": cmd.command,
                        "arguments": cmd.arguments.unwrap_or_default(),
                    }),
                );
                let _resp = await_response(slot, Duration::from_secs(5), executor).await;
            }

            Ok(())
        })
    }
}

impl DocumentRangeSemanticTokensProvider for OxideLspProvider {
    fn legend(&self) -> SemanticTokensLegend {
        self.capabilities
            .semantic_tokens_legend
            .clone()
            .unwrap_or_default()
    }

    fn semantic_tokens(
        &self,
        text: &Rope,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<SemanticTokens>> {
        if self.capabilities.semantic_tokens_legend.is_none()
            || (!self.capabilities.semantic_tokens_range && !self.capabilities.semantic_tokens_full)
        {
            return Task::ready(Ok(SemanticTokens::default()));
        }
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let use_range = self.capabilities.semantic_tokens_range;
        let use_full = self.capabilities.semantic_tokens_full;
        let start = offset_to_lsp_position(text, range.start);
        let end = offset_to_lsp_position(text, range.end);
        let current = text.to_string();
        flush_doc_sync(&self.doc_sync, &self.uri, &self.conn, &core, Some(&current));

        let conn = Arc::clone(&self.conn);
        let uri = self.uri.clone();
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            if use_range {
                let slot = conn.request_async(
                    &core,
                    "textDocument/semanticTokens/range",
                    &json!({
                        "textDocument": { "uri": uri },
                        "range": { "start": start, "end": end },
                    }),
                );
                if let Ok(val) =
                    await_response(slot, Duration::from_secs(5), executor.clone()).await
                    && !val.is_null()
                    && let Ok(tokens) = serde_json::from_value::<SemanticTokens>(val)
                {
                    return Ok(tokens);
                }
            }
            if use_full {
                let slot = conn.request_async(
                    &core,
                    "textDocument/semanticTokens/full",
                    &json!({
                        "textDocument": { "uri": uri },
                    }),
                );
                if let Ok(val) = await_response(slot, Duration::from_secs(5), executor).await
                    && !val.is_null()
                    && let Ok(tokens) = serde_json::from_value::<SemanticTokens>(val)
                {
                    return Ok(filter_semantic_tokens_to_range(tokens, start, end));
                }
            }
            Ok(SemanticTokens::default())
        })
    }
}

impl DocumentColorProvider for OxideLspProvider {
    fn document_colors(
        &self,
        text: &Rope,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<Vec<ColorInformation>>> {
        if !self.capabilities.document_color_provider {
            return Task::ready(Ok(vec![]));
        }
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let slot = self.flush_and_request(
            &core,
            text,
            "textDocument/documentColor",
            &json!({ "textDocument": { "uri": self.uri } }),
        );
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            let val = await_response(slot, Duration::from_secs(5), executor)
                .await
                .map_err(std::io::Error::other)?;
            if val.is_null() {
                return Ok(vec![]);
            }
            Ok(serde_json::from_value(val).unwrap_or_default())
        })
    }
}
