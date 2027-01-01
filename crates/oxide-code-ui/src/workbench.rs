//! Multi-tab Code workbench with `gpui-kit` `Editor`, Markdown/delimited/SVG/Mermaid
//! Code/Preview/Split modes, preview-only raster inspection, optimistic saves, Quick Open,
//! Problems, and native LSP integration.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::ElementExt as _;
use gpui_kit::base::text::TextView;
use gpui_kit::component::breadcrumb::{Breadcrumb, BreadcrumbItem};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogId;
use gpui_kit::component::input::{
    Copy as InputCopy, Cut as InputCut, DocumentColorProvider, DocumentRangeSemanticTokensProvider,
    Editor, EditorState, Enter, Escape as InputEscape, GoToDefinition as EditorGoToDefinition,
    GutterDecorationCollection, GutterStyle, IndentInline, Input, InputEvent, InputState,
    LineDecorationCollection, MoveHome, OutdentInline, OverviewRulerDecorationCollection,
    Paste as InputPaste, Position as EditorPosition, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle, RopeExt as _, SelectToStartOfLine, SignatureHelpProvider, TabSize,
    TextDecoration, TextDecorationCollection, ToggleCodeActions,
};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::{ScrollableElement as _, Scrollbar};
use gpui_kit::component::status_bar::StatusBar;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, InteractiveElementExt as _,
    Selectable as _, Sizable as _, Size, StyledExt as _, ThemeStyled as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Axis, Bounds, ClipboardItem, Context,
    DevicePixels, DragMoveEvent, ElementId, Empty, Entity, EntityInputHandler as _, FocusHandle,
    Focusable as _, FontWeight, HighlightStyle, Hsla, ImageFormat, ImageSource,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ObjectFit, ParentElement as _, Pixels, Point, Render, RenderImage,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _, Subscription,
    SvgRenderer, SvgSize, Task, TestSupportExt as _, WeakEntity, Window, canvas, div, img, point,
    px, relative, rems,
};
use lsp_types::DiagnosticSeverity as LspSeverity;
use oxide_code::brackets::{
    BracketPairInfo, find_matching_bracket, find_matching_bracket_in_pairs, scan_brackets,
};
use oxide_code::editing::{
    SelectionHistory, TextEdit, all_occurrences, compute_add_cursor_vertical, compute_delete_lines,
    compute_duplicate_lines, compute_expand_selection, compute_insert_line_above,
    compute_insert_line_below, compute_join_lines, compute_line_copy, compute_line_cut,
    compute_line_paste, compute_move_lines_down, compute_move_lines_up, compute_select_line,
    compute_smart_home_selections, compute_sort_lines, compute_toggle_block_comment,
    compute_toggle_line_comment, word_range_at,
};
use oxide_code::indentation::{
    LineEnding, aligned_tab_spaces, apply_save_hygiene, byte_range_to_utf16,
    compute_electric_outdent, compute_html_auto_close_tag, compute_html_enter_between_tags,
    compute_outdent, compute_surround_edit, convert_indentation, convert_line_endings,
    is_rust_lifetime_context, reindent_pasted_text, soft_tab_backspace_range, surround_pair_for,
};
use oxide_code::languages::{
    ALL_EDITOR_LANGUAGES, editor_language, effective_server_language, has_builtin_installer,
    language_display_label,
};
use oxide_code::navigation::{
    DocumentSymbolItem, QuickOpenMatch, QuickOpenMode, WorkspaceSymbolItem, clamp_line_col,
    enclosing_symbol_chain, filter_document_symbols, parse_line_col_input, parse_quick_open_query,
    path_segments, rank_quick_open_files, sibling_symbols, symbol_kind_label,
};
use oxide_code::occurrences::find_word_occurrences;
use oxide_code::snippets::{SnippetSession, detect_inserted_snippet};
use oxide_code::workspace_edit;
use oxide_core::{BinaryFileRead, FolderWatcher, ProjectTrustState, diag};

use super::completions::{
    OxideCompositeCompletionProvider, SnippetRegistry, highlight_completion_match,
};
use super::diagnostics::{
    DIAGNOSTIC_HOVER_DEBOUNCE_MS, ProblemsScopeFilter, ProblemsSeverityFilter,
    SYNTAX_DIAG_DEBOUNCE_MS, build_line_decorations, diagnostic_byte_range,
    filter_file_diagnostics, format_diagnostic_metadata, format_overlapping_hover_message,
    next_problem_target, normalize_diagnostics_for_editor, overlapping_diagnostics_at_offset,
    should_suppress_syntax_fallback, sort_file_diagnostics, syntax_diagnostics_for_text,
};
use super::lsp::{
    FileDiagnostic, FormatOptions, LanguageServerState, LanguageServerStatus, LspManager,
    WorkspaceEditApplier, server_binary_display_name, server_language_display_name,
};
use super::mermaid::{MermaidCacheKey, MermaidSvg, cache_key, render_cached};
use super::preview::{
    FileViewMode, MARKDOWN_BODY_FONT_SIZE, MarkdownLink, PreviewCapability, extract_frontmatter,
    find_markdown_heading, markdown_image_format, normalize_markdown_image,
    normalize_markdown_link, svg_dimensions,
};
use super::preview_render::human_readable_size;
use super::preview_state::{
    InlineRaster, LocalMarkdownImage, LocalMermaidDiagram, MiddleScrollState, PreviewState,
    RasterLoad, RasterPreviewError, cancel_smooth_scroll, middle_scroll_delta_for_dt,
    middle_scroll_dt, render_middle_scroll_indicator, smooth_scroll_anchor_y, start_smooth_scroll,
};
use super::scroll_filter::{CodeScrollFilterElement, CodeScrollFilterState};
use super::visuals::bracket_pair_colors;
use context_menu::build_editor_context_menu;
use model::{NavLocation, WorkbenchModel};
use oxide_ui::assets::LucideIcon;
use oxide_ui::bridge::{CoreGlobal, run_core, run_core_in};
use oxide_ui::preferences::{
    self, AutoIndentOption, AutoSaveOption, CodeEditorSettings, LineNumbersOption,
    RenderWhitespaceOption, TAB_SIZE_OPTIONS, WordWrapOption,
};
use oxide_ui::shortcuts::{
    AddCursorAbove, AddCursorBelow, CODE_CONTEXT, CloseFileTab, CodeBackspace, CodeIndent,
    CodeOutdent, DeleteLine, DuplicateLineDown, DuplicateLineUp, ExpandSelection, FindAndReplace,
    FindInFile, FindReferences, FocusNextEditorGroup, FocusPreviousEditorGroup, Fold, FoldAll,
    FormatDocument, FormatSelection, GoToDefinition, GoToImplementation, GoToLine, GoToSymbol,
    GoToTypeDefinition, InsertLineAbove, InsertLineBelow, JoinLines, JumpToMatchingBracket,
    MoveLineDown, MoveLineUp, MoveTabToOtherGroup, NavigateBack, NavigateForward, NextFileTab,
    NextProblem, OpenIndentationPopover, OpenLanguagePopover, PinFileTab, PreviousFileTab,
    PreviousProblem, QuickFix, QuickOpen, RenameSymbol, ReopenClosedTab, ReplaceInFiles,
    RevealInFilesView, SaveAllFiles, SaveFile, SearchInFiles, SelectAllOccurrences, SelectFileTab1,
    SelectFileTab2, SelectFileTab3, SelectFileTab4, SelectFileTab5, SelectFileTab6, SelectFileTab7,
    SelectFileTab8, SelectFileTab9, SelectLine, SelectNextOccurrence, ShowHover, ShrinkSelection,
    SortLinesAscending, SortLinesDescending, SplitEditorRight, ToggleBlockComment,
    ToggleLineComment, ToggleMaximizeHalf, TogglePreview, ToggleSplitFocus, ToggleSplitPreview,
    TriggerCompletions, TriggerSignatureHelp, UndoCursor, Unfold, UnfoldAll, WorkspaceSymbols,
};
use oxide_ui::storage::keys;
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::image_inspection::ImageInspectionState;
use oxide_ui::widgets::image_lightbox::{ImageLightbox, ImageOrigin};
use oxide_ui::widgets::images::{
    DecodedRasterImage, decode_raster_image, is_github_image_url, viewer_button,
};
use oxide_ui::widgets::loading::ButtonLoadingExt as _;
use oxide_ui::widgets::markdown::{
    MarkdownImageContext, MarkdownImageHints, MarkdownSegment, MarkdownSegmentId,
    MarkdownViewCache, cached_local_markdown_items, markdown_segment_ids,
    obsidian_blockquote_style, obsidian_inline_code_style, obsidian_list_style,
    obsidian_markdown_extensions, obsidian_markdown_text_view_style, parse_release_badge,
    parse_shields_badge, render_markdown_image, render_shields_badge,
};
use oxide_ui::widgets::menu::{OpenMenuRow, context_menu_item};
use oxide_ui::widgets::release_tags::ReleaseTags;
use oxide_ui::widgets::resize_handle::resize_handle;

mod breadcrumbs;
mod code_actions;
mod context_menu;
mod editing;
mod git;
mod go_to_line;
mod go_to_symbol;
mod language;
mod locations;
mod markdown_preview;
mod middle_scroll;
mod model;
mod navigation;
mod previews;
mod quick_open;
mod render;
mod search;
mod tabs;
mod view_mode_switch;

/// What the view keeps for a tab's buffer.
struct TabBuffer {
    code_middle_scroll: Option<MiddleScrollState>,
    code_middle_scroll_tick: bool,
    editor_state: Entity<EditorState>,
    gutter_decorations: GutterDecorationCollection,
    overview_decorations: OverviewRulerDecorationCollection,
    git_gutter_decorations: GutterDecorationCollection,
    git_overview_decorations: OverviewRulerDecorationCollection,
    diag_gutter_icons: LineDecorationCollection,
    diag_gutter_ranges: RefCell<Vec<Range<usize>>>,
    _syntax_diag_task: Option<Task<()>>,
    snippets: SnippetRegistry,
    snippet_session: Option<SnippetSession>,
    cursor_history: SelectionHistory,
    expand_history: SelectionHistory,
    bracket_match_decorations: RangeDecorationCollection,
    bracket_color_decorations: TextDecorationCollection,
    word_occurrence_decorations: RangeDecorationCollection,
    last_selection: Range<usize>,
    cached_bracket_pairs: Vec<BracketPairInfo>,
    last_bracket_match_ranges: Vec<Range<usize>>,
    last_word_occurrence_ranges: Vec<Range<usize>>,
    last_document_highlights: Vec<(Range<usize>, Option<lsp_types::DocumentHighlightKind>)>,
    document_highlight_task: Option<Task<()>>,
    symbols_task: Option<Task<()>>,
    git_hunks_task: Option<Task<()>>,
    _sub: Subscription,
    _observe_sub: Subscription,
}

type EditorTab = model::EditorTab<TabBuffer>;

impl EditorTab {
    fn editor_text(&self, cx: &App) -> String {
        self.buffer.editor_state.read(cx).value().to_string()
    }
}

type GoToLineCallback = Rc<dyn Fn(u32, Option<u32>, &mut Window, &mut App)>;

fn close_dialog_slot(slot: &Cell<Option<DialogId>>, window: &mut Window, cx: &mut App) {
    if let Some(id) = slot.get() {
        window.close_dialog_by_id(id, cx);
    } else {
        window.close_dialog(cx);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditorModalKind {
    QuickOpen,
    GoToLine,
    GoToSymbol,
    BreadcrumbFiles,
    BreadcrumbSymbols,
}

type MaximizeCallback = Rc<dyn Fn(&mut Window, &mut App)>;

type ExternalLinkCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;
type RevealInFilesCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;

pub type BreadcrumbParts = (Vec<String>, Vec<(String, &'static str)>);

/// The view's side of a rename: the field it is typed in.
struct RenamePrompt {
    field: Entity<InputState>,
    _sub: Subscription,
}

/// Retained per-Project multi-tab Code workbench.
#[derive(Clone)]
struct DragPreviewSplit;

impl Render for DragPreviewSplit {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

#[derive(Clone)]
struct DragEditorGroupSplit;

impl Render for DragEditorGroupSplit {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

#[derive(Clone)]
struct DragEditorTab {
    from_group: usize,
    path: String,
}

impl Render for DragEditorTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let name = self
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&self.path)
            .to_string();
        div()
            .px_2()
            .py_1()
            .rounded(theme.radius)
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .shadow_md()
            .text_xs()
            .text_color(theme.popover_foreground)
            .child(name)
    }
}

pub struct CodeWorkbenchView {
    project_id: Option<u32>,
    ssh_host: Option<oxide_core::TerminalSshHost>,
    root_path: String,
    trust_state: ProjectTrustState,
    trust_prompt_open: bool,
    lsp: LspManager,
    model: WorkbenchModel<TabBuffer, RenamePrompt>,
    /// The file tab a context menu is open for: its editor group and path.
    menu_tab: OpenMenuRow<(usize, String)>,
    problems_open: bool,
    problems_severity_filter: ProblemsSeverityFilter,
    problems_scope_filter: ProblemsScopeFilter,
    search_state: search::ProjectSearchState,
    locations_state: locations::LocationsDrawerState,
    language_popover_open: bool,
    indentation_popover_open: bool,
    line_ending_popover_open: bool,
    dismissed_notices: BTreeSet<String>,
    installing_language: Option<String>,
    install_progress: Option<String>,
    save_error: Option<String>,
    settings: CodeEditorSettings,
    custom_server_languages: Vec<String>,
    markdown_views: Rc<RefCell<MarkdownViewCache>>,
    copied_code_block: Option<u64>,
    _copied_code_block_task: Option<Task<()>>,
    focus_handle: FocusHandle,
    split_preview_focus: FocusHandle,
    focus_language_popover_on_next_render: bool,
    focus_indentation_popover_on_next_render: bool,
    focus_line_ending_popover_on_next_render: bool,
    restore_editor_focus_on_popover_close: bool,
    on_toggle_maximize: MaximizeCallback,
    on_open_external_link: ExternalLinkCallback,
    on_reveal_code_half: Rc<dyn Fn(&mut App)>,
    on_reveal_in_files: RevealInFilesCallback,
    _theme_sub: Subscription,
    _release_tags_sub: Option<Subscription>,
    active_modal_dialog: Option<(EditorModalKind, DialogId)>,
    watcher: Option<FolderWatcher>,
    watch_generation: u64,
    _watch_poll: Task<()>,
    disk_check_generation: u64,
    disk_check_in_flight: bool,
    ssh_poll_tick: u32,
    trackpad_scroll_filter: Rc<RefCell<CodeScrollFilterState>>,
    preview_split_ratio: Option<f32>,
    preview_split_bounds: Rc<Cell<Bounds<Pixels>>>,
    editor_groups_bounds: Rc<Cell<Bounds<Pixels>>>,
    code_editor_bounds: Rc<Cell<Bounds<Pixels>>>,
    diagnostic_hover_task: Option<Task<()>>,
    diagnostic_hover_range: Option<Range<usize>>,
    diagnostic_hover_path: Option<String>,
    autosave_tasks: HashMap<String, Task<()>>,
    git_statuses: HashMap<String, oxide_core::GitFileStatus>,
    diff_peek: Option<git::DiffPeekState>,
    window_handle: Rc<Cell<Option<AnyWindowHandle>>>,
}

#[derive(Clone)]
pub(crate) enum WorkbenchSource {
    Project(u32),
    Folder(String),
    Ssh {
        connection_key: String,
        root_path: String,
    },
}

impl WorkbenchSource {
    pub(crate) fn read_file(
        &self,
        core: &oxide_core::Core,
        path: &str,
    ) -> oxide_core::Result<oxide_core::FileContent> {
        match self {
            Self::Project(pid) => core.read_file(*pid, path),
            Self::Folder(root) => core.read_folder_file(root, path),
            Self::Ssh {
                connection_key,
                root_path,
            } => core.read_ssh_file(connection_key, root_path, path),
        }
    }

    pub(crate) fn read_binary_file(
        &self,
        core: &oxide_core::Core,
        path: &str,
    ) -> oxide_core::Result<BinaryFileRead> {
        match self {
            Self::Project(pid) => core.read_binary_file(*pid, path),
            Self::Folder(root) => core.read_folder_binary_file(root, path),
            Self::Ssh {
                connection_key,
                root_path,
            } => core.read_ssh_binary_file(connection_key, root_path, path),
        }
    }

    pub(crate) fn create_file(
        &self,
        core: &oxide_core::Core,
        path: &str,
    ) -> oxide_core::Result<()> {
        match self {
            Self::Project(pid) => core.create_file(*pid, path),
            Self::Folder(root) => core.create_folder_file(root, path),
            Self::Ssh {
                connection_key,
                root_path,
            } => core.create_ssh_file(connection_key, root_path, path),
        }
    }

    pub(crate) fn write_file(
        &self,
        core: &oxide_core::Core,
        path: &str,
        expected: &str,
        content: &str,
    ) -> oxide_core::Result<()> {
        match self {
            Self::Project(pid) => core.write_file(*pid, path, expected, content),
            Self::Folder(root) => core.write_folder_file(root, path, expected, content),
            Self::Ssh {
                connection_key,
                root_path,
            } => core.write_ssh_file(connection_key, root_path, path, expected, content),
        }
    }

    pub(crate) fn list_dir(
        &self,
        core: &oxide_core::Core,
        dir: &str,
    ) -> oxide_core::Result<Vec<oxide_core::FileEntry>> {
        match self {
            Self::Project(pid) => core.list_dir(*pid, dir),
            Self::Folder(root) => oxide_core::list_dir(std::path::Path::new(root), dir),
            Self::Ssh {
                connection_key,
                root_path,
            } => {
                let files = core.list_ssh_files(connection_key, root_path, 5000)?.0;
                let prefix = if dir.is_empty() {
                    String::new()
                } else {
                    format!("{}/", dir.trim_matches('/'))
                };
                let mut seen_dirs = BTreeSet::new();
                let mut out = Vec::new();
                for path in files {
                    let Some(rest) = path.strip_prefix(&prefix) else {
                        continue;
                    };
                    if let Some((subdir, _)) = rest.split_once('/') {
                        if seen_dirs.insert(subdir.to_string()) {
                            let child_path = format!("{prefix}{subdir}");
                            out.push(oxide_core::FileEntry {
                                name: subdir.to_string(),
                                path: child_path,
                                is_dir: true,
                            });
                        }
                    } else if !rest.is_empty() {
                        out.push(oxide_core::FileEntry {
                            name: rest.to_string(),
                            path,
                            is_dir: false,
                        });
                    }
                }
                out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
                Ok(out)
            }
        }
    }

    pub(crate) fn list_files(
        &self,
        core: &oxide_core::Core,
        limit: usize,
    ) -> oxide_core::Result<(Vec<String>, bool)> {
        match self {
            Self::Project(pid) => core.list_project_files(*pid, limit),
            Self::Folder(root) => core.list_folder_files(root, limit),
            Self::Ssh {
                connection_key,
                root_path,
            } => core.list_ssh_files(connection_key, root_path, limit),
        }
    }

    pub(crate) fn find_files(
        &self,
        core: &oxide_core::Core,
        query: &str,
    ) -> oxide_core::Result<Vec<String>> {
        match self {
            Self::Project(pid) => core.find_files(*pid, query),
            Self::Folder(root) => core.find_folder_files(root, query),
            Self::Ssh {
                connection_key,
                root_path,
            } => core.find_ssh_files(connection_key, root_path, query),
        }
    }

    pub(crate) fn watch_folders(
        &self,
        core: &oxide_core::Core,
        dirs: &[String],
    ) -> oxide_core::Result<Option<FolderWatcher>> {
        match self {
            Self::Project(pid) => core.watch_project_folders(*pid, dirs),
            Self::Folder(root) => core.watch_folder_paths(root, dirs),
            Self::Ssh {
                connection_key,
                root_path,
            } => core.watch_ssh_folders(connection_key, root_path, dirs),
        }
    }
}

impl CodeWorkbenchView {
    pub fn new(
        project_id: u32,
        root_path: String,
        on_toggle_maximize: MaximizeCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(Some(project_id), None, root_path, on_toggle_maximize, cx)
    }

    pub fn new_folder(
        root_path: String,
        on_toggle_maximize: MaximizeCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(None, None, root_path, on_toggle_maximize, cx)
    }

    pub fn new_ssh(
        ssh_host: oxide_core::TerminalSshHost,
        root_path: String,
        on_toggle_maximize: MaximizeCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(None, Some(ssh_host), root_path, on_toggle_maximize, cx)
    }

    pub fn ssh_host(&self) -> Option<&oxide_core::TerminalSshHost> {
        self.ssh_host.as_ref()
    }

    pub fn set_root_path(&mut self, root_path: String, cx: &mut Context<Self>) {
        if self.root_path != root_path {
            self.root_path = root_path;
            cx.notify();
        }
    }

    pub fn set_active_editor_text(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.active_tab_mut() {
            tab.buffer.editor_state.update(cx, |ed, cx| {
                ed.replace_all(text, window, cx);
            });
        }
    }

    pub fn is_active_tab_loaded(&self) -> bool {
        self.active_tab().is_some_and(|t| !t.loading)
    }

    pub fn saved_code_session(
        storage: &oxide_ui::storage::UiStorage,
        context: &str,
    ) -> Option<model::PersistedCodeSession> {
        let raw = storage.read_value(&keys::code_tabs(context))?;
        model::PersistedCodeSession::from_storage_value(raw)
    }

    pub fn full_path_for(&self, rel_path: &str) -> String {
        if self.ssh_host.is_some() {
            let root = self.root_path.trim_end_matches('/');
            let rel = rel_path.trim_start_matches('/');
            if root.is_empty() {
                format!("/{rel}")
            } else {
                format!("{root}/{rel}")
            }
        } else {
            let normalized = if cfg!(windows) {
                rel_path.replace('/', "\\")
            } else {
                rel_path.to_string()
            };
            std::path::Path::new(&self.root_path)
                .join(normalized)
                .to_string_lossy()
                .to_string()
        }
    }

    pub fn reveal_file_in_files(&self, rel_path: &str, window: &mut Window, cx: &mut App) {
        (self.on_reveal_in_files)(rel_path.to_string(), window, cx);
    }

    pub fn move_tab_to_index_for_test(
        &mut self,
        from_group: usize,
        rel_path: &str,
        to_group: usize,
        target_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_tab_to_index(from_group, rel_path, to_group, target_index, window, cx);
    }

    pub fn tab_disambiguation_hint(&self, rel_path: &str) -> Option<String> {
        let all_paths: Vec<String> = self.model.tabs().iter().map(|t| t.path.clone()).collect();
        model::disambiguate_tab_parents(&all_paths).remove(rel_path)
    }

    pub(crate) fn source(&self) -> WorkbenchSource {
        if let Some(pid) = self.project_id {
            WorkbenchSource::Project(pid)
        } else if let Some(ssh) = &self.ssh_host {
            WorkbenchSource::Ssh {
                connection_key: ssh.connection_key.clone(),
                root_path: self.root_path.clone(),
            }
        } else {
            WorkbenchSource::Folder(self.root_path.clone())
        }
    }

    fn build(
        project_id: Option<u32>,
        ssh_host: Option<oxide_core::TerminalSshHost>,
        root_path: String,
        on_toggle_maximize: MaximizeCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        let storage = CoreGlobal::read(cx).storage.clone();
        let window_handle = Rc::new(Cell::new(None));
        let trust_state = match project_id {
            Some(pid) => CoreGlobal::read(cx)
                .core
                .project_trust_state(pid)
                .unwrap_or(ProjectTrustState::Undecided),
            None => ProjectTrustState::Restricted,
        };
        let settings = preferences::code_editor(&storage);
        let custom_server_languages = Self::load_custom_server_languages(cx);
        let weak = cx.entity().downgrade();
        let lsp = LspManager::new(
            project_id.unwrap_or(0),
            root_path.clone(),
            std::sync::Arc::clone(&CoreGlobal::read(cx).core),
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
            let paths: Vec<String> = this
                .model
                .tabs()
                .iter()
                .map(|tab| tab.path.clone())
                .collect();
            for path in paths {
                this.reconcile_mermaid_diagrams(&path, cx);
                this.refresh_vector_preview(&path, cx);
            }
            cx.notify();
        });
        let release_tags_sub =
            ReleaseTags::try_entity(cx).map(|tags| cx.observe(&tags, |_, _, cx| cx.notify()));

        Self {
            project_id,
            ssh_host,
            root_path,
            trust_state,
            trust_prompt_open: false,
            lsp,
            model: WorkbenchModel::default(),
            menu_tab: OpenMenuRow::default(),
            problems_open: false,
            problems_severity_filter: ProblemsSeverityFilter::default(),
            problems_scope_filter: ProblemsScopeFilter::default(),
            search_state: search::ProjectSearchState::default(),
            locations_state: locations::LocationsDrawerState::new(cx),
            language_popover_open: false,
            indentation_popover_open: false,
            line_ending_popover_open: false,
            dismissed_notices: BTreeSet::new(),
            installing_language: None,
            install_progress: None,
            save_error: None,
            settings,
            custom_server_languages,
            markdown_views: Rc::new(RefCell::new(MarkdownViewCache::new())),
            copied_code_block: None,
            _copied_code_block_task: None,
            focus_handle: cx.focus_handle(),
            split_preview_focus: cx.focus_handle(),
            focus_language_popover_on_next_render: false,
            focus_indentation_popover_on_next_render: false,
            focus_line_ending_popover_on_next_render: false,
            restore_editor_focus_on_popover_close: false,
            on_toggle_maximize,
            on_open_external_link: Rc::new(|_, _, _| {}),
            on_reveal_code_half: Rc::new(|_| {}),
            on_reveal_in_files: Rc::new(|_, _, _| {}),
            _theme_sub: theme_sub,
            _release_tags_sub: release_tags_sub,
            active_modal_dialog: None,
            watcher: None,
            watch_generation: 0,
            _watch_poll: super::spawn_watch_poll(
                Duration::from_millis(250),
                window_handle.clone(),
                cx,
                |this, cx| {
                    this.ssh_poll_tick = this.ssh_poll_tick.wrapping_add(1);
                    let watch_fired = this
                        .watcher
                        .as_ref()
                        .is_some_and(FolderWatcher::take_changed);
                    let ssh_poll = !this.disk_check_in_flight
                        && this.model.should_poll_ssh_fallback(
                            this.ssh_host.is_some(),
                            this.watcher.is_some(),
                            this.ssh_poll_tick,
                        );
                    if watch_fired || ssh_poll {
                        this.check_open_tabs_on_disk(cx);
                    }
                },
            ),
            disk_check_generation: 0,
            disk_check_in_flight: false,
            ssh_poll_tick: 0,
            trackpad_scroll_filter: Rc::new(RefCell::new(CodeScrollFilterState::default())),
            preview_split_ratio: None,
            preview_split_bounds: Rc::new(Cell::new(Bounds::default())),
            editor_groups_bounds: Rc::new(Cell::new(Bounds::default())),
            code_editor_bounds: Rc::new(Cell::new(Bounds::default())),
            diagnostic_hover_task: None,
            diagnostic_hover_range: None,
            diagnostic_hover_path: None,
            autosave_tasks: HashMap::new(),
            git_statuses: HashMap::new(),
            diff_peek: None,
            window_handle,
        }
    }

    pub fn with_window_handle(self, handle: AnyWindowHandle) -> Self {
        self.window_handle.set(Some(handle));
        self
    }

    pub fn with_external_link_handler(mut self, handler: ExternalLinkCallback) -> Self {
        self.on_open_external_link = handler;
        self
    }

    pub fn with_reveal_code_half_handler(mut self, handler: Rc<dyn Fn(&mut App)>) -> Self {
        self.on_reveal_code_half = handler;
        self
    }

    /// Supplies the callback that reveals the active file in the sidebar Files view.
    pub fn with_reveal_in_files_handler(mut self, handler: RevealInFilesCallback) -> Self {
        self.on_reveal_in_files = handler;
        self
    }

    /// Reveals the active file in the sidebar Files view (expanding ancestor folders and
    /// selecting/scrolling the file row into view).
    pub fn reveal_active_file_in_files(&self, window: &mut Window, cx: &mut App) {
        if let Some(path) = self.model.active_path() {
            (self.on_reveal_in_files)(path.to_string(), window, cx);
        }
    }

    pub(super) fn on_reveal_in_files_view_action(
        &mut self,
        _: &RevealInFilesView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reveal_active_file_in_files(window, cx);
    }

    pub fn signature_help(&self, cx: &App) -> Option<Rc<lsp_types::SignatureHelp>> {
        self.active_editor_state()?.read(cx).signature_help()
    }

    pub fn active_path(&self) -> Option<&str> {
        self.model.active_path()
    }

    pub fn has_open_tabs(&self) -> bool {
        !self.model.tabs().is_empty()
    }

    pub fn active_editor_state(&self) -> Option<&Entity<EditorState>> {
        self.active_tab().map(|t| &t.buffer.editor_state)
    }

    pub fn active_view_mode(&self) -> Option<FileViewMode> {
        self.active_tab().map(|tab| tab.view_mode)
    }

    pub fn active_preview_source(&self) -> Option<&str> {
        self.active_tab()
            .filter(|tab| tab.preview_capability.is_dual_mode())
            .map(|tab| tab.preview_state.content.as_str())
    }

    pub fn active_tab_is_pinned(&self) -> bool {
        self.active_tab().is_some_and(|tab| !tab.unpinned)
    }

    pub fn open_tab_count(&self) -> usize {
        self.model.tabs().len()
    }

    pub fn editor_group_count(&self) -> usize {
        self.model.group_count()
    }

    pub fn active_editor_group(&self) -> usize {
        self.model.active_group_index()
    }

    pub fn editor_group_tabs(&self, group: usize) -> &[String] {
        self.model.group_tabs(group)
    }

    pub fn is_editor_split_collapsed(&self) -> bool {
        self.model.is_editor_split_collapsed()
    }

    pub fn editor_split_ratio(&self) -> f32 {
        self.model.editor_split_ratio()
    }

    pub fn split_active_tab_right(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.model.active_path().map(str::to_string) {
            self.split_tab_to_side(&path, true, window, cx);
        }
    }

    pub fn focus_editor_group(
        &mut self,
        group: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.set_active_group(group) {
            self.save_error = None;
            self.dismiss_diagnostic_hover(cx);
            self.focus(window, cx);
            cx.notify();
        }
    }

    pub fn move_active_tab_to_other_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.move_active_tab_to_other_group() {
            self.save_error = None;
            self.focus(window, cx);
            cx.notify();
        }
    }

    pub fn split_preview_has_focus(&self, window: &Window) -> bool {
        self.split_preview_focus.is_focused(window)
    }

    pub fn is_language_popover_open(&self) -> bool {
        self.language_popover_open
    }

    pub fn is_indentation_popover_open(&self) -> bool {
        self.indentation_popover_open
    }

    pub fn active_markdown_scroll_y(&self) -> Option<f32> {
        self.active_tab().map(|t| {
            let list_state = &t.preview_state.markdown_list_state;
            if list_state.item_count() > 0 {
                f32::from(list_state.scroll_px_offset_for_scrollbar().y)
            } else {
                f32::from(t.preview_state.markdown_scroll_handle.offset().y)
            }
        })
    }

    pub fn active_delimited_scroll_y(&self) -> Option<f32> {
        self.active_tab()
            .map(|t| f32::from(t.preview_state.delimited_scroll_handle.offset().y))
    }

    pub fn active_image_inspection(&self) -> Option<Entity<ImageInspectionState>> {
        self.active_tab()
            .and_then(|t| t.preview_state.image_inspection.clone())
    }

    pub fn active_bracket_match_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.active_tab()
            .map(|t| t.buffer.bracket_match_decorations.get_ranges(cx))
            .unwrap_or_default()
    }

    pub fn active_bracket_color_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.active_tab()
            .map(|t| t.buffer.bracket_color_decorations.get_ranges(cx))
            .unwrap_or_default()
    }

    pub fn active_word_occurrence_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.active_tab()
            .map(|t| t.buffer.word_occurrence_decorations.get_ranges(cx))
            .unwrap_or_default()
    }

    /// Returns the gutter decoration byte ranges for the active tab.
    pub fn active_gutter_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.active_tab()
            .map(|t| {
                let diag_ranges = t.buffer.diag_gutter_ranges.borrow();
                if !diag_ranges.is_empty() {
                    diag_ranges.clone()
                } else {
                    t.buffer.gutter_decorations.get_ranges(cx)
                }
            })
            .unwrap_or_default()
    }

    /// Returns the overview-ruler decoration byte ranges for the active tab.
    pub fn active_overview_ruler_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.active_tab()
            .map(|t| t.buffer.overview_decorations.get_ranges(cx))
            .unwrap_or_default()
    }

    /// Returns the effective diagnostics (LSP or local tree-sitter fallback) for the active tab.
    pub fn active_diagnostics(&self) -> Vec<lsp_types::Diagnostic> {
        self.active_tab()
            .map(|t| self.effective_diagnostics_for_tab(t))
            .unwrap_or_default()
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
        self.model.dirty_count()
    }

    pub fn settings(&self) -> &CodeEditorSettings {
        &self.settings
    }

    pub fn active_line_ending(&self) -> Option<LineEnding> {
        self.active_tab().map(|t| t.line_ending)
    }

    pub fn active_indentation(&self) -> (bool, u16) {
        self.active_tab()
            .map(|t| (t.insert_spaces, t.tab_size))
            .unwrap_or((self.settings.insert_spaces, self.settings.tab_size))
    }

    pub fn active_indentation_detected(&self) -> bool {
        self.active_tab().is_some_and(|t| t.indentation_detected)
    }

    /// Sets indentation mode/size for the active tab only without modifying global defaults.
    pub fn set_active_indentation(
        &mut self,
        insert_spaces: bool,
        tab_size: u16,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        tab.insert_spaces = insert_spaces;
        tab.tab_size = tab_size;
        tab.indentation_detected = false;
        let editor_tab = TabSize {
            tab_size: usize::from(tab_size),
            hard_tabs: !insert_spaces,
        };
        tab.buffer.editor_state.update(cx, |s, cx| {
            s.set_tab_size(editor_tab, cx);
        });
        cx.notify();
    }

    /// Re-runs indentation auto-detection on the active buffer's current text.
    pub fn redetect_active_indentation(&mut self, cx: &mut Context<Self>) {
        let default_insert_spaces = self.settings.insert_spaces;
        let default_tab_size = self.settings.tab_size;
        let Some(active_path) = self.model.active_path().map(str::to_string) else {
            return;
        };
        let Some(tab) = self.model.tab(&active_path) else {
            return;
        };
        let current = tab.editor_text(cx);
        let detected = oxide_code::indentation::detect_indentation(&current, default_tab_size);
        let (insert_spaces, tab_size, is_detected) = match detected {
            Some(d) => (d.insert_spaces, d.tab_size, true),
            None => (default_insert_spaces, default_tab_size, false),
        };
        let Some(tab) = self.model.tab_mut(&active_path) else {
            return;
        };
        tab.insert_spaces = insert_spaces;
        tab.tab_size = tab_size;
        tab.indentation_detected = is_detected;
        let editor_tab = TabSize {
            tab_size: usize::from(tab_size),
            hard_tabs: !insert_spaces,
        };
        tab.buffer.editor_state.update(cx, |s, cx| {
            s.set_tab_size(editor_tab, cx);
        });
        cx.notify();
    }

    /// Converts the active buffer's leading indentation to spaces or tabs in a single undoable edit.
    pub fn convert_active_indentation(
        &mut self,
        to_insert_spaces: bool,
        to_tab_size: u16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active_path) = self.model.active_path().map(str::to_string) else {
            return;
        };
        let Some(tab) = self.model.tab(&active_path) else {
            return;
        };
        if !tab.has_text_buffer() || tab.loading {
            return;
        }
        let from_tab_size = usize::from(tab.tab_size);
        let current = tab.editor_text(cx);
        let converted = convert_indentation(
            &current,
            from_tab_size,
            to_insert_spaces,
            usize::from(to_tab_size),
        );
        let editor_state = tab.buffer.editor_state.clone();
        if let Some(new_text) = converted {
            let utf16_len = current.encode_utf16().count();
            editor_state.update(cx, |s, cx| {
                let prev_pos = s.cursor_position();
                s.begin_undo_group();
                s.replace_text_in_range(Some(0..utf16_len), &new_text, window, cx);
                let line_count = s.text().lines_len();
                let line = prev_pos.line.min(line_count.saturating_sub(1) as u32);
                let line_len = s.text().line_len(line as usize) as u32;
                s.set_cursor_position(
                    EditorPosition::new(line, prev_pos.character.min(line_len)),
                    window,
                    cx,
                );
                s.end_undo_group();
            });
        }
        self.set_active_indentation(to_insert_spaces, to_tab_size, cx);
    }

    /// Converts the active buffer's line endings (`LF` or `CRLF`) in a single undoable edit.
    pub fn convert_active_line_ending(
        &mut self,
        target: LineEnding,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active_path) = self.model.active_path().map(str::to_string) else {
            return;
        };
        let Some(tab) = self.model.tab(&active_path) else {
            return;
        };
        if !tab.has_text_buffer() || tab.loading {
            return;
        }
        let current = tab.editor_text(cx);
        let converted = convert_line_endings(&current, target);
        let editor_state = tab.buffer.editor_state.clone();
        if let Some(new_text) = converted {
            let utf16_len = current.encode_utf16().count();
            editor_state.update(cx, |s, cx| {
                let prev_pos = s.cursor_position();
                s.begin_undo_group();
                s.replace_text_in_range(Some(0..utf16_len), &new_text, window, cx);
                let line_count = s.text().lines_len();
                let line = prev_pos.line.min(line_count.saturating_sub(1) as u32);
                let line_len = s.text().line_len(line as usize) as u32;
                s.set_cursor_position(
                    EditorPosition::new(line, prev_pos.character.min(line_len)),
                    window,
                    cx,
                );
                s.end_undo_group();
            });
        }
        if let Some(tab) = self.model.tab_mut(&active_path) {
            tab.line_ending = target;
        }
        cx.notify();
    }

    pub fn set_maximized_code(&mut self, maximized: bool, cx: &mut Context<Self>) {
        if self.model.set_maximized_code(maximized) {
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
        self.settings = preferences::code_editor(&storage);
        self.custom_server_languages = Self::load_custom_server_languages(cx);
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
        let word_wrap = self.settings.word_wrap;
        let render_whitespace = self.settings.render_whitespace;
        let indent_guides = self.settings.indent_guides;
        let scroll_beyond = if self.settings.scroll_beyond_last_line {
            None
        } else {
            Some(0)
        };
        let surrounding_lines = Some(usize::from(self.settings.cursor_surrounding_lines));
        for tab in self.model.tabs() {
            let tab_indent = TabSize {
                tab_size: usize::from(tab.tab_size),
                hard_tabs: !tab.insert_spaces,
            };
            let effective_tab = if self.settings.detect_indentation && tab.indentation_detected {
                tab_indent
            } else {
                tab_size
            };
            // Resolve the wrap/whitespace options per tab: the long-line guard overrides the
            // global settings for a tab whose buffer has a line over the guard, so a settings
            // reload can never flip a long-line tab back to `soft_wrap(false)` or show
            // whitespace over a huge line.
            let has_selection = !tab.buffer.editor_state.read(cx).selected_range().is_empty();
            let soft_wrap = model::effective_soft_wrap(word_wrap, tab.has_long_lines);
            let show_whitespaces = model::effective_show_whitespaces(
                render_whitespace,
                has_selection,
                tab.has_long_lines,
            );
            tab.buffer.editor_state.update(cx, |s, cx| {
                s.set_soft_wrap(soft_wrap, window, cx);
                s.set_line_number(line_numbers, window, cx);
                s.set_tab_size(effective_tab, cx);
                s.set_auto_close(auto_close, window, cx);
                s.set_smart_indent(smart_indent, window, cx);
                s.set_indent_guides(indent_guides, window, cx);
                s.set_show_whitespaces(show_whitespaces, window, cx);
                s.set_scroll_beyond_last_line(scroll_beyond, window, cx);
                s.set_cursor_surrounding_lines(surrounding_lines, window, cx);
            });
        }
        self.sync_all_tabs_visuals(true, cx);
        self.sync_all_tabs_git_gutter(cx);
        self.sync_lsp_to_tabs(cx);
        cx.notify();
    }

    fn active_tab(&self) -> Option<&EditorTab> {
        self.model.active_tab()
    }

    fn active_tab_mut(&mut self) -> Option<&mut EditorTab> {
        self.model.active_tab_mut()
    }

    fn dirty_key(&self, rel_path: &str) -> String {
        match self.project_id {
            Some(pid) => format!("{pid}:{rel_path}"),
            None => format!("folder:{}:{rel_path}", self.root_path),
        }
    }

    /// The soft-wrap and whitespace options this view resolves for the tab at `rel_path`, given
    /// its long-line guard state, the editor's current selection, and the editor settings. This is
    /// the seam where the long-line guard and the `RenderWhitespaceOption::Selection` rule live.
    pub fn effective_editor_options(&self, rel_path: &str, cx: &App) -> Option<(bool, bool)> {
        let tab = self.model.tab(rel_path)?;
        let has_selection = !tab.buffer.editor_state.read(cx).selected_range().is_empty();
        Some((
            model::effective_soft_wrap(self.settings.word_wrap, tab.has_long_lines),
            model::effective_show_whitespaces(
                self.settings.render_whitespace,
                has_selection,
                tab.has_long_lines,
            ),
        ))
    }

    /// Re-applies the long-line-guard-aware soft-wrap and whitespace options to the tab at
    /// `rel_path`. Called when an edit crosses the long-line guard so the forced options stay in
    /// step with the guard without waiting for a settings reload.
    pub(super) fn apply_effective_editor_options(
        &mut self,
        rel_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.model.tab(rel_path) else {
            return;
        };
        if tab.binary || tab.loading || !tab.has_text_buffer() {
            return;
        }
        let has_selection = !tab.buffer.editor_state.read(cx).selected_range().is_empty();
        let soft_wrap = model::effective_soft_wrap(self.settings.word_wrap, tab.has_long_lines);
        let show_whitespaces = model::effective_show_whitespaces(
            self.settings.render_whitespace,
            has_selection,
            tab.has_long_lines,
        );
        let editor_state = tab.buffer.editor_state.clone();
        editor_state.update(cx, |s, cx| {
            s.set_soft_wrap(soft_wrap, window, cx);
            s.set_show_whitespaces(show_whitespaces, window, cx);
        });
    }

    fn create_editor_state(
        &self,
        lang: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<EditorState> {
        // A brand-new tab has no content yet, so it has no long lines and no selection; the
        // effective options still run through the guard helpers to keep one resolution path.
        let soft_wrap = model::effective_soft_wrap(self.settings.word_wrap, false);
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
        let show_whitespaces =
            model::effective_show_whitespaces(self.settings.render_whitespace, false, false);
        let indent_guides = self.settings.indent_guides;
        let scroll_beyond = if self.settings.scroll_beyond_last_line {
            None
        } else {
            Some(0)
        };
        let surrounding_lines = Some(usize::from(self.settings.cursor_surrounding_lines));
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
                .cursor_surrounding_lines(surrounding_lines)
                .gutter_decorations_width(px(3.))
                .folding(true)
                // Keep Oxide's Titanium bracket matcher (string/comment/Rust-lifetime aware +
                // `palette.text_accent` frame) instead of GPUI Kit 1.2's built-in outline.
                .match_brackets(false);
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

    /// Moves the keyboard focus into the active editor or preview.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        if let Some(tab) = self.active_tab()
            && tab.has_text_buffer()
            && tab.view_mode != FileViewMode::Preview
            && !tab.loading
        {
            tab.buffer
                .editor_state
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
        } else {
            self.focus_handle.focus(window, cx);
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// Returns whether the code workbench or any of its editor tabs has focus.
    pub(crate) fn focus_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle.contains_focused(window, cx)
            || self.model.tabs().iter().any(|t| {
                t.buffer
                    .editor_state
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            })
    }

    pub fn error_notice(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    pub fn is_rename_prompt_open(&self) -> bool {
        self.model.rename().is_some()
    }

    pub fn rename_prompt_value(&self, cx: &App) -> Option<String> {
        self.model
            .rename()
            .map(|p| p.input.field.read(cx).value().to_string())
    }

    pub fn active_breadcrumb_parts(&self, cx: &App) -> Option<BreadcrumbParts> {
        let tab = self.active_tab()?;
        let segments = path_segments(&tab.path)
            .into_iter()
            .map(str::to_string)
            .collect();
        let pos = tab.buffer.editor_state.read(cx).cursor_position();
        let symbol_chain = enclosing_symbol_chain(&tab.symbols, pos.line, pos.character)
            .into_iter()
            .map(|s| (s.name.clone(), symbol_kind_label(s.kind)))
            .collect();
        Some((segments, symbol_chain))
    }

    fn render_editor(&self, tab: &EditorTab, view: &WeakEntity<Self>, cx: &App) -> AnyElement {
        let settings = &self.settings;
        let trackpad_scroll_filter = &self.trackpad_scroll_filter;
        let palette = OxideTheme::read(cx).palette;
        let paste_state = tab.buffer.editor_state.clone();
        let format_on_paste = settings.format_on_paste;
        let tab_truncated = tab.truncated;
        let line_height = settings.line_height;
        let editor_ctx_state = self.editor_context_menu_state(tab, cx);
        let bounds_cell = Rc::clone(&self.code_editor_bounds);
        let viewport_bounds = bounds_cell.get();
        let middle_scroll = tab.buffer.code_middle_scroll;
        let view_down = view.clone();
        let view_move = view.clone();
        let view_up = view.clone();
        let view_exit = view.clone();
        let view_scroll = view.clone();

        div()
            .id("code-editor-view")
            .test_support()
            .relative()
            .flex_1()
            .h_full()
            .min_h_0()
            .w_full()
            .child(
                canvas(
                    move |bounds, _, _| {
                        bounds_cell.set(bounds);
                        bounds
                    },
                    move |bounds, _, window, _cx| {
                        let view_down = view_down.clone();
                        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                            if phase != gpui_kit::DispatchPhase::Capture {
                                return;
                            }
                            match ev.button {
                                MouseButton::Middle if bounds.contains(&ev.position) => {
                                    let _res = view_down.update(cx, |this, cx| {
                                        this.toggle_code_middle_scroll(ev.position, window, cx);
                                    });
                                    cx.stop_propagation();
                                }
                                MouseButton::Left | MouseButton::Right => {
                                    let _res = view_down.update(cx, |this, cx| {
                                        this.clear_code_middle_scroll(cx);
                                    });
                                }
                                _ => {}
                            }
                        });

                        let view_move = view_move.clone();
                        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                            if phase != gpui_kit::DispatchPhase::Capture {
                                return;
                            }
                            let _res = view_move.update(cx, |this, cx| {
                                this.update_code_middle_scroll(
                                    ev.position,
                                    ev.pressed_button == Some(MouseButton::Middle),
                                    window,
                                    cx,
                                );
                                this.on_editor_mouse_move(ev.position, bounds, cx);
                            });
                        });

                        let view_exit = view_exit.clone();
                        window.on_mouse_event(
                            move |_ev: &gpui_kit::MouseExitEvent, phase, _window, cx| {
                                if phase != gpui_kit::DispatchPhase::Capture {
                                    return;
                                }
                                let _res = view_exit.update(cx, |this, cx| {
                                    this.dismiss_diagnostic_hover(cx);
                                });
                            },
                        );

                        let view_scroll = view_scroll.clone();
                        window.on_mouse_event(
                            move |_ev: &gpui_kit::ScrollEvent, phase, _window, cx| {
                                if phase != gpui_kit::DispatchPhase::Capture {
                                    return;
                                }
                                let _res = view_scroll.update(cx, |this, cx| {
                                    this.dismiss_diagnostic_hover(cx);
                                });
                            },
                        );

                        window.on_mouse_event(
                            move |ev: &gpui_kit::MouseUpEvent, phase, _window, cx| {
                                if phase != gpui_kit::DispatchPhase::Capture
                                    || ev.button != MouseButton::Middle
                                {
                                    return;
                                }
                                let _res = view_up.update(cx, |this, cx| {
                                    this.finish_code_middle_scroll(cx);
                                });
                            },
                        );
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(CodeScrollFilterElement::new(
                trackpad_scroll_filter,
                Editor::new(&tab.buffer.editor_state)
                    .bordered(false)
                    .appearance(false)
                    .readonly(tab.truncated)
                    .gutter_style(
                        GutterStyle::default()
                            .with_gap(px(2.))
                            .with_line_number_color(palette.editor_line_number)
                            .with_active_line_number_color(palette.editor_active_line_number),
                    )
                    .when(line_height > 0.0, |this| {
                        this.line_height(relative(line_height))
                    })
                    .context_menu(move |menu, _, _| {
                        build_editor_context_menu(menu, &editor_ctx_state)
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
                            let Some(formatted) = reindent_pasted_text(&text, sel.clone(), &pasted)
                            else {
                                return false;
                            };
                            state.set_selected_range(sel.clone(), cx);
                            let utf16 = byte_range_to_utf16(&text, sel);
                            state.replace_text_in_range(Some(utf16), &formatted, window, cx);
                            true
                        })
                    })
                    .h_full()
                    .w_full(),
            ))
            .when_some(
                middle_scroll.filter(|_| f32::from(viewport_bounds.size.width) > 1.0),
                |el, ms| {
                    el.child(render_middle_scroll_indicator(
                        ms,
                        viewport_bounds,
                        true,
                        true,
                        cx,
                    ))
                },
            )
            .into_any_element()
    }

    fn take_or_toggle_modal(
        &mut self,
        kind: EditorModalKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some((open_kind, id)) = self.active_modal_dialog.take() {
            window.close_dialog_by_id(id, cx);
            if open_kind == kind {
                return true;
            }
        }
        false
    }

    crate::numbered_selection_handlers!(
        activate_tab_by_index,
        (on_select_file_tab_1, SelectFileTab1, 0),
        (on_select_file_tab_2, SelectFileTab2, 1),
        (on_select_file_tab_3, SelectFileTab3, 2),
        (on_select_file_tab_4, SelectFileTab4, 3),
        (on_select_file_tab_5, SelectFileTab5, 4),
        (on_select_file_tab_6, SelectFileTab6, 5),
        (on_select_file_tab_7, SelectFileTab7, 6),
        (on_select_file_tab_8, SelectFileTab8, 7),
        (on_select_file_tab_9, SelectFileTab9, 8),
    );
}

impl Drop for CodeWorkbenchView {
    fn drop(&mut self) {
        let _ = &self.root_path;
    }
}
