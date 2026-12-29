//! Retained [`SettingsView`]: the Settings page and its sections.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::{
    Icon, IconName, IndexPath, Sizable as _, ThemeStyled as _, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity, FocusHandle,
    Focusable as _, FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent, ListAlignment,
    ListState, ParentElement as _, PathPromptOptions, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, Window,
    div, list, px, relative,
};
use oxide_core::{
    AvailableShell, DEFAULT_SSH_UPLOAD_MAX_MB, GithubAccountStatus, InstallChannel,
    InstallLocation, LanguageServerConfig, LanguageTool, MAX_SSH_UPLOAD_MAX_MB,
    MIN_SSH_UPLOAD_MAX_MB, TerminalSettings, UpdateOperation,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::components::{
    ButtonKind, ClickHandler, PillKind, block, button, button_focus_handle, card, controls,
    error_text, group_title, keyed_focus_handle, label, note_text, pill, row, switch,
};
use oxide_ui::assets::LucideIcon;
use oxide_ui::bridge::{CoreGlobal, run_core};
use oxide_ui::preferences::{
    self, AUTO_SAVE_DELAY_OPTIONS, AutoIndentOption, AutoSaveOption,
    CURSOR_SURROUNDING_LINES_OPTIONS, CodeEditorSettings, CursorMovement, CursorMovementSetting,
    LINE_HEIGHT_OPTIONS, LineNumbersOption, MERGED_PR_LINGER_OPTIONS, MarkdownTablesOption,
    RenderWhitespaceOption, TAB_SIZE_OPTIONS, WordWrapOption, cursor_movement, footer_shown,
    set_cursor_movement, set_footer_shown,
};
use oxide_ui::shortcuts::{
    ParsedShortcut, SETTINGS_CONTEXT, SHORTCUT_RECORDER_CONTEXT, SHORTCUT_SPECS, SettingsTab,
    SettingsTabPrev, ShortcutActionId, ShortcutCategory, ShortcutScope, ShortcutsGlobal,
    format_shortcut, format_shortcut_parts,
};
use oxide_ui::theme::{
    Appearance, FontRole, OxidePalette, OxideTheme, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT,
    THEME_SYSTEM, apply_theme,
};
use oxide_ui::updates::{self, UpdatesGlobal};
use oxide_ui::widgets::loading::MaterialSpinner;

pub type SettingsCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Invoked with every Project once a rescan has indexed them.
pub type ProjectsChangedCallback = Rc<dyn Fn(Vec<oxide_core::ProjectSummary>, &mut App)>;

type SelectEntity = Entity<SelectState<SearchableVec<SelectOption>>>;
type SelectEv = SelectEvent<SearchableVec<SelectOption>>;

/// Widest a toggle's note may grow (60ch of the 12 px note font).
const TOGGLE_NOTE_WIDTH: f32 = 440.0;
/// Widest a section description may grow (75ch).
const SECTION_NOTE_WIDTH: f32 = 560.0;

const FONT_WEIGHTS: &[(u16, &str)] = &[
    (400, "Regular"),
    (500, "Medium"),
    (600, "Semibold"),
    (700, "Bold"),
];

/// Font sizes the Appearance rows offer (10 to 22 px).
const FONT_SIZES: std::ops::RangeInclusive<u16> = 10..=22;

const SYSTEM_UI_FONT: &str = if cfg!(target_os = "macos") {
    "SF Pro Text"
} else if cfg!(windows) {
    "Segoe UI"
} else {
    "Ubuntu"
};
const SYSTEM_MONO_FONT: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(windows) {
    "Consolas"
} else {
    "DejaVu Sans Mono"
};

fn resolved_system_font(role: FontRole, system_fonts: Option<&Vec<String>>) -> &'static str {
    if cfg!(target_os = "macos") || cfg!(windows) {
        return match role {
            FontRole::Ui | FontRole::Surfaces => SYSTEM_UI_FONT,
            FontRole::Code | FontRole::Terminal => SYSTEM_MONO_FONT,
        };
    }
    let candidates: &[&str] = match role {
        FontRole::Ui | FontRole::Surfaces => &[
            "Cantarell",
            "Adwaita Sans",
            "Noto Sans",
            "Ubuntu",
            "DejaVu Sans",
        ],
        FontRole::Code | FontRole::Terminal => &[
            "DejaVu Sans Mono",
            "Liberation Mono",
            "Noto Sans Mono",
            "Ubuntu Mono",
        ],
    };
    if let Some(installed) = system_fonts {
        for &candidate in candidates {
            if installed.iter().any(|f| f.eq_ignore_ascii_case(candidate)) {
                return candidate;
            }
        }
    }
    match role {
        FontRole::Ui | FontRole::Surfaces => SYSTEM_UI_FONT,
        FontRole::Code | FontRole::Terminal => SYSTEM_MONO_FONT,
    }
}

#[derive(Clone)]
struct SelectOption {
    label: SharedString,
    value: SharedString,
}

impl SelectOption {
    fn new(label: impl Into<SharedString>, value: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
        }
    }
}

impl SelectItem for SelectOption {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSectionId {
    Appearance,
    Projects,
    Terminal,
    Code,
    Session,
    Shortcuts,
    Github,
    Updates,
}

impl SettingsSectionId {
    pub const ALL: [Self; 8] = [
        Self::Appearance,
        Self::Projects,
        Self::Terminal,
        Self::Code,
        Self::Session,
        Self::Shortcuts,
        Self::Github,
        Self::Updates,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Projects => "Projects",
            Self::Terminal => "Terminal",
            Self::Code => "Code",
            Self::Session => "Session",
            Self::Shortcuts => "Shortcuts",
            Self::Github => "GitHub",
            Self::Updates => "Updates",
        }
    }

    pub fn description(self) -> Option<&'static str> {
        match self {
            Self::Appearance => Some("Changes apply right away."),
            Self::Projects => Some(
                "Folders Oxide scans for Git repositories. By default, your home folder is scanned while skipping system and cache directories.",
            ),
            Self::Terminal => Some(
                "Cursor movement applies right away. The other options apply to Terminals you open from now on.",
            ),
            Self::Code => Some("Editor options apply immediately to every open Code workspace."),
            Self::Session => None,
            Self::Shortcuts => Some(
                "Click a shortcut and press a new key combination. Bare Ctrl+letter keys stay reserved for the Terminal unless explicitly bound here.",
            ),
            Self::Github => Some("Issues and Pull request work through Git and the GitHub CLI."),
            Self::Updates => Some(
                "Oxide checks at launch and every few hours. A check that fails stays silent outside this page.",
            ),
        }
    }

    pub fn icon(self) -> LucideIcon {
        match self {
            Self::Appearance => LucideIcon::Palette,
            Self::Projects => LucideIcon::FolderGit2,
            Self::Terminal => LucideIcon::SquareTerminal,
            Self::Code => LucideIcon::Code,
            Self::Session => LucideIcon::RotateCcw,
            Self::Shortcuts => LucideIcon::Keyboard,
            Self::Github => LucideIcon::Github,
            Self::Updates => LucideIcon::Download,
        }
    }

    pub fn test_id(self) -> &'static str {
        match self {
            Self::Appearance => "settings-tab-appearance",
            Self::Projects => "settings-tab-projects",
            Self::Terminal => "settings-tab-terminal",
            Self::Code => "settings-tab-code",
            Self::Session => "settings-tab-session",
            Self::Shortcuts => "settings-tab-shortcuts",
            Self::Github => "settings-tab-github",
            Self::Updates => "settings-tab-updates",
        }
    }
}

/// The command that updates a Package install (deb via APT, rpm via DNF); `None` for in-app updates.
pub fn package_manager_command(channel: InstallChannel) -> Option<&'static str> {
    match channel {
        InstallChannel::Apt => Some("sudo apt update && sudo apt upgrade"),
        InstallChannel::Dnf => Some("sudo dnf upgrade"),
        InstallChannel::InApp | InstallChannel::Development => None,
    }
}

/// A CLI tool row of the GitHub section (a plain copy of Core's developer tool).
#[derive(Clone)]
struct ToolRow {
    id: String,
    name: String,
    installed: bool,
    path: Option<String>,
    can_install: bool,
    documentation: String,
}

struct FontRoleSelects {
    role: FontRole,
    family: SelectEntity,
    weight: SelectEntity,
    size: SelectEntity,
}

struct CodeSelects {
    tab_size: SelectEntity,
    word_wrap: SelectEntity,
    markdown_tables: SelectEntity,
    line_numbers: SelectEntity,
    render_whitespace: SelectEntity,
    auto_indent: SelectEntity,
    auto_save: SelectEntity,
    auto_save_delay_ms: SelectEntity,
    cursor_surrounding_lines: SelectEntity,
    line_height: SelectEntity,
}

struct CachedShortcutRow {
    id: ShortcutActionId,
    category: ShortcutCategory,
    index_in_cat: usize,
    flat_row_index: usize,
    is_first_in_card: bool,
    is_last_in_card: bool,
    label: &'static str,
    parts: Vec<SharedString>,
    is_custom: bool,
    duplicate_note: Option<SharedString>,
    terminal_conflict: bool,
}

enum ShortcutListItem {
    CategoryHeader(ShortcutCategory),
    Row(CachedShortcutRow),
}

#[derive(Default)]
struct ShortcutsCache {
    overrides: BTreeMap<ShortcutActionId, String>,
    query: String,
    items: Vec<ShortcutListItem>,
    flat_list_indices: Vec<usize>,
    flat_action_ids: Vec<ShortcutActionId>,
    focus_handles: HashMap<ShortcutActionId, FocusHandle>,
    valid: bool,
}

type ShortcutKey = (bool, bool, bool, bool, String);
type ShortcutEntryList = Vec<(ShortcutActionId, &'static str)>;

fn normalized_shortcut_key(parsed: &ParsedShortcut, is_mac: bool) -> ShortcutKey {
    let ctrl = parsed.ctrl || (!is_mac && parsed.mod_key);
    let platform = parsed.meta || (is_mac && parsed.mod_key);
    (
        ctrl,
        platform,
        parsed.alt,
        parsed.shift,
        parsed.gpui_key_name(),
    )
}

fn compute_shortcut_duplicates(
    shortcuts: &ShortcutsGlobal,
    is_mac: bool,
) -> HashMap<ShortcutActionId, SharedString> {
    let mut by_key: HashMap<ShortcutKey, ShortcutEntryList> = HashMap::new();
    let mut by_raw: HashMap<String, ShortcutEntryList> = HashMap::new();
    for spec in SHORTCUT_SPECS {
        let binding = shortcuts.binding(spec.id);
        if binding.is_empty() {
            continue;
        }
        if let Some(parsed) = ParsedShortcut::parse(binding) {
            by_key
                .entry(normalized_shortcut_key(&parsed, is_mac))
                .or_default()
                .push((spec.id, spec.label));
        } else {
            by_raw
                .entry(binding.to_ascii_lowercase())
                .or_default()
                .push((spec.id, spec.label));
        }
    }
    let mut out = HashMap::new();
    for spec in SHORTCUT_SPECS {
        let binding = shortcuts.binding(spec.id);
        if binding.is_empty() {
            continue;
        }
        let others: Vec<&str> = if let Some(parsed) = ParsedShortcut::parse(binding) {
            by_key
                .get(&normalized_shortcut_key(&parsed, is_mac))
                .into_iter()
                .flatten()
                .filter(|(other_id, _)| *other_id != spec.id)
                .map(|(_, label)| *label)
                .collect()
        } else {
            by_raw
                .get(&binding.to_ascii_lowercase())
                .into_iter()
                .flatten()
                .filter(|(other_id, _)| *other_id != spec.id)
                .map(|(_, label)| *label)
                .collect()
        };
        if !others.is_empty() {
            out.insert(
                spec.id,
                SharedString::from(format!("Also assigned to {}", others.join(", "))),
            );
        }
    }
    out
}

/// Settings page mounted in the centre pane.
pub struct SettingsView {
    active_section: SettingsSectionId,
    restore_session: bool,
    auto_open_pull_requests: bool,
    appearance_error: Option<String>,
    show_all_fonts: bool,
    system_fonts: Option<Vec<String>>,
    system_fonts_loading: bool,
    fonts_error: Option<String>,
    font_selects: [FontRoleSelects; 4],

    shells: Vec<AvailableShell>,
    terminal_settings: TerminalSettings,
    terminal_error: Option<String>,
    shell_select: SelectEntity,
    ssh_upload_max_mb_input: Entity<InputState>,
    merged_pr_linger_select: SelectEntity,

    project_scan_roots: Vec<String>,
    projects_loading: bool,
    projects_rescanning: bool,
    projects_status: Option<String>,
    projects_error: Option<String>,
    on_projects_changed: Option<ProjectsChangedCallback>,

    code_settings: CodeEditorSettings,
    code_selects: CodeSelects,
    language_tools: Vec<LanguageTool>,
    custom_lsp_language: Entity<InputState>,
    custom_lsp_path: Entity<InputState>,
    lsp_error: Option<String>,
    lsp_status: Option<String>,

    shortcut_search: Entity<InputState>,
    recording_shortcut: Option<ShortcutActionId>,
    shortcut_error: Option<String>,
    shortcuts_cache: ShortcutsCache,
    shortcuts_list_state: ListState,

    tools: Option<Vec<ToolRow>>,
    github_status: Option<GithubAccountStatus>,
    github_checking: bool,
    installing_tool: Option<String>,
    sign_in_copied: bool,
    github_error: Option<String>,
    copied_update_cmd: bool,
    _copy_reset_task: Option<Task<()>>,

    focus_handle: FocusHandle,
    content_focus_handle: FocusHandle,
    record_focus: FocusHandle,
    recording_return_focus: Option<FocusHandle>,
    theme_focus: [FocusHandle; 3],
    section_entry_focus: Option<FocusHandle>,
    on_close: SettingsCallback,
    on_code_settings_changed: SettingsCallback,
    _subscriptions: Vec<Subscription>,
}

/// The two fonts Oxide recommends for a role: its bundled font and the platform's system font.
fn recommended_fonts(
    role: FontRole,
    system_fonts: Option<&Vec<String>>,
) -> [(&'static str, &'static str); 2] {
    let sys = resolved_system_font(role, system_fonts);
    match role {
        FontRole::Ui | FontRole::Surfaces => [("Inter", "Inter"), ("System", sys)],
        FontRole::Code | FontRole::Terminal => [
            ("JetBrains Mono", "JetBrains Mono"),
            ("System monospace", sys),
        ],
    }
}

fn font_options(
    role: FontRole,
    current: &str,
    show_all: bool,
    system_fonts: Option<&Vec<String>>,
) -> Vec<SelectOption> {
    let mut options: Vec<SelectOption> = recommended_fonts(role, system_fonts)
        .into_iter()
        .map(|(label, family)| SelectOption::new(label, family))
        .collect();
    if show_all && let Some(system) = system_fonts {
        for name in system {
            if !options
                .iter()
                .any(|o| o.value.as_ref().eq_ignore_ascii_case(name))
            {
                options.push(SelectOption::new(name.clone(), name.clone()));
            }
        }
    }
    if !current.is_empty() && !options.iter().any(|o| o.value.as_ref() == current) {
        options.insert(
            0,
            SelectOption::new(current.to_string(), current.to_string()),
        );
    }
    options
}

fn weight_options() -> Vec<SelectOption> {
    FONT_WEIGHTS
        .iter()
        .map(|(w, label)| SelectOption::new(*label, w.to_string()))
        .collect()
}

fn size_options() -> Vec<SelectOption> {
    FONT_SIZES
        .map(|s| SelectOption::new(format!("{s} px"), s.to_string()))
        .collect()
}

/// The serde name of a unit enum (the value stored in the Select).
fn enum_value<T: Serialize>(value: &T) -> SharedString {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(|s| SharedString::from(s.to_string())))
        .unwrap_or_default()
}

fn enum_parse<T: DeserializeOwned>(value: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(value.to_string())).ok()
}

fn enum_options<T: Serialize + Copy>(items: &[(T, &'static str)]) -> Vec<SelectOption> {
    items
        .iter()
        .map(|(value, label)| SelectOption::new(*label, enum_value(value)))
        .collect()
}

const WORD_WRAP: &[(WordWrapOption, &str)] = &[
    (WordWrapOption::Off, "Off"),
    (WordWrapOption::On, "On"),
    (WordWrapOption::WordWrapColumn, "At column"),
    (WordWrapOption::Bounded, "Bounded"),
];
const MARKDOWN_TABLES: &[(MarkdownTablesOption, &str)] = &[
    (MarkdownTablesOption::Scroll, "Scroll"),
    (MarkdownTablesOption::Wrap, "Wrap"),
];
const LINE_NUMBERS: &[(LineNumbersOption, &str)] = &[
    (LineNumbersOption::On, "On"),
    (LineNumbersOption::Off, "Off"),
    (LineNumbersOption::Relative, "Relative"),
];
const WHITESPACE: &[(RenderWhitespaceOption, &str)] = &[
    (RenderWhitespaceOption::None, "None"),
    (RenderWhitespaceOption::Boundary, "Boundary"),
    (RenderWhitespaceOption::Selection, "Selection"),
    (RenderWhitespaceOption::Trailing, "Trailing"),
    (RenderWhitespaceOption::All, "All"),
];
const AUTO_INDENT: &[(AutoIndentOption, &str)] = &[
    (AutoIndentOption::None, "None"),
    (AutoIndentOption::Keep, "Keep"),
    (AutoIndentOption::Brackets, "Brackets"),
    (AutoIndentOption::Advanced, "Advanced"),
    (AutoIndentOption::Full, "Full"),
];

const AUTO_SAVE: &[(AutoSaveOption, &str)] = &[
    (AutoSaveOption::Off, "Off"),
    (AutoSaveOption::AfterDelay, "After delay"),
    (AutoSaveOption::OnFocusChange, "On focus change"),
];

fn auto_save_delay_options() -> Vec<SelectOption> {
    AUTO_SAVE_DELAY_OPTIONS
        .iter()
        .map(|&ms| SelectOption::new(format!("{ms} ms"), ms.to_string()))
        .collect()
}

fn cursor_surrounding_lines_options() -> Vec<SelectOption> {
    CURSOR_SURROUNDING_LINES_OPTIONS
        .iter()
        .map(|&n| SelectOption::new(format!("{n} lines"), n.to_string()))
        .collect()
}

fn tab_size_options() -> Vec<SelectOption> {
    TAB_SIZE_OPTIONS
        .iter()
        .map(|size| SelectOption::new(format!("{size} spaces"), size.to_string()))
        .collect()
}

fn line_height_options() -> Vec<SelectOption> {
    LINE_HEIGHT_OPTIONS
        .iter()
        .map(|height| {
            let text = if *height == 0.0 {
                "Default".to_string()
            } else {
                format!("{height:.1}×")
            };
            SelectOption::new(text, line_height_value(*height))
        })
        .collect()
}

fn line_height_value(height: f32) -> SharedString {
    SharedString::from(format!("{height:.1}"))
}

fn merged_pr_linger_options() -> Vec<SelectOption> {
    MERGED_PR_LINGER_OPTIONS
        .iter()
        .map(|&secs| {
            let label = if secs == 0 {
                "Immediately".to_string()
            } else {
                format!("{secs} seconds")
            };
            SelectOption::new(label, secs.to_string())
        })
        .collect()
}

fn new_select(
    options: Vec<SelectOption>,
    selected: &str,
    searchable: bool,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> SelectEntity {
    let index = options.iter().position(|o| o.value.as_ref() == selected);
    cx.new(|cx| {
        SelectState::new(
            SearchableVec::new(options),
            index.map(|i| IndexPath::default().row(i)),
            window,
            cx,
        )
        .searchable(searchable)
    })
}

/// Seconds since the Unix epoch as `2026-12-01 19:26 UTC`; Oxide has no local-time source yet.
fn format_utc(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    // Civil date from the day count (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3_600,
        rest % 3_600 / 60
    )
}

impl SettingsView {
    pub fn new(
        on_close: SettingsCallback,
        on_code_settings_changed: SettingsCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let storage = CoreGlobal::read(cx).storage.clone();
        let restore_session = preferences::restore_session(&storage);
        let auto_open_pull_requests = preferences::auto_open_pull_requests(&storage);
        let code_settings = preferences::code_editor(&storage);
        let appearance = OxideTheme::read(cx).appearance.clone();
        let update_model = UpdatesGlobal::read(cx).model.clone();

        let make_role_selects =
            |role: FontRole, window: &mut Window, cx: &mut Context<Self>| -> FontRoleSelects {
                let family = appearance.font_family(role).to_string();
                let style = appearance.font_style(role);
                FontRoleSelects {
                    role,
                    family: new_select(
                        font_options(role, &family, false, None),
                        &family,
                        true,
                        window,
                        cx,
                    ),
                    weight: new_select(
                        weight_options(),
                        &style.weight.to_string(),
                        false,
                        window,
                        cx,
                    ),
                    size: new_select(size_options(), &style.size.to_string(), false, window, cx),
                }
            };
        let font_selects = [
            make_role_selects(FontRole::Ui, window, cx),
            make_role_selects(FontRole::Code, window, cx),
            make_role_selects(FontRole::Terminal, window, cx),
            make_role_selects(FontRole::Surfaces, window, cx),
        ];

        let shell_select = new_select(Vec::new(), "", false, window, cx);
        let ssh_upload_max_mb_input = cx.new(|cx| {
            let mut input =
                InputState::new(window, cx).placeholder(DEFAULT_SSH_UPLOAD_MAX_MB.to_string());
            input.set_value(DEFAULT_SSH_UPLOAD_MAX_MB.to_string(), window, cx);
            input
        });
        let merged_pr_linger_select = new_select(
            merged_pr_linger_options(),
            &preferences::merged_pr_linger_secs(&storage).to_string(),
            false,
            window,
            cx,
        );

        let s = &code_settings;
        let code_selects = CodeSelects {
            tab_size: new_select(
                tab_size_options(),
                &s.tab_size.to_string(),
                false,
                window,
                cx,
            ),
            word_wrap: new_select(
                enum_options(WORD_WRAP),
                &enum_value(&s.word_wrap),
                false,
                window,
                cx,
            ),
            markdown_tables: new_select(
                enum_options(MARKDOWN_TABLES),
                &enum_value(&s.markdown_tables),
                false,
                window,
                cx,
            ),
            line_numbers: new_select(
                enum_options(LINE_NUMBERS),
                &enum_value(&s.line_numbers),
                false,
                window,
                cx,
            ),
            render_whitespace: new_select(
                enum_options(WHITESPACE),
                &enum_value(&s.render_whitespace),
                false,
                window,
                cx,
            ),
            auto_indent: new_select(
                enum_options(AUTO_INDENT),
                &enum_value(&s.auto_indent),
                false,
                window,
                cx,
            ),
            auto_save: new_select(
                enum_options(AUTO_SAVE),
                &enum_value(&s.auto_save),
                false,
                window,
                cx,
            ),
            auto_save_delay_ms: new_select(
                auto_save_delay_options(),
                &s.auto_save_delay_ms.to_string(),
                false,
                window,
                cx,
            ),
            cursor_surrounding_lines: new_select(
                cursor_surrounding_lines_options(),
                &s.cursor_surrounding_lines.to_string(),
                false,
                window,
                cx,
            ),
            line_height: new_select(
                line_height_options(),
                &line_height_value(s.line_height),
                false,
                window,
                cx,
            ),
        };

        let shortcut_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search shortcuts…"));
        let custom_lsp_language =
            cx.new(|cx| InputState::new(window, cx).placeholder("Language (e.g. go)"));
        let custom_lsp_path =
            cx.new(|cx| InputState::new(window, cx).placeholder("LSP server path or command"));
        let language_tools = CoreGlobal::read(cx).core.language_tools();

        let mut subscriptions = vec![
            cx.observe(&update_model, |_, _, cx| cx.notify()),
            cx.observe_global::<OxideTheme>(|_, cx| cx.notify()),
            cx.observe_global::<ShortcutsGlobal>(|_, cx| cx.notify()),
            cx.observe_global::<CursorMovementSetting>(|_, cx| cx.notify()),
            cx.observe(&shortcut_search, |_, _, cx| cx.notify()),
            window.observe_window_appearance(|_, cx| {
                let appearance = OxideTheme::read(cx).appearance.clone();
                if appearance.theme_name == THEME_SYSTEM {
                    apply_theme(appearance, cx);
                }
            }),
        ];

        for fs in &font_selects {
            let role = fs.role;
            subscriptions.push(cx.subscribe(&fs.family, move |this, _, ev: &SelectEv, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev {
                    let family = val.to_string();
                    this.update_appearance(
                        |a| match role {
                            FontRole::Ui => a.fonts.ui = family,
                            FontRole::Code => a.fonts.code = family,
                            FontRole::Terminal => a.fonts.terminal = family,
                            FontRole::Surfaces => a.fonts.surfaces = Some(family),
                        },
                        cx,
                    );
                }
            }));
            subscriptions.push(cx.subscribe(&fs.weight, move |this, _, ev: &SelectEv, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev
                    && let Ok(weight) = val.parse::<u16>()
                {
                    this.update_appearance(
                        |a| match role {
                            FontRole::Ui => a.typography.ui.weight = weight,
                            FontRole::Code => a.typography.code.weight = weight,
                            FontRole::Terminal => a.typography.terminal.weight = weight,
                            FontRole::Surfaces => {
                                let mut t = a.typography.surfaces.unwrap_or(a.typography.ui);
                                t.weight = weight;
                                a.typography.surfaces = Some(t);
                            }
                        },
                        cx,
                    );
                }
            }));
            subscriptions.push(cx.subscribe(&fs.size, move |this, _, ev: &SelectEv, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev
                    && let Ok(size) = val.parse::<u16>()
                {
                    this.update_appearance(
                        |a| match role {
                            FontRole::Ui => a.typography.ui.size = size,
                            FontRole::Code => a.typography.code.size = size,
                            FontRole::Terminal => a.typography.terminal.size = size,
                            FontRole::Surfaces => {
                                let mut t = a.typography.surfaces.unwrap_or(a.typography.ui);
                                t.size = size;
                                a.typography.surfaces = Some(t);
                            }
                        },
                        cx,
                    );
                }
            }));
        }

        subscriptions.push(cx.subscribe(&shell_select, |this, _, ev: &SelectEv, cx| {
            if let SelectEvent::Confirm(Some(val)) = ev
                && let Some(shell) = this.shells.iter().find(|s| s.label == val.as_ref())
            {
                let mut next = this.terminal_settings;
                next.shell = shell.kind;
                this.save_terminal_settings(next, cx);
            }
        }));

        subscriptions.push(
            cx.subscribe(&merged_pr_linger_select, |_, _, ev: &SelectEv, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev
                    && let Ok(secs) = val.parse::<u64>()
                {
                    let storage = CoreGlobal::read(cx).storage.clone();
                    preferences::set_merged_pr_linger_secs(&storage, secs);
                }
            }),
        );

        subscriptions.push(cx.subscribe_in(
            &code_selects.tab_size,
            window,
            |this, _, ev: &SelectEv, window, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev
                    && let Ok(size) = val.parse::<u16>()
                {
                    this.update_code_settings(|c| c.tab_size = size, window, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &code_selects.line_height,
            window,
            |this, _, ev: &SelectEv, window, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev
                    && let Ok(height) = val.parse::<f32>()
                {
                    this.update_code_settings(|c| c.line_height = height, window, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &ssh_upload_max_mb_input,
            |this, input, ev: &InputEvent, cx| {
                if matches!(
                    ev,
                    InputEvent::Change | InputEvent::PressEnter { .. } | InputEvent::Blur
                ) {
                    let raw = input.read(cx).value().to_string();
                    this.apply_ssh_upload_max_mb_input(&raw, cx);
                }
            },
        ));
        Self::bind_code_select::<WordWrapOption>(
            &mut subscriptions,
            &code_selects.word_wrap,
            window,
            cx,
            |c, v| c.word_wrap = v,
        );
        Self::bind_code_select::<MarkdownTablesOption>(
            &mut subscriptions,
            &code_selects.markdown_tables,
            window,
            cx,
            |c, v| c.markdown_tables = v,
        );
        Self::bind_code_select::<LineNumbersOption>(
            &mut subscriptions,
            &code_selects.line_numbers,
            window,
            cx,
            |c, v| c.line_numbers = v,
        );
        Self::bind_code_select::<RenderWhitespaceOption>(
            &mut subscriptions,
            &code_selects.render_whitespace,
            window,
            cx,
            |c, v| c.render_whitespace = v,
        );
        Self::bind_code_select::<AutoIndentOption>(
            &mut subscriptions,
            &code_selects.auto_indent,
            window,
            cx,
            |c, v| c.auto_indent = v,
        );
        Self::bind_code_select::<AutoSaveOption>(
            &mut subscriptions,
            &code_selects.auto_save,
            window,
            cx,
            |c, v| c.auto_save = v,
        );
        subscriptions.push(cx.subscribe_in(
            &code_selects.auto_save_delay_ms,
            window,
            |this, _, ev: &SelectEv, window, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev
                    && let Ok(ms) = val.parse::<u32>()
                {
                    this.update_code_settings(|c| c.auto_save_delay_ms = ms, window, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &code_selects.cursor_surrounding_lines,
            window,
            |this, _, ev: &SelectEv, window, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev
                    && let Ok(lines) = val.parse::<u16>()
                {
                    this.update_code_settings(|c| c.cursor_surrounding_lines = lines, window, cx);
                }
            },
        ));

        Self {
            active_section: SettingsSectionId::Appearance,
            restore_session,
            auto_open_pull_requests,
            appearance_error: None,
            show_all_fonts: false,
            system_fonts: None,
            system_fonts_loading: false,
            fonts_error: None,
            font_selects,
            shells: Vec::new(),
            terminal_settings: TerminalSettings::default(),
            terminal_error: None,
            shell_select,
            ssh_upload_max_mb_input,
            merged_pr_linger_select,
            project_scan_roots: Vec::new(),
            projects_loading: false,
            projects_rescanning: false,
            projects_status: None,
            projects_error: None,
            on_projects_changed: None,
            code_settings,
            code_selects,
            language_tools,
            custom_lsp_language,
            custom_lsp_path,
            lsp_error: None,
            lsp_status: None,
            shortcut_search,
            recording_shortcut: None,
            shortcut_error: None,
            shortcuts_cache: ShortcutsCache::default(),
            shortcuts_list_state: ListState::new(0, ListAlignment::Top, px(240.0)),
            tools: None,
            github_status: None,
            github_checking: false,
            installing_tool: None,
            sign_in_copied: false,
            github_error: None,
            copied_update_cmd: false,
            _copy_reset_task: None,
            focus_handle: cx.focus_handle(),
            record_focus: cx.focus_handle(),
            recording_return_focus: None,
            theme_focus: [
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
            ],
            section_entry_focus: None,
            content_focus_handle: cx.focus_handle().tab_stop(false),
            on_close,
            on_code_settings_changed,
            _subscriptions: subscriptions,
        }
    }

    /// Registers a listener invoked with every Project after a rescan indexes them.
    pub fn set_on_projects_changed(&mut self, callback: ProjectsChangedCallback) {
        self.on_projects_changed = Some(callback);
    }

    fn bind_code_select<T: DeserializeOwned + 'static>(
        subscriptions: &mut Vec<Subscription>,
        select: &SelectEntity,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: fn(&mut CodeEditorSettings, T),
    ) {
        subscriptions.push(cx.subscribe_in(
            select,
            window,
            move |this, _, ev: &SelectEv, window, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev
                    && let Some(parsed) = enum_parse::<T>(val.as_ref())
                {
                    this.update_code_settings(|c| apply(c, parsed), window, cx);
                }
            },
        ));
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    fn step_section(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let all = SettingsSectionId::ALL;
        let current = all
            .iter()
            .position(|&s| s == self.active_section)
            .unwrap_or(0) as isize;
        let next = (current + delta).clamp(0, all.len() as isize - 1) as usize;
        if all[next] != self.active_section {
            self.select_section(all[next], window, cx);
        }
    }

    fn focus_section_content(&self, window: &mut Window, cx: &mut App) {
        if let Some(handle) = &self.section_entry_focus {
            handle.focus(window, cx);
        } else {
            self.content_focus_handle.focus(window, cx);
            window.focus_next(cx);
        }
    }

    fn any_input_focused(&self, window: &Window, cx: &App) -> bool {
        [
            &self.ssh_upload_max_mb_input,
            &self.custom_lsp_language,
            &self.custom_lsp_path,
            &self.shortcut_search,
        ]
        .into_iter()
        .any(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    pub fn select_section(
        &mut self,
        section: SettingsSectionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_section = section;
        self.recording_shortcut = None;
        self.shortcut_error = None;
        match section {
            SettingsSectionId::Projects => self.load_project_scan_roots(cx),
            SettingsSectionId::Terminal => self.load_terminal_settings(window, cx),
            SettingsSectionId::Code => self.load_language_tools(cx),
            SettingsSectionId::Github => self.load_github(cx),
            _ => {}
        }
        cx.notify();
    }

    fn sync_font_selects(&self, window: &mut Window, cx: &mut App) {
        let appearance = OxideTheme::read(cx).appearance.clone();
        for fs in &self.font_selects {
            let family = appearance.font_family(fs.role).to_string();
            let style = appearance.font_style(fs.role);
            let options = font_options(
                fs.role,
                &family,
                self.show_all_fonts,
                self.system_fonts.as_ref(),
            );
            let index = options.iter().position(|o| o.value.as_ref() == family);
            fs.family.update(cx, |s, cx| {
                s.set_items(SearchableVec::new(options), window, cx);
                s.set_selected_index(index.map(|i| IndexPath::default().row(i)), window, cx);
            });
            fs.weight.update(cx, |s, cx| {
                s.set_selected_value(&SharedString::from(style.weight.to_string()), window, cx);
            });
            fs.size.update(cx, |s, cx| {
                s.set_selected_value(&SharedString::from(style.size.to_string()), window, cx);
            });
        }
    }

    fn load_system_fonts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.system_fonts_loading {
            return;
        }
        self.system_fonts_loading = true;
        self.fonts_error = None;
        cx.notify();
        let window_handle = window.window_handle();
        run_core(
            cx,
            |_| oxide_core::system_fonts(),
            move |this, fonts, cx| {
                this.system_fonts_loading = false;
                if fonts.is_empty() {
                    this.system_fonts = None;
                    this.fonts_error = Some("No additional system fonts were found.".to_string());
                } else {
                    this.system_fonts = Some(fonts);
                }
                let _updated = window_handle.update(cx, |_, window, cx| {
                    this.sync_font_selects(window, cx);
                });
                cx.notify();
            },
        )
        .detach();
    }

    fn load_project_scan_roots(&mut self, cx: &mut Context<Self>) {
        if !cx.has_global::<CoreGlobal>() {
            return;
        }
        self.projects_loading = true;
        self.projects_error = None;
        run_core(
            cx,
            |core| core.project_scan_roots(),
            |this, result, cx| {
                this.projects_loading = false;
                match result {
                    Ok(roots) => this.project_scan_roots = roots,
                    Err(err) => this.projects_error = Some(err.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn save_project_scan_roots(&mut self, next: Vec<String>, rescan: bool, cx: &mut Context<Self>) {
        if !cx.has_global::<CoreGlobal>() {
            return;
        }
        self.projects_error = None;
        self.projects_status = None;
        if rescan {
            self.projects_rescanning = true;
        }
        run_core(
            cx,
            move |core| {
                let saved = core.set_project_scan_roots(next)?;
                let rescanned = if rescan {
                    Some(core.rescan_projects()?)
                } else {
                    None
                };
                Ok::<_, oxide_core::Error>((saved, rescanned))
            },
            |this, result, cx| {
                this.projects_rescanning = false;
                match result {
                    Ok::<_, oxide_core::Error>((saved, rescanned)) => {
                        this.project_scan_roots = saved;
                        if let Some(projects) = rescanned {
                            this.projects_status =
                                Some(format!("{} Projects indexed.", projects.len()));
                            if let Some(on_projects_changed) = &this.on_projects_changed {
                                on_projects_changed(projects, cx);
                            }
                        }
                    }
                    Err(err) => this.projects_error = Some(err.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
        cx.notify();
    }

    fn rescan_projects_now(&mut self, cx: &mut Context<Self>) {
        if !cx.has_global::<CoreGlobal>() || self.projects_rescanning {
            return;
        }
        self.projects_rescanning = true;
        self.projects_error = None;
        self.projects_status = None;
        run_core(
            cx,
            |core| core.rescan_projects(),
            |this, result, cx| {
                this.projects_rescanning = false;
                match result {
                    Ok(projects) => {
                        this.projects_status =
                            Some(format!("{} Projects indexed.", projects.len()));
                        if let Some(on_projects_changed) = &this.on_projects_changed {
                            on_projects_changed(projects, cx);
                        }
                    }
                    Err(err) => this.projects_error = Some(err.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
        cx.notify();
    }

    fn reset_project_scan_roots(&mut self, cx: &mut Context<Self>) {
        if !cx.has_global::<CoreGlobal>() {
            return;
        }
        let defaults = cx.global::<CoreGlobal>().core.default_project_scan_roots();
        self.save_project_scan_roots(defaults, true, cx);
    }

    fn pick_scan_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select a folder to scan for Git repositories".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let path_str = path.to_string_lossy().into_owned();
            let _updated = this.update(cx, |this, cx| {
                let mut next = this.project_scan_roots.clone();
                if !next.contains(&path_str) {
                    next.push(path_str);
                }
                this.save_project_scan_roots(next, true, cx);
            });
        })
        .detach();
    }

    fn load_terminal_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let window_handle = window.window_handle();
        run_core(
            cx,
            |core| (core.available_shells(), core.terminal_settings()),
            move |this, (shells, settings), cx| {
                this.shells = shells.clone();
                match settings {
                    Ok(settings) => {
                        this.terminal_settings = settings;
                        this.terminal_error = None;
                    }
                    Err(err) => this.terminal_error = Some(err.to_string()),
                }
                let options: Vec<SelectOption> = shells
                    .iter()
                    .map(|sh| SelectOption::new(sh.label.clone(), sh.label.clone()))
                    .collect();
                let index = shells
                    .iter()
                    .position(|sh| sh.kind == this.terminal_settings.shell);
                let _updated = window_handle.update(cx, |_, window, cx| {
                    this.shell_select.update(cx, |select, cx| {
                        select.set_items(SearchableVec::new(options), window, cx);
                        select.set_selected_index(
                            index.map(|i| IndexPath::default().row(i)),
                            window,
                            cx,
                        );
                    });
                    this.ssh_upload_max_mb_input.update(cx, |input, cx| {
                        input.set_value(
                            this.terminal_settings.ssh_upload_max_mb.to_string(),
                            window,
                            cx,
                        );
                    });
                });
                cx.notify();
            },
        )
        .detach();
    }

    fn apply_ssh_upload_max_mb_input(&mut self, raw: &str, cx: &mut Context<Self>) {
        let trimmed = raw.trim();
        let Ok(value) = trimmed.parse::<u32>() else {
            self.terminal_error = Some(format!(
                "SSH upload limit must be a whole number between {MIN_SSH_UPLOAD_MAX_MB} and {MAX_SSH_UPLOAD_MAX_MB} MiB."
            ));
            cx.notify();
            return;
        };
        if !(MIN_SSH_UPLOAD_MAX_MB..=MAX_SSH_UPLOAD_MAX_MB).contains(&value) {
            self.terminal_error = Some(format!(
                "SSH upload limit must be between {MIN_SSH_UPLOAD_MAX_MB} and {MAX_SSH_UPLOAD_MAX_MB} MiB."
            ));
            cx.notify();
            return;
        }
        self.terminal_error = None;
        if value == self.terminal_settings.ssh_upload_max_mb {
            cx.notify();
            return;
        }
        let mut next = self.terminal_settings;
        next.ssh_upload_max_mb = value;
        self.save_terminal_settings(next, cx);
    }

    fn save_terminal_settings(&mut self, next: TerminalSettings, cx: &mut Context<Self>) {
        self.terminal_error = None;
        run_core(
            cx,
            move |core| core.set_terminal_settings(next),
            |this, res, cx| {
                match res {
                    Ok(settings) => this.terminal_settings = settings,
                    Err(err) => this.terminal_error = Some(err.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn load_github(&mut self, cx: &mut Context<Self>) {
        if self.github_checking {
            return;
        }
        self.github_checking = true;
        self.github_error = None;
        cx.notify();
        run_core(
            cx,
            |core| {
                let tools: Vec<ToolRow> = oxide_core::desktop_tools::developer_tools()
                    .into_iter()
                    .map(|tool| ToolRow {
                        id: tool.id,
                        name: tool.name,
                        installed: tool.installed,
                        path: tool.path,
                        can_install: tool.can_install,
                        documentation: tool.documentation,
                    })
                    .collect();
                (tools, core.github_account_status())
            },
            |this, (tools, status), cx| {
                this.github_checking = false;
                this.tools = Some(tools);
                this.github_status = Some(status);
                cx.notify();
            },
        )
        .detach();
    }

    fn install_tool(&mut self, id: String, cx: &mut Context<Self>) {
        if self.installing_tool.is_some() {
            return;
        }
        self.installing_tool = Some(id.clone());
        self.github_error = None;
        cx.notify();
        run_core(
            cx,
            move |_| oxide_core::desktop_tools::install_developer_tool(&id),
            |this, res, cx| {
                this.installing_tool = None;
                if let Err(err) = res {
                    this.github_error = Some(err.to_string());
                }
                this.github_checking = false;
                this.load_github(cx);
            },
        )
        .detach();
    }

    fn open_guide(&mut self, url: String, cx: &mut Context<Self>) {
        run_core(
            cx,
            move |core| core.open_link(&url),
            |this, res, cx| {
                if let Err(err) = res {
                    this.github_error = Some(err.to_string());
                    cx.notify();
                }
            },
        )
        .detach();
    }

    fn update_appearance(&mut self, mutate: impl FnOnce(&mut Appearance), cx: &mut Context<Self>) {
        let storage = CoreGlobal::read(cx).storage.clone();
        let mut next = OxideTheme::read(cx).appearance.clone();
        mutate(&mut next);
        match preferences::set_appearance(&storage, &next) {
            Ok(()) => {
                self.appearance_error = None;
                apply_theme(next, cx);
            }
            Err(err) => {
                self.appearance_error = Some(err.to_string());
                cx.notify();
            }
        }
    }

    fn update_code_settings(
        &mut self,
        mutate: impl FnOnce(&mut CodeEditorSettings),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let storage = CoreGlobal::read(cx).storage.clone();
        let mut next = self.code_settings.clone();
        mutate(&mut next);
        self.code_settings = preferences::set_code_editor(&storage, &next);
        (self.on_code_settings_changed)(window, cx);
        cx.notify();
    }

    fn sync_code_selects(&self, window: &mut Window, cx: &mut Context<Self>) {
        let s = &self.code_settings;
        let sel = &self.code_selects;
        let set = |select: &SelectEntity,
                   value: SharedString,
                   window: &mut Window,
                   cx: &mut Context<Self>| {
            select.update(cx, |select, cx| {
                select.set_selected_value(&value, window, cx)
            });
        };
        set(&sel.tab_size, s.tab_size.to_string().into(), window, cx);
        set(&sel.word_wrap, enum_value(&s.word_wrap), window, cx);
        set(
            &sel.markdown_tables,
            enum_value(&s.markdown_tables),
            window,
            cx,
        );
        set(&sel.line_numbers, enum_value(&s.line_numbers), window, cx);
        set(
            &sel.render_whitespace,
            enum_value(&s.render_whitespace),
            window,
            cx,
        );
        set(&sel.auto_indent, enum_value(&s.auto_indent), window, cx);
        set(&sel.auto_save, enum_value(&s.auto_save), window, cx);
        set(
            &sel.auto_save_delay_ms,
            s.auto_save_delay_ms.to_string().into(),
            window,
            cx,
        );
        set(
            &sel.cursor_surrounding_lines,
            s.cursor_surrounding_lines.to_string().into(),
            window,
            cx,
        );
        set(
            &sel.line_height,
            line_height_value(s.line_height),
            window,
            cx,
        );
    }

    fn finish_shortcut_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recording_shortcut = None;
        self.shortcut_error = None;
        if let Some(return_focus) = self.recording_return_focus.take() {
            return_focus.focus(window, cx);
        }
        cx.notify();
    }

    fn capture_shortcut_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target_id) = self.recording_shortcut else {
            return;
        };
        let key = ev.keystroke.key.as_str();
        let no_mods = !ev.keystroke.modifiers.control
            && !ev.keystroke.modifiers.platform
            && !ev.keystroke.modifiers.alt
            && !ev.keystroke.modifiers.shift;
        if key == "escape" && no_mods {
            self.finish_shortcut_recording(window, cx);
            return;
        }
        if (key == "backspace" || key == "delete") && no_mods {
            let mut overrides = cx.global::<ShortcutsGlobal>().overrides.clone();
            overrides.insert(target_id, String::new());
            let storage = CoreGlobal::read(cx).storage.clone();
            ShortcutsGlobal::save_and_apply(overrides, &storage, cx);
            self.finish_shortcut_recording(window, cx);
            return;
        }
        if matches!(
            key,
            "control" | "shift" | "alt" | "platform" | "super" | "meta"
        ) {
            return;
        }
        let m = &ev.keystroke.modifiers;
        let is_mac = cfg!(target_os = "macos");
        let mut parts = Vec::new();
        if is_mac {
            if m.platform {
                parts.push("Mod".to_string());
            }
            if m.control {
                parts.push("Ctrl".to_string());
            }
        } else {
            if m.control {
                parts.push("Mod".to_string());
            }
            if m.platform {
                parts.push("Meta".to_string());
            }
        }
        if m.alt {
            parts.push("Alt".to_string());
        }
        if m.shift {
            parts.push("Shift".to_string());
        }
        parts.push(if key.len() == 1 {
            key.to_ascii_uppercase()
        } else {
            key.to_string()
        });
        let candidate = parts.join("+");

        let shortcuts = cx.global::<ShortcutsGlobal>().clone();
        let candidate_parsed = ParsedShortcut::parse(&candidate);
        if let Some((other_id, _)) = shortcuts.resolved.iter().find(|(id, b)| {
            **id != target_id
                && (b.eq_ignore_ascii_case(&candidate)
                    || candidate_parsed.as_ref().is_some_and(|cp| {
                        ParsedShortcut::parse(b).is_some_and(|op| cp.same_on_os(&op, is_mac))
                    }))
        }) {
            let other_label = SHORTCUT_SPECS
                .iter()
                .find(|s| s.id == *other_id)
                .map(|s| s.label)
                .unwrap_or("another action");
            let formatted = format_shortcut(&candidate, is_mac);
            self.shortcut_error = Some(format!("{formatted} is already bound to {other_label}."));
            cx.notify();
            return;
        }

        let mut overrides = shortcuts.overrides;
        overrides.insert(target_id, candidate);
        let storage = CoreGlobal::read(cx).storage.clone();
        ShortcutsGlobal::save_and_apply(overrides, &storage, cx);
        self.finish_shortcut_recording(window, cx);
    }
}

fn select_box(select: &SelectEntity, width: f32) -> AnyElement {
    div()
        .w(px(width))
        .flex_none()
        .child(Select::new(select))
        .into_any_element()
}

fn kbd(p: OxidePalette, text: impl Into<SharedString>) -> AnyElement {
    Kbd::label(text)
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(22.0))
        .h(px(22.0))
        .px(px(6.0))
        .py_0()
        .rounded(px(5.0))
        .border_1()
        .border_color(p.element_border)
        .bg(p.elevated)
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.text_bright)
        .into_any_element()
}

impl SettingsView {
    fn click(
        cx: &mut Context<Self>,
        handler: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> ClickHandler {
        Box::new(cx.listener(move |this, _: &ClickEvent, window, cx| {
            handler(this, window, cx);
        }))
    }

    fn toggle(
        cx: &mut Context<Self>,
        handler: impl Fn(&mut Self, bool, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl Fn(bool, &mut Window, &mut App) + 'static {
        let listener = cx.listener(move |this, value: &bool, window, cx| {
            handler(this, *value, window, cx);
        });
        move |value, window, app| listener(&value, window, app)
    }

    fn select_row(
        p: OxidePalette,
        title: &'static str,
        note: Option<&'static str>,
        select: &SelectEntity,
        width: f32,
    ) -> AnyElement {
        row(
            label(p, title, note.map(SharedString::from), SECTION_NOTE_WIDTH),
            controls().child(select_box(select, width)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn code_toggle(
        p: OxidePalette,
        id: &'static str,
        title: &'static str,
        note: Option<&'static str>,
        checked: bool,
        set: fn(&mut CodeEditorSettings, bool),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let on_toggle = Self::toggle(cx, move |this, value, window, cx| {
            this.update_code_settings(|c| set(c, value), window, cx);
        });
        row(
            label(p, title, note.map(SharedString::from), TOGGLE_NOTE_WIDTH),
            controls().child(switch(p, id, checked, on_toggle)),
        )
    }

    /// The preview of a theme card: its editor colours, or half dark and half light for System.
    fn swatch(mode: Option<bool>) -> AnyElement {
        let mono = SharedString::from(oxide_ui::theme::DEFAULT_MONO_FONT);
        let aa = |color| {
            div()
                .flex_1()
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .font_family(mono.clone())
                .text_color(color)
                .child("Aa")
        };
        let dots = |pal: &OxidePalette| {
            h_flex()
                .gap(px(4.0))
                .child(div().size(px(10.0)).rounded_full().bg(pal.terminal_ansi[4]))
                .child(div().size(px(10.0)).rounded_full().bg(pal.terminal_ansi[2]))
        };
        let frame = h_flex()
            .h(px(58.0))
            .overflow_hidden()
            .rounded(px(6.0))
            .border_1()
            .border_color(gpui_kit::hsla(0.0, 0.0, 0.5, 0.3));
        match mode {
            Some(dark) => {
                let pal = if dark {
                    OxidePalette::dark()
                } else {
                    OxidePalette::light()
                };
                frame
                    .p(px(8.0))
                    .items_end()
                    .bg(pal.editor_bg)
                    .child(aa(pal.editor_fg))
                    .child(dots(&pal))
                    .into_any_element()
            }
            None => {
                let (dark, light) = (OxidePalette::dark(), OxidePalette::light());
                frame
                    .child(
                        h_flex()
                            .flex_1()
                            .h_full()
                            .p(px(8.0))
                            .items_end()
                            .rounded_l(px(5.0))
                            .bg(dark.editor_bg)
                            .child(aa(dark.editor_fg)),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .h_full()
                            .p(px(8.0))
                            .items_end()
                            .justify_end()
                            .rounded_r(px(5.0))
                            .bg(light.editor_bg)
                            .child(dots(&light)),
                    )
                    .into_any_element()
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn theme_choice(
        &self,
        p: OxidePalette,
        index: usize,
        id: &'static str,
        name: &'static str,
        mode: Option<bool>,
        selected: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme_name = name.to_string();
        let focus = &self.theme_focus[index];
        let focused = focus.is_focused(window);
        div()
            .id(id)
            .test_support()
            .track_focus(focus)
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .px(px(if selected { 5.0 } else { 6.0 }))
            .pt(px(if selected { 5.0 } else { 6.0 }))
            .pb(px(if selected { 7.0 } else { 8.0 }))
            .rounded(px(10.0))
            .when(selected, |el| el.border_2().border_color(p.text_accent))
            .when(!selected, |el| {
                el.border_1()
                    .border_color(p.border)
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.elevated).border_color(p.element_border))
                    .active(move |s| s.bg(p.element_active).border_color(p.element_border))
            })
            .when(focused, |el| el.focus_ring_style(window, cx))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                let no_mods = !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.platform
                    && !ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.shift;
                if !no_mods {
                    return;
                }
                match ev.keystroke.key.as_str() {
                    "enter" | "space" => {
                        let name = name.to_string();
                        this.update_appearance(move |a| a.theme_name = name, cx);
                        cx.stop_propagation();
                    }
                    "right" => {
                        if index + 1 < this.theme_focus.len() {
                            this.theme_focus[index + 1].focus(window, cx);
                        }
                        cx.stop_propagation();
                    }
                    "left" => {
                        if index > 0 {
                            this.theme_focus[index - 1].focus(window, cx);
                        } else {
                            this.focus_handle.focus(window, cx);
                        }
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                let name = theme_name.clone();
                this.update_appearance(move |a| a.theme_name = name, cx);
            }))
            .child(Self::swatch(mode))
            .child(
                h_flex()
                    .px(px(2.0))
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(name),
                    )
                    .when(selected, |el| {
                        el.child(
                            Icon::new(IconName::Check)
                                .size_3()
                                .text_color(p.text_accent),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_appearance(
        &mut self,
        p: OxidePalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.section_entry_focus = Some(self.theme_focus[0].clone());
        let appearance = OxideTheme::read(cx).appearance.clone();
        let is_default = appearance == Appearance::default() && footer_shown(cx);
        let current = appearance.theme_name.as_str();

        let theme_row = block(
            v_flex()
                .gap(px(12.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child("Theme"),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(12.0))
                        .child(self.theme_choice(
                            p,
                            0,
                            "theme-system",
                            THEME_SYSTEM,
                            None,
                            current == THEME_SYSTEM,
                            window,
                            cx,
                        ))
                        .child(self.theme_choice(
                            p,
                            1,
                            "theme-oxide-dark",
                            THEME_OXIDE_DARK,
                            Some(true),
                            current == THEME_OXIDE_DARK,
                            window,
                            cx,
                        ))
                        .child(self.theme_choice(
                            p,
                            2,
                            "theme-oxide-light",
                            THEME_OXIDE_LIGHT,
                            Some(false),
                            current == THEME_OXIDE_LIGHT,
                            window,
                            cx,
                        )),
                ),
        );

        let fonts_row = row(
            label(
                p,
                "Show all system fonts",
                Some("Reveal every font installed on your system alongside Oxide’s recommended fonts.".into()),
                TOGGLE_NOTE_WIDTH,
            ),
            controls()
                .when(self.system_fonts_loading, |el| {
                    el.child(
                        MaterialSpinner::new("settings-fonts-spinner")
                            .xsmall()
                            .color(p.text_muted),
                    )
                    .child(note_text(p, "Loading fonts…", 200.0))
                })
                .when(self.show_all_fonts && self.fonts_error.is_some(), |el| {
                    el.child(note_text(p, self.fonts_error.clone().unwrap_or_default(), 260.0))
                        .child(button(
                            p,
                            "fonts-retry",
                            "Retry",
                            ButtonKind::Normal,
                            self.system_fonts_loading,
                            Self::click(cx, |this, window, cx| this.load_system_fonts(window, cx)),
                            window,
                            cx,
                        ))
                })
                .child(switch(
                    p,
                    "show-all-system-fonts",
                    self.show_all_fonts,
                    Self::toggle(cx, |this, value, window, cx| {
                        this.show_all_fonts = value;
                        if value && this.system_fonts.is_none() {
                            this.load_system_fonts(window, cx);
                        } else {
                            this.sync_font_selects(window, cx);
                            cx.notify();
                        }
                    }),
                )),
        );

        let roles: [(&str, &str, usize, FontRole); 4] = [
            ("Interface", "Projects, tabs and buttons", 0, FontRole::Ui),
            ("Code editor", "const answer = 42;", 1, FontRole::Code),
            ("Terminal", "~/project $ git status", 2, FontRole::Terminal),
            (
                "Issues & Pull requests",
                "Reviewing #544 · ready for merge",
                3,
                FontRole::Surfaces,
            ),
        ];
        let footer_row = row(
            label(
                p,
                "Show footer",
                Some(
                    "The thin bar along the bottom of the window, with the memory used by Oxide and everything running in it."
                        .into(),
                ),
                TOGGLE_NOTE_WIDTH,
            ),
            switch(
                p,
                "settings-show-footer-switch",
                footer_shown(cx),
                Self::toggle(cx, |_, shown, _, cx| {
                    set_footer_shown(shown, cx);
                    cx.notify();
                }),
            ),
        );

        let mut rows = vec![theme_row, fonts_row];
        for (title, sample, index, role) in roles {
            let selects = &self.font_selects[index];
            let family = appearance.font_family(role).to_string();
            let style = appearance.font_style(role);
            rows.push(row(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(f32::from(style.size)))
                            .line_height(relative(1.4))
                            .font_family(SharedString::from(family))
                            .font_weight(OxidePalette::font_weight_from_u16(style.weight))
                            .text_color(p.text_muted)
                            .truncate()
                            .child(sample),
                    ),
                controls()
                    .child(select_box(&selects.family, 148.0))
                    .child(select_box(&selects.weight, 104.0))
                    .child(select_box(&selects.size, 80.0)),
            ));
        }
        rows.push(footer_row);
        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_end()
            .gap(px(16.0))
            .when_some(self.appearance_error.clone(), |el, err| {
                el.child(div().flex_1().child(error_text(p, err)))
            })
            .child(button(
                p,
                "appearance-restore-defaults-btn",
                "Restore defaults",
                ButtonKind::Normal,
                is_default,
                Self::click(cx, |this, window, cx| {
                    this.update_appearance(|a| *a = Appearance::default(), cx);
                    set_footer_shown(true, cx);
                    this.sync_font_selects(window, cx);
                }),
                window,
                cx,
            ));
        div()
            .id("appearance-restore-defaults")
            .test_support()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(card(p, rows))
            .child(footer)
            .into_any_element()
    }

    fn render_projects(
        &mut self,
        p: OxidePalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.section_entry_focus = Some(if self.project_scan_roots.is_empty() {
            button_focus_handle("settings-add-scan-root", window, cx)
        } else {
            button_focus_handle(("settings-remove-scan-root", 0usize), window, cx)
        });
        let mut rows: Vec<AnyElement> = Vec::new();
        if self.projects_loading && self.project_scan_roots.is_empty() {
            rows.push(block(note_text(
                p,
                "Loading project scan folders…",
                SECTION_NOTE_WIDTH,
            )));
        } else if self.project_scan_roots.is_empty() {
            rows.push(block(note_text(
                p,
                "No scan folders configured. Add a folder to discover Git repositories automatically.",
                SECTION_NOTE_WIDTH,
            )));
        } else {
            for (ix, root) in self.project_scan_roots.iter().enumerate() {
                let root_to_remove = root.clone();
                rows.push(row(
                    h_flex()
                        .items_center()
                        .gap(px(8.0))
                        .min_w_0()
                        .child(
                            Icon::new(LucideIcon::Folder)
                                .size(px(14.0))
                                .flex_shrink_0()
                                .text_color(p.text_muted),
                        )
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(p.text)
                                .truncate()
                                .child(root.clone()),
                        ),
                    controls().child(button(
                        p,
                        ("settings-remove-scan-root", ix),
                        "Remove",
                        ButtonKind::Normal,
                        false,
                        Box::new(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let next = this
                                .project_scan_roots
                                .iter()
                                .filter(|r| *r != &root_to_remove)
                                .cloned()
                                .collect();
                            this.save_project_scan_roots(next, false, cx);
                        })),
                        window,
                        cx,
                    )),
                ));
            }
        }

        let rescan_label = if self.projects_rescanning {
            "Scanning…"
        } else {
            "Rescan now"
        };
        rows.push(row(
            label(
                p,
                "Discovery folders",
                Some(
                    "Add folders outside your home directory (e.g. another drive) or rescan now."
                        .into(),
                ),
                SECTION_NOTE_WIDTH,
            ),
            controls()
                .child(button(
                    p,
                    "settings-add-scan-root",
                    "Add Folder…",
                    ButtonKind::Primary,
                    false,
                    Box::new(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.pick_scan_root(window, cx);
                    })),
                    window,
                    cx,
                ))
                .child(button(
                    p,
                    "settings-rescan-projects",
                    rescan_label,
                    ButtonKind::Normal,
                    self.projects_rescanning,
                    Box::new(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.rescan_projects_now(cx);
                    })),
                    window,
                    cx,
                ))
                .child(button(
                    p,
                    "settings-reset-scan-roots",
                    "Reset to default",
                    ButtonKind::Normal,
                    false,
                    Box::new(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.reset_project_scan_roots(cx);
                    })),
                    window,
                    cx,
                )),
        ));

        if let Some(status) = self.projects_status.clone() {
            rows.push(block(note_text(p, status, SECTION_NOTE_WIDTH)));
        }
        if let Some(err) = self.projects_error.clone() {
            rows.push(block(error_text(p, err)));
        }
        card(p, rows)
    }

    fn render_terminal(&mut self, p: OxidePalette, cx: &mut Context<Self>) -> AnyElement {
        self.section_entry_focus = Some(self.shell_select.read(cx).focus_handle(cx));
        let current = self.terminal_settings;
        let mut rows = vec![
            row(
                label(
                    p,
                    "Shell",
                    Some("Choose the interactive shell Oxide launches for new Terminals.".into()),
                    SECTION_NOTE_WIDTH,
                ),
                controls().child(
                    div().w(px(168.0)).flex_none().child(
                        Select::new(&self.shell_select)
                            .placeholder("System default"),
                    ),
                ),
            ),
            row(
                label(
                    p,
                    "Load user configuration",
                    Some(
                        "Sources your shell’s profile and rc files at startup. Turn off to start a clean shell with Command blocks still enabled."
                            .into(),
                    ),
                    TOGGLE_NOTE_WIDTH,
                ),
                controls().child(switch(
                    p,
                    "terminal-load-user-config",
                    current.load_user_config,
                    Self::toggle(cx, |this, value, _, cx| {
                        let mut next = this.terminal_settings;
                        next.load_user_config = value;
                        this.save_terminal_settings(next, cx);
                    }),
                )),
            ),
            row(
                label(
                    p,
                    "Maximum SSH upload size",
                    Some(
                        format!(
                            "Maximum size in MiB for clipboard images and dropped files uploaded over SSH ({MIN_SSH_UPLOAD_MAX_MB}–{MAX_SSH_UPLOAD_MAX_MB} MiB)."
                        )
                        .into(),
                    ),
                    SECTION_NOTE_WIDTH,
                ),
                controls()
                    .child(
                        div()
                            .w(px(96.0))
                            .flex_none()
                            .child(Input::new(&self.ssh_upload_max_mb_input).small()),
                    )
                    .child(note_text(p, "MiB", 40.0)),
            ),
            Self::cursor_movement_block(p, cx),
        ];
        if let Some(err) = self.terminal_error.clone() {
            rows.push(block(error_text(p, err)));
        }
        card(p, rows)
    }

    /// *Cursor movement*, with every choice explained under its name.
    fn cursor_movement_block(p: OxidePalette, cx: &mut Context<Self>) -> AnyElement {
        let selected = CursorMovement::ALL
            .iter()
            .position(|movement| *movement == cursor_movement(cx));
        let choices = CursorMovement::ALL.map(|movement| {
            Radio::new(SharedString::from(format!(
                "cursor-movement-{}",
                enum_value(&movement)
            )))
            .label(movement.label())
            .child(note_text(p, movement.description(), SECTION_NOTE_WIDTH))
        });
        block(
            v_flex()
                .gap(px(12.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child("Cursor movement"),
                )
                .child(
                    RadioGroup::vertical("cursor-movement")
                        .selected_index(selected)
                        .children(choices)
                        .on_change(|index, _, cx| {
                            if let Some(movement) = CursorMovement::ALL.get(*index) {
                                set_cursor_movement(*movement, cx);
                            }
                        }),
                ),
        )
    }

    fn render_code(
        &mut self,
        p: OxidePalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.section_entry_focus = Some(self.code_selects.tab_size.read(cx).focus_handle(cx));
        let s = self.code_settings.clone();
        let sel = &self.code_selects;

        let indentation = card(
            p,
            vec![
                Self::select_row(
                    p,
                    "Tab size",
                    Some("Number of spaces a tab equals."),
                    &sel.tab_size,
                    120.0,
                ),
                Self::code_toggle(
                    p,
                    "code-insert-spaces",
                    "Insert spaces",
                    Some("Insert spaces instead of tab characters when pressing Tab."),
                    s.insert_spaces,
                    |c, v| c.insert_spaces = v,
                    cx,
                ),
                Self::code_toggle(
                    p,
                    "code-detect-indentation",
                    "Detect indentation",
                    Some("Infer tabs vs spaces and indent width when opening a file."),
                    s.detect_indentation,
                    |c, v| c.detect_indentation = v,
                    cx,
                ),
            ],
        );
        let display = card(
            p,
            vec![
                Self::select_row(
                    p,
                    "Word wrap",
                    Some("Controls how long lines wrap in the editor."),
                    &sel.word_wrap,
                    120.0,
                ),
                Self::select_row(p, "Line numbers", None, &sel.line_numbers, 120.0),
                Self::select_row(p, "Render whitespace", None, &sel.render_whitespace, 132.0),
                Self::code_toggle(
                    p,
                    "code-bracket-colors",
                    "Bracket pair colorization",
                    None,
                    s.bracket_pair_colorization,
                    |c, v| c.bracket_pair_colorization = v,
                    cx,
                ),
                Self::code_toggle(
                    p,
                    "code-indent-guides",
                    "Indent guides",
                    Some("Show vertical indentation guides in the editor."),
                    s.indent_guides,
                    |c, v| c.indent_guides = v,
                    cx,
                ),
                Self::code_toggle(
                    p,
                    "code-git-gutter",
                    "Git gutter",
                    Some(
                        "Show added, modified, and deleted Git change markers in the editor gutter.",
                    ),
                    s.git_gutter,
                    |c, v| c.git_gutter = v,
                    cx,
                ),
                Self::code_toggle(
                    p,
                    "code-inlay-hints",
                    "Inlay hints",
                    Some("Show inline type and parameter hints from the language server."),
                    s.inlay_hints,
                    |c, v| c.inlay_hints = v,
                    cx,
                ),
                Self::select_row(p, "Line height", None, &sel.line_height, 120.0),
                Self::select_row(
                    p,
                    "Cursor surrounding lines",
                    Some("Minimum lines kept visible above and below the cursor."),
                    &sel.cursor_surrounding_lines,
                    120.0,
                ),
                Self::select_row(
                    p,
                    "Markdown tables",
                    Some(
                        "In the Markdown preview, scroll wide tables sideways or wrap their text to fit.",
                    ),
                    &sel.markdown_tables,
                    120.0,
                ),
            ],
        );
        let editing = card(
            p,
            vec![
                Self::select_row(p, "Auto-indent", None, &sel.auto_indent, 128.0),
                Self::code_toggle(
                    p,
                    "code-auto-closing-brackets",
                    "Auto-closing brackets",
                    None,
                    s.auto_closing_brackets,
                    |c, v| c.auto_closing_brackets = v,
                    cx,
                ),
                Self::code_toggle(
                    p,
                    "code-auto-closing-quotes",
                    "Auto-closing quotes",
                    None,
                    s.auto_closing_quotes,
                    |c, v| c.auto_closing_quotes = v,
                    cx,
                ),
                Self::code_toggle(
                    p,
                    "code-format-on-paste",
                    "Format on paste",
                    None,
                    s.format_on_paste,
                    |c, v| c.format_on_paste = v,
                    cx,
                ),
                Self::code_toggle(
                    p,
                    "code-format-on-save",
                    "Format on save",
                    None,
                    s.format_on_save,
                    |c, v| c.format_on_save = v,
                    cx,
                ),
                Self::select_row(
                    p,
                    "Auto Save",
                    Some("Automatically save dirty files after a delay or when focus leaves."),
                    &sel.auto_save,
                    148.0,
                ),
                Self::select_row(
                    p,
                    "Auto Save delay",
                    Some(
                        "Delay in milliseconds before saving when Auto Save is set to After delay.",
                    ),
                    &sel.auto_save_delay_ms,
                    120.0,
                ),
                Self::code_toggle(
                    p,
                    "code-trim-trailing-whitespace",
                    "Trim trailing whitespace on save",
                    Some("Strip trailing spaces and tabs from every line when saving."),
                    s.trim_trailing_whitespace,
                    |c, v| c.trim_trailing_whitespace = v,
                    cx,
                ),
                Self::code_toggle(
                    p,
                    "code-insert-final-newline",
                    "Insert final newline on save",
                    Some("Ensure non-empty files end with a single trailing newline on save."),
                    s.insert_final_newline,
                    |c, v| c.insert_final_newline = v,
                    cx,
                ),
                Self::code_toggle(
                    p,
                    "code-scroll-beyond",
                    "Scroll beyond last line",
                    None,
                    s.scroll_beyond_last_line,
                    |c, v| c.scroll_beyond_last_line = v,
                    cx,
                ),
            ],
        );
        let is_default = s == CodeEditorSettings::default();
        let mut lsp_rows: Vec<AnyElement> = self
            .language_tools
            .iter()
            .enumerate()
            .map(|(idx, tool)| {
                let status_note: String = if let Some(path) = &tool.resolved_path {
                    path.clone()
                } else {
                    format!("Not installed ({})", tool.config.command)
                };
                let pill_kind = if tool.installed {
                    PillKind::Ok
                } else {
                    PillKind::Muted
                };
                let pill_label = if tool.installed {
                    "Ready"
                } else {
                    "Not installed"
                };
                let lang_remove = tool.language.clone();
                let is_custom = tool.custom;
                let right = h_flex()
                    .gap(px(6.0))
                    .items_center()
                    .flex_none()
                    .child(pill(p, pill_kind, pill_label, None))
                    .when(is_custom, |el| {
                        let id = SharedString::from(format!("settings-lsp-remove-{idx}"));
                        el.child(button(
                            p,
                            id,
                            "Remove",
                            ButtonKind::Normal,
                            false,
                            Self::click(cx, move |this, window, cx| {
                                this.remove_language_server(&lang_remove, window, cx);
                            }),
                            window,
                            cx,
                        ))
                    });
                row(
                    label(
                        p,
                        tool.name.clone(),
                        Some(status_note.into()),
                        TOGGLE_NOTE_WIDTH,
                    ),
                    right,
                )
            })
            .collect();

        lsp_rows.push(block(
            v_flex()
                .w_full()
                .gap(px(8.0))
                .child(label(
                    p,
                    "Add or override language server",
                    Some(
                        "Enter a language name (for example go, java, ruby) and the path or command of its LSP server."
                            .into(),
                    ),
                    TOGGLE_NOTE_WIDTH,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(8.0))
                        .items_center()
                        .child(
                            div()
                                .id("settings-lsp-lang-input")
                                .test_support()
                                .w(px(180.0))
                                .flex_none()
                                .child(Input::new(&self.custom_lsp_language).small()),
                        )
                        .child(
                            div()
                                .id("settings-lsp-path-input")
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.custom_lsp_path).small()),
                        )
                        .child(button(
                            p,
                            "settings-lsp-save",
                            "Save",
                            ButtonKind::Primary,
                            false,
                            Self::click(cx, |this, window, cx| {
                                this.save_custom_language_server(window, cx);
                            }),
                            window,
                            cx,
                        )),
                )
                .when_some(self.lsp_error.clone(), |col, msg| {
                    col.child(error_text(p, msg))
                })
                .when_some(self.lsp_status.clone(), |col, msg| {
                    col.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.success)
                            .child(msg),
                    )
                }),
        ));

        let language_servers = card(p, lsp_rows);

        v_flex()
            .w_full()
            .gap(px(6.0))
            .child(group_title(p, "Indentation"))
            .child(indentation)
            .child(group_title(p, "Display"))
            .child(display)
            .child(group_title(p, "Editing & scrolling"))
            .child(editing)
            .child(group_title(p, "Language servers (LSP)"))
            .child(language_servers)
            .child(
                div()
                    .mt(px(6.0))
                    .child(h_flex().w_full().justify_end().child(button(
                        p,
                        "code-restore-defaults",
                        "Restore defaults",
                        ButtonKind::Normal,
                        is_default,
                        Self::click(cx, |this, window, cx| {
                            this.update_code_settings(
                                |c| *c = CodeEditorSettings::default(),
                                window,
                                cx,
                            );
                            this.sync_code_selects(window, cx);
                        }),
                        window,
                        cx,
                    ))),
            )
            .into_any_element()
    }

    fn load_language_tools(&mut self, cx: &mut Context<Self>) {
        self.language_tools = CoreGlobal::read(cx).core.language_tools();
        cx.notify();
    }

    fn save_custom_language_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let language = self.custom_lsp_language.read(cx).value().trim().to_string();
        let command = self.custom_lsp_path.read(cx).value().trim().to_string();
        let core = CoreGlobal::read(cx).core.clone();
        match core.configure_language_server(
            &language,
            LanguageServerConfig {
                command,
                args: Vec::new(),
                interpreter: None,
            },
        ) {
            Ok(()) => {
                let normalized = language.to_ascii_lowercase();
                self.custom_lsp_language
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.custom_lsp_path
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.lsp_error = None;
                self.lsp_status = Some(format!("Saved LSP server for {normalized}."));
                self.language_tools = core.language_tools();
                (self.on_code_settings_changed)(window, cx);
            }
            Err(err) => {
                self.lsp_status = None;
                self.lsp_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    fn remove_language_server(
        &mut self,
        language: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let core = CoreGlobal::read(cx).core.clone();
        match core.remove_language_server(language) {
            Ok(()) => {
                self.lsp_error = None;
                self.lsp_status = Some(format!("Removed custom LSP server for {language}."));
                self.language_tools = core.language_tools();
                (self.on_code_settings_changed)(window, cx);
            }
            Err(err) => {
                self.lsp_status = None;
                self.lsp_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    fn render_session(&mut self, p: OxidePalette, cx: &mut Context<Self>) -> AnyElement {
        let toggle = Self::toggle(cx, |this, value, _, cx| {
            let storage = CoreGlobal::read(cx).storage.clone();
            preferences::set_restore_session(&storage, value);
            this.restore_session = value;
            cx.notify();
        });
        card(
            p,
            vec![row(
                label(
                    p,
                    "Restore Terminals and files at launch",
                    Some(
                        "Reopens each Project’s Terminals with their folder and recent output, and the files open in Code. Programs that were running start again from a fresh shell. Turning this off forgets the saved session."
                            .into(),
                    ),
                    TOGGLE_NOTE_WIDTH,
                ),
                div()
                    .id("settings-restore-session")
                    .test_support()
                    .flex_none()
                    .child(switch(
                        p,
                        "settings-restore-session-switch",
                        self.restore_session,
                        toggle,
                    )),
            )],
        )
    }

    fn ensure_shortcuts_cache(&mut self, cx: &mut Context<Self>) -> (bool, String) {
        let is_mac = cfg!(target_os = "macos");
        let raw_query = self.shortcut_search.read(cx).value().trim().to_string();
        let query = raw_query.to_lowercase();
        let shortcuts = cx.global::<ShortcutsGlobal>().clone();
        let has_overrides = !shortcuts.overrides.is_empty();

        if self.shortcuts_cache.valid
            && self.shortcuts_cache.query == query
            && self.shortcuts_cache.overrides == shortcuts.overrides
        {
            return (has_overrides, raw_query);
        }

        let duplicates = compute_shortcut_duplicates(&shortcuts, is_mac);
        let mut items: Vec<ShortcutListItem> = Vec::new();
        let mut flat_list_indices: Vec<usize> = Vec::new();
        let mut flat_action_ids: Vec<ShortcutActionId> = Vec::new();

        for category in ShortcutCategory::ALL {
            let specs: Vec<_> = SHORTCUT_SPECS
                .iter()
                .filter(|spec| {
                    spec.category == category
                        && (query.is_empty()
                            || spec.label.to_lowercase().contains(&query)
                            || category.label().to_lowercase().contains(&query)
                            || format_shortcut(shortcuts.binding(spec.id), is_mac)
                                .to_lowercase()
                                .contains(&query))
                })
                .collect();
            if specs.is_empty() {
                continue;
            }
            items.push(ShortcutListItem::CategoryHeader(category));
            let cat_len = specs.len();
            for (index_in_cat, spec) in specs.into_iter().enumerate() {
                let id = spec.id;
                let binding = shortcuts.binding(id);
                let parsed_binding = ParsedShortcut::parse(binding);
                let is_custom = match (&parsed_binding, ParsedShortcut::parse(spec.default_binding))
                {
                    (Some(cur), Some(def)) => !cur.same_on_os(&def, is_mac),
                    _ => binding != spec.default_binding,
                };
                let parts: Vec<SharedString> = format_shortcut_parts(binding, is_mac)
                    .into_iter()
                    .map(SharedString::from)
                    .collect();
                let duplicate_note = duplicates.get(&id).cloned();
                let terminal_conflict = !binding.is_empty()
                    && parsed_binding
                        .as_ref()
                        .is_some_and(|parsed| parsed.is_terminal_conflict(is_mac))
                    && (is_custom
                        || (spec.scope != ShortcutScope::Code
                            && id != ShortcutActionId::NewTerminalPicker));
                let list_index = items.len();
                let flat_row_index = flat_action_ids.len();
                flat_list_indices.push(list_index);
                flat_action_ids.push(id);
                self.shortcuts_cache
                    .focus_handles
                    .entry(id)
                    .or_insert_with(|| cx.focus_handle().tab_stop(true));
                items.push(ShortcutListItem::Row(CachedShortcutRow {
                    id,
                    category,
                    index_in_cat,
                    flat_row_index,
                    is_first_in_card: index_in_cat == 0,
                    is_last_in_card: index_in_cat + 1 == cat_len,
                    label: spec.label,
                    parts,
                    is_custom,
                    duplicate_note,
                    terminal_conflict,
                }));
            }
        }

        let new_len = items.len();
        self.shortcuts_cache.overrides = shortcuts.overrides;
        self.shortcuts_cache.query = query;
        self.shortcuts_cache.items = items;
        self.shortcuts_cache.flat_list_indices = flat_list_indices;
        self.shortcuts_cache.flat_action_ids = flat_action_ids;
        self.shortcuts_cache.valid = true;
        self.shortcuts_list_state.reset(new_len);

        (has_overrides, raw_query)
    }

    fn render_shortcut_list_item(
        &self,
        item_ix: usize,
        p: OxidePalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(item) = self.shortcuts_cache.items.get(item_ix) else {
            return div().id(("sc-empty", item_ix)).into_any_element();
        };
        let row = match item {
            ShortcutListItem::CategoryHeader(category) => {
                return div()
                    .w_full()
                    .pb(px(6.0))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_muted)
                    .child(category.label().to_uppercase())
                    .into_any_element();
            }
            ShortcutListItem::Row(row) => row,
        };

        let id = row.id;
        let bind_focus = self.shortcuts_cache.focus_handles[&id].clone();
        let prev_target = row.flat_row_index.checked_sub(1).and_then(|i| {
            let aid = *self.shortcuts_cache.flat_action_ids.get(i)?;
            let fh = self.shortcuts_cache.focus_handles.get(&aid)?.clone();
            let list_ix = *self.shortcuts_cache.flat_list_indices.get(i)?;
            Some((fh, list_ix))
        });
        let next_target = {
            let i = row.flat_row_index + 1;
            self.shortcuts_cache.flat_action_ids.get(i).and_then(|aid| {
                let fh = self.shortcuts_cache.focus_handles.get(aid)?.clone();
                let list_ix = *self.shortcuts_cache.flat_list_indices.get(i)?;
                Some((fh, list_ix))
            })
        };
        let bind_focused = bind_focus.is_focused(window);
        let bind_focus_click = bind_focus.clone();
        let bind_focus_key = bind_focus.clone();
        let bind_focus_reset = bind_focus.clone();
        let recording = self.recording_shortcut == Some(id);
        let cat = row.category.label();
        let index = row.index_in_cat;

        let card_row = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .px(px(14.0))
            .py(px(10.0))
            .bg(p.surface)
            .border_l_1()
            .border_r_1()
            .border_t_1()
            .border_color(p.border)
            .when(row.is_first_in_card, |el| el.rounded_t(px(10.0)))
            .when(row.is_last_in_card, |el| {
                el.rounded_b(px(10.0)).border_b_1()
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(row.label),
                    )
                    .when_some(row.duplicate_note.clone(), |col, note| {
                        col.child(error_text(p, note))
                    })
                    .when(row.terminal_conflict, |col| {
                        col.child(error_text(p, "Conflicts with Terminal control key"))
                    }),
            )
            .child(
                controls()
                    .child(
                        h_flex()
                            .id(SharedString::from(format!("sc-bind-{cat}-{index}")))
                            .test_support()
                            .track_focus(&bind_focus)
                            .min_w(px(112.0))
                            .min_h(px(30.0))
                            .px(px(8.0))
                            .py(px(3.0))
                            .gap(px(4.0))
                            .items_center()
                            .justify_center()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(if recording { p.text_accent } else { p.border })
                            .bg(p.background)
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.elevated).border_color(p.element_border))
                            .active(move |s| s.bg(p.element_active).border_color(p.text_accent))
                            .when(bind_focused, |el| el.focus_ring_style(window, cx))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if row.parts.is_empty() && !recording {
                                p.text_muted
                            } else {
                                p.text_bright
                            })
                            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                                if this.recording_shortcut.is_some() {
                                    return;
                                }
                                let no_mods = !ev.keystroke.modifiers.control
                                    && !ev.keystroke.modifiers.platform
                                    && !ev.keystroke.modifiers.alt
                                    && !ev.keystroke.modifiers.shift;
                                if !no_mods {
                                    return;
                                }
                                match ev.keystroke.key.as_str() {
                                    "enter" | "space" => {
                                        this.recording_shortcut = Some(id);
                                        this.recording_return_focus = Some(bind_focus_key.clone());
                                        this.shortcut_error = None;
                                        this.record_focus.focus(window, cx);
                                        cx.notify();
                                        cx.stop_propagation();
                                    }
                                    "up" => {
                                        if let Some((prev, list_ix)) = &prev_target {
                                            this.shortcuts_list_state
                                                .scroll_to_reveal_item(*list_ix);
                                            prev.focus(window, cx);
                                            cx.stop_propagation();
                                        }
                                    }
                                    "down" => {
                                        if let Some((next, list_ix)) = &next_target {
                                            this.shortcuts_list_state
                                                .scroll_to_reveal_item(*list_ix);
                                            next.focus(window, cx);
                                            cx.stop_propagation();
                                        }
                                    }
                                    _ => {}
                                }
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.recording_shortcut == Some(id) {
                                    this.recording_shortcut = None;
                                    this.recording_return_focus = None;
                                } else {
                                    this.recording_shortcut = Some(id);
                                    this.recording_return_focus = Some(bind_focus_click.clone());
                                    this.record_focus.focus(window, cx);
                                }
                                this.shortcut_error = None;
                                cx.notify();
                            }))
                            .when(recording, |el| el.child("Press keys…"))
                            .when(!recording && row.parts.is_empty(), |el| {
                                el.child("Unassigned")
                            })
                            .when(!recording, |el| {
                                el.children(row.parts.iter().map(|part| kbd(p, part.clone())))
                            }),
                    )
                    .when(row.is_custom, |el| {
                        el.child(button(
                            p,
                            SharedString::from(format!("sc-reset-{cat}-{index}")),
                            "Reset",
                            ButtonKind::Normal,
                            false,
                            Self::click(cx, move |this, window, cx| {
                                let mut next = cx.global::<ShortcutsGlobal>().overrides.clone();
                                next.remove(&id);
                                let storage = CoreGlobal::read(cx).storage.clone();
                                ShortcutsGlobal::save_and_apply(next, &storage, cx);
                                this.recording_shortcut = None;
                                this.recording_return_focus = None;
                                this.shortcut_error = None;
                                bind_focus_reset.focus(window, cx);
                                cx.notify();
                            }),
                            window,
                            cx,
                        ))
                    }),
            );

        div()
            .w_full()
            .when(row.is_last_in_card, |el| el.pb(px(16.0)))
            .child(card_row)
            .into_any_element()
    }

    fn render_shortcuts(
        &mut self,
        p: OxidePalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.section_entry_focus = Some(self.shortcut_search.read(cx).focus_handle(cx));
        let (has_overrides, raw_query) = self.ensure_shortcuts_cache(cx);

        let toolbar = h_flex()
            .w_full()
            .flex_none()
            .items_center()
            .gap(px(10.0))
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.shortcut_search).cleanable(true).prefix(
                        Icon::new(IconName::Search)
                            .size_3()
                            .text_color(p.text_muted),
                    ),
                ),
            )
            .child(button(
                p,
                "shortcuts-reset-all",
                "Reset all shortcuts",
                ButtonKind::Normal,
                !has_overrides,
                Self::click(cx, |this, _, cx| {
                    let storage = CoreGlobal::read(cx).storage.clone();
                    ShortcutsGlobal::save_and_apply(BTreeMap::new(), &storage, cx);
                    this.recording_shortcut = None;
                    this.shortcut_error = None;
                    cx.notify();
                }),
                window,
                cx,
            ));

        let is_empty = self.shortcuts_cache.items.is_empty();
        let list_state = self.shortcuts_list_state.clone();
        let view = cx.entity();

        v_flex()
            .track_focus(&self.record_focus)
            .when(self.recording_shortcut.is_some(), |el| {
                el.key_context(SHORTCUT_RECORDER_CONTEXT)
            })
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if this.recording_shortcut.is_some() {
                    this.capture_shortcut_key(ev, window, cx);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .min_h_0()
            .gap(px(12.0))
            .child(toolbar)
            .when_some(self.shortcut_error.clone(), |col, err| {
                col.child(error_text(p, err))
            })
            .when(is_empty, |col| {
                col.child(note_text(
                    p,
                    format!("No shortcuts match “{raw_query}”."),
                    SECTION_NOTE_WIDTH,
                ))
            })
            .when(!is_empty, |col| {
                col.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(
                            list(list_state.clone(), move |ix, window, cx| {
                                view.update(cx, |this, cx| {
                                    this.render_shortcut_list_item(ix, p, window, cx)
                                })
                            })
                            .size_full(),
                        )
                        .child(Scrollbar::vertical(&list_state)),
                )
            })
            .into_any_element()
    }

    fn render_github(
        &mut self,
        p: OxidePalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tools = self.tools.clone();
        let gh_installed = tools
            .as_ref()
            .is_some_and(|t| t.iter().any(|tool| tool.id == "gh" && tool.installed));
        let account = self.github_status.clone();
        let busy = self.github_checking || self.installing_tool.is_some();

        let (pill_kind, pill_label, account_note) = if tools.is_some() && !gh_installed {
            (
                PillKind::Muted,
                "Setup required",
                "Install Git and the GitHub CLI below to connect your account.".to_string(),
            )
        } else if let Some(status) = account.as_ref().filter(|s| s.authenticated) {
            let host = status.host.as_deref().unwrap_or("github.com");
            (
                PillKind::Ok,
                "Connected",
                match status.username.as_deref() {
                    Some(user) => format!("Signed in as @{user} on {host}."),
                    None => format!("Signed in on {host}."),
                },
            )
        } else if account.is_some() {
            (
                PillKind::Warn,
                "Not signed in",
                "Run gh auth login in a terminal to sign in.".to_string(),
            )
        } else {
            (
                PillKind::Muted,
                "Checking…",
                "Checking GitHub CLI authentication status…".to_string(),
            )
        };
        let needs_sign_in = gh_installed && account.as_ref().is_some_and(|s| !s.authenticated);
        self.section_entry_focus = Some(if needs_sign_in {
            button_focus_handle("github-copy-sign-in", window, cx)
        } else if !busy {
            button_focus_handle("settings-gh-recheck", window, cx)
        } else {
            self.merged_pr_linger_select.read(cx).focus_handle(cx)
        });

        let account_row = row(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_start()
                .gap(px(12.0))
                .child(
                    div()
                        .flex_none()
                        .mt(px(2.0))
                        .child(Icon::new(LucideIcon::Github).size_5().text_color(p.text)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(4.0))
                        .child(
                            h_flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.text)
                                        .child("GitHub account"),
                                )
                                .child(pill(p, pill_kind, pill_label, None)),
                        )
                        .child(note_text(p, account_note, SECTION_NOTE_WIDTH)),
                ),
            controls()
                .when(needs_sign_in, |el| {
                    el.child(button(
                        p,
                        "github-copy-sign-in",
                        if self.sign_in_copied {
                            "Copied — run in terminal"
                        } else {
                            "Copy sign-in command"
                        },
                        ButtonKind::Primary,
                        false,
                        Self::click(cx, |this, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                "gh auth login --web --git-protocol https".to_string(),
                            ));
                            this.sign_in_copied = true;
                            cx.notify();
                        }),
                        window,
                        cx,
                    ))
                })
                .child(button(
                    p,
                    "settings-gh-recheck",
                    if self.github_checking {
                        "Checking…"
                    } else {
                        "Recheck"
                    },
                    ButtonKind::Normal,
                    busy,
                    Self::click(cx, |this, _, cx| this.load_github(cx)),
                    window,
                    cx,
                )),
        );

        let mut tool_rows: Vec<AnyElement> = Vec::new();
        match &tools {
            None => tool_rows.push(block(note_text(
                p,
                "Checking installed tools…",
                SECTION_NOTE_WIDTH,
            ))),
            Some(list) => {
                for tool in list {
                    let description = if tool.id == "git" {
                        "Version control and local repositories."
                    } else {
                        "Pull requests, issues, and your GitHub account."
                    };
                    let id = tool.id.clone();
                    let name = tool.name.clone();
                    let guide = tool.documentation.clone();
                    let action: AnyElement = if tool.installed {
                        pill(
                            p,
                            PillKind::Ok,
                            "Installed",
                            Some(Icon::new(LucideIcon::CircleCheck)),
                        )
                    } else if tool.can_install {
                        button(
                            p,
                            SharedString::from(format!("install-tool-{id}")),
                            if self.installing_tool.as_deref() == Some(tool.id.as_str()) {
                                "Installing…".to_string()
                            } else {
                                format!("Install {name}")
                            },
                            ButtonKind::Normal,
                            busy,
                            Self::click(cx, move |this, _, cx| this.install_tool(id.clone(), cx)),
                            window,
                            cx,
                        )
                    } else {
                        button(
                            p,
                            SharedString::from(format!("guide-tool-{id}")),
                            "Installation guide ↗",
                            ButtonKind::Normal,
                            self.installing_tool.is_some(),
                            Self::click(cx, move |this, _, cx| this.open_guide(guide.clone(), cx)),
                            window,
                            cx,
                        )
                    };
                    tool_rows.push(row(
                        label(
                            p,
                            tool.name.clone(),
                            Some(description.into()),
                            SECTION_NOTE_WIDTH,
                        )
                        .when_some(
                            tool.path.clone().filter(|_| tool.installed),
                            |col, path| {
                                col.child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_family(SharedString::from(
                                            oxide_ui::theme::DEFAULT_MONO_FONT,
                                        ))
                                        .text_color(p.text_disabled)
                                        .truncate()
                                        .child(path),
                                )
                            },
                        ),
                        controls().child(action),
                    ));
                }
            }
        }

        let missing_without_installer = tools
            .as_ref()
            .is_some_and(|t| t.iter().any(|tool| !tool.installed && !tool.can_install));
        let auto_open = Self::toggle(cx, |this, value, _, cx| {
            preferences::set_auto_open_pull_requests(&CoreGlobal::read(cx).storage, value);
            this.auto_open_pull_requests = value;
            cx.notify();
        });
        v_flex()
            .w_full()
            .gap(px(10.0))
            .child(card(p, vec![account_row]))
            .child(group_title(p, "Pull requests"))
            .child(card(
                p,
                vec![
                    div()
                        .id("settings-merged-pr-linger")
                        .test_support()
                        .w_full()
                        .child(Self::select_row(
                            p,
                            "Keep merged PR in list",
                            Some("How long a merged pull request stays visible in the list before disappearing."),
                            &self.merged_pr_linger_select,
                            148.0,
                        ))
                        .into_any_element(),
                    row(
                        label(
                            p,
                            "Open new pull requests automatically",
                            Some(
                                "A pull request of yours that a Terminal shows opens in that Terminal’s right dock."
                                    .into(),
                            ),
                            TOGGLE_NOTE_WIDTH,
                        ),
                        div()
                            .id("settings-auto-open-pull-requests")
                            .test_support()
                            .flex_none()
                            .child(switch(
                                p,
                                "settings-auto-open-pull-requests-switch",
                                self.auto_open_pull_requests,
                                auto_open,
                            )),
                    )
                    .into_any_element(),
                ],
            ))
            .child(group_title(p, "CLI tools"))
            .child(card(p, tool_rows))
            .when(self.installing_tool.is_some(), |col| {
                col.child(note_text(
                    p,
                    "Installing with your system package manager. The installer may ask for permission. This can take a few minutes.",
                    SECTION_NOTE_WIDTH,
                ))
            })
            .when(missing_without_installer, |col| {
                col.child(note_text(
                    p,
                    "Use the official installer, then click Recheck. If the tool is still missing, restart Oxide to refresh its PATH.",
                    SECTION_NOTE_WIDTH,
                ))
            })
            .when_some(self.github_error.clone(), |col, err| col.child(error_text(p, err)))
            .into_any_element()
    }

    fn render_updates(
        &mut self,
        p: OxidePalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = UpdatesGlobal::read(cx).model.read(cx).state().clone();
        let development = state.channel == InstallChannel::Development;
        let busy = state.checking || !matches!(state.operation, UpdateOperation::Idle);
        let version = if state.current_version.is_empty() {
            env!("CARGO_PKG_VERSION").to_string()
        } else {
            state.current_version.clone()
        };

        let status = if development {
            "This is a development build: it does not check for updates.".to_string()
        } else if state.checking {
            "Checking…".to_string()
        } else {
            match (state.last_check, &state.available) {
                (None, _) => "Not checked yet".to_string(),
                (Some(check), _) if !check.succeeded => format!(
                    "Last check failed on {}. Oxide could not reach the update server.",
                    format_utc(check.at)
                ),
                (Some(check), Some(avail)) => format!(
                    "Version {} is available. Checked {}.",
                    avail.version,
                    format_utc(check.at)
                ),
                (Some(check), None) => format!("Up to date. Checked {}.", format_utc(check.at)),
            }
        };
        let last_success_note = match (state.last_check, state.last_checked_at) {
            (Some(check), Some(success)) if !development && !check.succeeded => {
                Some(format!("Last successful check: {}.", format_utc(success)))
            }
            _ => None,
        };

        let mut rows = vec![row(
            label(
                p,
                format!("Oxide {version}"),
                Some(status.into()),
                SECTION_NOTE_WIDTH,
            )
            .when_some(last_success_note, |col, text| {
                col.child(note_text(p, text, SECTION_NOTE_WIDTH))
            }),
            controls().when(!development, |el| {
                let check_disabled = busy || !state.channel.checks();
                if !check_disabled {
                    self.section_entry_focus =
                        Some(button_focus_handle("updates-check-now", window, cx));
                }
                el.child(button(
                    p,
                    "updates-check-now",
                    if state.checking {
                        "Checking…"
                    } else {
                        "Check for updates"
                    },
                    ButtonKind::Normal,
                    check_disabled,
                    Self::click(cx, |_, _, cx| updates::check_now(cx)),
                    window,
                    cx,
                ))
            }),
        )];

        if !development && state.available.is_some() {
            let pkg_cmd = package_manager_command(state.channel);
            let pct: Option<f32> = match state.operation {
                UpdateOperation::Downloading { downloaded, total } => total
                    .filter(|t| *t > 0)
                    .map(|t| (downloaded as f64 / t as f64 * 100.0) as f32),
                _ => None,
            };
            let operation_text = match state.operation {
                UpdateOperation::Idle => None,
                UpdateOperation::Downloading { .. } => Some(match pct {
                    Some(pct) => format!("Downloading update ({pct:.0}%)…"),
                    None => "Downloading update…".to_string(),
                }),
                UpdateOperation::Installing => Some("Installing update…".to_string()),
                UpdateOperation::Installed { staged: true } => {
                    Some("Update staged. Restart Oxide to apply.".to_string())
                }
                UpdateOperation::Installed { staged: false } => {
                    Some("Update installed. Restart Oxide to apply.".to_string())
                }
            };
            let installed = matches!(state.operation, UpdateOperation::Installed { .. });
            let can_install = state.channel == InstallChannel::InApp
                && state.install_location != InstallLocation::MoveToApplications
                && !installed
                && matches!(state.operation, UpdateOperation::Idle);
            rows.push(block(
                v_flex()
                    .gap(px(10.0))
                    .when_some(operation_text, |col, text| {
                        col.child(note_text(p, text, SECTION_NOTE_WIDTH))
                    })
                    .when_some(pct, |col, pct| {
                        col.child(Progress::new("updates-download-progress").value(pct))
                    })
                    .when(
                        state.install_location == InstallLocation::MoveToApplications,
                        |col| {
                            col.child(
                                div().text_size(px(12.0)).text_color(p.warning).child(
                                    "Move Oxide.app to Applications to enable in-app updates.",
                                ),
                            )
                        },
                    )
                    .when_some(state.error, |col, err| {
                        col.child(error_text(p, format!("Update failed: {err}")))
                    })
                    .when_some(pkg_cmd, |col, cmd| {
                        col.child(
                            h_flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_family(SharedString::from(
                                            oxide_ui::theme::DEFAULT_MONO_FONT,
                                        ))
                                        .text_color(p.text)
                                        .child(cmd),
                                )
                                .child(button(
                                    p,
                                    "updates-copy-cmd",
                                    if self.copied_update_cmd {
                                        "Copied"
                                    } else {
                                        "Copy"
                                    },
                                    ButtonKind::Normal,
                                    false,
                                    Self::click(cx, move |this, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            cmd.to_string(),
                                        ));
                                        this.copied_update_cmd = true;
                                        cx.notify();
                                        this._copy_reset_task =
                                            Some(cx.spawn(async move |weak, cx| {
                                                cx.background_executor()
                                                    .timer(std::time::Duration::from_millis(1500))
                                                    .await;
                                                let _updated = weak.update(cx, |this, cx| {
                                                    this.copied_update_cmd = false;
                                                    cx.notify();
                                                });
                                            }));
                                    }),
                                    window,
                                    cx,
                                )),
                        )
                    })
                    .when(can_install, |col| {
                        col.child(h_flex().child(button(
                            p,
                            "updates-install-now",
                            "Install update",
                            ButtonKind::Primary,
                            false,
                            Box::new(|_, _, cx| updates::install_now(cx)),
                            window,
                            cx,
                        )))
                    })
                    .when(installed, |col| {
                        col.child(h_flex().child(button(
                            p,
                            "updates-restart-now",
                            "Restart to apply",
                            ButtonKind::Primary,
                            false,
                            Box::new(|_, _, cx| updates::restart_to_apply(cx)),
                            window,
                            cx,
                        )))
                    }),
            ));
        }
        card(p, rows)
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = OxideTheme::read(cx).palette;
        let on_close = Rc::clone(&self.on_close);
        let section = self.active_section;
        let rail_focused = self.focus_handle.is_focused(window);

        let nav = v_flex().w(px(180.0)).flex_none().gap(px(2.0)).children(
            SettingsSectionId::ALL.into_iter().map(|sec| {
                let active = sec == section;
                h_flex()
                    .id(sec.test_id())
                    .test_support()
                    .w_full()
                    .min_h(px(32.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .gap(px(8.0))
                    .items_center()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(if active && rail_focused {
                        p.focus_ring
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .text_size(px(13.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if active { p.text_bright } else { p.text_muted })
                    .cursor_pointer()
                    .when(active, |el| el.bg(p.elevated))
                    .when(!active, |el| {
                        el.hover(move |s| s.bg(p.surface).text_color(p.text))
                    })
                    .active(move |s| s.bg(p.element_active).text_color(p.text_bright))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_section(sec, window, cx);
                    }))
                    .child(Icon::new(sec.icon()).size(px(15.0)).flex_shrink_0())
                    .child(sec.label())
            }),
        );

        self.section_entry_focus = None;
        let body = match section {
            SettingsSectionId::Appearance => self.render_appearance(p, window, cx),
            SettingsSectionId::Projects => self.render_projects(p, window, cx),
            SettingsSectionId::Terminal => self.render_terminal(p, cx),
            SettingsSectionId::Code => self.render_code(p, window, cx),
            SettingsSectionId::Session => self.render_session(p, cx),
            SettingsSectionId::Shortcuts => self.render_shortcuts(p, window, cx),
            SettingsSectionId::Github => self.render_github(p, window, cx),
            SettingsSectionId::Updates => self.render_updates(p, window, cx),
        };
        let close_focus = keyed_focus_handle("settings-close-focus", window, cx);
        let close_focused = close_focus.is_focused(window);
        let on_close_key = Rc::clone(&on_close);

        let content = v_flex()
            .id(("settings-active-section", section as usize))
            .test_support()
            .w_full()
            .when(section == SettingsSectionId::Shortcuts, |el| {
                el.h_full().min_h_0()
            })
            .gap(px(6.0))
            .when(section != SettingsSectionId::Shortcuts, |el| {
                el.pb(px(40.0))
            })
            .child(
                div()
                    .flex_none()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_bright)
                    .child(section.label()),
            )
            .when_some(section.description(), |col, text| {
                col.child(div().flex_none().mb(px(6.0)).child(note_text(
                    p,
                    text,
                    SECTION_NOTE_WIDTH,
                )))
            })
            .child(if section == SettingsSectionId::Shortcuts {
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(body)
                    .into_any_element()
            } else {
                body
            });

        // The id lives on a wrapper: `overflow_y_scrollbar()` replaces the id of
        // the element it wraps, so "settings-view" would vanish from the tree.
        v_flex()
            .id("settings-view")
            .test_support()
            .key_context(SETTINGS_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(p.background)
            .px(px(24.0))
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Escape, window, cx| {
                    if this.recording_shortcut.is_none() && this.any_input_focused(window, cx) {
                        (this.on_close)(window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &SettingsTab, window, cx| {
                if this.recording_shortcut.is_some() {
                    return;
                }
                if this.focus_handle.is_focused(window) {
                    this.focus_section_content(window, cx);
                } else {
                    window.focus_next(cx);
                }
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &SettingsTabPrev, window, cx| {
                if this.recording_shortcut.is_some() {
                    return;
                }
                if this
                    .section_entry_focus
                    .as_ref()
                    .is_some_and(|h| h.is_focused(window))
                {
                    this.focus_handle.focus(window, cx);
                } else {
                    window.focus_prev(cx);
                }
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if this.recording_shortcut.is_some() {
                    this.capture_shortcut_key(ev, window, cx);
                    cx.stop_propagation();
                    return;
                }
                let no_mods = !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.platform
                    && !ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.shift;
                if ev.keystroke.key == "escape" && no_mods {
                    (this.on_close)(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if this.focus_handle.is_focused(window) {
                    if no_mods {
                        match ev.keystroke.key.as_str() {
                            "up" => {
                                this.step_section(-1, window, cx);
                                cx.stop_propagation();
                            }
                            "down" => {
                                this.step_section(1, window, cx);
                                cx.stop_propagation();
                            }
                            "home" => {
                                this.select_section(SettingsSectionId::ALL[0], window, cx);
                                cx.stop_propagation();
                            }
                            "end" => {
                                this.select_section(
                                    SettingsSectionId::ALL[SettingsSectionId::ALL.len() - 1],
                                    window,
                                    cx,
                                );
                                cx.stop_propagation();
                            }
                            "right" | "enter" | "tab" => {
                                this.focus_section_content(window, cx);
                                cx.stop_propagation();
                            }
                            _ => {}
                        }
                    }
                    return;
                }
                if ev.keystroke.key == "tab"
                    && ev.keystroke.modifiers.shift
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.platform
                    && !ev.keystroke.modifiers.alt
                    && this
                        .section_entry_focus
                        .as_ref()
                        .is_some_and(|h| h.is_focused(window))
                {
                    this.focus_handle.focus(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if ev.keystroke.key == "left" && no_mods && !this.any_input_focused(window, cx) {
                    this.focus_handle.focus(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                v_flex()
                    .size_full()
                    .max_w(px(920.0))
                    .mx_auto()
                    .gap(px(20.0))
                    .child(
                        h_flex()
                            .w_full()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .pt(px(20.0))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        Icon::new(LucideIcon::Settings)
                                            .size(px(18.0))
                                            .flex_shrink_0()
                                            .text_color(p.text_muted),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(18.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text_bright)
                                            .child("Settings"),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .id("settings-close")
                                    .test_support()
                                    .track_focus(&close_focus)
                                    .size(px(32.0))
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(p.element_hover))
                                    .active(move |s| s.bg(p.element_active))
                                    .when(close_focused, |el| el.focus_ring_style(window, cx))
                                    .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                                        let no_mods = !ev.keystroke.modifiers.control
                                            && !ev.keystroke.modifiers.platform
                                            && !ev.keystroke.modifiers.alt
                                            && !ev.keystroke.modifiers.shift;
                                        if no_mods
                                            && matches!(
                                                ev.keystroke.key.as_str(),
                                                "enter" | "space"
                                            )
                                        {
                                            on_close_key(window, cx);
                                            cx.stop_propagation();
                                        }
                                    })
                                    .on_click(move |_, window, cx| on_close(window, cx))
                                    .child(
                                        Icon::new(IconName::Close)
                                            .size(px(14.0))
                                            .text_color(p.text_muted),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .flex_1()
                            .min_h_0()
                            .items_start()
                            .gap(px(28.0))
                            .child(nav)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .track_focus(&self.content_focus_handle)
                                    .child(if section == SettingsSectionId::Shortcuts {
                                        content.into_any_element()
                                    } else {
                                        v_flex()
                                            .size_full()
                                            .overflow_y_scrollbar()
                                            .child(content)
                                            .into_any_element()
                                    }),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_package_manager_commands_by_channel() {
        assert_eq!(
            package_manager_command(InstallChannel::Apt),
            Some("sudo apt update && sudo apt upgrade")
        );
        assert_eq!(
            package_manager_command(InstallChannel::Dnf),
            Some("sudo dnf upgrade")
        );
        assert_eq!(package_manager_command(InstallChannel::InApp), None);
        assert_eq!(package_manager_command(InstallChannel::Development), None);
    }

    #[test]
    fn formats_unix_seconds_as_utc() {
        assert_eq!(format_utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_utc(1_764_620_803), "2025-12-01 20:26 UTC");
        assert_eq!(format_utc(1_709_251_199), "2024-02-29 23:59 UTC");
    }

    #[test]
    fn enum_options_use_the_stored_names() {
        assert_eq!(
            enum_value(&WordWrapOption::WordWrapColumn).as_ref(),
            "wordWrapColumn"
        );
        assert_eq!(
            enum_parse::<LineNumbersOption>("relative"),
            Some(LineNumbersOption::Relative)
        );
        assert_eq!(enum_parse::<LineNumbersOption>("nope"), None);
    }

    #[test]
    fn settings_sections_have_loadable_lucide_icons() {
        use gpui_kit::AssetSource as _;

        let assets = oxide_ui::assets::OxideAssets;
        for sec in SettingsSectionId::ALL {
            let path = sec.icon().path();
            assert!(
                matches!(assets.load(&path), Ok(Some(_))),
                "missing icon asset for {sec:?}: {path}"
            );
        }
        assert!(matches!(
            assets.load(&LucideIcon::Settings.path()),
            Ok(Some(_))
        ));
    }

    #[test]
    fn shortcut_duplicate_detection_matches_os_equivalents() {
        let mut overrides = BTreeMap::new();
        overrides.insert(ShortcutActionId::NewTerminalPicker, "Ctrl+K".to_string());
        overrides.insert(ShortcutActionId::CommandPalette, "Mod+K".to_string());
        let mut resolved = BTreeMap::new();
        for spec in SHORTCUT_SPECS {
            let val = overrides
                .get(&spec.id)
                .map_or(spec.default_binding, String::as_str)
                .to_string();
            resolved.insert(spec.id, val);
        }
        let shortcuts = ShortcutsGlobal::from_overrides(overrides);
        assert_eq!(shortcuts.resolved, resolved);

        let linux_dups = compute_shortcut_duplicates(&shortcuts, false);
        assert!(
            linux_dups
                .get(&ShortcutActionId::NewTerminalPicker)
                .is_some_and(|s| s.contains("Open Command Palette"))
        );
        assert!(
            linux_dups
                .get(&ShortcutActionId::CommandPalette)
                .is_some_and(|s| s.contains("New terminal"))
        );

        let mac_dups = compute_shortcut_duplicates(&shortcuts, true);
        assert!(
            mac_dups
                .get(&ShortcutActionId::NewTerminalPicker)
                .is_none_or(|s| !s.contains("Command palette"))
        );
    }
}
