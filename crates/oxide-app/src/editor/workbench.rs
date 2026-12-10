//! Multi-tab Code workbench with `gpui-kit` `Editor`, optimistic saves, Quick Open,
//! Problems drawer, Language popover, and native LSP integration.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, VecDeque};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::ThemeStyled as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogId;
use gpui_kit::component::input::{
    DocumentColorProvider, DocumentRangeSemanticTokensProvider, Editor, EditorState, Enter,
    Escape as InputEscape, GoToDefinition as EditorGoToDefinition, GutterDecorationCollection,
    GutterStyle, IndentInline, Input, InputEditsEvent, InputEvent, InputState, OutdentInline,
    OverviewRulerDecorationCollection, Position as EditorPosition, RangeDecoration,
    RangeDecorationCollection, RangeDecorationStyle, Rope, RopeExt as _, TabSize, TextDecoration,
    TextDecorationCollection, ToggleCodeActions,
};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _};
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::{ScrollableMask, Scrollbar};
use gpui_kit::component::status_bar::StatusBar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, InteractiveElementExt as _,
    Selectable as _, Sizable as _, Size, StyledExt as _, WindowExt as _, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{Anchor, Pixels, ScrollHandle, canvas};
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, EntityInputHandler as _, FocusHandle,
    Focusable as _, FontWeight, HighlightStyle, Hsla, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, TestSupportExt as _, Window, deferred, div, px, relative,
};
use lsp_types::{
    DiagnosticSeverity as LspSeverity, Documentation, SignatureHelp, SignatureHelpTriggerKind,
};
use oxide_core::{FolderWatcher, ProjectTrustState, diag};

use super::completions::{
    OxideCompositeCompletionProvider, SnippetRegistry, highlight_completion_match,
};
use super::diagnostics::{
    ProblemsScopeFilter, ProblemsSeverityFilter, build_line_decorations, filter_file_diagnostics,
    format_diagnostic_metadata, format_hover_diagnostic_message, next_problem_target,
    sort_file_diagnostics, syntax_diagnostics_for_text,
};
use super::editing::{
    TextEdit, all_occurrences, compute_delete_lines, compute_duplicate_lines,
    compute_insert_line_below, compute_move_lines_down, compute_move_lines_up,
    compute_toggle_block_comment, compute_toggle_line_comment, word_range_at,
};
use super::indentation::{
    LineEnding, aligned_tab_spaces, byte_range_to_utf16, compute_electric_outdent,
    compute_html_auto_close_tag, compute_html_enter_between_tags, compute_outdent,
    compute_surround_edit, is_rust_lifetime_context, reindent_pasted_text,
    soft_tab_backspace_range, surround_pair_for,
};
use super::languages::{
    ALL_EDITOR_LANGUAGES, editor_language, effective_server_language, has_builtin_installer,
    language_display_label,
};
use super::lsp::{
    FileDiagnostic, FormatOptions, LanguageServerState, LanguageServerStatus, LspManager,
    SignatureHelpRequest, WorkspaceEditApplier, active_parameter_byte_range,
    server_binary_display_name, server_language_display_name, should_trigger_signature_help,
};
use super::navigation::{
    DocumentSymbolItem, clamp_line_col, enclosing_symbol_chain, filter_document_symbols,
    parse_line_col_input, path_segments, symbol_kind_label,
};
use super::scroll_filter::{CodeScrollFilterElement, CodeScrollFilterState};
use super::settings::{
    AutoIndentOption, CodeEditorSettings, LineNumbersOption, RenderWhitespaceOption,
    TAB_SIZE_OPTIONS, WordWrapOption,
};
use super::snippets::{SnippetSession, detect_inserted_snippet};
use super::visuals::{
    bracket_pair_colors, find_matching_bracket, find_word_occurrences, scan_brackets,
};
use super::workspace_edit;
use crate::assets::LucideIcon;
use crate::bridge::{CoreGlobal, run_core, run_core_in};
use crate::shared::loading::ButtonLoadingExt as _;
use crate::shared::menu::{context_menu_item, copied_path, reveal_label};
use crate::shortcuts::{
    CODE_CONTEXT, CloseTab, CodeBackspace, CodeIndent, CodeOutdent, DeleteLine, DuplicateLineDown,
    DuplicateLineUp, FindAndReplace, FindInFile, Fold, FoldAll, FormatDocument, GoToDefinition,
    GoToLine, GoToSymbol, InsertLineBelow, JumpToMatchingBracket, MoveLineDown, MoveLineUp,
    NavigateBack, NavigateForward, NextProblem, NextTab, PreviousProblem, PreviousTab, QuickFix,
    QuickOpen, RenameSymbol, SaveAllFiles, SaveFile, SelectAllOccurrences, SelectNextOccurrence,
    ShowHover, ToggleBlockComment, ToggleLineComment, TriggerCompletions, TriggerSignatureHelp,
    Unfold, UnfoldAll,
};
use crate::storage::keys;
use crate::theme::OxideTheme;
use crate::theme::scale::{ButtonRole, chrome, icon, radius, space};

struct EditorTab {
    path: String,
    preview: bool,
    loading: bool,
    saved_content: String,
    dirty: bool,
    externally_modified: bool,
    binary: bool,
    truncated: bool,
    size: u64,
    line_ending: LineEnding,
    language_override: Option<String>,
    editor_state: Entity<EditorState>,
    gutter_decorations: GutterDecorationCollection,
    overview_decorations: OverviewRulerDecorationCollection,
    syntax_diagnostics: Vec<lsp_types::Diagnostic>,
    _syntax_diag_task: Option<Task<()>>,
    last_text: String,
    snippets: SnippetRegistry,
    snippet_session: Option<SnippetSession>,
    bracket_match_decorations: RangeDecorationCollection,
    bracket_color_decorations: TextDecorationCollection,
    word_occurrence_decorations: RangeDecorationCollection,
    last_selection: Range<usize>,
    cached_bracket_pairs: Vec<super::visuals::BracketPairInfo>,
    last_bracket_match_ranges: Vec<Range<usize>>,
    last_word_occurrence_ranges: Vec<Range<usize>>,
    symbols: Vec<DocumentSymbolItem>,
    symbols_dirty: bool,
    symbols_task: Option<Task<()>>,
    _sub: Subscription,
    _observe_sub: Subscription,
    _edits_sub: Subscription,
}

#[derive(Clone, Debug)]
pub struct SignatureHelpState {
    pub path: String,
    pub cursor_offset: usize,
    pub help: SignatureHelp,
    pub active_signature: usize,
}

fn is_inside_call(text: &Rope, offset: usize) -> bool {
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

fn documentation_text(doc: &Documentation) -> &str {
    match doc {
        Documentation::String(s) => s.as_str(),
        Documentation::MarkupContent(m) => m.value.as_str(),
    }
}

impl EditorTab {
    fn effective_language(&self) -> String {
        self.language_override
            .clone()
            .unwrap_or_else(|| editor_language(&self.path).to_string())
    }
}

type QuickOpenPickCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;
type GoToLineCallback = Rc<dyn Fn(u32, Option<u32>, &mut Window, &mut App)>;
type DismissCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Quick Open while it shows over the Code half, and the place to give the keyboard back to.
struct QuickOpenOverlay {
    modal: Entity<QuickOpenModal>,
    return_focus: Option<FocusHandle>,
}
type GoToSymbolPickCallback = Rc<dyn Fn(DocumentSymbolItem, &mut Window, &mut App)>;

const QUICK_OPEN_INDEX_LIMIT: usize = 50_000;
const QUICK_OPEN_MAX_RESULTS: usize = 40;
const QUICK_OPEN_DEBOUNCE_MS: u64 = 50;
const SYNTAX_DIAG_DEBOUNCE_MS: u64 = 400;

fn filter_cached_files(files: &[(String, String)], query: &str, limit: usize) -> Vec<String> {
    let needle = query.to_lowercase();
    if needle.is_empty() {
        return files
            .iter()
            .take(limit)
            .map(|(path, _)| path.clone())
            .collect();
    }
    files
        .iter()
        .filter(|(_, lower)| lower.contains(&needle))
        .take(limit)
        .map(|(path, _)| path.clone())
        .collect()
}

fn close_dialog_slot(slot: &Cell<Option<DialogId>>, window: &mut Window, cx: &mut App) {
    if let Some(id) = slot.get() {
        window.close_dialog_by_id(id, cx);
    } else {
        window.close_dialog(cx);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditorModalKind {
    GoToLine,
    GoToSymbol,
}

struct QuickOpenModal {
    project_id: Option<u32>,
    root_path: String,
    active_path: Option<String>,
    input: Entity<InputState>,
    results: Vec<String>,
    selected: usize,
    search_generation: u64,
    /// A search without the cached index runs in the background.
    searching: bool,
    cached_files: Option<Vec<(String, String)>>,
    on_pick: QuickOpenPickCallback,
    on_goto_line: Option<GoToLineCallback>,
    /// Closes Quick Open, giving the keyboard back to where it was.
    on_dismiss: DismissCallback,
    _index_task: Option<Task<()>>,
    _search_task: Option<Task<()>>,
    _sub: Subscription,
}

impl QuickOpenModal {
    #[allow(
        clippy::too_many_arguments,
        reason = "the workspace it searches, then one callback per way it can end"
    )]
    fn new(
        project_id: Option<u32>,
        root_path: String,
        active_path: Option<String>,
        on_pick: QuickOpenPickCallback,
        on_goto_line: Option<GoToLineCallback>,
        on_dismiss: DismissCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Find file by name, or :line[:col]…")
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let q = state.read(cx).value().to_string();
                    this.refresh(q, cx);
                }
                InputEvent::PressEnter { .. } => {
                    let query = state.read(cx).value().to_string();
                    if query.trim().starts_with(':') {
                        if let Some((line, col)) = parse_line_col_input(&query)
                            && this.active_path.is_some()
                            && let Some(cb) = &this.on_goto_line
                        {
                            let cb = Rc::clone(cb);
                            (this.on_dismiss)(window, cx);
                            cb(line, col, window, cx);
                        }
                    } else if let Some(path) = this.results.get(this.selected).cloned() {
                        let on_pick = Rc::clone(&this.on_pick);
                        (this.on_dismiss)(window, cx);
                        on_pick(path, window, cx);
                    }
                }
                _ => {}
            },
        );
        let mut modal = Self {
            project_id,
            root_path,
            active_path,
            input,
            results: Vec::new(),
            selected: 0,
            search_generation: 0,
            searching: false,
            cached_files: None,
            on_pick,
            on_goto_line,
            on_dismiss,
            _index_task: None,
            _search_task: None,
            _sub: sub,
        };
        modal.start_initial_index(cx);
        modal
    }

    fn start_initial_index(&mut self, cx: &mut Context<Self>) {
        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        let core = std::sync::Arc::clone(&CoreGlobal::read(cx).core);
        self._index_task = Some(cx.spawn(async move |this, cx| {
            let indexed = cx
                .background_executor()
                .spawn(async move {
                    let (paths, complete) = match project_id {
                        Some(pid) => core.list_project_files(pid, QUICK_OPEN_INDEX_LIMIT),
                        None => core.list_folder_files(&root_path, QUICK_OPEN_INDEX_LIMIT),
                    }
                    .ok()?;
                    if complete {
                        let pairs: Vec<(String, String)> = paths
                            .into_iter()
                            .map(|path| {
                                let lower = path.to_lowercase();
                                (path, lower)
                            })
                            .collect();
                        Some((pairs, Vec::new(), true))
                    } else {
                        Some((Vec::new(), paths, false))
                    }
                })
                .await;
            let _updated = this.update(cx, |this, cx| {
                let Some((pairs, partial, complete)) = indexed else {
                    return;
                };
                if complete {
                    this.cached_files = Some(pairs);
                    this.search_generation = this.search_generation.wrapping_add(1);
                    this._search_task = None;
                    let query = this.input.read(cx).value().to_string();
                    if let Some(files) = &this.cached_files {
                        this.results = filter_cached_files(files, &query, QUICK_OPEN_MAX_RESULTS);
                        this.selected = 0;
                    }
                    cx.notify();
                } else if this.search_generation == 0 {
                    this.results = partial.into_iter().take(QUICK_OPEN_MAX_RESULTS).collect();
                    this.selected = 0;
                    cx.notify();
                }
            });
        }));
    }

    fn apply_search_results(&mut self, generation: u64, results: Vec<String>) -> bool {
        if self.search_generation != generation || self.cached_files.is_some() {
            return false;
        }
        self.results = results.into_iter().take(QUICK_OPEN_MAX_RESULTS).collect();
        self.selected = 0;
        self.searching = false;
        true
    }

    /// Whether a search has finished and found no file.
    fn found_nothing(&self) -> bool {
        self.results.is_empty()
            && !self.searching
            && (self.cached_files.is_some() || self.search_generation > 0)
    }

    fn refresh(&mut self, query: String, cx: &mut Context<Self>) {
        self.search_generation = self.search_generation.wrapping_add(1);
        let generation = self.search_generation;
        self._search_task = None;

        if query.trim().starts_with(':') {
            cx.notify();
            return;
        }

        if let Some(files) = &self.cached_files {
            self.results = filter_cached_files(files, &query, QUICK_OPEN_MAX_RESULTS);
            self.selected = 0;
            cx.notify();
            return;
        }

        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        let core = std::sync::Arc::clone(&CoreGlobal::read(cx).core);
        self.searching = true;
        self._search_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(QUICK_OPEN_DEBOUNCE_MS))
                .await;
            let found = cx
                .background_executor()
                .spawn(async move {
                    match project_id {
                        Some(pid) => core.find_files(pid, &query),
                        None => core.find_folder_files(&root_path, &query),
                    }
                    .unwrap_or_default()
                })
                .await;
            let _updated = this.update(cx, |this, cx| {
                if this.apply_search_results(generation, found) {
                    cx.notify();
                }
            });
        }));
    }
}

impl Render for QuickOpenModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let query = self.input.read(cx).value().to_string();
        let is_goto_line = query.trim().starts_with(':');
        let parsed_line_col = if is_goto_line {
            parse_line_col_input(&query)
        } else {
            None
        };
        let active_path = self.active_path.clone();
        let results = self.results.clone();
        let found_nothing = self.found_nothing();
        let selected = self.selected;
        let on_dismiss = Rc::clone(&self.on_dismiss);
        v_flex()
            .w_full()
            .gap_2()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let query = this.input.read(cx).value().to_string();
                let is_goto_line = query.trim().starts_with(':');
                match ev.keystroke.key.as_str() {
                    "down" if !is_goto_line => {
                        if !this.results.is_empty() {
                            this.selected = (this.selected + 1).min(this.results.len() - 1);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "up" if !is_goto_line => {
                        this.selected = this.selected.saturating_sub(1);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "enter" => {
                        if is_goto_line {
                            if let Some((line, col)) = parse_line_col_input(&query)
                                && this.active_path.is_some()
                                && let Some(cb) = &this.on_goto_line
                            {
                                let cb = Rc::clone(cb);
                                (this.on_dismiss)(window, cx);
                                cb(line, col, window, cx);
                            }
                            cx.stop_propagation();
                            return;
                        }
                        if let Some(path) = this.results.get(this.selected).cloned() {
                            let on_pick = Rc::clone(&this.on_pick);
                            (this.on_dismiss)(window, cx);
                            on_pick(path, window, cx);
                        }
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(Input::new(&self.input).small())
            .child(if is_goto_line {
                let palette = OxideTheme::read(cx).palette;
                let (label, clickable) = match (&active_path, parsed_line_col) {
                    (Some(p), Some((line, Some(col)))) => {
                        (format!("Go to line {line}, column {col} in {p}"), true)
                    }
                    (Some(p), Some((line, None))) => (format!("Go to line {line} in {p}"), true),
                    (None, _) => ("Open a file first to jump to a line".to_string(), false),
                    (Some(_), None) => (
                        "Type :line or :line:col (e.g. :42 or :42:10)".to_string(),
                        false,
                    ),
                };
                let on_goto_line = self.on_goto_line_cb();
                let dismiss_row = Rc::clone(&on_dismiss);
                v_flex()
                    .child(
                        h_flex()
                            .id("qo-goto-line-row")
                            .px_3()
                            .py_1()
                            .rounded(theme.radius)
                            .when(clickable, |el| {
                                el.bg(theme.list_active)
                                    .hover(|h| h.bg(theme.list_hover))
                                    .active(|h| h.bg(palette.element_active))
                                    .on_click(move |_, window, cx| {
                                        if let (Some((line, col)), Some(cb)) =
                                            (parsed_line_col, on_goto_line.as_ref())
                                        {
                                            dismiss_row(window, cx);
                                            cb(line, col, window, cx);
                                        }
                                    })
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if clickable {
                                        theme.foreground
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .truncate()
                                    .child(label),
                            ),
                    )
                    .into_any_element()
            } else if found_nothing {
                div()
                    .id("quick-open-empty")
                    .test_support()
                    .px(space::SM)
                    .py(space::SM)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("No files match")
                    .into_any_element()
            } else {
                v_flex()
                    .id("symbol-list")
                    .test_support()
                    .max_h(px(320.))
                    .overflow_y_scrollbar()
                    .gap_0p5()
                    .children(results.into_iter().enumerate().map(|(idx, path)| {
                        let p_click = path.clone();
                        let on_pick = Rc::clone(&self.on_pick);
                        let palette = OxideTheme::read(cx).palette;
                        let dismiss_row = Rc::clone(&on_dismiss);
                        h_flex()
                            .id(("qo-row", idx))
                            .px_3()
                            .py_1()
                            .rounded(theme.radius)
                            .when(idx == selected, |el| el.bg(theme.list_active))
                            .hover(|el| el.bg(theme.list_hover))
                            .active(|el| el.bg(palette.element_active))
                            .on_click(move |_, window, cx| {
                                dismiss_row(window, cx);
                                on_pick(p_click.clone(), window, cx);
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(path),
                            )
                    }))
                    .into_any_element()
            })
    }
}

impl QuickOpenModal {
    fn on_goto_line_cb(&self) -> Option<GoToLineCallback> {
        self.on_goto_line.clone()
    }
}

struct GoToLineModal {
    input: Entity<InputState>,
    current_line: u32,
    total_lines: u32,
    on_submit: GoToLineCallback,
    dialog_id: Rc<Cell<Option<DialogId>>>,
    _sub: Subscription,
}

impl GoToLineModal {
    fn new(
        current_line: u32,
        total_lines: u32,
        on_submit: GoToLineCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Line or line:col (1-based), e.g. 42 or 42:10")
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => {
                    let raw = state.read(cx).value().to_string();
                    if let Some((line, col)) = parse_line_col_input(&raw) {
                        let on_submit = Rc::clone(&this.on_submit);
                        close_dialog_slot(&this.dialog_id, window, cx);
                        on_submit(line, col, window, cx);
                    }
                }
                _ => {}
            },
        );
        Self {
            input,
            current_line,
            total_lines,
            on_submit,
            dialog_id: Rc::new(Cell::new(None)),
            _sub: sub,
        }
    }
}

impl Render for GoToLineModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let value = self.input.read(cx).value().to_string();
        let hint = match parse_line_col_input(&value) {
            Some((line, Some(col))) => format!("Jump to line {line}, column {col}"),
            Some((line, None)) => format!("Jump to line {line}"),
            None if value.trim().is_empty() => {
                format!(
                    "Current line {} of {} (enter line or line:col)",
                    self.current_line, self.total_lines
                )
            }
            None => "Enter a valid 1-based line number (e.g. 15 or 15:4)".to_string(),
        };

        v_flex()
            .w_full()
            .gap_2()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key.as_str() == "enter" {
                    let raw = this.input.read(cx).value().to_string();
                    if let Some((line, col)) = parse_line_col_input(&raw) {
                        let on_submit = Rc::clone(&this.on_submit);
                        close_dialog_slot(&this.dialog_id, window, cx);
                        on_submit(line, col, window, cx);
                    }
                    cx.stop_propagation();
                }
            }))
            .child(Input::new(&self.input).small())
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(hint),
            )
    }
}

struct GoToSymbolModal {
    input: Entity<InputState>,
    symbols: Vec<DocumentSymbolItem>,
    filtered: Vec<DocumentSymbolItem>,
    selected: usize,
    loading: bool,
    unavailable_message: Option<String>,
    on_pick: GoToSymbolPickCallback,
    dialog_id: Rc<Cell<Option<DialogId>>>,
    _sub: Subscription,
    _fetch_task: Option<Task<()>>,
}

impl GoToSymbolModal {
    fn new(
        fetch: Task<Result<Vec<DocumentSymbolItem>, String>>,
        on_pick: GoToSymbolPickCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Go to symbol in file…"));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let q = state.read(cx).value().to_string();
                    this.filtered = filter_document_symbols(&this.symbols, &q);
                    this.selected = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(sym) = this.filtered.get(this.selected).cloned() {
                        let on_pick = Rc::clone(&this.on_pick);
                        close_dialog_slot(&this.dialog_id, window, cx);
                        on_pick(sym, window, cx);
                    }
                }
                _ => {}
            },
        );
        let fetch_task = cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _updated = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(symbols) => {
                        let q = this.input.read(cx).value().to_string();
                        this.symbols = symbols;
                        this.filtered = filter_document_symbols(&this.symbols, &q);
                        this.selected = 0;
                        this.unavailable_message = None;
                    }
                    Err(msg) => {
                        this.symbols.clear();
                        this.filtered.clear();
                        this.unavailable_message = Some(msg);
                    }
                }
                cx.notify();
            });
        });

        Self {
            input,
            symbols: Vec::new(),
            filtered: Vec::new(),
            selected: 0,
            loading: true,
            unavailable_message: None,
            on_pick,
            dialog_id: Rc::new(Cell::new(None)),
            _sub: sub,
            _fetch_task: Some(fetch_task),
        }
    }
}

impl Render for GoToSymbolModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let filtered = self.filtered.clone();
        let selected = self.selected;

        v_flex()
            .w_full()
            .gap_2()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "down" => {
                        if !this.filtered.is_empty() {
                            this.selected = (this.selected + 1).min(this.filtered.len() - 1);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "up" => {
                        this.selected = this.selected.saturating_sub(1);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "enter" => {
                        if let Some(sym) = this.filtered.get(this.selected).cloned() {
                            let on_pick = Rc::clone(&this.on_pick);
                            close_dialog_slot(&this.dialog_id, window, cx);
                            on_pick(sym, window, cx);
                        }
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(Input::new(&self.input).small())
            .child(if self.loading {
                div()
                    .id("symbol-loading")
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Loading symbols…")
                    .into_any_element()
            } else if let Some(msg) = &self.unavailable_message {
                div()
                    .id("symbol-unavailable")
                    .test_support()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(msg.clone())
                    .into_any_element()
            } else if filtered.is_empty() {
                div()
                    .id("symbol-empty")
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if self.symbols.is_empty() {
                        "No symbols in this file"
                    } else {
                        "No matching symbols"
                    })
                    .into_any_element()
            } else {
                v_flex()
                    .id("symbol-list")
                    .test_support()
                    .max_h(px(320.))
                    .overflow_y_scrollbar()
                    .gap_0p5()
                    .children(filtered.into_iter().enumerate().map(|(idx, sym)| {
                        let s_click = sym.clone();
                        let on_pick = Rc::clone(&self.on_pick);
                        let dialog_id_row = Rc::clone(&self.dialog_id);
                        let kind = symbol_kind_label(sym.kind);
                        let line_1based = sym.selection_range.start.line + 1;
                        let indent = (sym.depth.min(4) as f32) * 12.0;
                        h_flex()
                            .id(("symbol-row", idx))
                            .test_support()
                            .px_3()
                            .py_1()
                            .rounded(theme.radius)
                            .justify_between()
                            .gap_2()
                            .when(idx == selected, |el| el.bg(theme.list_active))
                            .hover(|el| el.bg(theme.list_hover))
                            .active(|el| el.bg(palette.element_active))
                            .on_click(move |_, window, cx| {
                                close_dialog_slot(&dialog_id_row, window, cx);
                                on_pick(s_click.clone(), window, cx);
                            })
                            .child(
                                h_flex()
                                    .pl(px(indent))
                                    .gap_2()
                                    .items_center()
                                    .min_w_0()
                                    .child(
                                        div().text_xs().text_color(palette.text_accent).child(kind),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .truncate()
                                            .child(sym.name),
                                    )
                                    .when_some(sym.container_name, |el, container| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .truncate()
                                                .child(container),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!(":{line_1based}")),
                            )
                    }))
                    .into_any_element()
            })
    }
}

type MaximizeCallback = Rc<dyn Fn(&mut Window, &mut App)>;
pub type BreadcrumbParts = (Vec<String>, Vec<(String, &'static str)>);

const NAV_HISTORY_CAP: usize = 64;

#[derive(Clone, PartialEq, Eq)]
struct NavLocation {
    path: String,
    line: u32,
    col: u32,
}

struct PendingJump {
    path: String,
    line: u32,
    col: u32,
}

struct RenamePrompt {
    rel_path: String,
    position: lsp_types::Position,
    input: Entity<InputState>,
    _sub: Subscription,
}

/// Retained per-Project multi-tab Code workbench.
pub struct CodeWorkbenchView {
    project_id: Option<u32>,
    root_path: String,
    trust_state: ProjectTrustState,
    trust_prompt_open: bool,
    lsp: LspManager,
    tabs: Vec<EditorTab>,
    active_path: Option<String>,
    pending_jump: Option<PendingJump>,
    nav_back: VecDeque<NavLocation>,
    nav_forward: Vec<NavLocation>,
    problems_open: bool,
    problems_severity_filter: ProblemsSeverityFilter,
    problems_scope_filter: ProblemsScopeFilter,
    language_popover_open: bool,
    /// Quick Open, shown over the Code half while open.
    quick_open: Option<QuickOpenOverlay>,
    /// The language list of the popover: a tab stop that takes the keyboard when it opens.
    language_list_focus: FocusHandle,
    language_list_scroll: ScrollHandle,
    /// The row of the language list that Enter picks.
    language_highlight: usize,
    indentation_popover_open: bool,
    dismissed_notices: BTreeSet<String>,
    installing_language: Option<String>,
    install_progress: Option<String>,
    save_error: Option<String>,
    rename_prompt: Option<RenamePrompt>,
    settings: CodeEditorSettings,
    custom_server_languages: Vec<String>,
    maximized_code: bool,
    focus_handle: FocusHandle,
    on_toggle_maximize: MaximizeCallback,
    _theme_sub: Subscription,
    signature_help: Option<SignatureHelpState>,
    _signature_help_task: Task<()>,
    signature_help_seq: u64,
    active_modal_dialog: Option<(EditorModalKind, DialogId)>,
    watcher: Option<FolderWatcher>,
    watch_generation: u64,
    _watch_poll: Task<()>,
    disk_check_generation: u64,
    trackpad_scroll_filter: Rc<RefCell<CodeScrollFilterState>>,
    /// Scroll position of the tab strip, so the active tab can be scrolled into view.
    tab_strip_scroll: ScrollHandle,
    /// The tab last scrolled into view; a different active tab scrolls the strip again.
    revealed_tab: Option<String>,
    /// How many tabs are not fully visible in the strip, measured after the last layout.
    hidden_tab_count: Rc<Cell<usize>>,
    /// Width of the tab strip at the last layout.
    tab_strip_width: Rc<Cell<Pixels>>,
}

impl CodeWorkbenchView {
    pub fn new(
        project_id: u32,
        root_path: String,
        on_toggle_maximize: MaximizeCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(Some(project_id), root_path, on_toggle_maximize, cx)
    }

    pub fn new_folder(
        root_path: String,
        on_toggle_maximize: MaximizeCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(None, root_path, on_toggle_maximize, cx)
    }

    fn build(
        project_id: Option<u32>,
        root_path: String,
        on_toggle_maximize: MaximizeCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        let storage = CoreGlobal::read(cx).storage.clone();
        let trust_state = match project_id {
            Some(pid) => CoreGlobal::read(cx)
                .core
                .project_trust_state(pid)
                .unwrap_or(ProjectTrustState::Undecided),
            None => ProjectTrustState::Restricted,
        };
        let settings = CodeEditorSettings::load(&storage);
        let custom_server_languages = Self::load_custom_server_languages(cx);
        let weak = cx.entity().downgrade();
        let lsp = LspManager::new(
            project_id.unwrap_or(0),
            root_path.clone(),
            // Every caller of `on_update` runs while this view is already being updated (inside
            // `did_open` or a `this.update` of an LSP task), so updating it again right away would
            // panic with a double lease. Defer to the end of the current effect cycle instead.
            std::sync::Arc::new(move |cx| {
                let weak = weak.clone();
                cx.defer(move |cx| {
                    let _updated = weak.update(cx, |this, cx| {
                        this.sync_lsp_to_tabs(cx);
                        cx.notify();
                    });
                });
            }),
        );

        let theme_sub = cx.observe_global::<OxideTheme>(|this, cx| {
            this.sync_all_tabs_visuals(true, cx);
            cx.notify();
        });

        Self {
            project_id,
            root_path,
            trust_state,
            trust_prompt_open: false,
            lsp,
            tabs: Vec::new(),
            active_path: None,
            pending_jump: None,
            nav_back: VecDeque::new(),
            nav_forward: Vec::new(),
            problems_open: false,
            problems_severity_filter: ProblemsSeverityFilter::default(),
            problems_scope_filter: ProblemsScopeFilter::default(),
            language_popover_open: false,
            quick_open: None,
            language_list_focus: cx.focus_handle().tab_stop(true),
            language_list_scroll: ScrollHandle::new(),
            language_highlight: 0,
            indentation_popover_open: false,
            dismissed_notices: BTreeSet::new(),
            installing_language: None,
            install_progress: None,
            save_error: None,
            rename_prompt: None,
            settings,
            custom_server_languages,
            maximized_code: false,
            focus_handle: cx.focus_handle(),
            on_toggle_maximize,
            _theme_sub: theme_sub,
            signature_help: None,
            _signature_help_task: Task::ready(()),
            signature_help_seq: 0,
            active_modal_dialog: None,
            watcher: None,
            watch_generation: 0,
            _watch_poll: cx.spawn(async move |weak, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    let Ok(()) = weak.update(cx, |this, cx| {
                        if this
                            .watcher
                            .as_ref()
                            .is_some_and(FolderWatcher::take_changed)
                        {
                            this.check_open_tabs_on_disk(cx);
                        }
                    }) else {
                        break;
                    };
                }
            }),
            disk_check_generation: 0,
            trackpad_scroll_filter: Rc::new(RefCell::new(CodeScrollFilterState::default())),
            tab_strip_scroll: ScrollHandle::new(),
            revealed_tab: None,
            hidden_tab_count: Rc::new(Cell::new(0)),
            tab_strip_width: Rc::new(Cell::new(px(0.))),
        }
    }

    pub fn signature_help(&self) -> Option<&SignatureHelpState> {
        self.signature_help.as_ref()
    }

    pub fn project_id(&self) -> u32 {
        self.project_id.unwrap_or(0)
    }

    pub fn active_path(&self) -> Option<&str> {
        self.active_path.as_deref()
    }

    pub fn has_open_tabs(&self) -> bool {
        !self.tabs.is_empty()
    }

    pub fn active_editor_state(&self) -> Option<&Entity<EditorState>> {
        self.active_tab().map(|t| &t.editor_state)
    }

    pub fn active_bracket_match_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.active_tab()
            .map(|t| t.bracket_match_decorations.get_ranges(cx))
            .unwrap_or_default()
    }

    pub fn active_bracket_color_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.active_tab()
            .map(|t| t.bracket_color_decorations.get_ranges(cx))
            .unwrap_or_default()
    }

    pub fn active_word_occurrence_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.active_tab()
            .map(|t| t.word_occurrence_decorations.get_ranges(cx))
            .unwrap_or_default()
    }

    /// Returns the gutter decoration byte ranges for the active tab.
    pub fn active_gutter_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.active_tab()
            .map(|t| t.gutter_decorations.get_ranges(cx))
            .unwrap_or_default()
    }

    /// Returns the overview-ruler decoration byte ranges for the active tab.
    pub fn active_overview_ruler_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.active_tab()
            .map(|t| t.overview_decorations.get_ranges(cx))
            .unwrap_or_default()
    }

    /// Returns the effective diagnostics (LSP or local tree-sitter fallback) for the active tab.
    pub fn active_diagnostics(&self) -> Vec<lsp_types::Diagnostic> {
        self.active_tab()
            .map(|t| self.effective_diagnostics_for_tab(t))
            .unwrap_or_default()
    }

    /// Returns all sorted diagnostics across the workspace (LSP + active fallback syntax
    /// diagnostics).
    pub fn all_problems_diagnostics(&self) -> Vec<FileDiagnostic> {
        let mut out = self.lsp.all_diagnostics();
        for tab in &self.tabs {
            if self.should_suppress_syntax_fallback(tab) {
                continue;
            }
            let uri = self.lsp.file_uri(&tab.path);
            if !self.lsp.diagnostics_for_uri(&uri).is_empty() {
                continue;
            }
            for diag in &tab.syntax_diagnostics {
                out.push(FileDiagnostic {
                    path: tab.path.clone(),
                    diagnostic: diag.clone(),
                });
            }
        }
        sort_file_diagnostics(&mut out);
        out
    }

    /// Returns diagnostics filtered by the current Problems drawer severity and scope filters.
    pub fn filtered_problems_diagnostics(&self) -> Vec<FileDiagnostic> {
        let all = self.all_problems_diagnostics();
        filter_file_diagnostics(
            &all,
            self.problems_severity_filter,
            self.problems_scope_filter,
            self.active_path.as_deref(),
        )
    }

    pub fn set_problems_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.problems_open = open;
        cx.notify();
    }
    pub fn language_server_status(&self, language: &str) -> LanguageServerStatus {
        self.lsp.state_for(language).status
    }

    pub fn language_server_state(&self, language: &str) -> LanguageServerState {
        self.lsp.state_for(language)
    }

    pub fn is_active_dirty(&self) -> bool {
        self.active_tab().is_some_and(|t| t.dirty)
    }

    pub fn dirty_count(&self) -> usize {
        self.tabs.iter().filter(|t| t.dirty).count()
    }

    pub fn settings(&self) -> &CodeEditorSettings {
        &self.settings
    }

    pub fn active_line_ending(&self) -> Option<LineEnding> {
        self.active_tab().map(|t| t.line_ending)
    }

    pub fn apply_indentation_settings(
        &mut self,
        insert_spaces: bool,
        tab_size: u16,
        cx: &mut Context<Self>,
    ) {
        self.settings.insert_spaces = insert_spaces;
        self.settings.tab_size = tab_size;
        let storage = CoreGlobal::read(cx).storage.clone();
        self.settings = self.settings.save(&storage);
        let tab = TabSize {
            tab_size: usize::from(self.settings.tab_size),
            hard_tabs: !self.settings.insert_spaces,
        };
        for open_tab in &self.tabs {
            open_tab.editor_state.update(cx, |s, cx| {
                s.set_tab_size(tab, cx);
            });
        }
        cx.notify();
    }

    pub fn set_maximized_code(&mut self, maximized: bool, cx: &mut Context<Self>) {
        if self.maximized_code != maximized {
            self.maximized_code = maximized;
            cx.notify();
        }
    }

    fn load_custom_server_languages(cx: &App) -> Vec<String> {
        CoreGlobal::read(cx)
            .core
            .language_tools()
            .into_iter()
            .filter(|t| t.custom)
            .map(|t| t.language)
            .collect()
    }

    fn server_language_for(&self, language: &str) -> Option<String> {
        effective_server_language(language, &self.custom_server_languages)
    }

    pub fn reload_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let storage = CoreGlobal::read(cx).storage.clone();
        self.settings = CodeEditorSettings::load(&storage);
        self.custom_server_languages = Self::load_custom_server_languages(cx);
        let soft_wrap = self.settings.word_wrap != WordWrapOption::Off;
        let line_numbers = self.settings.line_numbers != LineNumbersOption::Off;
        let tab_size = TabSize {
            tab_size: usize::from(self.settings.tab_size),
            hard_tabs: !self.settings.insert_spaces,
        };
        let auto_close = self.settings.auto_closing_brackets || self.settings.auto_closing_quotes;
        let smart_indent = matches!(
            self.settings.auto_indent,
            AutoIndentOption::Brackets | AutoIndentOption::Advanced | AutoIndentOption::Full
        );
        let show_whitespaces = self.settings.render_whitespace != RenderWhitespaceOption::None;
        let indent_guides = self.settings.indent_guides;
        let scroll_beyond = if self.settings.scroll_beyond_last_line {
            None
        } else {
            Some(0)
        };
        for tab in &self.tabs {
            tab.editor_state.update(cx, |s, cx| {
                s.set_soft_wrap(soft_wrap, window, cx);
                s.set_line_number(line_numbers, window, cx);
                s.set_tab_size(tab_size, cx);
                s.set_auto_close(auto_close, window, cx);
                s.set_smart_indent(smart_indent, window, cx);
                s.set_indent_guides(indent_guides, window, cx);
                s.set_show_whitespaces(show_whitespaces, window, cx);
                s.set_scroll_beyond_last_line(scroll_beyond, window, cx);
            });
        }
        self.sync_all_tabs_visuals(true, cx);
        cx.notify();
    }

    fn active_tab(&self) -> Option<&EditorTab> {
        let active = self.active_path.as_deref()?;
        self.tabs.iter().find(|t| t.path == active)
    }

    fn dirty_key(&self, rel_path: &str) -> String {
        match self.project_id {
            Some(pid) => format!("{pid}:{rel_path}"),
            None => format!("folder:{}:{rel_path}", self.root_path),
        }
    }

    fn create_editor_state(
        &self,
        lang: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<EditorState> {
        let soft_wrap = self.settings.word_wrap != WordWrapOption::Off;
        let line_numbers = self.settings.line_numbers != LineNumbersOption::Off;
        let tab_size = TabSize {
            tab_size: usize::from(self.settings.tab_size),
            hard_tabs: !self.settings.insert_spaces,
        };
        let weak = cx.entity().downgrade();
        let auto_close = self.settings.auto_closing_brackets || self.settings.auto_closing_quotes;
        let smart_indent = matches!(
            self.settings.auto_indent,
            AutoIndentOption::Brackets | AutoIndentOption::Advanced | AutoIndentOption::Full
        );
        let show_whitespaces = self.settings.render_whitespace != RenderWhitespaceOption::None;
        let indent_guides = self.settings.indent_guides;
        let scroll_beyond = if self.settings.scroll_beyond_last_line {
            None
        } else {
            Some(0)
        };
        cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language(lang.to_string())
                .line_number(line_numbers)
                .soft_wrap(soft_wrap)
                .tab_size(tab_size)
                .auto_close(auto_close)
                .smart_indent(smart_indent)
                .indent_guides(indent_guides)
                .show_whitespaces(show_whitespaces)
                .scroll_beyond_last_line(scroll_beyond)
                .gutter_decorations_width(px(2.))
                .folding(true);
            state.lsp_mut().completion_menu.max_width = px(480.);
            state
                .lsp_mut()
                .set_completion_highlighter(Rc::new(highlight_completion_match));
            state.lsp_mut().show_document = Some(Rc::new(move |params, window, cx| {
                let external = params.external == Some(true)
                    || url::Url::parse(params.uri.as_str())
                        .is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
                if external {
                    return false;
                }
                let params = params.clone();
                let weak = weak.clone();
                window.defer(cx, move |window, cx| {
                    let _updated = weak.update(cx, |this, cx| {
                        this.handle_show_document(&params, window, cx);
                    });
                });
                true
            }));
            state
        })
    }

    fn persist_open_tabs(&self, cx: &App) {
        let Some(pid) = self.project_id else {
            return;
        };
        let paths: Vec<String> = self.tabs.iter().map(|t| t.path.clone()).collect();
        CoreGlobal::read(cx)
            .storage
            .write(&keys::code_tabs(&pid.to_string()), &paths);
    }

    /// Returns whether the code workbench or any of its editor tabs has focus.
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle.is_focused(window)
            || self
                .tabs
                .iter()
                .any(|t| t.editor_state.read(cx).focus_handle(cx).is_focused(window))
    }

    pub fn open_file(
        &mut self,
        rel_path: String,
        pin: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(existing) = self.tabs.iter_mut().find(|t| t.path == rel_path) {
            if pin {
                existing.preview = false;
            }
            let needs_symbols = existing.symbols_dirty || existing.symbols.is_empty();
            self.active_path = Some(rel_path.clone());
            self.save_error = None;
            if needs_symbols {
                self.refresh_tab_symbols(&rel_path, cx);
            }
            cx.notify();
            return;
        }

        let lang = editor_language(&rel_path).to_string();
        let editor_state = self.create_editor_state(&lang, window, cx);
        let (
            bracket_match_decorations,
            bracket_color_decorations,
            word_occurrence_decorations,
            gutter_decorations,
            overview_decorations,
        ) = editor_state.update(cx, |s, cx| {
            (
                s.create_range_decorations_collection(Vec::new(), cx),
                s.create_decorations_collection(Vec::new(), cx),
                s.create_range_decorations_collection(Vec::new(), cx),
                s.create_gutter_decorations_collection(Vec::new(), cx),
                s.create_overview_ruler_decorations_collection(Vec::new(), cx),
            )
        });
        let path_for_sub = rel_path.clone();
        let sub = cx.subscribe(&editor_state, move |this, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.on_editor_changed(&path_for_sub, &state, cx);
            }
        });
        let path_for_edits = rel_path.clone();
        let edits_sub = cx.subscribe(
            &editor_state,
            move |this, state, ev: &InputEditsEvent, cx| {
                this.on_editor_edits(&path_for_edits, &state, ev, cx);
            },
        );

        let path_for_obs = rel_path.clone();
        let observe_sub = cx.observe(&editor_state, move |this, state, cx| {
            let sel = state.read(cx).selected_range();
            let (changed, has_symbols) = this
                .tabs
                .iter()
                .find(|t| t.path == path_for_obs)
                .map(|t| (!t.loading && t.last_selection != sel, !t.symbols.is_empty()))
                .unwrap_or((false, false));
            if changed {
                this.sync_tab_visuals(&path_for_obs, false, false, cx);
                if has_symbols {
                    cx.notify();
                }
            }
            if let Some(sig) = &this.signature_help
                && sig.path == path_for_obs
                && this.active_path.as_deref() == Some(path_for_obs.as_str())
            {
                let s = state.read(cx);
                let cursor = s.cursor();
                if cursor != sig.cursor_offset && !is_inside_call(s.text(), cursor) {
                    this.signature_help = None;
                    cx.notify();
                }
            }
        });

        let new_tab = EditorTab {
            path: rel_path.clone(),
            preview: !pin,
            loading: true,
            saved_content: String::new(),
            dirty: false,
            externally_modified: false,
            binary: false,
            truncated: false,
            size: 0,
            line_ending: LineEnding::Lf,
            language_override: None,
            editor_state,
            gutter_decorations,
            overview_decorations,
            syntax_diagnostics: Vec::new(),
            _syntax_diag_task: None,
            last_text: String::new(),
            snippets: SnippetRegistry::default(),
            snippet_session: None,
            bracket_match_decorations,
            bracket_color_decorations,
            word_occurrence_decorations,
            last_selection: 0..0,
            cached_bracket_pairs: Vec::new(),
            last_bracket_match_ranges: Vec::new(),
            last_word_occurrence_ranges: Vec::new(),
            symbols: Vec::new(),
            symbols_dirty: true,
            symbols_task: None,
            _sub: sub,
            _observe_sub: observe_sub,
            _edits_sub: edits_sub,
        };

        if !pin && let Some(preview_idx) = self.tabs.iter().position(|t| t.preview && !t.dirty) {
            let removed = self.tabs.remove(preview_idx);
            let srv = self.server_language_for(&removed.effective_language());
            self.lsp.did_close(&removed.path, srv.as_deref(), cx);
            self.tabs.insert(preview_idx, new_tab);
        } else {
            self.tabs.push(new_tab);
        }

        self.active_path = Some(rel_path.clone());
        self.save_error = None;
        self.persist_open_tabs(cx);
        self.rewatch_open_tabs(cx);
        cx.notify();

        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        let path_for_work = rel_path.clone();
        let window_handle = window.window_handle();
        run_core(
            cx,
            move |core| match project_id {
                Some(pid) => core.read_file(pid, &path_for_work),
                None => core.read_folder_file(&root_path, &path_for_work),
            },
            move |this, result, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.path == rel_path) else {
                    return;
                };
                tab.loading = false;
                match result {
                    Ok(fc) => {
                        tab.binary = fc.binary;
                        tab.truncated = fc.truncated;
                        tab.size = fc.size;
                        tab.line_ending = LineEnding::detect(&fc.content);
                        tab.saved_content = fc.content.clone();
                        tab.last_text = fc.content.clone();
                        tab.dirty = false;
                        tab.externally_modified = false;
                        let editor_state = tab.editor_state.clone();
                        let content_for_editor = fc.content.clone();
                        let effective_lang = tab.effective_language();
                        let srv = this.server_language_for(&effective_lang);
                        let pending = if this
                            .pending_jump
                            .as_ref()
                            .is_some_and(|j| j.path == rel_path)
                        {
                            this.pending_jump.take()
                        } else {
                            None
                        };
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            editor_state.update(cx, |s, cx| {
                                s.set_value(content_for_editor, window, cx);
                                if let Some(jump) = pending {
                                    let pos = EditorPosition::new(jump.line, jump.col);
                                    s.unfold_at(pos, cx);
                                    s.set_cursor_position(pos, window, cx);
                                    s.focus(window, cx);
                                }
                            });
                        });
                        this.sync_tab_visuals(&rel_path, true, true, cx);
                        if !fc.binary {
                            this.trust_state = match project_id {
                                Some(pid) => CoreGlobal::read(cx)
                                    .core
                                    .project_trust_state(pid)
                                    .unwrap_or(this.trust_state),
                                None => ProjectTrustState::Restricted,
                            };
                            if srv.is_some() {
                                match this.trust_state {
                                    ProjectTrustState::Trusted => {
                                        this.lsp.did_open(
                                            &rel_path,
                                            &effective_lang,
                                            srv.as_deref(),
                                            fc.content,
                                            cx,
                                            |v| &mut v.lsp,
                                        );
                                        this.sync_lsp_to_tabs(cx);
                                    }
                                    ProjectTrustState::Undecided => {
                                        let entity = cx.entity();
                                        let _prompted =
                                            window_handle.update(cx, |_, window, cx| {
                                                this.prompt_project_trust(entity, window, cx);
                                            });
                                    }
                                    ProjectTrustState::Restricted => {}
                                }
                            }
                            this.sync_lsp_to_tabs(cx);
                            this.schedule_syntax_diagnostics(&rel_path, cx);
                        }
                    }
                    Err(err) => {
                        this.save_error = Some(err.to_string());
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn start_lsp_for_open_tabs(&mut self, cx: &mut Context<Self>) {
        if self.trust_state != ProjectTrustState::Trusted {
            return;
        }
        let open_docs: Vec<(String, String, String, String)> = self
            .tabs
            .iter()
            .filter_map(|tab| {
                if tab.binary || tab.loading {
                    return None;
                }
                let effective_lang = tab.effective_language();
                let srv = self.server_language_for(&effective_lang)?;
                let content = tab.editor_state.read(cx).value().to_string();
                Some((tab.path.clone(), effective_lang, srv, content))
            })
            .collect();
        for (path, effective_lang, srv, content) in open_docs {
            self.lsp
                .did_open(&path, &effective_lang, Some(&srv), content, cx, |v| {
                    &mut v.lsp
                });
        }
        self.sync_lsp_to_tabs(cx);
    }

    pub fn trust_project(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let res = CoreGlobal::read(cx).core.set_project_trusted(pid, true);
        match res {
            Ok(state) => {
                self.trust_state = state;
                self.trust_prompt_open = false;
                self.start_lsp_for_open_tabs(cx);
                cx.notify();
            }
            Err(err) => {
                diag::best_effort("set_project_trusted", Err::<(), _>(err));
            }
        }
    }

    pub fn restrict_project(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let res = CoreGlobal::read(cx).core.set_project_trusted(pid, false);
        match res {
            Ok(state) => {
                self.trust_state = state;
                self.trust_prompt_open = false;
                self.schedule_syntax_diagnostics_for_open_tabs(cx);
                cx.notify();
            }
            Err(err) => {
                diag::best_effort("set_project_trusted", Err::<(), _>(err));
            }
        }
    }

    pub fn revoke_project_trust(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let res = CoreGlobal::read(cx).core.set_project_trusted(pid, false);
        match res {
            Ok(state) => {
                self.trust_state = state;
                self.trust_prompt_open = false;
                self.lsp.stop_all(cx);
                self.sync_lsp_to_tabs(cx);
                self.schedule_syntax_diagnostics_for_open_tabs(cx);
                cx.notify();
            }
            Err(err) => {
                diag::best_effort("set_project_trusted", Err::<(), _>(err));
            }
        }
    }

    fn on_trust_dialog_closed(&mut self, cx: &mut Context<Self>) {
        self.trust_prompt_open = false;
        if self.trust_state == ProjectTrustState::Undecided {
            self.restrict_project(cx);
        }
    }

    fn prompt_project_trust(&mut self, entity: Entity<Self>, window: &mut Window, cx: &mut App) {
        if self.trust_prompt_open || self.trust_state != ProjectTrustState::Undecided {
            return;
        }
        self.trust_prompt_open = true;
        let entity_ok = entity.clone();
        let entity_cancel = entity.clone();
        let entity_close = entity;
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity_ok = entity_ok.clone();
            let entity_cancel = entity_cancel.clone();
            let entity_close = entity_close.clone();
            alert
                .title("Trust this Project?")
                .description(
                    "Trusting enables language servers, which may run build scripts, proc macros, and workspace plugins from this repository. Restricted mode keeps plain syntax highlighting without running workspace code.",
                )
                .confirm()
                .ok_text("Trust Project")
                .cancel_text("Continue in restricted mode")
                .on_ok(move |_, _, cx| {
                    entity_ok.update(cx, |this, cx| this.trust_project(cx));
                    true
                })
                .on_cancel(move |_, _, cx| {
                    entity_cancel.update(cx, |this, cx| this.restrict_project(cx));
                    true
                })
                .on_close(move |_, _, cx| {
                    entity_close.update(cx, |this, cx| this.on_trust_dialog_closed(cx));
                })
        });
    }

    fn current_nav_location(&self, cx: &App) -> Option<NavLocation> {
        let tab = self.active_tab()?;
        let pos = tab.editor_state.read(cx).cursor_position();
        Some(NavLocation {
            path: tab.path.clone(),
            line: pos.line,
            col: pos.character,
        })
    }

    fn push_nav_back(&mut self, loc: NavLocation) {
        if self.nav_back.back() == Some(&loc) {
            return;
        }
        if self.nav_back.len() >= NAV_HISTORY_CAP {
            self.nav_back.pop_front();
        }
        self.nav_back.push_back(loc);
    }

    fn push_nav_forward(&mut self, loc: NavLocation) {
        if self.nav_forward.last() == Some(&loc) {
            return;
        }
        if self.nav_forward.len() >= NAV_HISTORY_CAP {
            self.nav_forward.remove(0);
        }
        self.nav_forward.push(loc);
    }

    fn handle_show_document(
        &mut self,
        params: &lsp_types::ShowDocumentParams,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root_path = self.root_path.clone();
        let uri = params.uri.clone();
        let pos = params
            .selection
            .map(|r| r.start)
            .unwrap_or_else(|| lsp_types::Position::new(0, 0));
        run_core_in(
            window,
            cx,
            move |_core| LspManager::resolve_project_file_uri(&root_path, &uri),
            move |this, result, window, cx| match result {
                Ok(rel_path) => {
                    this.jump_to(&rel_path, pos.line, pos.character, window, cx);
                }
                Err(err) => {
                    diag::best_effort("show_document", Err::<(), _>(err.clone()));
                    this.save_error = Some(err);
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub fn jump_to(
        &mut self,
        rel_path: &str,
        line: u32,
        col: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = NavLocation {
            path: rel_path.to_string(),
            line,
            col,
        };
        if let Some(origin) = self.current_nav_location(cx)
            && origin != target
        {
            self.push_nav_back(origin);
            self.nav_forward.clear();
        }
        self.jump_to_internal(rel_path, line, col, window, cx);
    }

    fn jump_to_internal(
        &mut self,
        rel_path: &str,
        line: u32,
        col: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file(rel_path.to_string(), true, window, cx);
        if let Some(tab) = self.tabs.iter().find(|t| t.path == rel_path) {
            if tab.loading {
                self.pending_jump = Some(PendingJump {
                    path: rel_path.to_string(),
                    line,
                    col,
                });
            } else {
                let pos = EditorPosition::new(line, col);
                tab.editor_state.update(cx, |s, cx| {
                    s.unfold_at(pos, cx);
                    s.set_cursor_position(pos, window, cx);
                    s.focus(window, cx);
                });
            }
            cx.notify();
        }
    }

    fn on_editor_changed(
        &mut self,
        rel_path: &str,
        state: &Entity<EditorState>,
        cx: &mut Context<Self>,
    ) {
        let (current, cursor) = {
            let s = state.read(cx);
            (s.value().to_string(), s.cursor())
        };
        let key = self.dirty_key(rel_path);
        let Some(tab) = self.tabs.iter_mut().find(|t| t.path == rel_path) else {
            return;
        };
        if tab.loading {
            return;
        }
        let prev_text = std::mem::replace(&mut tab.last_text, current.clone());
        if let Some(mut session) = tab.snippet_session.take() {
            if session.apply_text_change(&prev_text, &current) {
                tab.snippet_session = Some(session);
            }
        } else if let Some((insert_start, parsed)) =
            detect_inserted_snippet(&prev_text, &current, cursor, &tab.snippets.snapshot())
        {
            let (session, initial_sel) = SnippetSession::start(&parsed, insert_start);
            tab.snippet_session = session;
            state.update(cx, |s, cx| s.set_selected_range(initial_sel, cx));
        }

        let dirty = current != tab.saved_content;
        let was_preview = tab.preview;
        if dirty && tab.preview {
            tab.preview = false;
        }
        let dirty_changed = tab.dirty != dirty;
        tab.dirty = dirty;
        tab.symbols_dirty = true;
        let effective_lang = tab.effective_language();
        let srv = self.server_language_for(&effective_lang);
        if dirty_changed {
            CoreGlobal::read(cx).core.set_editor_dirty(key, dirty);
        }
        self.lsp
            .did_change(rel_path, srv.as_deref(), current, cx, |v| &mut v.lsp);
        self.sync_tab_visuals(rel_path, true, false, cx);
        self.refresh_tab_symbols_debounced(rel_path, cx);
        self.schedule_syntax_diagnostics(rel_path, cx);
        if dirty_changed || (dirty && was_preview) {
            cx.notify();
        }
    }

    fn sync_all_tabs_visuals(&mut self, force_colors: bool, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.tabs.iter().map(|t| t.path.clone()).collect();
        for path in paths {
            self.sync_tab_visuals(&path, true, force_colors, cx);
        }
    }

    fn sync_tab_visuals(
        &mut self,
        rel_path: &str,
        full_rescan: bool,
        force_colors: bool,
        cx: &mut Context<Self>,
    ) {
        let palette = OxideTheme::read(cx).palette;
        let colorize = self.settings.bracket_pair_colorization;
        let Some(tab_idx) = self.tabs.iter().position(|t| t.path == rel_path) else {
            return;
        };
        if self.tabs[tab_idx].loading || self.tabs[tab_idx].binary {
            return;
        }
        let lang = self.tabs[tab_idx].effective_language();
        let (text, sel) = {
            let state = self.tabs[tab_idx].editor_state.read(cx);
            (state.value().to_string(), state.selected_range())
        };

        if full_rescan {
            let pairs = scan_brackets(&text, &lang);
            let color_coll = self.tabs[tab_idx].bracket_color_decorations.clone();
            if colorize {
                let colors = bracket_pair_colors(&palette);
                let mut decs = Vec::with_capacity(pairs.len() * 2);
                for pair in &pairs {
                    let color = colors[pair.depth % colors.len()];
                    let style = HighlightStyle {
                        color: Some(color),
                        ..Default::default()
                    };
                    decs.push(TextDecoration::new(pair.open.clone(), style));
                    decs.push(TextDecoration::new(pair.close.clone(), style));
                }
                color_coll.set(decs, cx);
            } else {
                color_coll.clear(cx);
            }
            self.tabs[tab_idx].cached_bracket_pairs = pairs;
        }

        let match_ranges = if sel.is_empty() {
            super::visuals::find_matching_bracket_in_pairs(
                &self.tabs[tab_idx].cached_bracket_pairs,
                sel.start,
            )
            .map(|m| vec![m.bracket, m.matching])
            .unwrap_or_default()
        } else {
            Vec::new()
        };

        if force_colors || match_ranges != self.tabs[tab_idx].last_bracket_match_ranges {
            let match_coll = self.tabs[tab_idx].bracket_match_decorations.clone();
            let decs = match_ranges
                .iter()
                .cloned()
                .map(|r| {
                    RangeDecoration::new(r)
                        .with_style(RangeDecorationStyle::Frame)
                        .with_color(palette.text_accent)
                })
                .collect();
            match_coll.set(decs, cx);
            self.tabs[tab_idx].last_bracket_match_ranges = match_ranges;
        }

        let word_ranges = find_word_occurrences(&text, sel.clone());
        if force_colors || word_ranges != self.tabs[tab_idx].last_word_occurrence_ranges {
            let word_coll = self.tabs[tab_idx].word_occurrence_decorations.clone();
            let fill = Hsla {
                a: 0.16,
                ..palette.text_accent
            };
            let decs = word_ranges
                .iter()
                .cloned()
                .map(|r| {
                    RangeDecoration::new(r)
                        .with_style(RangeDecorationStyle::Fill)
                        .with_color(fill)
                })
                .collect();
            word_coll.set(decs, cx);
            self.tabs[tab_idx].last_word_occurrence_ranges = word_ranges;
        }

        self.tabs[tab_idx].last_selection = sel;
    }

    fn should_suppress_syntax_fallback(&self, tab: &EditorTab) -> bool {
        if tab.binary || tab.truncated || tab.loading {
            return true;
        }
        if self.trust_state != ProjectTrustState::Trusted {
            return false;
        }
        if let Some(srv) = self.server_language_for(&tab.effective_language()) {
            if self.lsp.state_for(&srv).status == LanguageServerStatus::Ready {
                return true;
            }
            let uri = self.lsp.file_uri(&tab.path);
            if !self.lsp.diagnostics_for_uri(&uri).is_empty() {
                return true;
            }
        }
        false
    }

    fn effective_diagnostics_for_tab(&self, tab: &EditorTab) -> Vec<lsp_types::Diagnostic> {
        let uri = self.lsp.file_uri(&tab.path);
        let lsp_diags = self.lsp.diagnostics_for_uri(&uri);
        if !lsp_diags.is_empty() || self.should_suppress_syntax_fallback(tab) {
            lsp_diags.to_vec()
        } else {
            tab.syntax_diagnostics.clone()
        }
    }

    fn sync_tab_diagnostics(tab: &EditorTab, diags: &[lsp_types::Diagnostic], cx: &mut App) {
        let danger = cx.theme().danger;
        let warning = cx.theme().warning;
        let info = cx.theme().info;

        let rope = tab.editor_state.update(cx, |s, _| {
            let rope = s.text().clone();
            if let Some(diag_set) = s.diagnostics_mut() {
                diag_set.reset(&rope);
                for diag in diags {
                    let mut gpui_diag: gpui_kit::component::highlighter::Diagnostic =
                        diag.clone().into();
                    gpui_diag.message = format_hover_diagnostic_message(diag).into();
                    diag_set.push(gpui_diag);
                }
            }
            rope
        });

        let (gutter, overview) = build_line_decorations(diags, &rope, |sev| match sev {
            LspSeverity::ERROR => danger,
            LspSeverity::WARNING => warning,
            _ => info,
        });
        tab.gutter_decorations.set(gutter, cx);
        tab.overview_decorations.set(overview, cx);
    }

    fn schedule_syntax_diagnostics_for_open_tabs(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.tabs.iter().map(|t| t.path.clone()).collect();
        for path in paths {
            self.schedule_syntax_diagnostics(&path, cx);
        }
    }

    fn schedule_syntax_diagnostics(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(idx) = self.tabs.iter().position(|t| t.path == rel_path) else {
            return;
        };
        if self.should_suppress_syntax_fallback(&self.tabs[idx]) {
            let had_syntax = !self.tabs[idx].syntax_diagnostics.is_empty();
            self.tabs[idx].syntax_diagnostics.clear();
            self.tabs[idx]._syntax_diag_task = None;
            if had_syntax {
                let diags = self.effective_diagnostics_for_tab(&self.tabs[idx]);
                Self::sync_tab_diagnostics(&self.tabs[idx], &diags, cx);
                cx.notify();
            }
            return;
        }

        let lang = self.tabs[idx].effective_language();
        let text = self.tabs[idx].editor_state.read(cx).value().to_string();
        let path_owned = rel_path.to_string();

        let task = cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(SYNTAX_DIAG_DEBOUNCE_MS))
                .await;

            let lang_for_parse = lang.clone();
            let text_for_parse = text.clone();
            let diags = cx
                .background_executor()
                .spawn(async move { syntax_diagnostics_for_text(&lang_for_parse, &text_for_parse) })
                .await;

            let _updated = view.update(cx, |this, cx| {
                let Some(idx) = this.tabs.iter().position(|t| t.path == path_owned) else {
                    return;
                };
                if this.should_suppress_syntax_fallback(&this.tabs[idx]) {
                    this.tabs[idx].syntax_diagnostics.clear();
                    let effective = this.effective_diagnostics_for_tab(&this.tabs[idx]);
                    Self::sync_tab_diagnostics(&this.tabs[idx], &effective, cx);
                    cx.notify();
                    return;
                }
                if this.tabs[idx].effective_language() != lang
                    || this.tabs[idx].editor_state.read(cx).value() != text
                {
                    return;
                }
                this.tabs[idx].syntax_diagnostics = diags;
                let effective = this.effective_diagnostics_for_tab(&this.tabs[idx]);
                Self::sync_tab_diagnostics(&this.tabs[idx], &effective, cx);
                cx.notify();
            });
        });

        self.tabs[idx]._syntax_diag_task = Some(task);
    }

    fn sync_lsp_to_tabs(&mut self, cx: &mut Context<Self>) {
        let view_weak = cx.weak_entity();
        let applier: WorkspaceEditApplier = std::sync::Arc::new(move |edit, window, cx| {
            let Some(view) = view_weak.upgrade() else {
                return Task::ready(Err("Code workbench is no longer open".to_string()));
            };
            view.update(cx, |this, cx| this.apply_workspace_edit(&edit, window, cx))
        });

        for idx in 0..self.tabs.len() {
            let suppress = self.should_suppress_syntax_fallback(&self.tabs[idx]);
            if suppress {
                self.tabs[idx].syntax_diagnostics.clear();
                self.tabs[idx]._syntax_diag_task = None;
            }
            let effective_lang = self.tabs[idx].effective_language();
            let srv = self.server_language_for(&effective_lang);
            let diags = self.effective_diagnostics_for_tab(&self.tabs[idx]);
            let lsp_provider = srv.as_deref().and_then(|s| {
                self.lsp
                    .provider_for(s, &self.tabs[idx].path, Some(applier.clone()))
            });
            let completion_provider = (!self.tabs[idx].binary).then(|| {
                Rc::new(OxideCompositeCompletionProvider::new(
                    lsp_provider.clone(),
                    effective_lang.clone(),
                    self.tabs[idx].snippets.clone(),
                )) as Rc<dyn gpui_kit::component::input::CompletionProvider>
            });
            let provider = lsp_provider.map(Rc::new);

            Self::sync_tab_diagnostics(&self.tabs[idx], &diags, cx);
            self.tabs[idx].editor_state.update(cx, |s, cx| {
                let lsp_cfg = s.lsp_mut();
                let had_semantic = lsp_cfg.semantic_tokens_provider.is_some();
                let had_colors = lsp_cfg.document_color_provider.is_some();
                let mut want_refresh = false;
                lsp_cfg.completion_provider = completion_provider;
                if let Some(p) = provider {
                    let caps = p.capabilities();
                    let want_semantic = caps.semantic_tokens_legend.is_some()
                        && (caps.semantic_tokens_range || caps.semantic_tokens_full);
                    let want_colors = caps.document_color_provider;
                    want_refresh = (!had_semantic && want_semantic) || (!had_colors && want_colors);
                    lsp_cfg.hover_provider = Some(p.clone());
                    lsp_cfg.definition_provider = Some(p.clone());
                    lsp_cfg.code_action_providers = vec![p.clone()];
                    lsp_cfg.semantic_tokens_provider = want_semantic
                        .then(|| p.clone() as Rc<dyn DocumentRangeSemanticTokensProvider>);
                    lsp_cfg.document_color_provider =
                        want_colors.then_some(p as Rc<dyn DocumentColorProvider>);
                } else {
                    lsp_cfg.hover_provider = None;
                    lsp_cfg.definition_provider = None;
                    lsp_cfg.code_action_providers.clear();
                    lsp_cfg.semantic_tokens_provider = None;
                    lsp_cfg.document_color_provider = None;
                }
                if want_refresh {
                    s.refresh(cx);
                }
            });
        }

        if let Some(active) = self.active_path.clone() {
            let should_refresh = self
                .tabs
                .iter()
                .find(|t| t.path == active)
                .is_some_and(|t| {
                    !t.loading
                        && !t.binary
                        && (t.symbols_dirty || t.symbols.is_empty())
                        && t.symbols_task.is_none()
                        && self
                            .server_language_for(&t.effective_language())
                            .is_some_and(|s| self.lsp.supports_document_symbols(&s))
                });
            if should_refresh {
                self.refresh_tab_symbols(&active, cx);
            }
        }
    }

    fn refresh_tab_symbols(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(tab_idx) = self.tabs.iter().position(|t| t.path == rel_path) else {
            return;
        };
        if self.tabs[tab_idx].loading || self.tabs[tab_idx].binary {
            return;
        }
        let effective_lang = self.tabs[tab_idx].effective_language();
        let Some(srv) = self.server_language_for(&effective_lang) else {
            return;
        };
        if !self.lsp.supports_document_symbols(&srv) {
            return;
        }
        let current_text = self.tabs[tab_idx].editor_state.read(cx).value().to_string();
        let req = self
            .lsp
            .request_document_symbols(&srv, rel_path, Some(&current_text), cx);
        let path = rel_path.to_string();
        let task = cx.spawn(async move |this, cx| {
            let res = req.await;
            let _updated = this.update(cx, |this, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.path == path) {
                    tab.symbols_task = None;
                    if let Ok(symbols) = res {
                        tab.symbols = symbols;
                        tab.symbols_dirty = false;
                        cx.notify();
                    }
                }
            });
        });
        self.tabs[tab_idx].symbols_task = Some(task);
    }

    fn refresh_tab_symbols_debounced(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(tab_idx) = self.tabs.iter().position(|t| t.path == rel_path) else {
            return;
        };
        let effective_lang = self.tabs[tab_idx].effective_language();
        let Some(srv) = self.server_language_for(&effective_lang) else {
            return;
        };
        if !self.lsp.supports_document_symbols(&srv) {
            return;
        }
        let path = rel_path.to_string();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let _updated = this.update(cx, |this, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.path == path) {
                    tab.symbols_task = None;
                }
                this.refresh_tab_symbols(&path, cx);
            });
        });
        self.tabs[tab_idx].symbols_task = Some(task);
    }

    pub fn error_notice(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    pub fn is_rename_prompt_open(&self) -> bool {
        self.rename_prompt.is_some()
    }

    pub fn rename_prompt_value(&self, cx: &App) -> Option<String> {
        self.rename_prompt
            .as_ref()
            .map(|p| p.input.read(cx).value().to_string())
    }

    pub fn apply_workspace_edit(
        &mut self,
        edit: &lsp_types::WorkspaceEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let raw_entries = match workspace_edit::extract_workspace_text_edits(edit) {
            Ok(entries) => entries,
            Err(err) => {
                self.save_error = Some(err.clone());
                cx.notify();
                return Task::ready(Err(err));
            }
        };
        if raw_entries.is_empty() {
            self.save_error = None;
            cx.notify();
            return Task::ready(Ok(()));
        }

        let root_path = self.root_path.clone();
        let project_id = self.project_id;
        let core = std::sync::Arc::clone(&CoreGlobal::read(cx).core);

        cx.spawn_in(window, async move |this, cx| {
            // Phase 1 (off UI thread): validate ALL target URIs against the Project root (ADR-0016).
            let validated = match cx
                .background_executor()
                .spawn(async move {
                    let mut validated = Vec::with_capacity(raw_entries.len());
                    for (uri, edits) in raw_entries {
                        let rel_path = workspace_edit::resolve_project_uri(&root_path, &uri)?;
                        validated.push((rel_path, edits));
                    }
                    Ok::<_, String>(validated)
                })
                .await
            {
                Ok(v) => v,
                Err(err) => {
                    let _updated = this.update_in(cx, |this, _, cx| {
                        this.save_error = Some(err.clone());
                        cx.notify();
                    });
                    return Err(err);
                }
            };

            // Phase 2 (foreground): partition open-tab vs unopened-file targets and validate open-tab edits.
            struct OpenTabPlan {
                editor_state: Entity<EditorState>,
                expected_text: String,
                single_edit: Option<lsp_types::TextEdit>,
            }

            let partitioned = this.update_in(cx, |this, _, cx| {
                let mut open_plans = Vec::new();
                let mut unopened_entries = Vec::new();

                for (rel_path, edits) in validated {
                    if let Some(tab) = this.tabs.iter().find(|t| t.path == rel_path) {
                        let current_text = tab.editor_state.read(cx).value().to_string();
                        let single_edit =
                            workspace_edit::coalesce_edits_for_editor(&current_text, &edits)?;
                        open_plans.push(OpenTabPlan {
                            editor_state: tab.editor_state.clone(),
                            expected_text: current_text,
                            single_edit,
                        });
                    } else {
                        unopened_entries.push((rel_path, edits));
                    }
                }

                Ok::<_, String>((open_plans, unopened_entries))
            });

            let (open_plans, unopened_entries) = match partitioned {
                Ok(Ok(pair)) => pair,
                Ok(Err(err)) => {
                    let _updated = this.update_in(cx, |this, _, cx| {
                        this.save_error = Some(err.clone());
                        cx.notify();
                    });
                    return Err(err);
                }
                Err(_) => return Err("Code workbench is no longer open".to_string()),
            };

            // Phase 3 (off UI thread): read all unopened files, compute edits, and write with rollback.
            if !unopened_entries.is_empty() {
                let Some(pid) = project_id else {
                    return Err("Multi-file edits require a registered Project".to_string());
                };
                let write_res = cx
                    .background_executor()
                    .spawn(async move {
                        workspace_edit::apply_unopened_file_edits_with_rollback(
                            &core,
                            pid,
                            unopened_entries,
                        )
                    })
                    .await;

                if let Err(err) = write_res {
                    let _updated = this.update_in(cx, |this, _, cx| {
                        this.save_error = Some(err.clone());
                        cx.notify();
                    });
                    return Err(err);
                }
            }

            // Phase 4 (foreground): apply open-tab edits only after all unopened-file writes succeed.
            let applied = this.update_in(cx, |this, window, cx| {
                for plan in open_plans {
                    if let Some(single_edit) = plan.single_edit
                        && plan.editor_state.read(cx).value() == plan.expected_text
                    {
                        plan.editor_state.update(cx, |s, cx| {
                            s.apply_lsp_edits(&vec![single_edit], window, cx);
                        });
                    }
                }
                this.save_error = None;
                cx.notify();
            });
            if applied.is_err() {
                return Err("Code workbench is no longer open".to_string());
            }

            Ok(())
        })
    }

    pub fn save_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active) = self.active_path.clone() else {
            return;
        };
        self.save_file(&active, false, window, cx);
    }

    pub fn save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dirty_paths: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| t.dirty && !t.binary && !t.truncated)
            .map(|t| t.path.clone())
            .collect();
        for path in dirty_paths {
            self.save_file(&path, false, window, cx);
        }
    }

    fn save_file(
        &mut self,
        rel_path: &str,
        close_after_save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|t| t.path == rel_path) else {
            return;
        };
        if tab.binary || tab.truncated || !tab.dirty {
            if close_after_save {
                self.force_close_tab(rel_path, cx);
            }
            return;
        }
        let expected = tab.saved_content.clone();
        let current = tab.editor_state.read(cx).value().to_string();
        let editor_state = tab.editor_state.clone();
        let srv = self.server_language_for(&tab.effective_language());

        if self.settings.format_on_save
            && let Some(srv) = srv
            && let Some(task) = self.lsp.format_document(
                &srv,
                rel_path,
                &current,
                FormatOptions {
                    tab_size: u32::from(self.settings.tab_size),
                    insert_spaces: self.settings.insert_spaces,
                },
                Duration::from_secs(3),
                cx,
            )
        {
            let path_owned = rel_path.to_string();
            cx.spawn_in(window, async move |this, cx| {
                let result = task.await;
                let _updated = this.update_in(cx, |this, window, cx| {
                    if let Ok(edits) = result
                        && !edits.is_empty()
                        && editor_state.read(cx).value() == current
                        && let Ok(Some(single_edit)) =
                            workspace_edit::coalesce_edits_for_editor(&current, &edits)
                    {
                        editor_state.update(cx, |s, cx| {
                            s.apply_lsp_edits(&vec![single_edit], window, cx);
                        });
                    }
                    let latest = editor_state.read(cx).value().to_string();
                    this.write_file_to_disk(&path_owned, expected, latest, close_after_save, cx);
                });
            })
            .detach();
            return;
        }

        self.write_file_to_disk(rel_path, expected, current, close_after_save, cx);
    }

    fn write_file_to_disk(
        &mut self,
        rel_path: &str,
        expected: String,
        current: String,
        close_after_save: bool,
        cx: &mut Context<Self>,
    ) {
        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        let path_owned = rel_path.to_string();
        let path_for_work = path_owned.clone();
        let current_for_work = current.clone();

        run_core(
            cx,
            move |core| match project_id {
                Some(pid) => core.write_file(pid, &path_for_work, &expected, &current_for_work),
                None => {
                    core.write_folder_file(&root_path, &path_for_work, &expected, &current_for_work)
                }
            },
            move |this, result, cx| match result {
                Ok(()) => {
                    let key = this.dirty_key(&path_owned);
                    CoreGlobal::read(cx).core.set_editor_dirty(key, false);
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.path == path_owned) {
                        tab.saved_content = current.clone();
                        let now_value = tab.editor_state.read(cx).value().to_string();
                        tab.dirty = now_value != tab.saved_content;
                        tab.externally_modified = false;
                        let effective_lang = tab.effective_language();
                        let srv = this.server_language_for(&effective_lang);
                        this.lsp.did_save(&path_owned, srv.as_deref(), &current, cx);
                    }
                    this.save_error = None;
                    if close_after_save {
                        this.force_close_tab(&path_owned, cx);
                    }
                    cx.notify();
                }
                Err(err) => {
                    this.save_error = Some(err.to_string());
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub fn request_close_tab(
        &mut self,
        rel_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_dirty = self
            .tabs
            .iter()
            .find(|t| t.path == rel_path)
            .is_some_and(|t| t.dirty);
        if !is_dirty {
            self.force_close_tab(rel_path, cx);
            return;
        }

        let entity = cx.entity();
        let path_for_save = rel_path.to_string();
        let path_for_discard = rel_path.to_string();
        let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path).to_string();

        let dialog_id = Rc::new(Cell::new(None));
        let dialog_id_build = Rc::clone(&dialog_id);
        let opened_id = window.open_alert_dialog(cx, move |dialog, _, _| {
            let es = entity.clone();
            let ed = entity.clone();
            let ps = path_for_save.clone();
            let pd = path_for_discard.clone();
            let id_cancel = Rc::clone(&dialog_id_build);
            let id_discard = Rc::clone(&dialog_id_build);
            let id_save = Rc::clone(&dialog_id_build);
            dialog
                .title(format!("Close \"{file_name}\"?"))
                .description("Your changes will be lost if you don't save them.")
                .footer(
                    h_flex()
                        .w_full()
                        .gap(space::SM)
                        .child(
                            Button::new("tab-close-discard")
                                .outline()
                                .label("Don't save")
                                .on_click(move |_, window, cx| {
                                    ed.update(cx, |this, cx| this.force_close_tab(&pd, cx));
                                    close_dialog_slot(&id_discard, window, cx);
                                }),
                        )
                        .child(div().flex_1())
                        .child(
                            Button::new("tab-close-cancel")
                                .ghost()
                                .label("Cancel")
                                .on_click(move |_, window, cx| {
                                    close_dialog_slot(&id_cancel, window, cx);
                                }),
                        )
                        .child(
                            Button::new("tab-close-save")
                                .primary()
                                .label("Save")
                                .on_click(move |_, window, cx| {
                                    es.update(cx, |this, cx| {
                                        this.save_file(&ps, true, window, cx);
                                    });
                                    close_dialog_slot(&id_save, window, cx);
                                }),
                        ),
                )
        });
        dialog_id.set(Some(opened_id));
    }

    fn force_close_tab(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(idx) = self.tabs.iter().position(|t| t.path == rel_path) else {
            return;
        };
        let removed = self.tabs.remove(idx);
        let key = self.dirty_key(rel_path);
        CoreGlobal::read(cx).core.set_editor_dirty(key, false);
        let srv = self.server_language_for(&removed.effective_language());
        self.lsp.did_close(rel_path, srv.as_deref(), cx);

        if self.active_path.as_deref() == Some(rel_path) {
            self.active_path = if self.tabs.is_empty() {
                None
            } else {
                let next_idx = idx.min(self.tabs.len() - 1);
                Some(self.tabs[next_idx].path.clone())
            };
        }
        self.persist_open_tabs(cx);
        self.rewatch_open_tabs(cx);
        cx.notify();
    }

    fn rewatch_open_tabs(&mut self, cx: &mut Context<Self>) {
        self.watch_generation += 1;
        let mut dirs: Vec<String> = self
            .tabs
            .iter()
            .map(|tab| {
                tab.path
                    .rsplit_once('/')
                    .map(|(dir, _)| dir.to_string())
                    .unwrap_or_default()
            })
            .collect();
        dirs.sort_unstable();
        dirs.dedup();
        if dirs.is_empty() {
            self.watcher = None;
            return;
        }
        let generation = self.watch_generation;
        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        run_core(
            cx,
            move |core| match project_id {
                Some(pid) => core.watch_project_folders(pid, &dirs),
                None => core.watch_folder_paths(&root_path, &dirs),
            },
            move |this, result, _| {
                if this.watch_generation == generation {
                    this.watcher = result.ok().flatten();
                }
            },
        )
        .detach();
    }

    fn check_open_tabs_on_disk(&mut self, cx: &mut Context<Self>) {
        let tabs_to_check: Vec<(String, String)> = self
            .tabs
            .iter()
            .filter(|t| !t.loading && !t.binary)
            .map(|t| (t.path.clone(), t.saved_content.clone()))
            .collect();
        if tabs_to_check.is_empty() {
            return;
        }
        self.disk_check_generation += 1;
        let generation = self.disk_check_generation;
        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        run_core(
            cx,
            move |core| {
                let mut results = Vec::with_capacity(tabs_to_check.len());
                for (path, saved_content) in tabs_to_check {
                    let read_res = match project_id {
                        Some(pid) => core.read_file(pid, &path),
                        None => core.read_folder_file(&root_path, &path),
                    };
                    if let Ok(fc) = read_res {
                        let modified = !fc.binary && fc.content != saved_content;
                        results.push((path, saved_content, modified));
                    }
                }
                Ok::<_, oxide_core::Error>(results)
            },
            move |this, result, cx| {
                if this.disk_check_generation != generation {
                    return;
                }
                let Ok(updates) = result else {
                    return;
                };
                let mut changed = false;
                for (path, checked_saved, modified) in updates {
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.path == path)
                        && !tab.loading
                        && tab.saved_content == checked_saved
                        && tab.externally_modified != modified
                    {
                        tab.externally_modified = modified;
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub fn reload_tab(&mut self, rel_path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.path == rel_path) else {
            return;
        };
        if tab.loading {
            return;
        }
        tab.loading = true;
        tab.externally_modified = false;
        self.save_error = None;
        cx.notify();

        let rel_path = rel_path.to_string();
        let path_for_work = rel_path.clone();
        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        let window_handle = window.window_handle();
        run_core(
            cx,
            move |core| match project_id {
                Some(pid) => core.read_file(pid, &path_for_work),
                None => core.read_folder_file(&root_path, &path_for_work),
            },
            move |this, result, cx| {
                let key = this.dirty_key(&rel_path);
                let Some(tab) = this.tabs.iter_mut().find(|t| t.path == rel_path) else {
                    return;
                };
                tab.loading = false;
                match result {
                    Ok(fc) => {
                        tab.binary = fc.binary;
                        tab.truncated = fc.truncated;
                        tab.size = fc.size;
                        tab.line_ending = LineEnding::detect(&fc.content);
                        tab.saved_content = fc.content.clone();
                        tab.last_text = fc.content.clone();
                        tab.dirty = false;
                        tab.externally_modified = false;
                        CoreGlobal::read(cx).core.set_editor_dirty(key, false);

                        let editor_state = tab.editor_state.clone();
                        let content_for_editor = fc.content.clone();
                        let effective_lang = tab.effective_language();
                        let srv = this.server_language_for(&effective_lang);
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            editor_state.update(cx, |s, cx| {
                                let prev_pos = s.cursor_position();
                                s.set_value(content_for_editor, window, cx);
                                let line_count = s.text().lines_len();
                                let line = prev_pos.line.min(line_count.saturating_sub(1) as u32);
                                let line_len = s.text().line_len(line as usize) as u32;
                                let pos =
                                    EditorPosition::new(line, prev_pos.character.min(line_len));
                                s.set_cursor_position(pos, window, cx);
                            });
                        });
                        this.sync_tab_visuals(&rel_path, true, true, cx);
                        if !fc.binary && this.trust_state == ProjectTrustState::Trusted {
                            this.lsp
                                .did_change(&rel_path, srv.as_deref(), fc.content, cx, |v| {
                                    &mut v.lsp
                                });
                            this.sync_lsp_to_tabs(cx);
                        }
                        if !fc.binary {
                            this.schedule_syntax_diagnostics(&rel_path, cx);
                        }
                    }
                    Err(err) => {
                        this.save_error = Some(err.to_string());
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }

    /// Scrolls the tab strip to the active tab once each time another tab becomes active.
    fn reveal_active_tab(&mut self) {
        if self.revealed_tab == self.active_path {
            return;
        }
        if let Some(active) = self.active_path.as_deref()
            && let Some(idx) = self.tabs.iter().position(|t| t.path == active)
        {
            self.tab_strip_scroll.scroll_to_item(idx);
        }
        self.revealed_tab = self.active_path.clone();
    }

    /// After the strip is laid out, counts the tabs that are not fully in view and re-renders
    /// when that count changes, so the overflow button follows the layout.
    /// A narrower strip (the overflow button or Save appeared) scrolls the active tab back
    /// into view.
    fn measure_hidden_tabs(&self, cx: &Context<Self>) -> impl IntoElement {
        let handle = self.tab_strip_scroll.clone();
        let hidden = Rc::clone(&self.hidden_tab_count);
        let strip_width = Rc::clone(&self.tab_strip_width);
        let active_idx = self
            .active_path
            .as_deref()
            .and_then(|active| self.tabs.iter().position(|t| t.path == active));
        let entity_id = cx.entity_id();
        canvas(
            move |_, _, cx| {
                let width = handle.bounds().size.width;
                let resized = strip_width.replace(width) != width;
                if resized && let Some(idx) = active_idx {
                    handle.scroll_to_item(idx);
                }
                let count = count_hidden_items(&handle);
                if hidden.replace(count) != count || resized {
                    cx.notify(entity_id);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }

    fn render_tab_overflow_menu(
        &self,
        hidden_tabs: usize,
        entity: &Entity<Self>,
    ) -> impl IntoElement {
        let items: Vec<(String, String, bool)> = self
            .tabs
            .iter()
            .map(|tab| {
                let name = tab.path.rsplit('/').next().unwrap_or(&tab.path).to_string();
                let active = self.active_path.as_deref() == Some(tab.path.as_str());
                (tab.path.clone(), name, active)
            })
            .collect();
        let entity = entity.clone();
        Button::new("code-tab-overflow")
            .ghost()
            .with_size(ButtonRole::DenseToolbar.size())
            .label(format!("+{hidden_tabs}"))
            .dropdown_caret(true)
            .accessibility_label(hidden_tabs_label(hidden_tabs))
            .tooltip("Show all tabs")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                menu = menu.scrollable(true);
                for (idx, (path, name, active)) in items.iter().enumerate() {
                    let entity = entity.clone();
                    let path = path.clone();
                    menu = menu.item(
                        context_menu_item(
                            ("code-tab-menu-item", idx),
                            name.clone(),
                            None,
                            false,
                            move |_, window, cx| {
                                entity.update(cx, |this, cx| {
                                    this.open_file(path.clone(), true, window, cx);
                                });
                            },
                        )
                        .checked(*active),
                    );
                }
                menu
            })
    }

    fn close_other_tabs(&mut self, keep_path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.close_clean_tabs(|path| path != keep_path, window, cx);
    }

    fn close_all_clean_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_clean_tabs(|_| true, window, cx);
    }

    /// Closes the tabs `include` picks that have no unsaved changes, then reports the ones with
    /// unsaved changes that stayed open, so none is skipped silently.
    fn close_clean_tabs(
        &mut self,
        include: impl Fn(&str) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (kept, to_close): (Vec<&EditorTab>, Vec<&EditorTab>) = self
            .tabs
            .iter()
            .filter(|t| include(&t.path))
            .partition(|t| t.dirty);
        let kept: Vec<String> = kept.iter().map(|t| tab_file_name(&t.path)).collect();
        let to_close: Vec<String> = to_close.iter().map(|t| t.path.clone()).collect();
        for p in to_close {
            self.force_close_tab(&p, cx);
        }
        if !kept.is_empty() {
            report_tabs_kept_open(&kept, window, cx);
        }
    }

    pub fn active_breadcrumb_parts(&self, cx: &App) -> Option<BreadcrumbParts> {
        let tab = self.active_tab()?;
        let segments = path_segments(&tab.path)
            .into_iter()
            .map(str::to_string)
            .collect();
        let pos = tab.editor_state.read(cx).cursor_position();
        let symbol_chain = enclosing_symbol_chain(&tab.symbols, pos.line, pos.character)
            .into_iter()
            .map(|s| (s.name.clone(), symbol_kind_label(s.kind)))
            .collect();
        Some((segments, symbol_chain))
    }

    fn take_or_toggle_modal(
        &mut self,
        kind: EditorModalKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // A dialog opens from the editor, not from Quick Open's field.
        self.dismiss_quick_open(true, window, cx);
        if let Some((open_kind, id)) = self.active_modal_dialog.take() {
            window.close_dialog_by_id(id, cx);
            if open_kind == kind {
                return true;
            }
        }
        false
    }

    /// Gives the active tab `lang` as its language and closes the language popover.
    fn set_active_language(
        &mut self,
        lang: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut opened_for_lsp = None;
        let srv_for_lang = self.server_language_for(lang);
        if let Some(active) = self.active_path.clone()
            && let Some(tab) = self.tabs.iter_mut().find(|t| t.path == active)
        {
            tab.language_override = Some(lang.to_string());
            tab.editor_state.update(cx, |s, cx| {
                s.set_highlighter(lang.to_string(), cx);
            });
            if !tab.binary
                && !tab.loading
                && let Some(srv) = srv_for_lang
            {
                let content = tab.editor_state.read(cx).value().to_string();
                opened_for_lsp = Some((tab.path.clone(), srv, content));
            }
            self.sync_tab_visuals(&active, true, false, cx);
        }
        self.language_popover_open = false;
        if let Some((path, srv, content)) = opened_for_lsp {
            match self.trust_state {
                ProjectTrustState::Trusted => {
                    self.lsp
                        .did_open(&path, lang, Some(&srv), content, cx, |v| &mut v.lsp);
                }
                ProjectTrustState::Undecided => {
                    let entity = cx.entity();
                    self.prompt_project_trust(entity, window, cx);
                }
                ProjectTrustState::Restricted => {}
            }
        }
        self.sync_lsp_to_tabs(cx);
        if let Some(active) = self.active_path.clone() {
            self.schedule_syntax_diagnostics(&active, cx);
        }
        cx.notify();
    }

    /// Opens or closes the language popover; opening highlights the current language and
    /// scrolls it into view.
    fn set_language_popover_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.language_popover_open = open;
        if open {
            let current = self
                .active_tab()
                .map(EditorTab::effective_language)
                .unwrap_or_else(|| "plaintext".to_string());
            self.language_highlight = ALL_EDITOR_LANGUAGES
                .iter()
                .position(|l| *l == current)
                .unwrap_or(0);
            self.language_list_scroll
                .scroll_to_item(self.language_highlight);
        }
        cx.notify();
    }

    /// Moves the highlighted row of the language list by `delta`, keeping it in view.
    fn move_language_highlight(&mut self, delta: isize, cx: &mut Context<Self>) {
        let last = ALL_EDITOR_LANGUAGES.len().saturating_sub(1);
        self.language_highlight = self
            .language_highlight
            .saturating_add_signed(delta)
            .min(last);
        self.language_list_scroll
            .scroll_to_item(self.language_highlight);
        cx.notify();
    }

    /// Shows one file of the workspace, selected, in the OS file manager.
    fn reveal_file(&mut self, path: String, cx: &mut Context<Self>) {
        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        run_core(
            cx,
            move |core| match project_id {
                Some(pid) => core.reveal_project_file(pid, &path),
                None => core.reveal_folder_file(&root_path, &path),
            },
            |this, result, cx| {
                if let Err(err) = result {
                    this.save_error = Some(err.to_string());
                    cx.notify();
                }
            },
        )
        .detach();
    }

    /// Opens Quick Open over the Code half, or closes it when it is open.
    pub fn toggle_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_open.is_some() {
            self.dismiss_quick_open(true, window, cx);
            return;
        }
        if let Some((_, id)) = self.active_modal_dialog.take() {
            window.close_dialog_by_id(id, cx);
        }
        let weak_pick = cx.entity().downgrade();
        let weak_goto = cx.entity().downgrade();
        let weak_dismiss = cx.entity().downgrade();
        let active_path = self.active_path.clone();
        let modal = cx.new(|cx| {
            QuickOpenModal::new(
                self.project_id,
                self.root_path.clone(),
                active_path,
                Rc::new(move |path, window, cx| {
                    let _updated = weak_pick.update(cx, |this, cx| {
                        this.open_file(path, true, window, cx);
                        this.focus_active_editor(window, cx);
                    });
                }),
                Some(Rc::new(move |line, col, window, cx| {
                    let _updated = weak_goto.update(cx, |this, cx| {
                        this.go_to_line_1based(line, col, window, cx);
                    });
                })),
                Rc::new(move |window, cx| {
                    let _updated = weak_dismiss.update(cx, |this, cx| {
                        this.dismiss_quick_open(true, window, cx);
                    });
                }),
                window,
                cx,
            )
        });
        // Recorded before the field takes the keyboard, so closing gives it back to the editor.
        let return_focus = window.focused(cx);
        modal.update(cx, |m, cx| m.input.update(cx, |s, cx| s.focus(window, cx)));
        self.quick_open = Some(QuickOpenOverlay {
            modal,
            return_focus,
        });
        cx.notify();
    }

    /// Closes Quick Open; `restore_focus` gives the keyboard back to where it was when it opened.
    fn dismiss_quick_open(
        &mut self,
        restore_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(overlay) = self.quick_open.take() else {
            return;
        };
        if restore_focus {
            match overlay.return_focus {
                Some(handle) => handle.focus(window, cx),
                None => self.focus_active_editor(window, cx),
            }
        }
        cx.notify();
    }

    pub fn go_to_line_1based(
        &mut self,
        line_1based: u32,
        col_1based: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        if tab.loading || tab.binary {
            return;
        }
        let path = tab.path.clone();
        let text = tab.editor_state.read(cx).value().to_string();
        let (line, col) = clamp_line_col(&text, line_1based, col_1based);
        self.jump_to(&path, line, col, window, cx);
    }

    pub fn toggle_go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.take_or_toggle_modal(EditorModalKind::GoToLine, window, cx) {
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        if tab.loading || tab.binary {
            return;
        }
        let (current_line, total_lines) = {
            let s = tab.editor_state.read(cx);
            let pos = s.cursor_position();
            let text = s.value();
            let lines = text.split('\n').count().max(1) as u32;
            (pos.line + 1, lines)
        };
        let weak = cx.entity().downgrade();
        let weak_close = cx.entity().downgrade();
        let modal = cx.new(|cx| {
            GoToLineModal::new(
                current_line,
                total_lines,
                Rc::new(move |line, col, window, cx| {
                    let _updated = weak.update(cx, |this, cx| {
                        this.go_to_line_1based(line, col, window, cx);
                    });
                }),
                window,
                cx,
            )
        });
        let modal_for_dialog = modal.clone();
        let dialog_id = window.open_dialog(cx, move |dialog, _, _| {
            let weak_close = weak_close.clone();
            dialog
                .title("Go to line")
                .w(px(460.))
                .on_close(move |_, _, cx| {
                    let _updated = weak_close.update(cx, |this, _| {
                        if this
                            .active_modal_dialog
                            .is_some_and(|(k, _)| k == EditorModalKind::GoToLine)
                        {
                            this.active_modal_dialog = None;
                        }
                    });
                })
                .child(modal_for_dialog.clone())
        });
        modal.read(cx).dialog_id.set(Some(dialog_id));
        // Focused once the dialog is open, so the dialog records the editor as the place to
        // give the keyboard back to, not its own field.
        modal.update(cx, |m, cx| m.input.update(cx, |s, cx| s.focus(window, cx)));
        self.active_modal_dialog = Some((EditorModalKind::GoToLine, dialog_id));
    }

    pub fn toggle_go_to_symbol(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.take_or_toggle_modal(EditorModalKind::GoToSymbol, window, cx) {
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        if tab.loading || tab.binary {
            return;
        }
        let path = tab.path.clone();
        let effective_lang = tab.effective_language();
        let current_text = tab.editor_state.read(cx).value().to_string();
        let fetch = match self.server_language_for(&effective_lang) {
            Some(srv) => self
                .lsp
                .request_document_symbols(&srv, &path, Some(&current_text), cx),
            None => Task::ready(Err(
                "No language server available for this file type.".to_string()
            )),
        };
        let weak = cx.entity().downgrade();
        let weak_close = cx.entity().downgrade();
        let path_for_pick = path;
        let modal = cx.new(|cx| {
            GoToSymbolModal::new(
                fetch,
                Rc::new(move |sym, window, cx| {
                    let _updated = weak.update(cx, |this, cx| {
                        let start = sym.selection_range.start;
                        this.jump_to(&path_for_pick, start.line, start.character, window, cx);
                    });
                }),
                window,
                cx,
            )
        });
        let modal_for_dialog = modal.clone();
        let dialog_id = window.open_dialog(cx, move |dialog, _, _| {
            let weak_close = weak_close.clone();
            dialog
                .title("Go to symbol in file")
                .w(px(560.))
                .on_close(move |_, _, cx| {
                    let _updated = weak_close.update(cx, |this, _| {
                        if this
                            .active_modal_dialog
                            .is_some_and(|(k, _)| k == EditorModalKind::GoToSymbol)
                        {
                            this.active_modal_dialog = None;
                        }
                    });
                })
                .child(modal_for_dialog.clone())
        });
        modal.read(cx).dialog_id.set(Some(dialog_id));
        // Focused once the dialog is open, so the dialog records the editor as the place to
        // give the keyboard back to, not its own field.
        modal.update(cx, |m, cx| m.input.update(cx, |s, cx| s.focus(window, cx)));
        self.active_modal_dialog = Some((EditorModalKind::GoToSymbol, dialog_id));
    }

    fn on_go_to_line_action(&mut self, _: &GoToLine, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_focused_editor(window, cx).is_none() && !self.focus_handle.is_focused(window)
        {
            cx.propagate();
            return;
        }
        self.toggle_go_to_line(window, cx);
    }

    fn on_go_to_symbol_action(
        &mut self,
        _: &GoToSymbol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_focused_editor(window, cx).is_none() && !self.focus_handle.is_focused(window)
        {
            cx.propagate();
            return;
        }
        self.toggle_go_to_symbol(window, cx);
    }

    fn on_save_file_action(&mut self, _: &SaveFile, window: &mut Window, cx: &mut Context<Self>) {
        self.save_active(window, cx);
    }

    /// Makes the tab after (or before) the active one active, wrapping around, and focuses it.
    fn activate_adjacent_tab(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.tabs.len();
        if count == 0 {
            return;
        }
        let current = self
            .active_path
            .as_deref()
            .and_then(|active| self.tabs.iter().position(|t| t.path == active))
            .unwrap_or(0);
        let next = if forward {
            (current + 1) % count
        } else {
            (current + count - 1) % count
        };
        let path = self.tabs[next].path.clone();
        self.open_file(path, false, window, cx);
        self.focus_active_editor(window, cx);
    }

    /// Moves keyboard focus into the active tab's editor, if a tab is open.
    pub fn focus_active_editor(&self, window: &mut Window, cx: &mut App) {
        if let Some(tab) = self.active_tab() {
            tab.editor_state.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    fn on_next_tab_action(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        self.activate_adjacent_tab(true, window, cx);
    }

    fn on_previous_tab_action(
        &mut self,
        _: &PreviousTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_adjacent_tab(false, window, cx);
    }

    fn on_close_tab_action(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.active_path.clone() else {
            return;
        };
        self.request_close_tab(&path, window, cx);
        // A tab with unsaved changes stays open behind its dialog, which keeps the focus.
        if self.active_path.as_deref() != Some(path.as_str()) {
            self.focus_active_editor(window, cx);
        }
    }

    fn on_save_all_action(
        &mut self,
        _: &SaveAllFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_all(window, cx);
    }

    fn on_quick_open_action(&mut self, _: &QuickOpen, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_quick_open(window, cx);
    }

    fn on_find_in_file_action(&mut self, _: &FindInFile, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            tab.editor_state
                .update(cx, |s, cx| s.open_search(false, cx));
        }
    }

    fn on_find_and_replace_action(
        &mut self,
        _: &FindAndReplace,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.active_tab() {
            tab.editor_state.update(cx, |s, cx| s.open_search(true, cx));
        }
    }

    fn on_trigger_completions_action(
        &mut self,
        _: &TriggerCompletions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.active_tab() {
            tab.editor_state
                .update(cx, |s, cx| s.show_completions(window, cx));
        }
    }

    fn navigate_problem(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let diags = self.effective_diagnostics_for_tab(tab);
        let cursor = tab.editor_state.read(cx).cursor_position();
        let Some(target) = next_problem_target(&diags, cursor, forward) else {
            return;
        };
        tab.editor_state.update(cx, |s, cx| {
            s.unfold_at(target, cx);
            s.set_cursor_position(target, window, cx);
        });
        cx.notify();
    }

    fn on_next_problem_action(
        &mut self,
        _: &NextProblem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate_problem(true, window, cx);
    }

    fn on_previous_problem_action(
        &mut self,
        _: &PreviousProblem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate_problem(false, window, cx);
    }

    fn on_quick_fix_action(&mut self, _: &QuickFix, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            tab.editor_state.update(cx, |s, cx| s.focus(window, cx));
            window.dispatch_action(Box::new(ToggleCodeActions), cx);
        }
    }

    fn on_jump_to_matching_bracket_action(
        &mut self,
        _: &JumpToMatchingBracket,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lang) = self.active_tab().map(EditorTab::effective_language) else {
            cx.propagate();
            return;
        };
        self.with_focused_editor(window, cx, |state, _window, cx| {
            let text = state.value().to_string();
            let cursor = state.cursor();
            if let Some(m) = find_matching_bracket(&text, cursor, &lang) {
                state.set_selected_range(m.jump_target..m.jump_target, cx);
            }
        });
    }

    fn on_go_to_definition_action(
        &mut self,
        _: &GoToDefinition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        editor_state.update(cx, |s, cx| {
            s.focus(window, cx);
        });
        window.dispatch_action(Box::new(EditorGoToDefinition), cx);
    }

    fn on_show_hover_action(&mut self, _: &ShowHover, window: &mut Window, cx: &mut Context<Self>) {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        editor_state.update(cx, |s, cx| {
            s.show_hover(window, cx);
        });
    }

    fn on_navigate_back_action(
        &mut self,
        _: &NavigateBack,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_focused_editor(window, cx).is_none() && !self.focus_handle.is_focused(window)
        {
            cx.propagate();
            return;
        }
        let Some(target) = self.nav_back.pop_back() else {
            return;
        };
        if let Some(current) = self.current_nav_location(cx) {
            self.push_nav_forward(current);
        }
        self.jump_to_internal(&target.path, target.line, target.col, window, cx);
    }

    fn on_navigate_forward_action(
        &mut self,
        _: &NavigateForward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_focused_editor(window, cx).is_none() && !self.focus_handle.is_focused(window)
        {
            cx.propagate();
            return;
        }
        let Some(target) = self.nav_forward.pop() else {
            return;
        };
        if let Some(current) = self.current_nav_location(cx) {
            self.push_nav_back(current);
        }
        self.jump_to_internal(&target.path, target.line, target.col, window, cx);
    }

    fn on_rename_symbol_action(
        &mut self,
        _: &RenameSymbol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        if truncated {
            self.save_error = Some("Cannot rename symbol in a truncated file".to_string());
            cx.notify();
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        let rel_path = tab.path.clone();
        let Some(srv) = self.server_language_for(&tab.effective_language()) else {
            self.save_error = Some("Rename symbol is not supported for this file".to_string());
            cx.notify();
            return;
        };
        let Some((rename_ok, prepare_ok)) = self.lsp.rename_support(&srv) else {
            self.save_error = Some("Language server is not ready".to_string());
            cx.notify();
            return;
        };
        if !rename_ok {
            self.save_error = Some("The language server can’t rename symbols.".to_string());
            cx.notify();
            return;
        }

        let current_text = editor_state.read(cx).value().to_string();
        let cursor = editor_state.read(cx).cursor();
        let position = workspace_edit::byte_offset_to_utf16_position(&current_text, cursor);
        let fallback_ident =
            word_range_at(&current_text, cursor).map(|r| current_text[r].to_string());

        if prepare_ok
            && let Some(task) =
                self.lsp
                    .prepare_rename(&srv, &rel_path, &current_text, position, cx)
        {
            cx.spawn_in(window, async move |this, cx| {
                let res = task.await;
                let _updated = this.update_in(cx, |this, window, cx| match res {
                    Ok(Some(lsp_types::PrepareRenameResponse::RangeWithPlaceholder {
                        placeholder,
                        ..
                    })) => {
                        this.open_rename_prompt(rel_path, position, placeholder, window, cx);
                    }
                    Ok(Some(lsp_types::PrepareRenameResponse::Range(range))) => {
                        let start = workspace_edit::utf16_position_to_byte_offset(
                            &current_text,
                            range.start,
                        );
                        let end =
                            workspace_edit::utf16_position_to_byte_offset(&current_text, range.end);
                        let name = current_text
                            .get(start.min(end)..start.max(end))
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .or(fallback_ident)
                            .unwrap_or_default();
                        this.open_rename_prompt(rel_path, position, name, window, cx);
                    }
                    Ok(Some(lsp_types::PrepareRenameResponse::DefaultBehavior {
                        default_behavior: true,
                    })) => {
                        this.open_rename_prompt(
                            rel_path,
                            position,
                            fallback_ident.unwrap_or_default(),
                            window,
                            cx,
                        );
                    }
                    Ok(Some(lsp_types::PrepareRenameResponse::DefaultBehavior {
                        default_behavior: false,
                    }))
                    | Ok(None) => {
                        this.save_error = Some("Cannot rename symbol at cursor".to_string());
                        cx.notify();
                    }
                    Err(err) => {
                        this.save_error = Some(err);
                        cx.notify();
                    }
                });
            })
            .detach();
            return;
        }

        let Some(initial) = fallback_ident else {
            self.save_error = Some("No symbol at cursor to rename".to_string());
            cx.notify();
            return;
        };
        self.open_rename_prompt(rel_path, position, initial, window, cx);
    }

    fn open_rename_prompt(
        &mut self,
        rel_path: String,
        position: lsp_types::Position,
        initial_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_error = None;
        let len = initial_name.len();
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("New symbol name");
            s.set_value(initial_name, window, cx);
            s.set_selected_range(0..len, cx);
            s
        });
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.commit_rename_prompt(window, cx);
            }
        });
        input.update(cx, |s, cx| s.focus(window, cx));
        self.rename_prompt = Some(RenamePrompt {
            rel_path,
            position,
            input,
            _sub: sub,
        });
        cx.notify();
    }

    fn commit_rename_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.rename_prompt.take() else {
            return;
        };
        let new_name = prompt.input.read(cx).value().trim().to_string();
        if let Some(tab) = self.tabs.iter().find(|t| t.path == prompt.rel_path) {
            tab.editor_state.update(cx, |s, cx| s.focus(window, cx));
        }
        if new_name.is_empty() {
            cx.notify();
            return;
        }
        let Some(tab) = self.tabs.iter().find(|t| t.path == prompt.rel_path) else {
            cx.notify();
            return;
        };
        let Some(srv) = self.server_language_for(&tab.effective_language()) else {
            self.save_error = Some("Rename symbol is not supported for this file".to_string());
            cx.notify();
            return;
        };
        let current_text = tab.editor_state.read(cx).value().to_string();
        let Some(task) = self.lsp.rename(
            &srv,
            &prompt.rel_path,
            &current_text,
            prompt.position,
            &new_name,
            cx,
        ) else {
            self.save_error = Some("The language server can’t rename symbols.".to_string());
            cx.notify();
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            let _updated = this.update_in(cx, |this, window, cx| match res {
                Ok(Some(edit)) => {
                    this.apply_workspace_edit(&edit, window, cx).detach();
                }
                Ok(None) => {
                    this.save_error = Some("Language server returned no rename edits".to_string());
                    cx.notify();
                }
                Err(err) => {
                    this.save_error = Some(err);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn cancel_rename_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(prompt) = self.rename_prompt.take() else {
            return false;
        };
        if let Some(tab) = self.tabs.iter().find(|t| t.path == prompt.rel_path) {
            tab.editor_state.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
        true
    }

    fn on_format_document_action(
        &mut self,
        _: &FormatDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        if truncated {
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        let rel_path = tab.path.clone();
        let Some(srv) = self.server_language_for(&tab.effective_language()) else {
            return;
        };
        let current_text = editor_state.read(cx).value().to_string();
        let Some(task) = self.lsp.format_document(
            &srv,
            &rel_path,
            &current_text,
            FormatOptions {
                tab_size: u32::from(self.settings.tab_size),
                insert_spaces: self.settings.insert_spaces,
            },
            Duration::from_secs(5),
            cx,
        ) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            let _updated = this.update_in(cx, |this, window, cx| match res {
                Ok(edits) if !edits.is_empty() => {
                    if editor_state.read(cx).value() != current_text {
                        return;
                    }
                    match workspace_edit::coalesce_edits_for_editor(&current_text, &edits) {
                        Ok(Some(single_edit)) => {
                            editor_state.update(cx, |s, cx| {
                                s.apply_lsp_edits(&vec![single_edit], window, cx);
                            });
                        }
                        Ok(None) => {}
                        Err(err) => {
                            this.save_error = Some(err);
                            cx.notify();
                        }
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    this.save_error = Some(err);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn on_trigger_signature_help_action(
        &mut self,
        _: &TriggerSignatureHelp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.active_path.clone() else {
            return;
        };
        let Some(tab) = self.active_tab() else {
            return;
        };
        if tab.loading || tab.binary || tab.truncated {
            return;
        }
        let is_retrigger = self.signature_help.is_some();
        self.request_signature_help(
            &path,
            SignatureHelpTriggerKind::INVOKED,
            None,
            is_retrigger,
            cx,
        );
    }

    fn on_editor_edits(
        &mut self,
        rel_path: &str,
        state: &Entity<EditorState>,
        ev: &InputEditsEvent,
        cx: &mut Context<Self>,
    ) {
        if self.active_path.as_deref() != Some(rel_path) {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|t| t.path == rel_path) else {
            return;
        };
        if tab.loading || tab.binary || tab.truncated {
            return;
        }
        let srv = self.server_language_for(&tab.effective_language());
        let Some(provider) = srv
            .as_deref()
            .and_then(|s| self.lsp.provider_for(s, rel_path, None))
        else {
            return;
        };
        let caps = provider.capabilities();
        let (cursor, inside_call, char_before) = {
            let s = state.read(cx);
            let cursor = s.cursor();
            let text = s.text();
            let inside = is_inside_call(text, cursor);
            let ch = if cursor > 0 {
                text.slice(0..cursor)
                    .chars()
                    .last()
                    .map(|c| c.to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            (cursor, inside, ch)
        };

        let typed_closer = ev.edits().iter().any(|(edit, after)| {
            let inserted = after.slice(edit.start_byte..edit.new_end_byte).to_string();
            inserted == ")"
        });
        if (typed_closer || self.signature_help.is_some()) && !inside_call {
            if self.signature_help.take().is_some() {
                cx.notify();
            }
            return;
        }

        if should_trigger_signature_help(&char_before, caps) {
            let is_retrigger = self.signature_help.is_some();
            self.request_signature_help(
                rel_path,
                SignatureHelpTriggerKind::TRIGGER_CHARACTER,
                Some(&char_before),
                is_retrigger,
                cx,
            );
        } else if let Some(sig) = &mut self.signature_help
            && sig.path == rel_path
        {
            sig.cursor_offset = cursor;
        }
    }

    fn request_signature_help(
        &mut self,
        rel_path: &str,
        trigger_kind: SignatureHelpTriggerKind,
        trigger_character: Option<&str>,
        is_retrigger: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|t| t.path == rel_path) else {
            return;
        };
        let Some(srv) = self.server_language_for(&tab.effective_language()) else {
            return;
        };
        let Some(provider) = self.lsp.provider_for(&srv, rel_path, None) else {
            return;
        };
        if !provider.capabilities().signature_help_provider {
            return;
        }
        let (text, cursor) = {
            let s = tab.editor_state.read(cx);
            (s.text().clone(), s.cursor())
        };
        let active_help = self.signature_help.as_ref().map(|s| &s.help);
        let task = provider.signature_help(
            &text,
            cursor,
            &SignatureHelpRequest {
                trigger_kind,
                trigger_character,
                is_retrigger,
                active_signature_help: active_help,
            },
            cx,
        );
        self.signature_help_seq = self.signature_help_seq.wrapping_add(1);
        let seq = self.signature_help_seq;
        let path = rel_path.to_string();
        self._signature_help_task = cx.spawn(async move |this, cx| {
            let result = task.await;
            let _updated = this.update(cx, |view, cx| {
                if view.signature_help_seq != seq || view.active_path.as_deref() != Some(&path) {
                    return;
                }
                match result {
                    Ok(Some(help)) if !help.signatures.is_empty() => {
                        let active_sig = help
                            .active_signature
                            .unwrap_or(0)
                            .min((help.signatures.len() - 1) as u32)
                            as usize;
                        view.signature_help = Some(SignatureHelpState {
                            path,
                            cursor_offset: cursor,
                            help,
                            active_signature: active_sig,
                        });
                        cx.notify();
                    }
                    _ => {
                        if view.signature_help.take().is_some() {
                            cx.notify();
                        }
                    }
                }
            });
        });
    }

    fn cycle_signature_overload(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(sig) = &mut self.signature_help
            && !sig.help.signatures.is_empty()
        {
            let len = sig.help.signatures.len() as isize;
            sig.active_signature =
                ((sig.active_signature as isize + delta).rem_euclid(len)) as usize;
            cx.notify();
        }
    }
    fn try_confirm_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(tab) = self.active_tab()
            && tab.editor_state.read(cx).completion_menu_state().open
        {
            return tab.editor_state.update(cx, |s, cx| {
                s.route_overlay_action(
                    Box::new(Enter {
                        secondary: false,
                        shift: false,
                    }),
                    window,
                    cx,
                )
            });
        }
        false
    }

    fn on_capture_enter(&mut self, action: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if !Enter::is_primary(action) {
            return;
        }
        if self.try_confirm_completion(window, cx) {
            cx.stop_propagation();
            return;
        }
        let smart_indent = matches!(
            self.settings.auto_indent,
            AutoIndentOption::Brackets | AutoIndentOption::Advanced | AutoIndentOption::Full
        );
        if !smart_indent {
            return;
        }
        let Some((lang, active_path)) = self
            .active_tab()
            .map(|t| (t.effective_language(), t.path.clone()))
        else {
            return;
        };
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            return;
        };
        if truncated {
            return;
        }
        let tab_size = usize::from(self.settings.tab_size);
        let insert_spaces = self.settings.insert_spaces;
        let handled = editor_state.update(cx, |state, cx| {
            if state.marked_text_range(window, cx).is_some() || !state.selected_range().is_empty() {
                return false;
            }
            let text = state.value().to_string();
            let cursor = state.cursor();
            let Some(edit) = compute_html_enter_between_tags(
                &text,
                cursor,
                &lang,
                &active_path,
                tab_size,
                insert_spaces,
            ) else {
                return false;
            };
            state.set_selected_range(cursor..cursor, cx);
            let utf16 = byte_range_to_utf16(&text, edit.byte_range);
            state.replace_text_in_range(Some(utf16), &edit.replacement, window, cx);
            state.set_selected_range(edit.new_selection, cx);
            true
        });
        if handled {
            cx.stop_propagation();
        }
    }

    fn try_advance_snippet(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            return false;
        };
        if truncated {
            return false;
        }
        let sel = editor_state.read(cx).selected_range();
        let active_path = self.active_path.as_deref();
        let Some(tab) = active_path.and_then(|p| self.tabs.iter_mut().find(|t| t.path == p)) else {
            return false;
        };
        let Some(mut session) = tab.snippet_session.take() else {
            return false;
        };
        if !session.contains_selection(&sel) {
            return false;
        }
        let (next_sel, keep) = session.advance();
        if keep {
            tab.snippet_session = Some(session);
        }
        editor_state.update(cx, |s, cx| s.set_selected_range(next_sel, cx));
        true
    }

    fn try_retreat_snippet(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            return false;
        };
        if truncated {
            return false;
        }
        let sel = editor_state.read(cx).selected_range();
        let active_path = self.active_path.as_deref();
        let Some(tab) = active_path.and_then(|p| self.tabs.iter_mut().find(|t| t.path == p)) else {
            return false;
        };
        let Some(session) = tab.snippet_session.as_mut() else {
            return false;
        };
        if !session.contains_selection(&sel) {
            tab.snippet_session = None;
            return false;
        }
        let prev_sel = session.retreat();
        editor_state.update(cx, |s, cx| s.set_selected_range(prev_sel, cx));
        true
    }

    fn try_cancel_snippet(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            return false;
        };
        if editor_state.read(cx).completion_menu_state().open {
            return false;
        }
        let active_path = self.active_path.as_deref();
        let Some(tab) = active_path.and_then(|p| self.tabs.iter_mut().find(|t| t.path == p)) else {
            return false;
        };
        if tab.snippet_session.take().is_some() {
            let cursor = editor_state.read(cx).cursor();
            editor_state.update(cx, |s, cx| s.set_selected_range(cursor..cursor, cx));
            return true;
        }
        false
    }

    fn on_capture_indent_inline(
        &mut self,
        _: &IndentInline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.try_confirm_completion(window, cx) || self.try_advance_snippet(window, cx) {
            cx.stop_propagation();
        }
    }

    fn on_capture_outdent_inline(
        &mut self,
        _: &OutdentInline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.try_retreat_snippet(window, cx) {
            cx.stop_propagation();
        }
    }

    fn on_capture_escape(&mut self, _: &InputEscape, window: &mut Window, cx: &mut Context<Self>) {
        if self.cancel_rename_prompt(window, cx) || self.try_cancel_snippet(window, cx) {
            cx.stop_propagation();
        }
    }

    /// Returns the active tab's `EditorState` and `truncated` flag iff that editor
    /// currently holds window focus (never matching Quick Open or search inputs).
    fn active_focused_editor(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<(Entity<EditorState>, bool)> {
        let tab = self.active_tab()?;
        if !tab
            .editor_state
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return None;
        }
        Some((tab.editor_state.clone(), tab.truncated))
    }

    /// Runs `f` on the active focused editor when it is editable and not in IME
    /// composition. If any guard fails or `f` returns `false`, propagates the action
    /// so GPUI falls through to `gpui-kit`'s standard `Input` bindings.
    fn with_intercepted_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(
            &mut EditorState,
            &CodeEditorSettings,
            &mut Window,
            &mut Context<EditorState>,
        ) -> bool,
    ) {
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        if truncated {
            cx.propagate();
            return;
        }
        let settings = self.settings.clone();
        let handled = editor_state.update(cx, |state, cx| {
            if state.marked_text_range(window, cx).is_some() {
                return false;
            }
            f(state, &settings, window, cx)
        });
        if !handled {
            cx.propagate();
        }
    }

    fn on_editor_capture_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mods = &ev.keystroke.modifiers;
        if mods.platform || mods.function || (mods.control && !mods.alt) {
            return;
        }
        let Some(key_char) = ev.keystroke.key_char.as_deref() else {
            return;
        };
        if key_char.is_empty() || key_char.chars().any(char::is_control) {
            return;
        }
        let Some((lang, active_path)) = self
            .active_tab()
            .map(|t| (t.effective_language(), t.path.clone()))
        else {
            return;
        };
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            return;
        };
        if truncated {
            return;
        }
        let settings = self.settings.clone();
        let auto_close = settings.auto_closing_brackets || settings.auto_closing_quotes;
        let smart_indent = matches!(
            settings.auto_indent,
            AutoIndentOption::Brackets | AutoIndentOption::Advanced | AutoIndentOption::Full
        );

        let handled = editor_state.update(cx, |state, cx| {
            if state.marked_text_range(window, cx).is_some() {
                return false;
            }
            let orig_sel = state.selected_range();

            // 1. Surround selection with matching bracket/quote pair.
            if !orig_sel.is_empty()
                && let Some((open, close)) = surround_pair_for(key_char)
            {
                let enabled = if matches!(key_char, "(" | "[" | "{") {
                    settings.auto_closing_brackets
                } else {
                    settings.auto_closing_quotes
                };
                if !enabled {
                    return false;
                }
                let text = state.value().to_string();
                let was_reversed = state.is_selection_reversed();
                let Some(edit) = compute_surround_edit(&text, orig_sel.clone(), open, close) else {
                    return false;
                };
                state.set_selected_range_with_direction(orig_sel, was_reversed, cx);
                let utf16 = byte_range_to_utf16(&text, edit.byte_range);
                state.replace_text_in_range(Some(utf16), &edit.replacement, window, cx);
                state.set_selected_range_with_direction(edit.new_selection, was_reversed, cx);
                return true;
            }

            if !orig_sel.is_empty() {
                return false;
            }

            // 2. When one auto-closing category is disabled while the other is enabled,
            //    insert the disabled category verbatim without gpui-kit pairing.
            let is_disabled_bracket =
                !settings.auto_closing_brackets && matches!(key_char, "(" | "[" | "{");
            let is_disabled_quote =
                !settings.auto_closing_quotes && matches!(key_char, "\"" | "'" | "`");
            if auto_close && (is_disabled_bracket || is_disabled_quote) {
                state.set_auto_close(false, window, cx);
                state.replace_text_in_range(None, key_char, window, cx);
                state.set_auto_close(true, window, cx);
                return true;
            }

            // 3. Rust lifetime single-quote guard (`&'a`, `<'static>`, `T: 'a`, etc.).
            if lang == "rust" && key_char == "'" && settings.auto_closing_quotes {
                let text = state.value().to_string();
                let cursor = state.cursor();
                if is_rust_lifetime_context(&text, cursor) && !text[cursor..].starts_with('\'') {
                    state.set_auto_close(false, window, cx);
                    state.replace_text_in_range(None, "'", window, cx);
                    state.set_auto_close(auto_close, window, cx);
                    return true;
                }
            }

            // 4. HTML / JSX tag auto-closing when typing `>`.
            if key_char == ">" && settings.auto_closing_brackets {
                let text = state.value().to_string();
                let cursor = state.cursor();
                if let Some(edit) = compute_html_auto_close_tag(&text, cursor, &lang, &active_path)
                {
                    state.set_selected_range(cursor..cursor, cx);
                    let utf16 = byte_range_to_utf16(&text, edit.byte_range);
                    state.replace_text_in_range(Some(utf16), &edit.replacement, window, cx);
                    state.set_selected_range(edit.new_selection, cx);
                    return true;
                }
            }

            // 5. Electric closing-delimiter outdent (`}`, `]`, `)`).
            if smart_indent
                && key_char.len() == 1
                && let Some(closer) = key_char
                    .chars()
                    .next()
                    .filter(|c| matches!(c, '}' | ']' | ')'))
            {
                let text = state.value().to_string();
                let cursor = state.cursor();
                if text[cursor..].starts_with(closer) {
                    return false;
                }
                if let Some(edit) =
                    compute_electric_outdent(&text, cursor, closer, usize::from(settings.tab_size))
                {
                    state.set_selected_range(cursor..cursor, cx);
                    let utf16 = byte_range_to_utf16(&text, edit.byte_range);
                    state.replace_text_in_range(Some(utf16), &edit.replacement, window, cx);
                    state.set_selected_range(edit.new_selection, cx);
                    return true;
                }
            }

            false
        });

        if handled {
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    fn on_code_backspace_action(
        &mut self,
        _: &CodeBackspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_intercepted_editor(window, cx, |state, settings, window, cx| {
            if !settings.insert_spaces || !state.selected_range().is_empty() {
                return false;
            }
            let text = state.value().to_string();
            let cursor = state.cursor();
            let Some(range) =
                soft_tab_backspace_range(&text, cursor, usize::from(settings.tab_size))
            else {
                return false;
            };
            // Break undo coalescing at the current cursor before deleting so this
            // soft-tab Backspace is a single atomic undo step.
            state.set_selected_range(cursor..cursor, cx);
            let utf16 = byte_range_to_utf16(&text, range);
            state.replace_text_in_range(Some(utf16), "", window, cx);
            true
        });
    }

    fn on_code_indent_action(
        &mut self,
        _: &CodeIndent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.try_confirm_completion(window, cx) || self.try_advance_snippet(window, cx) {
            cx.stop_propagation();
            return;
        }
        self.with_intercepted_editor(window, cx, |state, settings, window, cx| {
            if !settings.insert_spaces || !state.selected_range().is_empty() {
                return false;
            }
            let text = state.value().to_string();
            let cursor = state.cursor();
            let Some(spaces) = aligned_tab_spaces(&text, cursor, usize::from(settings.tab_size))
            else {
                return false;
            };
            state.set_selected_range(cursor..cursor, cx);
            let utf16 = byte_range_to_utf16(&text, cursor..cursor);
            let indent = " ".repeat(spaces);
            state.replace_text_in_range(Some(utf16), &indent, window, cx);
            true
        });
    }

    fn on_code_outdent_action(
        &mut self,
        _: &CodeOutdent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.try_retreat_snippet(window, cx) {
            cx.stop_propagation();
            return;
        }
        self.with_intercepted_editor(window, cx, |state, settings, window, cx| {
            let text = state.value().to_string();
            let orig_sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            let Some(edit) = compute_outdent(
                &text,
                orig_sel.clone(),
                usize::from(settings.tab_size),
                settings.insert_spaces,
            ) else {
                // Return true so we don't redundantly fall through to OutdentInline (also a no-op).
                return true;
            };
            state.set_selected_range_with_direction(orig_sel, was_reversed, cx);
            let utf16 = byte_range_to_utf16(&text, edit.byte_range);
            state.replace_text_in_range(Some(utf16), &edit.replacement, window, cx);
            state.set_selected_range_with_direction(edit.new_selection, was_reversed, cx);
            true
        });
    }

    fn apply_atomic_text_edit(
        state: &mut EditorState,
        text: &str,
        edit: TextEdit,
        was_reversed: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let orig_sel = state.selected_range();
        state.set_selected_range_with_direction(orig_sel, was_reversed, cx);
        let utf16 = byte_range_to_utf16(text, edit.byte_range);
        state.replace_text_in_range(Some(utf16), &edit.replacement, window, cx);
        state.set_selected_range_with_direction(edit.new_selection, was_reversed, cx);
    }

    fn with_focused_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut EditorState, &mut Window, &mut Context<EditorState>),
    ) {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        editor_state.update(cx, |state, cx| {
            f(state, window, cx);
        });
    }

    fn on_toggle_line_comment_action(
        &mut self,
        _: &ToggleLineComment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lang) = self.active_tab().map(EditorTab::effective_language) else {
            cx.propagate();
            return;
        };
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            let Some(edit) = compute_toggle_line_comment(&text, sel, &lang) else {
                return true;
            };
            Self::apply_atomic_text_edit(state, &text, edit, was_reversed, window, cx);
            true
        });
    }

    fn on_toggle_block_comment_action(
        &mut self,
        _: &ToggleBlockComment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lang) = self.active_tab().map(EditorTab::effective_language) else {
            cx.propagate();
            return;
        };
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            let Some(edit) = compute_toggle_block_comment(&text, sel, &lang) else {
                return true;
            };
            Self::apply_atomic_text_edit(state, &text, edit, was_reversed, window, cx);
            true
        });
    }

    fn on_move_line_up_action(
        &mut self,
        _: &MoveLineUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            if let Some(edit) = compute_move_lines_up(&text, sel) {
                Self::apply_atomic_text_edit(state, &text, edit, was_reversed, window, cx);
            }
            true
        });
    }

    fn on_move_line_down_action(
        &mut self,
        _: &MoveLineDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            if let Some(edit) = compute_move_lines_down(&text, sel) {
                Self::apply_atomic_text_edit(state, &text, edit, was_reversed, window, cx);
            }
            true
        });
    }

    fn on_duplicate_line_up_action(
        &mut self,
        _: &DuplicateLineUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            if let Some(edit) = compute_duplicate_lines(&text, sel, false) {
                Self::apply_atomic_text_edit(state, &text, edit, was_reversed, window, cx);
            }
            true
        });
    }

    fn on_duplicate_line_down_action(
        &mut self,
        _: &DuplicateLineDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            if let Some(edit) = compute_duplicate_lines(&text, sel, true) {
                Self::apply_atomic_text_edit(state, &text, edit, was_reversed, window, cx);
            }
            true
        });
    }

    fn on_delete_line_action(
        &mut self,
        _: &DeleteLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            if let Some(edit) = compute_delete_lines(&text, sel) {
                Self::apply_atomic_text_edit(state, &text, edit, false, window, cx);
            }
            true
        });
    }

    fn on_insert_line_below_action(
        &mut self,
        _: &InsertLineBelow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lang) = self.active_tab().map(EditorTab::effective_language) else {
            cx.propagate();
            return;
        };
        self.with_intercepted_editor(window, cx, |state, settings, window, cx| {
            let text = state.value().to_string();
            let cursor = state.cursor();
            let auto_indent = settings.auto_indent != AutoIndentOption::None;
            let edit = compute_insert_line_below(
                &text,
                cursor,
                &lang,
                usize::from(settings.tab_size),
                settings.insert_spaces,
                auto_indent,
            );
            Self::apply_atomic_text_edit(state, &text, edit, false, window, cx);
            true
        });
    }

    fn on_select_next_occurrence_action(
        &mut self,
        _: &SelectNextOccurrence,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_focused_editor(window, cx, |state, _, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            if sel.is_empty() {
                if let Some(range) = word_range_at(&text, state.cursor()) {
                    state.set_selected_range(range, cx);
                }
            } else {
                let existing = state.selections();
                let needle = &text[sel.clone()];
                let matches = all_occurrences(&text, needle);
                let last_end = existing.iter().map(|(r, _)| r.end).max().unwrap_or(sel.end);
                let next = matches
                    .iter()
                    .find(|m| m.start >= last_end && !existing.iter().any(|(r, _)| r == *m))
                    .or_else(|| {
                        matches
                            .iter()
                            .find(|m| !existing.iter().any(|(r, _)| r == *m))
                    })
                    .cloned();
                if let Some(next) = next {
                    state.add_selection(next, cx);
                }
            }
        });
    }

    fn on_select_all_occurrences_action(
        &mut self,
        _: &SelectAllOccurrences,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_focused_editor(window, cx, |state, _, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let target = if sel.is_empty() {
                word_range_at(&text, state.cursor())
            } else {
                Some(sel)
            };
            let Some(range) = target else {
                return;
            };
            let matches = all_occurrences(&text, &text[range]);
            if !matches.is_empty() {
                let selections: Vec<(Range<usize>, bool)> =
                    matches.into_iter().map(|r| (r, false)).collect();
                state.set_selections(selections, cx);
            }
        });
    }

    fn on_fold_action(&mut self, _: &Fold, window: &mut Window, cx: &mut Context<Self>) {
        self.with_focused_editor(window, cx, |state, _, cx| {
            let line = state.cursor_position().line as usize;
            let candidate = state
                .fold_candidates()
                .iter()
                .filter(|c| c.start_line <= line && line <= c.end_line)
                .min_by_key(|c| c.end_line.saturating_sub(c.start_line))
                .map(|c| c.start_line);
            if let Some(start_line) = candidate {
                state.set_folded(start_line, true, cx);
            }
        });
    }

    fn on_unfold_action(&mut self, _: &Unfold, window: &mut Window, cx: &mut Context<Self>) {
        self.with_focused_editor(window, cx, |state, _, cx| {
            let line = state.cursor_position().line as usize;
            state.unfold_at(EditorPosition::new(line as u32, 0), cx);
            let boundary_starts: Vec<usize> = state
                .fold_candidates()
                .iter()
                .filter(|c| c.start_line == line || c.end_line == line)
                .map(|c| c.start_line)
                .collect();
            for start_line in boundary_starts {
                state.set_folded(start_line, false, cx);
            }
        });
    }

    fn on_fold_all_action(&mut self, _: &FoldAll, window: &mut Window, cx: &mut Context<Self>) {
        self.with_focused_editor(window, cx, |state, _, cx| {
            state.fold_all(cx);
        });
    }

    fn on_unfold_all_action(&mut self, _: &UnfoldAll, window: &mut Window, cx: &mut Context<Self>) {
        self.with_focused_editor(window, cx, |state, _, cx| {
            state.unfold_all(cx);
        });
    }

    fn install_language_support(&mut self, server_lang: String, cx: &mut Context<Self>) {
        if self.installing_language.is_some() {
            return;
        }
        self.installing_language = Some(server_lang.clone());
        self.install_progress = Some("Installing…".to_string());
        cx.notify();

        let lang_for_work = server_lang.clone();
        run_core(
            cx,
            move |core| core.install_language_support(&lang_for_work, |_| {}),
            move |this, result, cx| {
                this.installing_language = None;
                match result {
                    Ok(_) => {
                        this.install_progress = None;
                        this.lsp.restart_server(&server_lang, cx, |v| &mut v.lsp);
                    }
                    Err(err) => {
                        this.install_progress = Some(err.to_string());
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }
}

impl Drop for CodeWorkbenchView {
    fn drop(&mut self) {
        let _ = &self.root_path;
    }
}

/// A file size in bytes, KB or MB (1024-based), as people read it: `1.5 KB`, `150 KB`.
fn readable_size(bytes: u64) -> String {
    const UNITS: [&str; 3] = ["KB", "MB", "GB"];
    if bytes == 1 {
        return "1 byte".to_string();
    }
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let rounded = (value * 10.0).round() / 10.0;
    if rounded >= 10.0 || rounded.fract() == 0.0 {
        format!("{} {}", rounded.round() as u64, UNITS[unit])
    } else {
        format!("{rounded:.1} {}", UNITS[unit])
    }
}

/// A one-line banner above the editor: its message, the action right after it and, at the far
/// edge, the button that dismisses it. `danger` paints it as an error.
fn code_banner(
    id: &'static str,
    message_id: &'static str,
    message: impl Into<SharedString>,
    action: Option<Button>,
    dismiss: Button,
    danger: bool,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .test_support()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .px(space::MD)
        .py(space::XS)
        .gap(space::SM)
        .items_center()
        .border_b_1()
        .border_color(theme.border)
        .bg(if danger {
            theme.button_danger
        } else {
            theme.secondary
        })
        .child(
            div()
                .id(message_id)
                .test_support()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(if danger {
                    theme.button_danger_foreground
                } else {
                    theme.foreground
                })
                .child(message.into()),
        )
        .children(action.map(|action| div().flex_none().child(action)))
        .child(div().flex_1())
        .child(div().flex_none().child(dismiss))
}

impl Render for CodeWorkbenchView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let active_tab = self.active_tab();
        let active_externally_modified = active_tab
            .filter(|t| t.externally_modified && !t.loading)
            .map(|t| (t.path.clone(), t.dirty));
        let active_line_ending = active_tab.map(|t| t.line_ending);
        let active_lang = active_tab.map(EditorTab::effective_language);
        let active_server_lang = active_lang
            .as_deref()
            .and_then(|lang| self.server_language_for(lang));
        let server_state = active_server_lang.as_deref().map(|s| self.lsp.state_for(s));
        let cursor_pos = active_tab.map(|t| t.editor_state.read(cx).cursor_position());
        let all_diags = self.all_problems_diagnostics();
        let error_count = all_diags
            .iter()
            .filter(|d| d.diagnostic.severity == Some(LspSeverity::ERROR))
            .count();
        let warn_count = all_diags
            .iter()
            .filter(|d| d.diagnostic.severity == Some(LspSeverity::WARNING))
            .count();
        let filtered_diags = filter_file_diagnostics(
            &all_diags,
            self.problems_severity_filter,
            self.problems_scope_filter,
            self.active_path.as_deref(),
        );
        let diag_count = filtered_diags.len();
        let problems_empty = filtered_diags.is_empty();
        let all_diags_empty = all_diags.is_empty();

        let show_install_notice = self.trust_state == ProjectTrustState::Trusted
            && active_server_lang.as_deref().is_some_and(|srv| {
                has_builtin_installer(srv)
                    && !self.dismissed_notices.contains(srv)
                    && !CoreGlobal::read(cx)
                        .storage
                        .read::<bool>(&keys::language_dismissed(srv))
                        .unwrap_or(false)
                    && server_state
                        .as_ref()
                        .is_some_and(|st| st.status == LanguageServerStatus::NotInstalled)
            });

        let on_toggle_maximize = Rc::clone(&self.on_toggle_maximize);
        let entity = cx.entity();
        self.reveal_active_tab();
        let hidden_tabs = self.hidden_tab_count.get();
        let quick_open_modal = self.quick_open.as_ref().map(|o| o.modal.clone());

        v_flex()
            .id(("code-workbench", self.project_id.unwrap_or(0)))
            .test_support()
            .relative()
            .key_context(CODE_CONTEXT)
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::on_editor_capture_key_down))
            .on_action(cx.listener(Self::on_save_file_action))
            .on_action(cx.listener(Self::on_next_tab_action))
            .on_action(cx.listener(Self::on_previous_tab_action))
            .on_action(cx.listener(Self::on_close_tab_action))
            .on_action(cx.listener(Self::on_save_all_action))
            .on_action(cx.listener(Self::on_quick_open_action))
            .on_action(cx.listener(Self::on_find_in_file_action))
            .on_action(cx.listener(Self::on_find_and_replace_action))
            .on_action(cx.listener(Self::on_toggle_line_comment_action))
            .on_action(cx.listener(Self::on_toggle_block_comment_action))
            .on_action(cx.listener(Self::on_move_line_up_action))
            .on_action(cx.listener(Self::on_move_line_down_action))
            .on_action(cx.listener(Self::on_duplicate_line_up_action))
            .on_action(cx.listener(Self::on_duplicate_line_down_action))
            .on_action(cx.listener(Self::on_delete_line_action))
            .on_action(cx.listener(Self::on_insert_line_below_action))
            .on_action(cx.listener(Self::on_select_next_occurrence_action))
            .on_action(cx.listener(Self::on_select_all_occurrences_action))
            .on_action(cx.listener(Self::on_fold_action))
            .on_action(cx.listener(Self::on_unfold_action))
            .on_action(cx.listener(Self::on_fold_all_action))
            .on_action(cx.listener(Self::on_unfold_all_action))
            .on_action(cx.listener(Self::on_trigger_completions_action))
            .on_action(cx.listener(Self::on_next_problem_action))
            .on_action(cx.listener(Self::on_previous_problem_action))
            .on_action(cx.listener(Self::on_quick_fix_action))
            .on_action(cx.listener(Self::on_jump_to_matching_bracket_action))
            .on_action(cx.listener(Self::on_go_to_definition_action))
            .on_action(cx.listener(Self::on_show_hover_action))
            .on_action(cx.listener(Self::on_navigate_back_action))
            .on_action(cx.listener(Self::on_navigate_forward_action))
            .on_action(cx.listener(Self::on_go_to_line_action))
            .on_action(cx.listener(Self::on_go_to_symbol_action))
            .on_action(cx.listener(Self::on_rename_symbol_action))
            .on_action(cx.listener(Self::on_format_document_action))
            .on_action(cx.listener(Self::on_trigger_signature_help_action))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" && this.signature_help.take().is_some() {
                    cx.notify();
                }
            }))
            .capture_action(cx.listener(Self::on_capture_enter))
            .capture_action(cx.listener(Self::on_capture_indent_inline))
            .capture_action(cx.listener(Self::on_capture_outdent_inline))
            .capture_action(cx.listener(Self::on_capture_escape))
            .on_action(cx.listener(Self::on_code_backspace_action))
            .on_action(cx.listener(Self::on_code_indent_action))
            .on_action(cx.listener(Self::on_code_outdent_action))
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme.background)
            // Tab bar, on the same line as the Terminal header.
            .child(
                h_flex()
                    .id("code-tab-row")
                    .test_support()
                    .w_full()
                    .h(chrome::PANE_HEADER_HEIGHT)
                    .items_stretch()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.tab_bar)
                    .child(
                        h_flex()
                            .id("code-tab-strip-frame")
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .items_stretch()
                            .overflow_x_hidden()
                            .child(
                        h_flex()
                            .id("code-tab-strip")
                            .flex_1()
                            .min_w_0()
                            .items_stretch()
                            .overflow_x_scroll()
                            .lock_scroll_axis()
                            .track_scroll(&self.tab_strip_scroll)
                            .test_support()
                            .children(self.tabs.iter().enumerate().map(|(idx, tab)| {
                                let path = tab.path.clone();
                                let name =
                                    tab.path.rsplit('/').next().unwrap_or(&tab.path).to_string();
                                let is_active = self.active_path.as_deref() == Some(path.as_str());
                                let is_dirty = tab.dirty;
                                let is_preview = tab.preview;
                                let p_select = path.clone();
                                let p_close = path.clone();
                                let p_ctx = path;
                                let copy_target = copied_path(&self.root_path, &tab.path);
                                let close_label = format!("Close tab \"{name}\"");
                                let tab_tooltip: SharedString = tab.path.clone().into();
                                let ent_ctx = entity.clone();

                                h_flex()
                                    .id(("code-tab", idx))
                                    .relative()
                                    .pl(space::MD)
                                    .pr(space::XS)
                                    .gap(space::XS)
                                    .items_center()
                                    .border_r_1()
                                    .border_color(theme.border)
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(tab_tooltip.clone()).build(window, cx)
                                    })
                                    .when(is_active, |el| el.bg(theme.tab_active))
                                    .when(!is_active, |el| el.hover(|h| h.bg(theme.list_hover)))
                                    .active(|h| h.bg(palette.element_active))
                                    .on_click(cx.listener(
                                        move |this, ev: &gpui_kit::ClickEvent, window, cx| {
                                            this.open_file(
                                                p_select.clone(),
                                                ev.click_count() >= 2,
                                                window,
                                                cx,
                                            );
                                        },
                                    ))
                                    .test_support()
                                    .context_menu(move |menu, _, _| {
                                        let pc1 = p_ctx.clone();
                                        let pc2 = p_ctx.clone();
                                        let pc3 = copy_target.clone();
                                        let e1 = ent_ctx.clone();
                                        let e2 = ent_ctx.clone();
                                        let e3 = ent_ctx.clone();
                                        menu.item(context_menu_item(
                                            ("ctx-tab-close", idx),
                                            "Close",
                                            None,
                                            true,
                                            move |_, window, cx| {
                                                e1.update(cx, |this, cx| {
                                                    this.request_close_tab(&pc1, window, cx);
                                                });
                                            },
                                        ))
                                        .item(context_menu_item(
                                            ("ctx-tab-close-others", idx),
                                            "Close others",
                                            None,
                                            true,
                                            move |_, window, cx| {
                                                e2.update(cx, |this, cx| {
                                                    this.close_other_tabs(&pc2, window, cx);
                                                });
                                            },
                                        ))
                                        .item(context_menu_item(
                                            ("ctx-tab-close-all", idx),
                                            "Close all",
                                            None,
                                            true,
                                            move |_, window, cx| {
                                                e3.update(cx, |this, cx| {
                                                    this.close_all_clean_tabs(window, cx);
                                                });
                                            },
                                        ))
                                        .separator()
                                        .item(context_menu_item(
                                            ("ctx-tab-copy", idx),
                                            "Copy path",
                                            Some(IconName::Copy),
                                            true,
                                            move |_, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    pc3.clone(),
                                                ));
                                            },
                                        ))
                                    })
                                    .occlude(true)
                                    .when(is_dirty, |row| {
                                        row.child(
                                            div()
                                                .w_1p5()
                                                .h_1p5()
                                                .rounded_full()
                                                .bg(palette.text_accent),
                                        )
                                    })
                                    .child(
                                        div()
                                            .text_xs()
                                            .max_w(px(180.))
                                            .truncate()
                                            .when(is_preview, |el| el.italic())
                                            .text_color(if is_active {
                                                theme.tab_active_foreground
                                            } else {
                                                theme.tab_foreground
                                            })
                                            .child(name),
                                    )
                                    .child(
                                        Button::new(("code-tab-close", idx))
                                            .ghost()
                                            .with_size(ButtonRole::Toolbar.size())
                                            .icon(Icon::new(IconName::Close).size(icon::SM))
                                            .accessibility_label(close_label)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.request_close_tab(&p_close, window, cx);
                                            })),
                                    )
                            })),
                            )
                            .child(ScrollableMask::vertical_wheel(&self.tab_strip_scroll))
                            .child(self.measure_hidden_tabs(cx)),
                    )
                    .child(
                        h_flex()
                            .px_2()
                            .gap_1()
                            .items_center()
                            .when(hidden_tabs > 0, |el| {
                                el.child(self.render_tab_overflow_menu(hidden_tabs, &entity))
                            })
                            .when(self.is_active_dirty(), |el| {
                                el.child(
                                    div().id("code-save-btn").test_support().child(
                                        Button::new("code-save-btn-inner")
                                            .primary()
                                            .with_size(ButtonRole::DenseToolbar.size())
                                            .label("Save")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.save_active(window, cx);
                                            })),
                                    ),
                                )
                            })
                            .child(
                                Button::new("code-maximize-toggle")
                                    .ghost()
                                    .with_size(ButtonRole::DenseToolbar.size())
                                    .selected(self.maximized_code)
                                    .icon(if self.maximized_code {
                                        IconName::Minimize
                                    } else {
                                        IconName::Maximize
                                    })
                                    .accessibility_label(if self.maximized_code {
                                        "Restore split"
                                    } else {
                                        "Maximize Code"
                                    })
                                    .tooltip(if self.maximized_code {
                                        "Restore split"
                                    } else {
                                        "Maximize Code"
                                    })
                                    .on_click(move |_, window, cx| {
                                        on_toggle_maximize(window, cx);
                                    }),
                            ),
                    ),
            )
            // Breadcrumb bar
            .when_some(self.active_breadcrumb_parts(cx), |this, (segments, symbol_chain)| {
                let seg_count = segments.len();

                this.child(
                    h_flex()
                        .id("code-breadcrumb-bar")
                        .test_support()
                        .w_full()
                        .h(px(24.0))
                        .px_3()
                        .gap_1()
                        .items_center()
                        .overflow_hidden()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .children(segments.into_iter().enumerate().flat_map(|(idx, seg)| {
                            let is_last = idx + 1 == seg_count;
                            let mut items = Vec::new();
                            if idx > 0 {
                                items.push(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("›")
                                        .into_any_element(),
                                );
                            }
                            items.push(
                                div()
                                    .text_xs()
                                    .text_color(if is_last && symbol_chain.is_empty() {
                                        theme.foreground
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(seg)
                                    .into_any_element(),
                            );
                            items
                        }))
                        .children(symbol_chain.into_iter().flat_map(|(name, kind)| {
                            vec![
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("›")
                                    .into_any_element(),
                                div()
                                    .text_xs()
                                    .text_color(palette.text_accent)
                                    .child(kind)
                                    .into_any_element(),
                                div()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .child(name)
                                    .into_any_element(),
                            ]
                        })),
                )
            })
            // One banner at a time for the active file: a save error, then a change on disk,
            // then the offer to install language support.
            .map(|this| {
                let installing = self.installing_language.is_some();
                if let Some(err) = self.save_error.clone() {
                    this.child(code_banner(
                        "code-save-error-banner",
                        "code-save-error-message",
                        err,
                        None,
                        Button::new("code-error-dismiss")
                            .ghost()
                            .with_size(ButtonRole::DenseToolbar.size())
                            .icon(IconName::Close)
                            .tooltip("Dismiss")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_error = None;
                                cx.notify();
                            })),
                        true,
                        cx,
                    ))
                } else if let Some((mod_path, mod_dirty)) = active_externally_modified {
                    let reload_path = mod_path.clone();
                    let dismiss_path = mod_path;
                    let notice = if mod_dirty {
                        "This file changed on disk. Reloading discards your unsaved changes."
                    } else {
                        "This file changed on disk."
                    };
                    this.child(code_banner(
                        "code-externally-modified-banner",
                        "code-externally-modified-message",
                        notice,
                        Some(
                            Button::new("code-reload-modified-btn")
                                .outline()
                                .with_size(ButtonRole::DenseToolbar.size())
                                .label("Reload")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.reload_tab(&reload_path, window, cx);
                                })),
                        ),
                        Button::new("code-dismiss-modified-btn")
                            .ghost()
                            .with_size(ButtonRole::DenseToolbar.size())
                            .icon(IconName::Close)
                            .tooltip("Dismiss")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(tab) =
                                    this.tabs.iter_mut().find(|t| t.path == dismiss_path)
                                {
                                    tab.externally_modified = false;
                                    cx.notify();
                                }
                            })),
                        false,
                        cx,
                    ))
                } else if show_install_notice {
                    let srv = active_server_lang.clone().unwrap_or_default();
                    let srv_install = srv.clone();
                    let srv_dismiss = srv.clone();
                    this.child(code_banner(
                        "lsp-install-notice",
                        "lsp-install-notice-message",
                        format!(
                            "Install {} language support for completions and diagnostics.",
                            server_language_display_name(&srv)
                        ),
                        Some(
                            Button::new("lsp-install-notice-btn")
                                .outline()
                                .with_size(ButtonRole::DenseToolbar.size())
                                .disabled(installing)
                                .material_loading(
                                    "lsp-install-notice-spinner",
                                    installing,
                                    None,
                                    "Install support",
                                    ButtonRole::DenseToolbar.size(),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.install_language_support(srv_install.clone(), cx);
                                })),
                        ),
                        Button::new("lsp-dismiss-notice-btn")
                            .ghost()
                            .with_size(ButtonRole::DenseToolbar.size())
                            .icon(IconName::Close)
                            .tooltip("Dismiss")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dismissed_notices.insert(srv_dismiss.clone());
                                CoreGlobal::read(cx)
                                    .storage
                                    .write(&keys::language_dismissed(&srv_dismiss), &true);
                                cx.notify();
                            })),
                        false,
                        cx,
                    ))
                } else {
                    this
                }
            })
            // Editor body
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when_some(self.rename_prompt.as_ref(), |this, prompt| {
                        this.child(
                            v_flex()
                                .id("code-rename-prompt")
                                .test_support()
                                .absolute()
                                .top_2()
                                .right_4()
                                .w(px(280.0))
                                .p_2()
                                .gap_2()
                                .popover_style(cx)
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_semibold()
                                                .text_color(theme.foreground)
                                                .child("Rename symbol"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child("Enter to rename · Esc to cancel"),
                                        ),
                                )
                                .child(Input::new(&prompt.input).small()),
                        )
                    })
                    .child(if let Some(tab) = self.active_tab() {
                        if tab.binary {
                            let copy_path = tab.path.clone();
                            let reveal_path = tab.path.clone();
                            v_flex()
                                .id("code-binary-file")
                                .test_support()
                                .size_full()
                                .items_center()
                                .justify_center()
                                .gap(space::MD)
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child(format!(
                                            "Binary file · {}",
                                            readable_size(tab.size)
                                        )),
                                )
                                .child(
                                    h_flex()
                                        .gap(space::SM)
                                        .child(
                                            Button::new("code-binary-reveal")
                                                .outline()
                                                .with_size(ButtonRole::Toolbar.size())
                                                .label(reveal_label())
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.reveal_file(reveal_path.clone(), cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("code-binary-copy-path")
                                                .outline()
                                                .with_size(ButtonRole::Toolbar.size())
                                                .icon(IconName::Copy)
                                                .label("Copy path")
                                                .on_click(move |_, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(
                                                            copy_path.clone(),
                                                        ),
                                                    );
                                                }),
                                        ),
                                )
                                .into_any_element()
                        } else if tab.loading {
                            v_flex()
                                .size_full()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child("Loading file…"),
                                )
                                .into_any_element()
                        } else {
                            v_flex()
                                .size_full()
                                .when(tab.truncated, |el| {
                                    el.child(
                                        div()
                                            .w_full()
                                            .px_3()
                                            .py_1()
                                            .text_xs()
                                            .bg(theme.warning)
                                            .text_color(theme.warning_foreground)
                                            .child("File truncated at 1 MiB (read-only)."),
                                    )
                                })
                                .child(
                                    div().flex_1().min_h_0().w_full().child({
                                        let paste_state = tab.editor_state.clone();
                                        let format_on_paste = self.settings.format_on_paste;
                                        let tab_truncated = tab.truncated;
                                        let line_height = self.settings.line_height;
                                        let editor = Editor::new(&tab.editor_state)
                                            .bordered(false)
                                            .appearance(false)
                                            .readonly(tab.truncated)
                                            .gutter_style(
                                                GutterStyle::default()
                                                    .with_gap(px(2.))
                                                    .with_line_number_color(palette.editor_line_number)
                                                    .with_active_line_number_color(
                                                        palette.editor_active_line_number,
                                                    ),
                                            )
                                            .when(line_height > 0.0, |this| {
                                                this.line_height(relative(line_height))
                                            })
                                            .on_paste(move |clipboard, window, cx| {
                                                if !format_on_paste || tab_truncated {
                                                    return false;
                                                }
                                                let Some(pasted) = clipboard.text() else {
                                                    return false;
                                                };
                                                if !pasted.contains('\n') {
                                                    return false;
                                                }
                                                paste_state.update(cx, |state, cx| {
                                                    let text = state.value().to_string();
                                                    let sel = state.selected_range();
                                                    let Some(formatted) = reindent_pasted_text(
                                                        &text,
                                                        sel.clone(),
                                                        &pasted,
                                                    ) else {
                                                        return false;
                                                    };
                                                    state.set_selected_range(sel.clone(), cx);
                                                    let utf16 = byte_range_to_utf16(&text, sel);
                                                    state.replace_text_in_range(
                                                        Some(utf16),
                                                        &formatted,
                                                        window,
                                                        cx,
                                                    );
                                                    true
                                                })
                                            })
                                            .h_full()
                                            .w_full();
                                        CodeScrollFilterElement::new(
                                            &self.trackpad_scroll_filter,
                                            editor,
                                        )
                                    }),
                                )
                                .into_any_element()
                        }
                    } else {
                        v_flex()
                            .size_full()
                            .items_center()
                            .justify_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child("Open a file from the Files sidebar or quick-open."),
                            )
                            .child(
                                Button::new("code-empty-find-file")
                                    .outline()
                                    .with_size(ButtonRole::Toolbar.size())
                                    .label("Find file")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_quick_open(window, cx);
                                    })),
                            )
                            .into_any_element()
                    }),
            )
            // Problems drawer
            .when(self.problems_open, |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .h(px(180.0))
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .child(
                            h_flex()
                                .px_3()
                                .py_1()
                                .justify_between()
                                .items_center()
                                .border_b_1()
                                .border_color(theme.border)
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_semibold()
                                                .text_color(theme.foreground)
                                                .child(format!("Problems ({diag_count})")),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_1()
                                                .items_center()
                                                .child(
                                                    div().id("problems-filter-all").test_support().child(
                                                        Button::new("problems-filter-all-btn")
                                                            .ghost()
                                                            .with_size(ButtonRole::DenseToolbar.size())
                                                            .selected(
                                                                self.problems_severity_filter
                                                                    == ProblemsSeverityFilter::All,
                                                            )
                                                            .label("All")
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                this.problems_severity_filter =
                                                                    ProblemsSeverityFilter::All;
                                                                cx.notify();
                                                            })),
                                                    ),
                                                )
                                                .child(
                                                    div()
                                                        .id("problems-filter-errors")
                                                        .test_support()
                                                        .child(
                                                            Button::new("problems-filter-errors-btn")
                                                                .ghost()
                                                                .with_size(ButtonRole::DenseToolbar.size())
                                                                .selected(
                                                                    self.problems_severity_filter
                                                                        == ProblemsSeverityFilter::Errors,
                                                                )
                                                                .label("Errors")
                                                                .on_click(cx.listener(
                                                                    |this, _, _, cx| {
                                                                        this.problems_severity_filter =
                                                                            ProblemsSeverityFilter::Errors;
                                                                        cx.notify();
                                                                    },
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .id("problems-filter-warnings")
                                                        .test_support()
                                                        .child(
                                                            Button::new(
                                                                "problems-filter-warnings-btn",
                                                            )
                                                            .ghost()
                                                            .with_size(ButtonRole::DenseToolbar.size())
                                                            .selected(
                                                                self.problems_severity_filter
                                                                    == ProblemsSeverityFilter::Warnings,
                                                            )
                                                            .label("Warnings")
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.problems_severity_filter =
                                                                        ProblemsSeverityFilter::Warnings;
                                                                    cx.notify();
                                                                },
                                                            )),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .id("problems-filter-info")
                                                        .test_support()
                                                        .child(
                                                            Button::new("problems-filter-info-btn")
                                                                .ghost()
                                                                .with_size(ButtonRole::DenseToolbar.size())
                                                                .selected(
                                                                    self.problems_severity_filter
                                                                        == ProblemsSeverityFilter::Info,
                                                                )
                                                                .label("Info")
                                                                .on_click(cx.listener(
                                                                    |this, _, _, cx| {
                                                                        this.problems_severity_filter =
                                                                            ProblemsSeverityFilter::Info;
                                                                        cx.notify();
                                                                    },
                                                                )),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_1()
                                                .items_center()
                                                .child(
                                                    div().id("problems-scope-all").test_support().child(
                                                        Button::new("problems-scope-all-btn")
                                                            .ghost()
                                                            .with_size(ButtonRole::DenseToolbar.size())
                                                            .selected(
                                                                self.problems_scope_filter
                                                                    == ProblemsScopeFilter::AllFiles,
                                                            )
                                                            .label("All files")
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                this.problems_scope_filter =
                                                                    ProblemsScopeFilter::AllFiles;
                                                                cx.notify();
                                                            })),
                                                    ),
                                                )
                                                .child(
                                                    div()
                                                        .id("problems-scope-current")
                                                        .test_support()
                                                        .child(
                                                            Button::new(
                                                                "problems-scope-current-btn",
                                                            )
                                                            .ghost()
                                                            .with_size(ButtonRole::DenseToolbar.size())
                                                            .selected(
                                                                self.problems_scope_filter
                                                                    == ProblemsScopeFilter::CurrentFile,
                                                            )
                                                            .label("Current file")
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.problems_scope_filter =
                                                                        ProblemsScopeFilter::CurrentFile;
                                                                    cx.notify();
                                                                },
                                                            )),
                                                        ),
                                                ),
                                        ),
                                )
                                .child(
                                    Button::new("problems-close")
                                        .ghost()
                                        .with_size(ButtonRole::DenseToolbar.size())
                                        .icon(IconName::Close)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.problems_open = false;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .when(problems_empty, |el| {
                            el.child(
                                div()
                                    .id("problems-empty")
                                    .test_support()
                                    .px(space::MD)
                                    .py(space::SM)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(if all_diags_empty {
                                        "No problems in this workspace."
                                    } else {
                                        "No problems match these filters."
                                    }),
                            )
                        })
                        .child(
                            v_flex()
                                .id("problems-list")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scrollbar()
                                .p_2()
                                .gap_0p5()
                                .children(filtered_diags.into_iter().enumerate().map(|(idx, item)| {
                                    let (sev_icon, sev_color) = match item.diagnostic.severity {
                                        Some(LspSeverity::ERROR) => {
                                            (IconName::CircleX, theme.danger)
                                        }
                                        Some(LspSeverity::WARNING) => {
                                            (IconName::TriangleAlert, theme.warning)
                                        }
                                        _ => (IconName::Info, theme.info),
                                    };
                                    let line = item.diagnostic.range.start.line;
                                    let col = item.diagnostic.range.start.character;
                                    let p = item.path.clone();
                                    let meta = format_diagnostic_metadata(&item.diagnostic);
                                    h_flex()
                                        .id(("problem-row", idx))
                                        .test_support()
                                        .px_2()
                                        .py_1()
                                        .gap_2()
                                        .items_center()
                                        .rounded(theme.radius)
                                        .hover(|el| el.bg(theme.list_hover))
                                        .active(|el| el.bg(palette.element_active))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.jump_to(&p, line, col, window, cx);
                                        }))
                                        .child(Icon::new(sev_icon).xsmall().text_color(sev_color))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_xs()
                                                .text_color(theme.foreground)
                                                .child(item.diagnostic.message),
                                        )
                                        .when_some(meta, |el, meta| {
                                            el.child(
                                                div()
                                                    .text_xs()
                                                    .font_family(theme.mono_font_family.clone())
                                                    .text_color(theme.muted_foreground)
                                                    .child(meta),
                                            )
                                        })
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_family(theme.mono_font_family.clone())
                                                .text_color(theme.muted_foreground)
                                                .child(format!(
                                                    "{}:{}:{}",
                                                    item.path,
                                                    line + 1,
                                                    col + 1
                                                )),
                                        )
                                })),
                        ),
                )
            })
            // Status bar
            .child({
                let current_lang = active_lang
                    .clone()
                    .unwrap_or_else(|| "plaintext".to_string());
                let srv_opt = active_server_lang;
                let lang_label = active_lang
                    .as_deref()
                    .map(language_display_label)
                    .unwrap_or("Plain text");
                let lang_btn_text = if self.trust_state != ProjectTrustState::Trusted
                    && srv_opt.is_some()
                {
                    format!("{lang_label} · Restricted mode")
                } else if let Some(st) = server_state {
                    match st.status {
                        // The popover names the state; the status bar only says what is missing.
                        LanguageServerStatus::NotInstalled => {
                            format!("{lang_label} · No language server")
                        }
                        status => format!("{lang_label} · {}", status.label()),
                    }
                } else {
                    lang_label.to_string()
                };
                let is_trusted = self.trust_state == ProjectTrustState::Trusted;
                let srv_state_snapshot =
                    is_trusted
                        .then_some(srv_opt.as_ref())
                        .flatten()
                        .map(|s| (s.clone(), self.lsp.state_for(s)));
                let view_for_lang = entity.clone();
                let view_for_indent = entity;
                let language_list_focus = self.language_list_focus.clone();
                let language_list_scroll = self.language_list_scroll.clone();
                let highlight = self.language_highlight;
                let indent_label = if self.settings.insert_spaces {
                    format!("Spaces: {}", self.settings.tab_size)
                } else {
                    format!("Tabs: {}", self.settings.tab_size)
                };
                let insert_spaces = self.settings.insert_spaces;
                let current_tab_size = self.settings.tab_size;

                StatusBar::new()
                    .left(
                        h_flex()
                            .flex_none()
                            .gap_2()
                            .items_center()
                            .child(
                                div().id("code-problems-toggle").test_support().child(
                                    Button::new("code-problems-toggle-inner")
                                        .ghost()
                                        .with_size(ButtonRole::DenseToolbar.size())
                                        .accessibility_label(format!(
                                            "Problems: {error_count} errors, {warn_count} warnings"
                                        ))
                                        .selected(self.problems_open)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.problems_open = !this.problems_open;
                                            cx.notify();
                                        }))
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .items_center()
                                                .child(
                                                    Icon::new(IconName::CircleX)
                                                        .xsmall()
                                                        .text_color(if error_count > 0 {
                                                            theme.danger
                                                        } else {
                                                            theme.muted_foreground
                                                        }),
                                                )
                                                .child(format!("{error_count}"))
                                                .child(
                                                    Icon::new(IconName::TriangleAlert)
                                                        .xsmall()
                                                        .text_color(if warn_count > 0 {
                                                            theme.warning
                                                        } else {
                                                            theme.muted_foreground
                                                        }),
                                                )
                                                .child(format!("{warn_count}")),
                                        ),
                                ),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .justify_end()
                            .gap_2()
                            .items_center()
                            .when_some(self.install_progress.clone(), |el, msg| {
                                el.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(msg),
                                )
                            })
                            .when_some(cursor_pos, |el, pos| {
                                el.child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("Ln {}, Col {}", pos.line + 1, pos.character + 1)),
                                )
                            })
                            .child(
                                div().flex_none().child(
                                    Popover::new("code-indentation-popover")
                                        .open(self.indentation_popover_open)
                                        .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                                            this.indentation_popover_open = *open;
                                            cx.notify();
                                        }))
                                        .trigger(
                                            Button::new("code-indentation-btn")
                                                .ghost()
                                                .with_size(ButtonRole::DenseToolbar.size())
                                                .label(indent_label),
                                        )
                                        .content(move |_, _, cx| {
                                            let v_spaces = view_for_indent.clone();
                                            let v_tabs = view_for_indent.clone();
                                            v_flex()
                                                .w(px(210.))
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_semibold()
                                                        .child("Indentation"),
                                                )
                                                .child(
                                                    h_flex()
                                                        .gap_1()
                                                        .child(
                                                            Button::new("indent-mode-spaces")
                                                                .outline()
                                                                .with_size(ButtonRole::DenseToolbar.size())
                                                                .flex_1()
                                                                .selected(insert_spaces)
                                                                .label("Spaces")
                                                                .on_click(move |_, _, cx| {
                                                                    v_spaces.update(cx, |this, cx| {
                                                                        this.apply_indentation_settings(
                                                                            true,
                                                                            current_tab_size,
                                                                            cx,
                                                                        );
                                                                    });
                                                                }),
                                                        )
                                                        .child(
                                                            Button::new("indent-mode-tabs")
                                                                .outline()
                                                                .with_size(ButtonRole::DenseToolbar.size())
                                                                .flex_1()
                                                                .selected(!insert_spaces)
                                                                .label("Tabs")
                                                                .on_click(move |_, _, cx| {
                                                                    v_tabs.update(cx, |this, cx| {
                                                                        this.apply_indentation_settings(
                                                                            false,
                                                                            current_tab_size,
                                                                            cx,
                                                                        );
                                                                    });
                                                                }),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child("Tab size"),
                                                )
                                                .child(
                                                    h_flex().gap_1().children(
                                                        TAB_SIZE_OPTIONS.iter().copied().map(|size| {
                                                            let v_size = view_for_indent.clone();
                                                            let id = match size {
                                                                2 => "indent-size-2",
                                                                4 => "indent-size-4",
                                                                _ => "indent-size-8",
                                                            };
                                                            Button::new(id)
                                                                .outline()
                                                                .with_size(ButtonRole::DenseToolbar.size())
                                                                .flex_1()
                                                                .selected(current_tab_size == size)
                                                                .label(size.to_string())
                                                                .on_click(move |_, _, cx| {
                                                                    v_size.update(cx, |this, cx| {
                                                                        this.indentation_popover_open =
                                                                            false;
                                                                        this.apply_indentation_settings(
                                                                            insert_spaces,
                                                                            size,
                                                                            cx,
                                                                        );
                                                                    });
                                                                })
                                                        }),
                                                    ),
                                                )
                                        }),
                                ),
                            )
                            .when_some(active_line_ending, |el, ending| {
                                el.child(
                                    div()
                                        .id("code-encoding-label")
                                        .test_support()
                                        .whitespace_nowrap()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("UTF-8"),
                                )
                                .child(
                                    div()
                                        .id("code-line-ending-label")
                                        .test_support()
                                        .whitespace_nowrap()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(ending.label()),
                                )
                            }),
                    )
                    .right(
                        h_flex().flex_none().items_center().child({
                            let installing = self.installing_language.is_some();
                            Popover::new("code-language-popover")
                                    .open(self.language_popover_open)
                                    .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                                        this.set_language_popover_open(*open, cx);
                                    }))
                                    .track_focus(&self.language_list_focus)
                                    .w(px(296.))
                                    .p(px(0.))
                                    .trigger(
                                        Button::new("code-language-btn")
                                            .ghost()
                                            .with_size(ButtonRole::DenseToolbar.size())
                                            .icon(LucideIcon::Code)
                                            .label(lang_btn_text),
                                    )
                                    .content(move |_, _, cx| {
                                        let palette = OxideTheme::read(cx).palette;
                                        let mono_font = cx.theme().mono_font_family.clone();
                                        let srv_snap = srv_state_snapshot.clone();
                                        let v_lang = view_for_lang.clone();
                                        let v_trust = view_for_lang.clone();
                                        let cur_l = current_lang.clone();
                                        let list_focus = language_list_focus.clone();
                                        let list_scroll = language_list_scroll.clone();
                                        let trust_color = if is_trusted {
                                            palette.success
                                        } else {
                                            palette.warning
                                        };
                                        v_flex()
                                            .w_full()
                                            .child(
                                                v_flex()
                                                    .w_full()
                                                    .px(px(8.))
                                                    .py_2()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .px(px(8.))
                                                            .text_xs()
                                                            .font_semibold()
                                                            .text_color(palette.text_muted)
                                                            .child("Language mode"),
                                                    )
                                                    .child(
                                                        div()
                                                            .relative()
                                                            .w_full()
                                                            .child(
                                                        v_flex()
                                                            .id("code-language-list")
                                                            .test_support()
                                                            .track_focus(&list_focus)
                                                            .w_full()
                                                            .max_h(px(208.))
                                                            .overflow_y_scroll()
                                                            .track_scroll(&list_scroll)
                                                            .gap(space::XXS)
                                                            .on_key_down({
                                                                let v_keys = v_lang.clone();
                                                                move |ev: &KeyDownEvent, window, cx| {
                                                                    let key = ev.keystroke.key.as_str();
                                                                    if !matches!(key, "up" | "down" | "enter") {
                                                                        return;
                                                                    }
                                                                    cx.stop_propagation();
                                                                    v_keys.update(cx, |this, cx| match key {
                                                                        "up" => this.move_language_highlight(-1, cx),
                                                                        "down" => this.move_language_highlight(1, cx),
                                                                        _ => {
                                                                            if let Some(lang) = ALL_EDITOR_LANGUAGES
                                                                                .get(this.language_highlight)
                                                                            {
                                                                                this.set_active_language(lang, window, cx);
                                                                            }
                                                                        }
                                                                    });
                                                                }
                                                            })
                                                            .children(ALL_EDITOR_LANGUAGES.iter().enumerate().map(
                                                                |(idx, &lang)| {
                                                                    let is_cur = lang == cur_l;
                                                                    let is_highlighted = idx == highlight;
                                                                    let v_set = v_lang.clone();
                                                                    h_flex()
                                                                        .id(("lang-mode", idx))
                                                                        .test_support()
                                                                        .w_full()
                                                                        .h(ButtonRole::Command.height())
                                                                        .px(space::SM)
                                                                        .gap(space::SM)
                                                                        .rounded(radius::MD)
                                                                        .justify_between()
                                                                        .items_center()
                                                                        .text_xs()
                                                                        .when(is_highlighted, |el| {
                                                                            el.bg(palette.element_hover)
                                                                        })
                                                                        .when(is_cur, |el| {
                                                                            el.bg(palette.element)
                                                                                .text_color(palette.text_bright)
                                                                                .font_semibold()
                                                                        })
                                                                        .when(is_cur && is_highlighted, |el| {
                                                                            el.bg(palette.element_active)
                                                                        })
                                                                        .when(!is_cur, |el| {
                                                                            el.text_color(palette.text)
                                                                                .hover(move |s| {
                                                                                    s.bg(palette.element_hover)
                                                                                        .text_color(palette.text_bright)
                                                                                })
                                                                                .active(move |s| {
                                                                                    s.bg(palette.element_active)
                                                                                        .text_color(palette.text_bright)
                                                                                })
                                                                        })
                                                                        .child(language_display_label(lang))
                                                                        .when(is_cur, |el| {
                                                                            el.child(
                                                                                Icon::new(IconName::Check)
                                                                                    .size(icon::SM)
                                                                                    .text_color(palette.text_accent),
                                                                            )
                                                                        })
                                                                        .on_click(move |_, window, cx| {
                                                                            v_set.update(cx, |this, cx| {
                                                                                this.set_active_language(lang, window, cx);
                                                                            });
                                                                        })
                                                                },
                                                            )),
                                                            )
                                                            .child(Scrollbar::vertical(&list_scroll)),
                                                    ),
                                            )
                                            .when_some(srv_snap, |el, (srv, st)| {
                                                let srv_install = srv.clone();
                                                let srv_restart = srv.clone();
                                                let v_inst = v_lang.clone();
                                                let v_rest = v_lang.clone();
                                                let status_color = match st.status {
                                                    LanguageServerStatus::Ready => palette.success,
                                                    LanguageServerStatus::Stopped => palette.error,
                                                    LanguageServerStatus::NotInstalled => palette.warning,
                                                    LanguageServerStatus::Connecting => palette.text_accent,
                                                };
                                                // The status pill already says Not installed.
                                                let err_msg = st
                                                    .message
                                                    .clone()
                                                    .filter(|m| !m.trim().is_empty())
                                                    .filter(|_| {
                                                        st.status != LanguageServerStatus::NotInstalled
                                                    });
                                                el.child(
                                                    v_flex()
                                                        .w_full()
                                                        .px(px(16.))
                                                        .py(px(12.))
                                                        .gap(px(8.))
                                                        .border_t_1()
                                                        .border_color(palette.border)
                                                        .bg(palette.surface)
                                                        .child(
                                                            h_flex()
                                                                .w_full()
                                                                .justify_between()
                                                                .items_center()
                                                                .gap_2()
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .font_semibold()
                                                                        .text_color(palette.text_bright)
                                                                        .child(format!(
                                                                            "{} language server",
                                                                            server_language_display_name(&srv)
                                                                        )),
                                                                )
                                                                .child(
                                                                    h_flex()
                                                                        .px_2()
                                                                        .py(px(2.))
                                                                        .rounded_full()
                                                                        .gap_1()
                                                                        .items_center()
                                                                        .bg(palette.tint(status_color, 0.14))
                                                                        .child(
                                                                            div()
                                                                                .w(px(6.))
                                                                                .h(px(6.))
                                                                                .rounded_full()
                                                                                .bg(status_color),
                                                                        )
                                                                        .child(
                                                                            div()
                                                                                .text_xs()
                                                                                .font_medium()
                                                                                .text_color(status_color)
                                                                                .child(st.status.label()),
                                                                        ),
                                                                ),
                                                        )
                                                        .when_some(err_msg, |el, msg| {
                                                            let (callout_bg, callout_border, callout_fg) =
                                                                match st.status {
                                                                    LanguageServerStatus::NotInstalled => (
                                                                        palette.tint(palette.warning, 0.10),
                                                                        palette.tint(palette.warning, 0.28),
                                                                        palette.text,
                                                                    ),
                                                                    LanguageServerStatus::Stopped => (
                                                                        palette.tint(palette.error, 0.10),
                                                                        palette.tint(palette.error, 0.28),
                                                                        palette.red_on_tint(),
                                                                    ),
                                                                    _ => (
                                                                        palette.elevated,
                                                                        palette.border,
                                                                        palette.text_muted,
                                                                    ),
                                                                };
                                                            el.child(
                                                                div()
                                                                    .id("lsp-pop-message")
                                                                    .test_support()
                                                                    .w_full()
                                                                    .px_3()
                                                                    .py_2()
                                                                    .rounded(px(6.))
                                                                    .border_1()
                                                                    .border_color(callout_border)
                                                                    .bg(callout_bg)
                                                                    .text_xs()
                                                                    .text_color(callout_fg)
                                                                    .child(msg),
                                                            )
                                                        })
                                                        .child(
                                                            h_flex()
                                                                .w_full()
                                                                .justify_between()
                                                                .items_center()
                                                                .gap_2()
                                                                .child(
                                                                    div()
                                                                        .min_w_0()
                                                                        .truncate()
                                                                        .text_xs()
                                                                        .font_family(mono_font)
                                                                        .text_color(palette.text_muted)
                                                                        .child(server_binary_display_name(&srv)),
                                                                )
                                                                .child(
                                                                    h_flex()
                                                                        .gap_2()
                                                                        .items_center()
                                                                        .flex_none()
                                                                        .when(
                                                                            st.status == LanguageServerStatus::NotInstalled
                                                                                && has_builtin_installer(&srv),
                                                                            |b| {
                                                                                b.child(
                                                                                    Button::new("lsp-pop-install")
                                                                                        .outline()
                                                                                        .with_size(ButtonRole::DenseToolbar.size())
                                                                                        .disabled(installing)
                                                                                        .material_loading(
                                                                                            "lsp-pop-install-spinner",
                                                                                            installing,
                                                                                            None,
                                                                                            "Install support",
                                                                                            Size::XSmall,
                                                                                        )
                                                                                        .on_click(move |_, _, cx| {
                                                                                            v_inst.update(cx, |this, cx| {
                                                                                                this.install_language_support(
                                                                                                    srv_install.clone(),
                                                                                                    cx,
                                                                                                );
                                                                                            });
                                                                                        }),
                                                                                )
                                                                            },
                                                                        )
                                                                        .when(
                                                                            st.status != LanguageServerStatus::NotInstalled,
                                                                            |b| b.child(
                                                                            Button::new("lsp-pop-restart")
                                                                                .outline()
                                                                                .with_size(ButtonRole::DenseToolbar.size())
                                                                                .icon(LucideIcon::RotateCcw)
                                                                                .label("Restart")
                                                                                .on_click(move |_, _, cx| {
                                                                                    v_rest.update(cx, |this, cx| {
                                                                                        this.lsp.restart_server(
                                                                                            &srv_restart,
                                                                                            cx,
                                                                                            |v| &mut v.lsp,
                                                                                        );
                                                                                    });
                                                                                }),
                                                                        )),
                                                                ),
                                                        ),
                                                )
                                            })
                                            .child(
                                                v_flex()
                                                    .w_full()
                                                    .px(px(16.))
                                                    .py(px(12.))
                                                    .gap_2()
                                                    .border_t_1()
                                                    .border_color(palette.border)
                                                    .bg(palette.surface)
                                                    .rounded_b(cx.theme().radius)
                                                    .child(
                                                        h_flex()
                                                            .w_full()
                                                            .justify_between()
                                                            .items_center()
                                                            .gap_2()
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .font_semibold()
                                                                    .text_color(palette.text_bright)
                                                                    .child("Project trust"),
                                                            )
                                                            .child(
                                                                h_flex()
                                                                    .px_2()
                                                                    .py(px(2.))
                                                                    .rounded_full()
                                                                    .bg(palette.tint(trust_color, 0.14))
                                                                    .child(
                                                                        div()
                                                                            .text_xs()
                                                                            .font_medium()
                                                                            .text_color(trust_color)
                                                                            .child(if is_trusted {
                                                                                "Trusted"
                                                                            } else {
                                                                                "Restricted"
                                                                            }),
                                                                    ),
                                                            ),
                                                    )
                                                    .child(
                                                        h_flex()
                                                            .w_full()
                                                            .justify_between()
                                                            .items_center()
                                                            .gap_3()
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .text_xs()
                                                                    .text_color(palette.text_muted)
                                                                    .child(if is_trusted {
                                                                        "Build scripts and language servers run."
                                                                    } else {
                                                                        "Language servers are off in restricted mode."
                                                                    }),
                                                            )
                                                            .child(if is_trusted {
                                                                Button::new("lsp-pop-restrict")
                                                                    .outline()
                                                                    .with_size(ButtonRole::DenseToolbar.size())
                                                                    .label("Restrict")
                                                                    .on_click(move |_, _, cx| {
                                                                        v_trust.update(cx, |this, cx| {
                                                                            this.language_popover_open = false;
                                                                            this.revoke_project_trust(cx);
                                                                        });
                                                                    })
                                                            } else {
                                                                Button::new("lsp-pop-trust")
                                                                    .primary()
                                                                    .with_size(ButtonRole::DenseToolbar.size())
                                                                    .label("Trust")
                                                                    .on_click(move |_, _, cx| {
                                                                        v_trust.update(cx, |this, cx| {
                                                                            this.language_popover_open = false;
                                                                            this.trust_project(cx);
                                                                        });
                                                                    })
                                                            }),
                                                    ),
                                            )
                                            .into_any_element()
                                    })
                        }),
                    )
            })
            .when_some(
                self.signature_help
                    .as_ref()
                    .filter(|sig| self.active_path.as_deref() == Some(sig.path.as_str()))
                    .and_then(|sig| {
                        let tab = self.active_tab()?;
                        let state = tab.editor_state.read(cx);
                        let cursor = state.cursor();
                        let bounds = state
                            .range_to_bounds(&(cursor..cursor))
                            .or_else(|| state.cursor_layout().map(|(b, _)| b))
                            .unwrap_or_else(|| state.input_bounds());
                        let active_sig = sig.help.signatures.get(sig.active_signature)?;
                        Some((sig.clone(), active_sig.clone(), bounds))
                    }),
                |this, (sig_state, active_sig, caret_bounds)| {
                    let total = sig_state.help.signatures.len();
                    let active_idx = sig_state.active_signature + 1;
                    let active_param = active_sig
                        .active_parameter
                        .or(sig_state.help.active_parameter);
                    let active_range = active_parameter_byte_range(&active_sig, active_param);
                    let doc_text = active_param
                        .and_then(|idx| active_sig.parameters.as_ref()?.get(idx as usize))
                        .and_then(|p| p.documentation.as_ref())
                        .or(active_sig.documentation.as_ref())
                        .map(|d| documentation_text(d).to_string());

                    let pos_x = caret_bounds.left().max(px(8.0));
                    let pos_y = if caret_bounds.top() > px(80.0) {
                        caret_bounds.top() - px(44.0)
                    } else {
                        caret_bounds.bottom() + px(4.0)
                    };

                    this.child(
                        deferred(
                            v_flex()
                                .id("signature-help-popover")
                                .test_support()
                                .occlude()
                                .absolute()
                                .left(pos_x)
                                .top(pos_y)
                                .max_w(px(520.0))
                                .popover_style(cx)
                                .px_3()
                                .py_1()
                                .gap_1()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .when(total > 1, |row| {
                                            row.child(
                                                h_flex()
                                                    .items_center()
                                                    .gap_0p5()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(
                                                        Button::new("signature-help-prev")
                                                            .ghost()
                                                            .with_size(ButtonRole::Toolbar.size())
                                                            .icon(IconName::ChevronLeft)
                                                            .accessibility_label("Previous signature")
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                this.cycle_signature_overload(-1, cx);
                                                            })),
                                                    )
                                                    .child(format!("{active_idx}/{total}"))
                                                    .child(
                                                        Button::new("signature-help-next")
                                                            .ghost()
                                                            .with_size(ButtonRole::Toolbar.size())
                                                            .icon(IconName::ChevronRight)
                                                            .accessibility_label("Next signature")
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                this.cycle_signature_overload(1, cx);
                                                            })),
                                                    ),
                                            )
                                        })
                                        .child({
                                            let label = &active_sig.label;
                                            let mono = theme.mono_font_family.clone();
                                            if let Some(range) = active_range {
                                                let before = label[..range.start].to_string();
                                                let active_part = label[range.clone()].to_string();
                                                let after = label[range.end..].to_string();
                                                h_flex()
                                                    .font_family(mono)
                                                    .text_xs()
                                                    .child(
                                                        div()
                                                            .text_color(theme.foreground)
                                                            .child(before),
                                                    )
                                                    .child(
                                                        div()
                                                            .id("signature-help-active-param")
                                                            .test_support()
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(theme.accent)
                                                            .child(active_part),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(theme.foreground)
                                                            .child(after),
                                                    )
                                                    .into_any_element()
                                            } else {
                                                div()
                                                    .font_family(mono)
                                                    .text_xs()
                                                    .text_color(theme.foreground)
                                                    .child(label.clone())
                                                    .into_any_element()
                                            }
                                        }),
                                )
                                .when_some(doc_text.filter(|d| !d.is_empty()), |col, doc| {
                                    col.child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(doc),
                                    )
                                }),
                        )
                        .with_priority(2),
                    )
                },
            )
            .when_some(quick_open_modal, |this, modal| {
                this.child(
                    h_flex()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .pt(space::XL)
                        .px(space::MD)
                        .justify_center()
                        .child(
                            v_flex()
                                .id("code-quick-open")
                                .test_support()
                                .occlude()
                                .w(px(560.))
                                .max_w_full()
                                .p(space::MD)
                                .gap(space::SM)
                                .popover_style(cx)
                                .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                                    this.dismiss_quick_open(false, window, cx);
                                }))
                                .on_action(cx.listener(|this, _: &InputEscape, window, cx| {
                                    this.dismiss_quick_open(true, window, cx);
                                }))
                                .child(modal),
                        ),
                )
            })
    }
}

/// Counts the children of a horizontal scroller that are not fully inside its viewport.
fn count_hidden_items(handle: &ScrollHandle) -> usize {
    let viewport = handle.bounds();
    if viewport.size.width <= px(0.) {
        return 0;
    }
    let offset = handle.offset().x;
    (0..handle.children_count())
        .filter_map(|ix| handle.bounds_for_item(ix))
        .filter(|item| {
            item.left() + offset < viewport.left() - px(0.5)
                || item.right() + offset > viewport.right() + px(0.5)
        })
        .count()
}

fn tab_file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

/// Tells which tabs with unsaved changes a Close all or Close others left open.
fn report_tabs_kept_open(names: &[String], window: &mut Window, cx: &mut App) {
    let title = if names.len() == 1 {
        "1 tab with unsaved changes stayed open".to_string()
    } else {
        format!("{} tabs with unsaved changes stayed open", names.len())
    };
    let list: SharedString = names.join(", ").into();
    window.push_notification(
        Notification::new()
            .with_type(NotificationType::Warning)
            .title(title)
            .content(move |_, _, _| {
                div()
                    .id("code-tabs-kept-open")
                    .aria_label(list.clone())
                    .test_support()
                    .text_sm()
                    .child(list.clone())
                    .into_any_element()
            }),
        cx,
    );
}

/// The accessible name of the tab overflow button.
fn hidden_tabs_label(count: usize) -> String {
    if count == 1 {
        "1 more tab".to_string()
    } else {
        format!("{count} more tabs")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn quick_open_in_memory_filter_scales_sub_millisecond_on_8000_paths() {
        let pairs: Vec<(String, String)> = (0..8000)
            .map(|i| {
                let p = format!("crates/pkg_{:03}/src/module_{:02}.rs", i / 10, i % 10);
                let l = p.to_lowercase();
                (p, l)
            })
            .collect();

        let start = std::time::Instant::now();
        let hits = filter_cached_files(&pairs, "pkg_079", QUICK_OPEN_MAX_RESULTS);
        let misses = filter_cached_files(&pairs, "zzz_no_match_anywhere", QUICK_OPEN_MAX_RESULTS);
        let elapsed = start.elapsed();
        eprintln!(
            "PERF-07 filter_cached_files (2 queries over 8000 paths): {:.3} ms",
            elapsed.as_secs_f64() * 1000.0
        );
        assert_eq!(hits.len(), 10);
        assert!(misses.is_empty());
        #[cfg(not(debug_assertions))]
        assert!(
            elapsed < Duration::from_millis(2),
            "in-memory filter took {elapsed:?}, expected < 2ms"
        );
    }

    #[gpui_kit::test]
    async fn quick_open_drops_stale_generations_and_uses_cached_index(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).expect("mkdir");
        std::fs::write(repo.join("src/alpha.rs"), "fn a() {}\n").expect("write alpha");
        std::fs::write(repo.join("src/beta.rs"), "fn b() {}\n").expect("write beta");
        std::fs::write(repo.join("src/gamma.rs"), "fn g() {}\n").expect("write gamma");

        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let project = core
            .add_project(repo.to_str().unwrap())
            .expect("add project");
        let storage = crate::storage::UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage, cx);
        });

        let (modal, window) = cx.add_window_view(|window, cx| {
            QuickOpenModal::new(
                Some(project.id),
                project.path.clone(),
                None,
                Rc::new(|_, _, _| {}),
                None,
                Rc::new(|_, _| {}),
                window,
                cx,
            )
        });
        window.run_until_parked();

        // Initial background index should have populated cached_files and all 3 results.
        modal.read_with(window, |m, _| {
            assert_eq!(m.cached_files.as_ref().map(Vec::len), Some(3));
            assert_eq!(m.results.len(), 3);
        });

        // Rapid sequential typing filters synchronously from cached_files with no extra scans.
        modal.update(window, |m, cx| {
            m.refresh("a".to_string(), cx);
            m.refresh("be".to_string(), cx);
            m.refresh("bet".to_string(), cx);
            m.refresh("beta".to_string(), cx);
            assert_eq!(m.results, vec!["src/beta.rs".to_string()]);
        });

        // Verify generation guard rejects out-of-order responses when uncached.
        modal.update(window, |m, cx| {
            m.cached_files = None;
            m.refresh("alpha".to_string(), cx);
            let gen1 = m.search_generation;
            m.refresh("gamma".to_string(), cx);
            let gen2 = m.search_generation;
            assert!(gen2 > gen1);

            // Stale response for gen1 is dropped.
            assert!(!m.apply_search_results(gen1, vec!["src/alpha.rs".to_string()]));
            // Current response for gen2 is accepted.
            assert!(m.apply_search_results(gen2, vec!["src/gamma.rs".to_string()]));
            assert_eq!(m.results, vec!["src/gamma.rs".to_string()]);
        });
    }

    /// A window of `width` × 700 with the Code workspace of `project`.
    fn open_workbench_window(
        cx: &mut gpui_kit::TestAppContext,
        project: oxide_core::ProjectSummary,
        width: f32,
    ) -> (gpui_kit::AnyWindowHandle, Entity<CodeWorkbenchView>) {
        use std::future::Future as _;
        let pid = project.id;
        let ppath = project.path;
        let task = cx.update(|cx| {
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds::new(
                        Default::default(),
                        gpui_kit::size(px(width), px(700.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_, cx| {
                    cx.new(|cx| CodeWorkbenchView::new(pid, ppath, Rc::new(|_, _| {}), cx))
                },
            )
        });
        cx.run_until_parked();
        let mut task = std::pin::pin!(task);
        match task
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        {
            std::task::Poll::Ready(res) => res.expect("open test window"),
            std::task::Poll::Pending => panic!("open_window pending"),
        }
    }

    /// A trusted Project with `main.rs` whose Rust language server points at a missing binary,
    /// so it reads as not installed. Returns the temporary home, the Project and its folder.
    fn project_without_rust_server(
        cx: &mut gpui_kit::TestAppContext,
    ) -> (
        tempfile::TempDir,
        oxide_core::ProjectSummary,
        std::path::PathBuf,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            temp.path().join("language-servers.json"),
            serde_json::json!({
                "rust": {
                    "command": "/nonexistent/oxide-test-rust-analyzer",
                    "args": [],
                    "interpreter": null
                }
            })
            .to_string(),
        )
        .expect("write language-servers.json");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir");
        std::fs::write(repo.join("main.rs"), "fn main() {}\n").expect("write main.rs");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let project = core
            .add_project(repo.to_str().unwrap())
            .expect("add project");
        core.set_project_trusted(project.id, true)
            .expect("trust project");
        cx.update(|cx| crate::init_app(&core, crate::storage::UiStorage::in_memory(), cx));
        (temp, project, repo)
    }

    #[gpui_kit::test]
    async fn the_code_workspace_shows_one_banner_at_a_time(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;
        let (_temp, project, repo) = project_without_rust_server(cx);
        let (handle, view) = open_workbench_window(cx, project, 1000.);
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.open_file("main.rs".to_string(), true, window, cx)
            });
        })
        .expect("update window");
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.language_server_status("rust"),
                LanguageServerStatus::NotInstalled
            );
        });

        // The offer's action sits right after its message, not at the far edge.
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let message = window
                .try_find("lsp-install-notice-message")
                .expect("the offer's message")
                .bounds();
            let action = window
                .try_find("lsp-install-notice-btn")
                .expect("the offer's action")
                .bounds();
            assert!(
                action.left() - message.right() <= px(12.),
                "the action must sit next to the message: {message:?} {action:?}"
            );
        })
        .expect("update window");

        // The file changes on disk: that banner replaces the offer instead of stacking on it.
        std::fs::write(repo.join("main.rs"), "fn main() { }\n").expect("rewrite main.rs");
        view.update(cx, |v, cx| v.check_open_tabs_on_disk(cx));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("code-externally-modified-banner").is_some());
            assert!(
                window.try_find("lsp-install-notice").is_none(),
                "only one banner shows for a file"
            );
        })
        .expect("update window");
    }

    #[gpui_kit::test]
    async fn an_absent_language_server_reads_not_installed_once_and_offers_no_restart(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        let (_temp, project, _repo) = project_without_rust_server(cx);
        let (handle, view) = open_workbench_window(cx, project, 1000.);
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.open_file("main.rs".to_string(), true, window, cx)
            });
        })
        .expect("update window");
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            v.language_popover_open = true;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let label = window
                .find("code-language-btn")
                .label()
                .map(str::to_owned)
                .unwrap_or_default();
            assert!(!label.contains("LSP"), "status bar label: {label}");
            assert!(
                !label.to_lowercase().contains("not installed"),
                "the popover already says Not installed: {label}"
            );
            assert!(
                window.try_find("lsp-pop-install").is_some(),
                "the popover offers to install"
            );
            assert!(
                window.try_find("lsp-pop-message").is_none(),
                "no second sentence repeats that the server is missing"
            );
            assert!(
                window.try_find("lsp-pop-restart").is_none(),
                "nothing to restart for a server that is not installed"
            );
        })
        .expect("update window");
    }

    #[test]
    fn a_binary_file_size_reads_in_units() {
        assert_eq!(readable_size(1), "1 byte");
        assert_eq!(readable_size(512), "512 bytes");
        assert_eq!(readable_size(1536), "1.5 KB");
        assert_eq!(readable_size(2048), "2 KB");
        assert_eq!(readable_size(150 * 1024), "150 KB");
        assert_eq!(readable_size(3_355_443), "3.2 MB");
    }

    #[derive(Default)]
    struct RecordingSystem {
        revealed: std::sync::Mutex<Vec<std::path::PathBuf>>,
    }

    impl oxide_core::System for RecordingSystem {
        fn reveal_in_finder(&self, path: &std::path::Path) {
            use oxide_core::LockExt as _;
            self.revealed.lock_recover().push(path.into());
        }
    }

    #[gpui_kit::test]
    async fn a_binary_file_offers_reveal_and_copy_path(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;
        use oxide_core::LockExt as _;
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("assets")).expect("mkdir");
        std::fs::write(repo.join("assets/logo.png"), vec![0_u8; 1536]).expect("write logo");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let system = Arc::new(RecordingSystem::default());
        core.set_system(system.clone());
        let project = core
            .add_project(repo.to_str().unwrap())
            .expect("add project");
        cx.update(|cx| crate::init_app(&core, crate::storage::UiStorage::in_memory(), cx));
        let (handle, view) = open_workbench_window(cx, project, 1000.);
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.open_file("assets/logo.png".to_string(), true, window, cx)
            });
        })
        .expect("update window");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("code-binary-file").is_some());
            window.click("code-binary-copy-path", cx);
            window.click("code-binary-reveal", cx);
        })
        .expect("update window");
        cx.run_until_parked();

        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .expect("a path on the clipboard");
        assert_eq!(copied, "assets/logo.png", "the same path a tab copies");
        let canonical = repo.canonicalize().expect("canonical");
        // Core reveals a plain path, never Windows' verbatim `\\?\` form.
        let plain = canonical.to_string_lossy();
        let plain = std::path::PathBuf::from(plain.strip_prefix(r"\\?\").unwrap_or(&plain));
        assert_eq!(
            system.revealed.lock_recover().as_slice(),
            [plain.join("assets/logo.png")]
        );
    }

    #[gpui_kit::test]
    async fn quick_open_with_no_match_says_no_files_match(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir");
        std::fs::write(repo.join("alpha.rs"), "fn a() {}\n").expect("write alpha");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let project = core
            .add_project(repo.to_str().unwrap())
            .expect("add project");
        cx.update(|cx| crate::init_app(&core, crate::storage::UiStorage::in_memory(), cx));
        let (modal, window) = cx.add_window_view(|window, cx| {
            QuickOpenModal::new(
                Some(project.id),
                project.path.clone(),
                None,
                Rc::new(|_, _, _| {}),
                None,
                Rc::new(|_, _| {}),
                window,
                cx,
            )
        });
        window.run_until_parked();
        window.update(|win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("quick-open-empty").is_none(), "files match");
        });

        modal.update(window, |m, cx| m.refresh("zzz_nothing".to_string(), cx));
        window.run_until_parked();
        window.update(|win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("quick-open-empty").is_some());
        });
    }

    #[gpui_kit::test]
    async fn an_empty_problems_panel_says_there_are_no_problems(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir");
        std::fs::write(repo.join("notes.txt"), "hello\n").expect("write notes");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let project = core
            .add_project(repo.to_str().unwrap())
            .expect("add project");
        cx.update(|cx| crate::init_app(&core, crate::storage::UiStorage::in_memory(), cx));
        let (handle, view) = open_workbench_window(cx, project, 1000.);
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.open_file("notes.txt".to_string(), true, window, cx);
                v.set_problems_open(true, cx);
            });
        })
        .expect("update window");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("problems-empty").is_some());
        })
        .expect("update window");
    }

    #[gpui_kit::test]
    async fn the_language_popover_selects_the_current_language_and_works_with_the_keyboard(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir");
        std::fs::write(repo.join("query.sql"), "select 1;\n").expect("write query");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let project = core
            .add_project(repo.to_str().unwrap())
            .expect("add project");
        cx.update(|cx| crate::init_app(&core, crate::storage::UiStorage::in_memory(), cx));
        cx.update(|cx| cx.set_reduce_motion(false));
        let (handle, view) = open_workbench_window(cx, project, 1000.);
        let draw = |cx: &mut gpui_kit::TestAppContext| {
            for _ in 0..30 {
                cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                    .expect("update window");
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
            }
        };
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.open_file("query.sql".to_string(), true, window, cx);
            });
        })
        .expect("update window");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| v.focus_active_editor(window, cx));
        })
        .expect("update window");
        draw(cx);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("code-language-btn", cx);
        })
        .expect("update window");
        draw(cx);

        let sql = ALL_EDITOR_LANGUAGES
            .iter()
            .position(|l| *l == "sql")
            .expect("sql is a language");
        let list_focused = |cx: &mut gpui_kit::TestAppContext| {
            cx.update_window(handle, |_, window, _| {
                window
                    .try_find("code-language-list")
                    .and_then(|list| list.focused())
                    .unwrap_or(false)
            })
            .expect("update window")
        };
        cx.update_window(handle, |_, window, _| {
            let list = window.find("code-language-list").bounds();
            let current = window.find(("lang-mode", sql)).bounds();
            assert!(
                current.top() >= list.top() && current.bottom() <= list.bottom(),
                "the current language shows in the list: {list:?} {current:?}"
            );
        })
        .expect("update window");
        assert!(
            list_focused(cx),
            "the list takes the keyboard when the popover opens"
        );

        cx.simulate_keystrokes(handle, "tab");
        draw(cx);
        assert!(!list_focused(cx), "Tab moves on from the list");
        cx.simulate_keystrokes(handle, "shift-tab");
        draw(cx);
        assert!(list_focused(cx), "Shift-Tab reaches the list again");

        cx.simulate_keystrokes(handle, "down enter");
        draw(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.active_tab().expect("active tab").effective_language(),
                ALL_EDITOR_LANGUAGES[sql + 1],
                "Down and Enter pick the next language"
            );
            assert!(!v.language_popover_open);
        });
    }

    #[gpui_kit::test]
    async fn externally_modified_file_shows_reload_button_and_reloads_content(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).expect("mkdir");
        std::fs::write(repo.join("src/notes.txt"), "hello v1\n").expect("write v1");

        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let project = core
            .add_project(repo.to_str().unwrap())
            .expect("add project");
        let storage = crate::storage::UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage, cx);
        });

        let (handle, view) = {
            use std::future::Future as _;
            let pid = project.id;
            let ppath = project.path;
            let task = cx.update(|cx| {
                gpui_kit::open_window(
                    gpui_kit::WindowOptions {
                        window_bounds: Some(gpui_kit::WindowBounds::Windowed(
                            gpui_kit::Bounds::new(
                                Default::default(),
                                gpui_kit::size(px(1000.0), px(700.0)),
                            ),
                        )),
                        ..Default::default()
                    },
                    cx,
                    move |_, cx| {
                        cx.new(|cx| CodeWorkbenchView::new(pid, ppath, Rc::new(|_, _| {}), cx))
                    },
                )
            });
            cx.run_until_parked();
            let mut task = std::pin::pin!(task);
            match task
                .as_mut()
                .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
            {
                std::task::Poll::Ready(res) => res.expect("open test window"),
                std::task::Poll::Pending => panic!("open_window pending"),
            }
        };
        let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
        let window = &mut window;

        view.update_in(window, |v, window, cx| {
            v.open_file("src/notes.txt".to_string(), true, window, cx);
        });
        window.run_until_parked();

        view.read_with(window, |v, cx| {
            let tab = v.active_tab().expect("active tab");
            assert_eq!(tab.editor_state.read(cx).value(), "hello v1\n");
            assert!(!tab.externally_modified);
        });
        window.update(|win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-reload-modified-btn").is_none());
        });

        // Modify the file on disk externally and check for disk changes.
        std::fs::write(repo.join("src/notes.txt"), "hello v2\n").expect("write v2");
        view.update(window, |v, cx| {
            v.check_open_tabs_on_disk(cx);
        });
        window.run_until_parked();

        view.read_with(window, |v, _| {
            let tab = v.active_tab().expect("active tab");
            assert!(tab.externally_modified);
        });

        // Clicking the Reload button updates the editor content and hides the banner.
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-reload-modified-btn").is_some());
            win.click("code-reload-modified-btn", cx);
        })
        .expect("update window");
        cx.run_until_parked();

        view.read_with(window, |v, cx| {
            let tab = v.active_tab().expect("active tab");
            assert!(
                !tab.externally_modified,
                "reload button should have cleared externally_modified"
            );
            assert_eq!(tab.editor_state.read(cx).value(), "hello v2\n");
            assert!(!tab.dirty);
        });
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-reload-modified-btn").is_none());
        })
        .expect("update window");
    }
}
