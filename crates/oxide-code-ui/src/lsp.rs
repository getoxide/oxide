//! The app's side of the language server protocol client in `oxide_code::lsp`: it starts and
//! stops servers through Core, moves their messages on background tasks, debounces edits, times
//! requests out and implements the editor's providers. It holds no protocol state of its own.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::input::{
    CodeActionProvider, CompletionProvider, DefinitionProvider, DocumentColorProvider,
    DocumentRangeSemanticTokensProvider, EditorState, HoverProvider, InlayHintProvider, Rope,
    RopeExt as _, SignatureHelpProvider,
};
use gpui_kit::{App, AsyncApp, BackgroundExecutor, Context, Entity, SharedString, Task, Window};
use lsp_types::{
    CodeAction, ColorInformation, CompletionContext, CompletionItem, CompletionResponse,
    Diagnostic, DocumentHighlight, Hover, InlayHint, InlineCompletionContext,
    InlineCompletionResponse, LocationLink, Position, PrepareRenameResponse, Range as LspRange,
    SemanticTokens, SemanticTokensLegend, SignatureHelp, TextEdit, WorkspaceEdit,
};
use oxide_code::lsp::{
    Client, Connection, DocumentSession, PendingResponses, Reply, ServerCapabilitiesInfo, Startup,
};
use oxide_code::navigation::{DocumentSymbolItem, WorkspaceSymbolItem, resolve_workspace_symbols};
use oxide_code::workspace_edit;
use oxide_core::Core;
use serde_json::{Value, json};

use oxide_ui::bridge::{CoreGlobal, bridge_channel};

pub use oxide_code::lsp::{
    FileDiagnostic, FormatOptions, LanguageServerState, LanguageServerStatus, SignatureHelpRequest,
    server_binary_display_name, server_language_display_name, should_trigger_signature_help,
};

const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const RESOLVE_TIMEOUT: Duration = Duration::from_millis(500);
const CHANGE_DEBOUNCE: Duration = Duration::from_millis(180);
const IDLE_STOP_TIMEOUT: Duration = Duration::from_secs(30);

async fn within<T>(
    reply: Reply<T>,
    timeout: Duration,
    executor: BackgroundExecutor,
) -> Result<T, String> {
    let mut timer = std::pin::pin!(executor.timer(timeout));
    let mut reply = std::pin::pin!(reply);
    std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(res) = reply.as_mut().poll(cx) {
            return std::task::Poll::Ready(res);
        }
        if timer.as_mut().poll(cx).is_ready() {
            return std::task::Poll::Ready(Err("LSP request timed out".to_string()));
        }
        std::task::Poll::Pending
    })
    .await
}

/// [`within`] on a background task.
fn answer<T: Send + 'static>(
    reply: Reply<T>,
    timeout: Duration,
    cx: &App,
) -> Task<Result<T, String>> {
    let executor = cx.background_executor().clone();
    cx.background_executor()
        .spawn(within(reply, timeout, executor))
}

/// [`answer`], for the editor's providers.
fn provided<T: Send + 'static>(reply: Reply<T>, cx: &App) -> Task<gpui_kit::Result<T>> {
    let executor = cx.background_executor().clone();
    cx.background_executor().spawn(async move {
        within(reply, REQUEST_TIMEOUT, executor)
            .await
            .map_err(|e| std::io::Error::other(e).into())
    })
}

fn stop_servers(core: Arc<Core>, ids: Vec<u32>, cx: &App) {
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

/// Manages up to one language server per managed language for a single Project checkout.
pub struct LspManager {
    project_id: u32,
    core: Arc<Core>,
    client: Client,
    debounce_tasks: HashMap<String, Task<()>>,
    idle_stop_tasks: HashMap<String, Task<()>>,
    /// Called whenever server state or diagnostics change, always while the view that owns this
    /// `LspManager` is being updated, so it must not update that view synchronously: defer the
    /// update with `cx.defer`.
    on_update: Arc<dyn Fn(&mut App)>,
}

impl Drop for LspManager {
    fn drop(&mut self) {
        self.debounce_tasks.clear();
        self.idle_stop_tasks.clear();
        let ids = self.client.reset();
        if ids.is_empty() {
            return;
        }
        let core = Arc::clone(&self.core);
        let spawned = std::thread::Builder::new()
            .name("oxide-lsp-stop".into())
            .spawn(move || {
                for id in ids {
                    core.stop_language_server(id);
                }
            });
        oxide_core::diag::best_effort("spawn lsp stop thread", spawned);
    }
}

impl LspManager {
    pub fn new(
        project_id: u32,
        root_path: String,
        core: Arc<Core>,
        on_update: Arc<dyn Fn(&mut App)>,
    ) -> Self {
        Self {
            project_id,
            core,
            client: Client::new(root_path),
            debounce_tasks: HashMap::new(),
            idle_stop_tasks: HashMap::new(),
            on_update,
        }
    }

    pub fn state_for(&self, language: &str) -> LanguageServerState {
        self.client.state_for(language)
    }

    pub fn diagnostics_for_uri(&self, uri: &str) -> Vec<Diagnostic> {
        self.client.diagnostics_for_uri(uri)
    }

    pub fn clear_diagnostics_for_path(&mut self, rel_path: &str) {
        let uri = self.client.file_uri(rel_path);
        self.client.clear_diagnostics_for_uri(&uri);
    }

    pub fn all_diagnostics(&self) -> Vec<FileDiagnostic> {
        self.client.all_diagnostics()
    }

    pub fn file_uri(&self, rel_path: &str) -> String {
        self.client.file_uri(rel_path)
    }

    pub fn supports_document_symbols(&self, server_lang: &str) -> bool {
        self.client.supports_document_symbols(server_lang)
    }

    pub fn supports_references(&self, server_lang: &str) -> bool {
        self.client.supports_references(server_lang)
    }

    pub fn supports_implementation(&self, server_lang: &str) -> bool {
        self.client.supports_implementation(server_lang)
    }

    pub fn supports_type_definition(&self, server_lang: &str) -> bool {
        self.client.supports_type_definition(server_lang)
    }

    pub fn supports_formatting(&self, server_lang: &str) -> bool {
        self.client.supports_formatting(server_lang)
    }

    pub fn supports_range_formatting(&self, server_lang: &str) -> bool {
        self.client.supports_range_formatting(server_lang)
    }

    pub fn supports_document_highlights(&self, server_lang: &str) -> bool {
        self.client.supports_document_highlights(server_lang)
    }

    pub fn rename_support(&self, server_lang: &str) -> Option<(bool, bool)> {
        self.client.rename_support(server_lang)
    }

    fn trusted(&self, cx: &App) -> bool {
        CoreGlobal::read(cx)
            .core
            .project_trusted(self.project_id)
            .unwrap_or(false)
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
        if !self.trusted(cx) {
            return;
        }
        let Some(server_lang) = server_lang else {
            return;
        };
        self.idle_stop_tasks.remove(server_lang);
        if self
            .client
            .did_open(rel_path, editor_lang, server_lang, text)
        {
            self.start_server(server_lang.to_string(), cx, get_mgr);
        }
    }

    pub fn did_change<V: 'static>(
        &mut self,
        rel_path: &str,
        server_lang: Option<&str>,
        text: String,
        cx: &mut Context<V>,
        get_mgr: impl Fn(&mut V) -> &mut LspManager + Copy + 'static,
    ) {
        let Some(server_lang) = server_lang.map(str::to_string) else {
            return;
        };
        if !self.client.queue_change(rel_path, text) {
            return;
        }
        let uri = self.client.file_uri(rel_path);
        let task = cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor().timer(CHANGE_DEBOUNCE).await;
            let _updated = this.update(cx, |view, _| {
                get_mgr(view).client.flush_change(&server_lang, &uri);
            });
        });
        self.debounce_tasks.insert(rel_path.to_string(), task);
    }

    pub fn did_save(&self, rel_path: &str, server_lang: Option<&str>, text: &str) {
        if let Some(server_lang) = server_lang {
            self.client.did_save(rel_path, server_lang, text);
        }
    }

    pub fn did_close(&mut self, rel_path: &str, server_lang: Option<&str>) {
        self.debounce_tasks.remove(rel_path);
        self.client.did_close(rel_path, server_lang);
    }

    pub fn schedule_idle_stop_if_unused<V: 'static>(
        &mut self,
        server_lang: Option<&str>,
        cx: &mut Context<V>,
        get_mgr: impl Fn(&mut V) -> &mut LspManager + Copy + 'static,
    ) {
        let Some(lang) = server_lang else {
            return;
        };
        if self.client.has_open_documents(lang) {
            self.idle_stop_tasks.remove(lang);
            return;
        }
        let lang_owned = lang.to_string();
        let task = cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor().timer(IDLE_STOP_TIMEOUT).await;
            let _updated = this.update(cx, |view, cx| {
                let mgr = get_mgr(view);
                mgr.idle_stop_tasks.remove(&lang_owned);
                if mgr.client.has_open_documents(&lang_owned) {
                    return;
                }
                if let Some(id) = mgr.client.disconnect(&lang_owned) {
                    stop_servers(Arc::clone(&mgr.core), vec![id], cx);
                    (mgr.on_update)(cx);
                }
            });
        });
        self.idle_stop_tasks.insert(lang.to_string(), task);
    }

    pub fn restart_server<V: 'static>(
        &mut self,
        language: &str,
        cx: &mut Context<V>,
        get_mgr: impl Fn(&mut V) -> &mut LspManager + Copy + 'static,
    ) {
        if !self.trusted(cx) {
            return;
        }
        if let Some(id) = self.client.disconnect(language) {
            stop_servers(Arc::clone(&CoreGlobal::read(cx).core), vec![id], cx);
        }
        self.start_server(language.to_string(), cx, get_mgr);
    }

    pub fn stop_all(&mut self, cx: &App) {
        self.debounce_tasks.clear();
        self.idle_stop_tasks.clear();
        let ids = self.client.reset();
        stop_servers(Arc::clone(&self.core), ids, cx);
    }

    fn start_server<V: 'static>(
        &mut self,
        language: String,
        cx: &mut Context<V>,
        get_mgr: impl Fn(&mut V) -> &mut LspManager + Copy + 'static,
    ) {
        let generation = self.client.begin_start(&language);
        (self.on_update)(cx);

        let project_id = self.project_id;
        let core = Arc::clone(&self.core);
        self.idle_stop_tasks.remove(&language);

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let installed = core
                .language_tools()
                .iter()
                .any(|t| t.language == language && t.installed);
            if !installed {
                let _updated = this.update(cx, |view, cx| {
                    let mgr = get_mgr(view);
                    if mgr.client.not_installed(&language, generation) {
                        (mgr.on_update)(cx);
                    }
                });
                return;
            }

            let start_result = cx
                .background_executor()
                .spawn({
                    let core = Arc::clone(&core);
                    let language = language.clone();
                    async move { core.start_language_server(project_id, &language) }
                })
                .await;

            let _updated = this.update(cx, |view, cx| {
                let (summary, rx) = match start_result {
                    Ok(started) => started,
                    Err(err) => {
                        let mgr = get_mgr(view);
                        if mgr
                            .client
                            .start_failed(&language, generation, &err.to_string())
                        {
                            (mgr.on_update)(cx);
                        }
                        return;
                    }
                };
                let server_id = summary.id;
                if !get_mgr(view).client.is_current(&language, generation) {
                    stop_servers(core, vec![server_id], cx);
                    return;
                }
                let init_options: Value = serde_json::from_str(&summary.initialization_options)
                    .unwrap_or_else(|_| json!({}));

                let pending = PendingResponses::default();
                let reader_pending = pending.clone();
                let reader_language = language.clone();
                let reader_task = bridge_channel(rx, cx, move |view, messages, cx| {
                    let mgr = get_mgr(view);
                    let root = mgr.client.root_path().to_string();
                    for raw in messages {
                        let changed = mgr.client.handle_server_message(
                            &reader_language,
                            generation,
                            &reader_pending,
                            &raw,
                            |uri| workspace_edit::diagnostic_path(&root, uri),
                        );
                        if changed {
                            (mgr.on_update)(cx);
                        }
                    }
                });
                let writer = Arc::clone(&core);
                let connection = Connection::new(
                    server_id,
                    pending,
                    move |message| {
                        writer
                            .language_server_message(server_id, message)
                            .map_err(|e| e.to_string())
                    },
                    reader_task,
                );

                let reply = get_mgr(view).client.connect(
                    &language,
                    connection,
                    &init_options,
                    std::process::id(),
                );
                cx.spawn(async move |this, cx: &mut AsyncApp| {
                    let executor = cx.background_executor().clone();
                    let result = within(reply, INITIALIZE_TIMEOUT, executor).await;
                    let _updated = this.update(cx, |view, cx| {
                        let mgr = get_mgr(view);
                        match mgr.client.finish_start(&language, generation, result) {
                            Startup::Stale => return,
                            Startup::Failed { stop } => {
                                stop_servers(core, stop.into_iter().collect(), cx);
                            }
                            Startup::Ready => {}
                        }
                        (mgr.on_update)(cx);
                    });
                })
                .detach();
            });
        })
        .detach();
    }

    pub fn provider_for(
        &self,
        server_lang: &str,
        rel_path: &str,
        apply_workspace_edit: Option<WorkspaceEditApplier>,
    ) -> Option<OxideLspProvider> {
        Some(OxideLspProvider {
            session: self.client.session(server_lang, rel_path)?,
            apply_workspace_edit,
        })
    }

    pub fn request_document_symbols(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: Option<&str>,
        cx: &App,
    ) -> Task<Result<Vec<DocumentSymbolItem>, String>> {
        match self
            .client
            .document_symbols(server_lang, rel_path, current_text)
        {
            Ok(reply) => answer(reply, REQUEST_TIMEOUT, cx),
            Err(err) => Task::ready(Err(err)),
        }
    }

    pub fn request_references(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: &str,
        position: Position,
        include_declaration: bool,
        cx: &App,
    ) -> Task<Result<Vec<LocationLink>, String>> {
        if !self.trusted(cx) {
            return Task::ready(Err(
                "Trust this Project to find references with the language server.".to_string(),
            ));
        }
        let Some(session) = self.client.session(server_lang, rel_path) else {
            return Task::ready(Err("No active language server for this file.".to_string()));
        };
        let Some(reply) = session.references(current_text, position, include_declaration) else {
            return Task::ready(Err(
                "Active language server does not support Find All References.".to_string(),
            ));
        };
        answer(reply, REQUEST_TIMEOUT, cx)
    }

    pub fn request_implementation(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: &str,
        position: Position,
        cx: &App,
    ) -> Task<Result<Vec<LocationLink>, String>> {
        if !self.trusted(cx) {
            return Task::ready(Err(
                "Trust this Project to go to implementation with the language server.".to_string(),
            ));
        }
        let Some(session) = self.client.session(server_lang, rel_path) else {
            return Task::ready(Err("No active language server for this file.".to_string()));
        };
        let Some(reply) = session.implementation(current_text, position) else {
            return Task::ready(Err(
                "Active language server does not support Go to Implementation.".to_string(),
            ));
        };
        answer(reply, REQUEST_TIMEOUT, cx)
    }

    pub fn request_type_definition(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: &str,
        position: Position,
        cx: &App,
    ) -> Task<Result<Vec<LocationLink>, String>> {
        if !self.trusted(cx) {
            return Task::ready(Err(
                "Trust this Project to go to type definition with the language server.".to_string(),
            ));
        }
        let Some(session) = self.client.session(server_lang, rel_path) else {
            return Task::ready(Err("No active language server for this file.".to_string()));
        };
        let Some(reply) = session.type_definition(current_text, position) else {
            return Task::ready(Err(
                "Active language server does not support Go to Type Definition.".to_string(),
            ));
        };
        answer(reply, REQUEST_TIMEOUT, cx)
    }

    pub fn request_workspace_symbols(
        &self,
        preferred_lang: Option<&str>,
        query: &str,
        cx: &App,
    ) -> Task<Result<Vec<WorkspaceSymbolItem>, String>> {
        if !self.trusted(cx) {
            return Task::ready(Err(
                "Trust this Project to search workspace symbols.".to_string()
            ));
        }
        let mut langs = self.client.ready_workspace_symbol_languages();
        if let Some(pref) = preferred_lang
            && self.client.supports_workspace_symbols(pref)
        {
            langs.retain(|l| l != pref);
            langs.insert(0, pref.to_string());
        }
        if langs.is_empty() {
            return Task::ready(Err(
                "No active language server supports workspace symbols.".to_string()
            ));
        }
        let replies: Vec<_> = langs
            .into_iter()
            .filter_map(|lang| self.client.workspace_symbols(&lang, query).ok())
            .collect();
        let root_path = self.client.root_path().to_string();
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            let mut combined = Vec::new();
            let mut last_err = None;
            for reply in replies {
                match within(reply, REQUEST_TIMEOUT, executor.clone()).await {
                    Ok(Some(resp)) => {
                        let (items, _rejected) = resolve_workspace_symbols(&root_path, resp);
                        combined.extend(items);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        last_err = Some(err);
                    }
                }
            }
            if combined.is_empty()
                && let Some(err) = last_err
            {
                return Err(err);
            }
            Ok(combined)
        })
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
        let reply = self
            .client
            .format_document(server_lang, rel_path, current_text, options)?;
        Some(answer(reply, timeout, cx))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "range formatting forwards document identity, range, options, timeout and app context"
    )]
    pub fn format_range(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: &str,
        range: LspRange,
        options: FormatOptions,
        timeout: Duration,
        cx: &App,
    ) -> Option<Task<Result<Vec<TextEdit>, String>>> {
        if !self.trusted(cx) {
            return None;
        }
        let reply =
            self.client
                .format_range(server_lang, rel_path, current_text, range, options)?;
        Some(answer(reply, timeout, cx))
    }

    pub fn request_document_highlights(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: &str,
        position: Position,
        cx: &App,
    ) -> Option<Task<Result<Vec<DocumentHighlight>, String>>> {
        if !self.trusted(cx) {
            return None;
        }
        let session = self.client.session(server_lang, rel_path)?;
        let reply = session.document_highlights(current_text, position)?;
        Some(answer(reply, REQUEST_TIMEOUT, cx))
    }

    pub fn prepare_rename(
        &self,
        server_lang: &str,
        rel_path: &str,
        current_text: &str,
        position: Position,
        cx: &App,
    ) -> Option<Task<Result<Option<PrepareRenameResponse>, String>>> {
        let reply = self
            .client
            .prepare_rename(server_lang, rel_path, current_text, position)?;
        Some(answer(reply, REQUEST_TIMEOUT, cx))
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
        let reply = self
            .client
            .rename(server_lang, rel_path, current_text, position, new_name)?;
        Some(answer(reply, REQUEST_TIMEOUT, cx))
    }
}

/// Callback that applies a `WorkspaceEdit` within the active Project's `CodeWorkbenchView`.
pub type WorkspaceEditApplier =
    Arc<dyn Fn(WorkspaceEdit, &mut Window, &mut App) -> Task<Result<(), String>>>;

/// Bridges `gpui-kit` `EditorState` LSP traits to one document's [`DocumentSession`].
#[derive(Clone)]
pub struct OxideLspProvider {
    session: DocumentSession,
    apply_workspace_edit: Option<WorkspaceEditApplier>,
}

/// Resolves documentation and extra details for top completion items after filtering.
#[derive(Clone)]
pub struct LspCompletionResolver {
    session: DocumentSession,
    executor: BackgroundExecutor,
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
            if let Some(reply) = self.session.resolve_completion(item)
                && let Ok(resolved) = within(reply, RESOLVE_TIMEOUT, self.executor.clone()).await
            {
                *item = resolved;
            }
        }
    }
}

fn offset_to_lsp_position(text: &Rope, offset: usize) -> Position {
    text.offset_to_position(offset.min(text.len()))
}

impl OxideLspProvider {
    pub fn capabilities(&self) -> &ServerCapabilitiesInfo {
        self.session.capabilities()
    }

    pub fn resolve_handle(&self, cx: &App) -> Option<LspCompletionResolver> {
        self.session
            .capabilities()
            .completion_resolve_provider
            .then(|| LspCompletionResolver {
                session: self.session.clone(),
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
        let reply = self.session.completion(
            &text.to_string(),
            offset_to_lsp_position(text, offset),
            text.chars_at(offset.min(text.len())).reversed(),
            trigger,
        );
        provided(reply, cx)
    }

    pub fn signature_help(
        &self,
        text: &Rope,
        offset: usize,
        request: &SignatureHelpRequest<'_>,
        cx: &App,
    ) -> Task<gpui_kit::Result<Option<SignatureHelp>>> {
        let position = offset_to_lsp_position(text, offset);
        match self
            .session
            .signature_help(&text.to_string(), position, request)
        {
            Some(reply) => provided(reply, cx),
            None => Task::ready(Ok(None)),
        }
    }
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
        self.session.is_completion_trigger(new_text)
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
        let position = offset_to_lsp_position(text, offset);
        provided(self.session.hover(&text.to_string(), position), cx)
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
        let position = offset_to_lsp_position(text, offset);
        provided(self.session.definition(&text.to_string(), position), cx)
    }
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
        let text = state.read(cx).text().clone();
        let range = LspRange::new(
            offset_to_lsp_position(&text, range.start),
            offset_to_lsp_position(&text, range.end),
        );
        match self.session.code_actions(&text.to_string(), range) {
            Some(reply) => provided(reply, cx),
            None => Task::ready(Ok(Vec::new())),
        }
    }

    fn perform_code_action(
        &self,
        _state: Entity<EditorState>,
        action: CodeAction,
        _push_to_history: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<()>> {
        let session = self.session.clone();
        let apply_workspace_edit = self.apply_workspace_edit.clone();
        let executor = cx.background_executor().clone();

        window.spawn(cx, async move |cx| {
            let mut resolved = action;
            if let Some(reply) = session.resolve_code_action(&resolved)
                && let Ok(Some(action)) = within(reply, REQUEST_TIMEOUT, executor.clone()).await
            {
                resolved = action;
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

            if let Some(command) = resolved.command {
                let reply = session.execute_command(command);
                let _response = within(reply, REQUEST_TIMEOUT, executor).await;
            }

            Ok(())
        })
    }
}

impl DocumentRangeSemanticTokensProvider for OxideLspProvider {
    fn legend(&self) -> SemanticTokensLegend {
        self.session.semantic_tokens_legend()
    }

    fn semantic_tokens(
        &self,
        text: &Rope,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<SemanticTokens>> {
        if !self.session.supports_semantic_tokens() {
            return Task::ready(Ok(SemanticTokens::default()));
        }
        let start = offset_to_lsp_position(text, range.start);
        let end = offset_to_lsp_position(text, range.end);
        self.session.sync(&text.to_string());

        let session = self.session.clone();
        let supports_range = session.capabilities().semantic_tokens_range;
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            if supports_range {
                if let Some(reply) = session.semantic_tokens_in_range(start, end)
                    && let Ok(Some(tokens)) = within(reply, REQUEST_TIMEOUT, executor).await
                {
                    return Ok(tokens);
                }
                return Ok(SemanticTokens::default());
            }
            if let Some(reply) = session.semantic_tokens_full(start, end)
                && let Ok(Some(tokens)) = within(reply, REQUEST_TIMEOUT, executor).await
            {
                return Ok(tokens);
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
        match self.session.document_colors(&text.to_string()) {
            Some(reply) => provided(reply, cx),
            None => Task::ready(Ok(vec![])),
        }
    }
}

impl InlayHintProvider for OxideLspProvider {
    fn inlay_hints(
        &self,
        text: &Rope,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<Vec<InlayHint>>> {
        let lsp_range = LspRange::new(
            offset_to_lsp_position(text, range.start),
            offset_to_lsp_position(text, range.end),
        );
        match self.session.inlay_hints(&text.to_string(), lsp_range) {
            Some(reply) => provided(reply, cx),
            None => Task::ready(Ok(vec![])),
        }
    }
}

/// Whether `offset` sits after a parenthesis that is not closed yet, looking back a few kilobytes.
pub(crate) fn is_inside_call(text: &Rope, offset: usize) -> bool {
    let end = offset.min(text.len());
    let start = end.saturating_sub(4096);
    let slice = text.slice(start..end).to_string();
    let mut depth = 0i32;
    for ch in slice.chars().rev() {
        match ch {
            ')' => depth += 1,
            '(' => {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    false
}

impl SignatureHelpProvider for OxideLspProvider {
    fn signature_help(
        &self,
        text: &Rope,
        offset: usize,
        context: lsp_types::SignatureHelpContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<Option<SignatureHelp>>> {
        if context.trigger_kind != lsp_types::SignatureHelpTriggerKind::INVOKED
            && !is_inside_call(text, offset)
        {
            return Task::ready(Ok(None));
        }
        let request = SignatureHelpRequest {
            trigger_kind: context.trigger_kind,
            trigger_character: context.trigger_character.as_deref(),
            is_retrigger: context.is_retrigger,
            active_signature_help: context.active_signature_help.as_ref(),
        };
        self.signature_help(text, offset, &request, cx)
    }

    fn is_signature_help_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        let Some(last) = new_text.chars().last() else {
            return false;
        };
        let mut buf = [0u8; 4];
        let ch = last.encode_utf8(&mut buf);
        should_trigger_signature_help(ch, self.session.capabilities())
    }
}

#[cfg(test)]
mod signature_help_tests {
    use super::*;

    #[test]
    fn a_cursor_is_inside_a_call_after_an_unclosed_parenthesis() {
        let text = Rope::from("f(g(1), 2) + 3");
        assert!(is_inside_call(&text, 4));
        assert!(is_inside_call(&text, 8));
        assert!(!is_inside_call(&text, 10));
    }
}
