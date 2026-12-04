//! Native per-Project LSP client manager backed by `oxide-core`'s language server process bridge.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::component::input::{
    CompletionProvider, DefinitionProvider, HoverProvider, Rope, RopeExt as _,
};
use gpui_kit::{App, AsyncApp, Context, Task, Window};
use lsp_types::{
    CompletionContext, CompletionResponse, Diagnostic, Hover, InlineCompletionContext,
    InlineCompletionResponse, Location, LocationLink, Position,
};
use oxide_core::{Core, LockExt as _};
use serde_json::{Value, json};
use url::Url;

use crate::bridge::{CoreGlobal, bridge_channel};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanguageServerStatus {
    Ready,
    Connecting,
    NotInstalled,
    Stopped,
}

impl LanguageServerStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Connecting => "Connecting",
            Self::NotInstalled => "Not installed",
            Self::Stopped => "Stopped",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageServerState {
    pub status: LanguageServerStatus,
    pub message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct FileDiagnostic {
    pub path: String,
    pub diagnostic: Diagnostic,
}

type PendingMap = Arc<Mutex<HashMap<i64, crossbeam_channel::Sender<Result<Value, String>>>>>;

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

    fn request_async(
        &self,
        core: &Core,
        method: &str,
        params: &Value,
    ) -> crossbeam_channel::Receiver<Result<Value, String>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.pending.lock_recover().insert(id, tx);
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = self.send_raw(core, &msg)
            && let Some(sender) = self.pending.lock_recover().remove(&id)
        {
            let _sent = sender.try_send(Err(err));
        }
        rx
    }
}

/// Manages up to one language server per managed language for a single Project checkout.
pub struct LspManager {
    project_id: u32,
    root_path: String,
    connections: HashMap<String, Arc<ServerConnection>>,
    generations: HashMap<String, u64>,
    states: BTreeMap<String, LanguageServerState>,
    diagnostics: BTreeMap<String, Vec<Diagnostic>>,
    opened_uris: HashMap<String, String>,
    doc_versions: HashMap<String, i32>,
    pending_opens: HashMap<String, Vec<(String, String, String)>>,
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
            generations: HashMap::new(),
            states: BTreeMap::new(),
            diagnostics: BTreeMap::new(),
            opened_uris: HashMap::new(),
            doc_versions: HashMap::new(),
            pending_opens: HashMap::new(),
            debounce_tasks: HashMap::new(),
            on_update,
        }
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
        self.diagnostics.get(uri).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn all_diagnostics(&self) -> Vec<FileDiagnostic> {
        let mut out = Vec::new();
        for (uri, list) in &self.diagnostics {
            let path = Url::parse(uri)
                .ok()
                .and_then(|u| u.to_file_path().ok())
                .map(|p| {
                    p.strip_prefix(&self.root_path)
                        .unwrap_or(&p)
                        .to_string_lossy()
                        .to_string()
                })
                .unwrap_or_else(|| uri.clone());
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
        Url::from_file_path(&full)
            .map(|u| u.to_string())
            .unwrap_or_else(|()| format!("file://{}", full.to_string_lossy()))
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
        self.doc_versions.insert(uri.clone(), 1);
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
        let uri = self.file_uri(rel_path);
        let version = self
            .doc_versions
            .entry(uri)
            .and_modify(|v| *v += 1)
            .or_insert(2);
        let ver = *version;
        self.did_change_debounced(rel_path, server_lang, ver, text, cx, get_mgr);
    }

    pub fn did_change_debounced<V: 'static>(
        &mut self,
        rel_path: &str,
        server_lang: Option<&str>,
        version: i32,
        text: String,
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
                    let _notified = conn.notify(
                        &core,
                        "textDocument/didChange",
                        &json!({
                            "textDocument": { "uri": uri, "version": version },
                            "contentChanges": [{ "text": text }],
                        }),
                    );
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
        self.opened_uris.remove(&uri);
        self.doc_versions.remove(&uri);
        self.diagnostics.remove(&uri);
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
        self.diagnostics.clear();
        self.opened_uris.clear();
        self.doc_versions.clear();
        self.pending_opens.clear();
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
        let root_uri = Url::from_file_path(&self.root_path)
            .map(|u| u.to_string())
            .unwrap_or_else(|()| format!("file://{}", self.root_path));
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
                        mgr.states.insert(
                            language,
                            LanguageServerState {
                                status: LanguageServerStatus::NotInstalled,
                                message: Some("Install support from the language button.".into()),
                            },
                        );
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
                                mgr.handle_server_message(
                                    &lang_reader,
                                    &raw,
                                    &pending_reader,
                                    cx,
                                );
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

                        let init_rx = conn.request_async(
                            &core,
                            "initialize",
                            &json!({
                                "processId": std::process::id(),
                                "rootUri": root_uri,
                                "initializationOptions": init_options,
                                "capabilities": {
                                    "textDocument": {
                                        "completion": { "completionItem": { "snippetSupport": false } },
                                        "hover": { "contentFormat": ["markdown", "plaintext"] },
                                        "publishDiagnostics": {}
                                    }
                                }
                            }),
                        );
                        let conn_init = Arc::clone(&conn);
                        let core_init = Arc::clone(&core);
                        let lang_init = language.clone();
                        cx.spawn(async move |this, cx: &mut AsyncApp| {
                            let res = cx
                                .background_executor()
                                .spawn(async move {
                                    init_rx
                                        .recv_timeout(Duration::from_secs(15))
                                        .map_err(|e| e.to_string())
                                        .and_then(|r| r)
                                })
                                .await;
                            let _updated = this.update(cx, |view, cx| {
                                let mgr = get_mgr(view);
                                if mgr.generations.get(&lang_init).copied() != Some(generation) {
                                    return;
                                }
                                match res {
                                    Ok(_) => {
                                        let _notified = conn_init.notify(
                                            &core_init,
                                            "initialized",
                                            &json!({}),
                                        );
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
                                        mgr.states.insert(
                                            lang_init,
                                            LanguageServerState {
                                                status: LanguageServerStatus::Stopped,
                                                message: Some(err),
                                            },
                                        );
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
                            mgr.states.insert(
                                language,
                                LanguageServerState {
                                    status: LanguageServerStatus::Stopped,
                                    message: Some(err.to_string()),
                                },
                            );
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
        pending: &Mutex<HashMap<i64, crossbeam_channel::Sender<Result<Value, String>>>>,
        cx: &mut App,
    ) {
        let Ok(value) = serde_json::from_str::<Value>(raw) else {
            return;
        };
        if let Some(id) = value.get("id").and_then(Value::as_i64) {
            if let Some(tx) = pending.lock_recover().remove(&id) {
                if let Some(err) = value.get("error") {
                    let msg = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("LSP error")
                        .to_string();
                    let _sent = tx.try_send(Err(msg));
                } else {
                    let result = value.get("result").cloned().unwrap_or(Value::Null);
                    let _sent = tx.try_send(Ok(result));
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
            self.connections.remove(language);
            self.states.insert(
                language.to_string(),
                LanguageServerState {
                    status: LanguageServerStatus::Stopped,
                    message: reason,
                },
            );
            (self.on_update)(cx);
            return;
        }
        if method == "textDocument/publishDiagnostics"
            && let Some(params) = value.get("params")
            && let Some(uri) = params.get("uri").and_then(Value::as_str)
            && let Some(diags_val) = params.get("diagnostics")
            && let Ok(diags) = serde_json::from_value::<Vec<Diagnostic>>(diags_val.clone())
        {
            self.diagnostics.insert(uri.to_string(), diags);
            (self.on_update)(cx);
        }
    }

    pub fn provider_for(&self, server_lang: &str, rel_path: &str) -> Option<OxideLspProvider> {
        let conn = self.connections.get(server_lang)?.clone();
        Some(OxideLspProvider {
            conn,
            uri: self.file_uri(rel_path),
        })
    }
}

/// Bridges `gpui-kit` `EditorState` LSP traits to a live `ServerConnection`.
pub struct OxideLspProvider {
    conn: Arc<ServerConnection>,
    uri: String,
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
        let pos = offset_to_lsp_position(text, offset);
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let rx = self.conn.request_async(
            &core,
            "textDocument/completion",
            &json!({
                "textDocument": { "uri": self.uri },
                "position": pos,
                "context": trigger,
            }),
        );
        cx.background_executor().spawn(async move {
            let val = rx
                .recv_timeout(Duration::from_secs(5))
                .map_err(std::io::Error::other)?
                .map_err(std::io::Error::other)?;
            if val.is_null() {
                return Ok(CompletionResponse::Array(vec![]));
            }
            serde_json::from_value(val).map_err(|e| std::io::Error::other(e.to_string()).into())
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
        matches!(new_text, "." | ":" | ">" | "\"" | "'" | "/")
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
        let rx = self.conn.request_async(
            &core,
            "textDocument/hover",
            &json!({
                "textDocument": { "uri": self.uri },
                "position": pos,
            }),
        );
        cx.background_executor().spawn(async move {
            let val = rx
                .recv_timeout(Duration::from_secs(5))
                .map_err(std::io::Error::other)?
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
        let rx = self.conn.request_async(
            &core,
            "textDocument/definition",
            &json!({
                "textDocument": { "uri": self.uri },
                "position": pos,
            }),
        );
        cx.background_executor().spawn(async move {
            let val = rx
                .recv_timeout(Duration::from_secs(5))
                .map_err(std::io::Error::other)?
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
