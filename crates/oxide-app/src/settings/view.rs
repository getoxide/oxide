//! Retained [`SettingsView`]: the Settings page and its seven sections.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::{
    Disableable as _, Icon, IconName, IndexPath, Selectable as _, Sizable as _, Size, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity, EventEmitter,
    FocusHandle, FontWeight, InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent,
    ParentElement as _, Rems, Render, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, TestSupportExt as _, Window, actions, div, px, relative, rems,
};
use oxide_core::{
    AvailableShell, GithubAccountStatus, InstallChannel, InstallLocation, LanguageServerConfig,
    LanguageTool, TerminalSettings, UpdateOperation,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::components::{
    ButtonKind, ClickHandler, PillKind, block, button, card, controls, error_text, group_title,
    label, note_text, pill, row, switch,
};
use crate::assets::LucideIcon;
use crate::bridge::{CoreGlobal, run_core};
use crate::editor::settings::{
    AutoIndentOption, CodeEditorSettings, LINE_HEIGHT_OPTIONS, LineNumbersOption,
    RenderWhitespaceOption, TAB_SIZE_OPTIONS, WordWrapOption,
};
use crate::pull_requests::{
    MERGED_PR_LINGER_OPTIONS, merged_pr_linger_secs, set_merged_pr_linger_secs,
};
use crate::shared::loading::{ButtonLoadingExt as _, MaterialSpinner};
use crate::shortcuts::{
    ParsedShortcut, SHORTCUT_RECORDER_CONTEXT, SHORTCUT_SPECS, ShortcutActionId, ShortcutCategory,
    ShortcutScope, ShortcutsGlobal, format_shortcut, format_shortcut_parts, shortcut_refusal,
};
use crate::theme::scale::{ButtonRole, icon, radius, space, text};
use crate::theme::{
    Appearance, FontRole, OxidePalette, OxideTheme, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT,
    THEME_SYSTEM, apply_theme,
};
use crate::update_status;
use crate::updates::{self, UpdatesGlobal};
use crate::workspace::session::{restore_session_enabled, set_restore_session};

pub type SettingsCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// The key context of the Settings page.
const SETTINGS_CONTEXT: &str = "Settings";

actions!(settings, [CloseSettings]);

/// Binds Esc to close Settings. A deeper context (an open Select, the shortcut recorder) handles
/// Esc first.
pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "escape",
        CloseSettings,
        Some(SETTINGS_CONTEXT),
    )]);
}

type SelectEntity = Entity<SelectState<SearchableVec<SelectOption>>>;
type SelectEv = SelectEvent<SearchableVec<SelectOption>>;

/// Width of the section navigation column.
const NAV_WIDTH: Rems = rems(11.25);
/// Widest a toggle's note may grow (60ch of the 12 px note font), in px at the default UI font.
const TOGGLE_NOTE_WIDTH: f32 = 440.0;
/// Widest a section description may grow (75ch), in px at the default UI font.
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
    Terminal,
    Code,
    Updates,
    Shortcuts,
    Github,
}

impl SettingsSectionId {
    pub const ALL: [Self; 6] = [
        Self::Appearance,
        Self::Terminal,
        Self::Code,
        Self::Updates,
        Self::Shortcuts,
        Self::Github,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Terminal => "Terminal",
            Self::Code => "Code",
            Self::Shortcuts => "Shortcuts",
            Self::Github => "GitHub",
            Self::Updates => "Updates",
        }
    }

    pub fn description(self) -> Option<&'static str> {
        match self {
            Self::Appearance => Some("Changes apply right away."),
            Self::Terminal => {
                Some("Applies to newly opened Terminals; running Terminals stay unaffected.")
            }
            Self::Code => Some("Editor options apply immediately to every open Code workspace."),
            Self::Shortcuts => Some(
                "Click a shortcut and press a new key combination. Bare Ctrl+letter keys stay reserved for the Terminal unless explicitly bound here.",
            ),
            Self::Github => Some("Issues and pull requests work through Git and the GitHub CLI."),
            Self::Updates => Some(
                "Oxide checks at launch and every few hours. A check that fails stays silent outside this page.",
            ),
        }
    }

    pub fn icon(self) -> LucideIcon {
        match self {
            Self::Appearance => LucideIcon::Palette,
            Self::Terminal => LucideIcon::SquareTerminal,
            Self::Code => LucideIcon::Code,
            Self::Shortcuts => LucideIcon::Keyboard,
            Self::Github => LucideIcon::Github,
            Self::Updates => LucideIcon::Download,
        }
    }

    pub fn test_id(self) -> &'static str {
        match self {
            Self::Appearance => "settings-tab-appearance",
            Self::Terminal => "settings-tab-terminal",
            Self::Code => "settings-tab-code",
            Self::Shortcuts => "settings-tab-shortcuts",
            Self::Github => "settings-tab-github",
            Self::Updates => "settings-tab-updates",
        }
    }
}

/// What Settings asks of the window around it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsEvent {
    /// Open a Terminal with this command typed and not run (a Package install's update command).
    TypeInTerminal(String),
}

impl EventEmitter<SettingsEvent> for SettingsView {}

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
    line_numbers: SelectEntity,
    render_whitespace: SelectEntity,
    auto_indent: SelectEntity,
    line_height: SelectEntity,
}

/// Settings page mounted in the centre pane.
pub struct SettingsView {
    active_section: SettingsSectionId,
    restore_session: bool,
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
    merged_pr_linger_select: SelectEntity,

    code_settings: CodeEditorSettings,
    code_selects: CodeSelects,
    language_tools: Vec<LanguageTool>,
    custom_lsp_language: Entity<InputState>,
    custom_lsp_path: Entity<InputState>,
    lsp_error: Option<String>,
    lsp_status: Option<String>,

    shortcut_search: Entity<InputState>,
    recording_shortcut: Option<ShortcutActionId>,
    /// The refusal shown under the row being recorded: its action and one sentence.
    shortcut_error: Option<(ShortcutActionId, String)>,

    tools: Option<Vec<ToolRow>>,
    github_status: Option<GithubAccountStatus>,
    github_checking: bool,
    installing_tool: Option<String>,
    sign_in_copied: bool,
    github_error: Option<String>,
    copied_update_cmd: bool,
    _copy_reset_task: Option<Task<()>>,

    focus_handle: FocusHandle,
    record_focus: FocusHandle,
    /// Tab stops of the System, Oxide Dark and Oxide Light theme cards.
    theme_focus: [FocusHandle; 3],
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
        let restore_session = restore_session_enabled(&storage);
        let code_settings = CodeEditorSettings::load(&storage);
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
        let merged_pr_linger_select = new_select(
            merged_pr_linger_options(),
            &merged_pr_linger_secs(&storage).to_string(),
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
            cx.new(|cx| InputState::new(window, cx).placeholder("Language server path or command"));
        let language_tools = CoreGlobal::read(cx).core.language_tools();

        let mut subscriptions = vec![
            cx.observe(&update_model, |_, _, cx| cx.notify()),
            cx.observe_global::<OxideTheme>(|_, cx| cx.notify()),
            cx.observe_global::<ShortcutsGlobal>(|_, cx| cx.notify()),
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
                    set_merged_pr_linger_secs(&storage, secs);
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
        Self::bind_code_select::<WordWrapOption>(
            &mut subscriptions,
            &code_selects.word_wrap,
            window,
            cx,
            |c, v| c.word_wrap = v,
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

        Self {
            active_section: SettingsSectionId::Appearance,
            restore_session,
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
            merged_pr_linger_select,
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
            theme_focus: [
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
            ],
            on_close,
            on_code_settings_changed,
            _subscriptions: subscriptions,
        }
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

    /// The Settings page's focus: holding it lets Tab walk its sections and controls.
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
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
                });
                cx.notify();
            },
        )
        .detach();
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
        match next.save(&storage) {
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
        self.code_settings = next.save(&storage);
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
        set(&sel.line_numbers, enum_value(&s.line_numbers), window, cx);
        set(
            &sel.render_whitespace,
            enum_value(&s.render_whitespace),
            window,
            cx,
        );
        set(&sel.auto_indent, enum_value(&s.auto_indent), window, cx);
        set(
            &sel.line_height,
            line_height_value(s.line_height),
            window,
            cx,
        );
    }

    fn capture_shortcut_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(target_id) = self.recording_shortcut else {
            return;
        };
        let key = ev.keystroke.key.as_str();
        let no_mods = !ev.keystroke.modifiers.control
            && !ev.keystroke.modifiers.platform
            && !ev.keystroke.modifiers.alt
            && !ev.keystroke.modifiers.shift;
        if key == "escape" && no_mods {
            self.recording_shortcut = None;
            self.shortcut_error = None;
            cx.notify();
            return;
        }
        if (key == "backspace" || key == "delete") && no_mods {
            let mut overrides = cx.global::<ShortcutsGlobal>().overrides.clone();
            overrides.insert(target_id, String::new());
            let storage = CoreGlobal::read(cx).storage.clone();
            ShortcutsGlobal::save_and_apply(overrides, &storage, cx);
            self.recording_shortcut = None;
            self.shortcut_error = None;
            cx.notify();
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
        if let Some(refusal) = shortcut_refusal(&shortcuts, target_id, &candidate, is_mac) {
            self.shortcut_error = Some((target_id, refusal));
            cx.notify();
            return;
        }

        let mut overrides = shortcuts.overrides;
        overrides.insert(target_id, candidate);
        let storage = CoreGlobal::read(cx).storage.clone();
        ShortcutsGlobal::save_and_apply(overrides, &storage, cx);
        self.recording_shortcut = None;
        self.shortcut_error = None;
        cx.notify();
    }
}

/// A Select `width` px wide at the default UI font, widening with the font so its text fits.
fn select_box(select: &SelectEntity, width: f32) -> AnyElement {
    div()
        .id("settings-select")
        .test_support()
        .w(rems(width / 16.0))
        .flex_none()
        .child(Select::new(select))
        .into_any_element()
}

fn kbd(p: OxidePalette, text: impl Into<SharedString>) -> AnyElement {
    Kbd::label(text)
        .flex()
        .items_center()
        .justify_center()
        .min_w(rems(1.375))
        .h(rems(1.375))
        .px_2()
        .py_0()
        .rounded_md()
        .border_1()
        .border_color(p.element_border)
        .bg(p.elevated)
        .text_size(text::XS)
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
            controls().child(switch(p, id, title, checked, on_toggle)),
        )
    }

    /// The preview of a theme card: its editor colours, or half dark and half light for System.
    fn swatch(mode: Option<bool>) -> AnyElement {
        let mono = SharedString::from(crate::theme::DEFAULT_MONO_FONT);
        let aa = |color| {
            div()
                .flex_1()
                .text_size(text::MD)
                .font_weight(FontWeight::SEMIBOLD)
                .font_family(mono.clone())
                .text_color(color)
                .child("Aa")
        };
        let dots = |pal: &OxidePalette| {
            h_flex()
                .gap(space::XS)
                .child(
                    div()
                        .size(rems(0.625))
                        .rounded_full()
                        .bg(pal.terminal_ansi[4]),
                )
                .child(
                    div()
                        .size(rems(0.625))
                        .rounded_full()
                        .bg(pal.terminal_ansi[2]),
                )
        };
        let frame = h_flex()
            .h(rems(3.625))
            .overflow_hidden()
            .rounded(radius::MD)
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
                    .p(space::SM)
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
                            .p(space::SM)
                            .items_end()
                            .rounded_l_md()
                            .bg(dark.editor_bg)
                            .child(aa(dark.editor_fg)),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .h_full()
                            .p(space::SM)
                            .items_end()
                            .justify_end()
                            .rounded_r_md()
                            .bg(light.editor_bg)
                            .child(dots(&light)),
                    )
                    .into_any_element()
            }
        }
    }

    fn theme_choice(
        &self,
        id: &'static str,
        name: &'static str,
        mode: Option<bool>,
        selected: bool,
        focus: &FocusHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = OxideTheme::read(cx).palette;
        let theme_name = name.to_string();
        let key_theme_name = theme_name.clone();
        div()
            .id(id)
            .test_support()
            .track_focus(focus)
            .role(Role::RadioButton)
            .aria_label(SharedString::from(name))
            .aria_selected(selected)
            .focus_visible(move |s| s.border_2().border_color(p.border_focused))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                if matches!(ev.keystroke.key.as_str(), "space" | "enter") {
                    let name = key_theme_name.clone();
                    this.update_appearance(move |a| a.theme_name = name, cx);
                    cx.stop_propagation();
                }
            }))
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .px(px(if selected { 5.0 } else { 6.0 }))
            .pt(px(if selected { 5.0 } else { 6.0 }))
            .pb(px(if selected { 7.0 } else { 8.0 }))
            .rounded(radius::LG)
            .when(selected, |el| el.border_2().border_color(p.text_accent))
            .when(!selected, |el| {
                el.border_1()
                    .border_color(p.border)
                    .hover(move |s| s.bg(p.elevated).border_color(p.element_border))
                    .active(move |s| s.bg(p.element_active).border_color(p.element_border))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                let name = theme_name.clone();
                this.update_appearance(move |a| a.theme_name = name, cx);
            }))
            .child(Self::swatch(mode))
            .child(
                h_flex()
                    .px(space::XXS)
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(text::XS)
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

    fn render_appearance(&mut self, p: OxidePalette, cx: &mut Context<Self>) -> AnyElement {
        let appearance = OxideTheme::read(cx).appearance.clone();
        let is_default = appearance == Appearance::default();
        let current = appearance.theme_name.as_str();

        let theme_row = block(
            v_flex()
                .gap(space::MD)
                .child(
                    div()
                        .text_size(text::SM)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child("Theme"),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap(space::MD)
                        .child(self.theme_choice(
                            "theme-system",
                            THEME_SYSTEM,
                            None,
                            current == THEME_SYSTEM,
                            &self.theme_focus[0],
                            cx,
                        ))
                        .child(self.theme_choice(
                            "theme-oxide-dark",
                            THEME_OXIDE_DARK,
                            Some(true),
                            current == THEME_OXIDE_DARK,
                            &self.theme_focus[1],
                            cx,
                        ))
                        .child(self.theme_choice(
                            "theme-oxide-light",
                            THEME_OXIDE_LIGHT,
                            Some(false),
                            current == THEME_OXIDE_LIGHT,
                            &self.theme_focus[2],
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
                        .child(button("fonts-retry",
                            "Retry",
                            ButtonKind::Normal,
                            self.system_fonts_loading,
                            Self::click(cx, |this, window, cx| this.load_system_fonts(window, cx)),
                        ))
                })
                .child(switch(
                    p,
                    "show-all-system-fonts",
                    "Show all system fonts",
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
                "Issues and pull requests",
                "Reviewing #544 · ready for merge",
                3,
                FontRole::Surfaces,
            ),
        ];
        let mut rows = vec![theme_row, fonts_row];
        for (title, sample, index, role) in roles {
            let selects = &self.font_selects[index];
            let family = appearance.font_family(role).to_string();
            let style = appearance.font_style(role);
            rows.push(row(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(space::XS)
                    .child(
                        div()
                            .text_size(text::SM)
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
        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_end()
            .gap(space::LG)
            .when_some(self.appearance_error.clone(), |el, err| {
                el.child(div().flex_1().child(error_text(p, err)))
            })
            .child(button(
                "appearance-restore-defaults-btn",
                "Restore defaults",
                ButtonKind::Normal,
                is_default,
                Self::click(cx, |this, window, cx| {
                    this.update_appearance(|a| *a = Appearance::default(), cx);
                    this.sync_font_selects(window, cx);
                }),
            ));
        div()
            .id("appearance-restore-defaults")
            .test_support()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::MD)
            .child(card(p, rows))
            .child(footer)
            .into_any_element()
    }

    fn render_terminal(&mut self, p: OxidePalette, cx: &mut Context<Self>) -> AnyElement {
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
                    div().w(rems(10.5)).flex_none().child(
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
                    "Load user configuration",
                    current.load_user_config,
                    Self::toggle(cx, |this, value, _, cx| {
                        let mut next = this.terminal_settings;
                        next.load_user_config = value;
                        this.save_terminal_settings(next, cx);
                    }),
                )),
            ),
        ];
        if let Some(err) = self.terminal_error.clone() {
            rows.push(block(error_text(p, err)));
        }
        rows.push(self.render_session_restore(p, cx));
        card(p, rows)
    }

    /// The **Session restore** row of the Terminal section.
    fn render_session_restore(&mut self, p: OxidePalette, cx: &mut Context<Self>) -> AnyElement {
        let toggle = Self::toggle(cx, |this, value, _, cx| {
            let storage = CoreGlobal::read(cx).storage.clone();
            set_restore_session(&storage, value);
            this.restore_session = value;
            cx.notify();
        });
        row(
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
                    "Restore Terminals and files at launch",
                    self.restore_session,
                    toggle,
                )),
        )
    }

    fn render_code(&mut self, p: OxidePalette, cx: &mut Context<Self>) -> AnyElement {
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
                Self::select_row(p, "Line height", None, &sel.line_height, 120.0),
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
                    .gap_2()
                    .items_center()
                    .flex_none()
                    .child(pill(p, pill_kind, pill_label, None))
                    .when(is_custom, |el| {
                        let id = SharedString::from(format!("settings-lsp-remove-{idx}"));
                        el.child(button(
                            id,
                            "Remove",
                            ButtonKind::Normal,
                            false,
                            Self::click(cx, move |this, window, cx| {
                                this.remove_language_server(&lang_remove, window, cx);
                            }),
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
                .gap(space::SM)
                .child(label(
                    p,
                    "Add or override language server",
                    Some(
                        "Enter a language name (for example go, java, ruby) and the path or command of its language server."
                            .into(),
                    ),
                    TOGGLE_NOTE_WIDTH,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .gap(space::SM)
                        .items_center()
                        .child(
                            div()
                                .id("settings-lsp-lang-input")
                                .test_support()
                                .w(rems(11.25))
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
                        .child(button("settings-lsp-save",
                            "Save",
                            ButtonKind::Primary,
                            false,
                            Self::click(cx, |this, window, cx| {
                                this.save_custom_language_server(window, cx);
                            }),
                        )),
                )
                .when_some(self.lsp_error.clone(), |col, msg| {
                    col.child(error_text(p, msg))
                })
                .when_some(self.lsp_status.clone(), |col, msg| {
                    col.child(
                        div()
                            .text_size(text::XS)
                            .text_color(p.success)
                            .child(msg),
                    )
                }),
        ));

        let language_servers = card(p, lsp_rows);

        v_flex()
            .w_full()
            .gap_2()
            .child(group_title(p, "Indentation"))
            .child(indentation)
            .child(group_title(p, "Display"))
            .child(display)
            .child(group_title(p, "Editing & scrolling"))
            .child(editing)
            .child(group_title(p, "Language servers"))
            .child(language_servers)
            .child(
                div()
                    .mt_1()
                    .child(h_flex().w_full().justify_end().child(button(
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
                self.lsp_status = Some(format!("Saved the language server for {normalized}."));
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
                self.lsp_status = Some(format!(
                    "Removed the custom language server for {language}."
                ));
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

    fn render_shortcuts(&mut self, p: OxidePalette, cx: &mut Context<Self>) -> AnyElement {
        let is_mac = cfg!(target_os = "macos");
        let shortcuts = cx.global::<ShortcutsGlobal>().clone();
        let raw_query = self.shortcut_search.read(cx).value().trim().to_string();
        let query = raw_query.to_lowercase();
        let has_overrides = !shortcuts.overrides.is_empty();

        let toolbar = h_flex()
            .w_full()
            .items_center()
            .gap_2()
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
            ));

        let mut groups: Vec<AnyElement> = Vec::new();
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
            let mut rows: Vec<AnyElement> = Vec::new();
            for spec in specs {
                let id = spec.id;
                let row_error = self
                    .shortcut_error
                    .as_ref()
                    .filter(|(error_id, _)| *error_id == id)
                    .map(|(_, message)| message.clone());
                let binding = shortcuts.binding(id).to_string();
                let recording = self.recording_shortcut == Some(id);
                let parsed_binding = ParsedShortcut::parse(&binding);
                let is_custom = match (&parsed_binding, ParsedShortcut::parse(spec.default_binding))
                {
                    (Some(cur), Some(def)) => !cur.same_on_os(&def, is_mac),
                    _ => binding != spec.default_binding,
                };
                let parts = format_shortcut_parts(&binding, is_mac);
                let duplicates: Vec<&str> = if binding.is_empty() {
                    Vec::new()
                } else {
                    SHORTCUT_SPECS
                        .iter()
                        .filter(|other| {
                            other.id != id
                                && (shortcuts.binding(other.id).eq_ignore_ascii_case(&binding)
                                    || parsed_binding.as_ref().is_some_and(|cur| {
                                        ParsedShortcut::parse(shortcuts.binding(other.id))
                                            .is_some_and(|other_p| cur.same_on_os(&other_p, is_mac))
                                    }))
                        })
                        .map(|other| other.label)
                        .collect()
                };
                let terminal_conflict = !binding.is_empty()
                    && ParsedShortcut::parse(&binding)
                        .is_some_and(|parsed| parsed.is_terminal_conflict(is_mac))
                    && (is_custom || spec.scope != ShortcutScope::Code);
                // Stable per action, so the ids survive filtering and reordering.
                let key = format!("{id:?}");
                rows.push(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(space::LG)
                        .px_4()
                        .py_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(space::XS)
                                .child(
                                    div()
                                        .text_size(text::SM)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.text)
                                        .child(spec.label),
                                )
                                .when(!duplicates.is_empty(), |col| {
                                    col.child(error_text(
                                        p,
                                        format!("Also assigned to {}", duplicates.join(", ")),
                                    ))
                                })
                                .when(terminal_conflict, |col| {
                                    col.child(error_text(p, "Conflicts with Terminal control key"))
                                })
                                .when_some(row_error, |col, message| {
                                    col.child(
                                        div()
                                            .id(SharedString::from(format!("sc-error-{key}")))
                                            .test_support()
                                            .child(error_text(p, message)),
                                    )
                                }),
                        )
                        .child(
                            controls()
                                .child(
                                    h_flex()
                                        .id(SharedString::from(format!("sc-bind-{key}")))
                                        .test_support()
                                        .min_w(rems(7.0))
                                        .min_h(rems(1.875))
                                        .px(space::SM)
                                        .py_1()
                                        .gap(space::XS)
                                        .items_center()
                                        .justify_center()
                                        .rounded(radius::MD)
                                        .border_1()
                                        .border_color(if recording {
                                            p.text_accent
                                        } else {
                                            p.border
                                        })
                                        .bg(p.background)
                                        .hover(move |s| {
                                            s.bg(p.elevated).border_color(p.element_border)
                                        })
                                        .active(move |s| {
                                            s.bg(p.element_active).border_color(p.text_accent)
                                        })
                                        .text_size(text::XS)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if parts.is_empty() && !recording {
                                            p.text_muted
                                        } else {
                                            p.text_bright
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if this.recording_shortcut == Some(id) {
                                                this.recording_shortcut = None;
                                            } else {
                                                this.recording_shortcut = Some(id);
                                                this.record_focus.focus(window, cx);
                                            }
                                            this.shortcut_error = None;
                                            cx.notify();
                                        }))
                                        .when(recording, |el| {
                                            el.child(
                                                div()
                                                    .id("sc-recording")
                                                    .test_support()
                                                    .child("Press keys…"),
                                            )
                                        })
                                        .when(!recording && parts.is_empty(), |el| {
                                            el.child("Unassigned")
                                        })
                                        .when(!recording, |el| {
                                            el.children(
                                                parts.iter().map(|part| kbd(p, part.clone())),
                                            )
                                        }),
                                )
                                .when(is_custom, |el| {
                                    el.child(button(
                                        SharedString::from(format!("sc-reset-{key}")),
                                        "Reset",
                                        ButtonKind::Normal,
                                        false,
                                        Self::click(cx, move |this, _, cx| {
                                            let mut next =
                                                cx.global::<ShortcutsGlobal>().overrides.clone();
                                            next.remove(&id);
                                            let storage = CoreGlobal::read(cx).storage.clone();
                                            ShortcutsGlobal::save_and_apply(next, &storage, cx);
                                            this.recording_shortcut = None;
                                            this.shortcut_error = None;
                                            cx.notify();
                                        }),
                                    ))
                                }),
                        )
                        .into_any_element(),
                );
            }
            groups.push(
                v_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        div()
                            .text_size(text::XS)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text_muted)
                            .child(category.label().to_uppercase()),
                    )
                    .child(card(p, rows))
                    .into_any_element(),
            );
        }

        v_flex()
            .track_focus(&self.record_focus)
            // While recording, the app's shortcuts step aside so the keys reach the recorder.
            .when(self.recording_shortcut.is_some(), |el| {
                el.key_context(SHORTCUT_RECORDER_CONTEXT)
            })
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if this.recording_shortcut.is_some() {
                    this.capture_shortcut_key(ev, cx);
                    cx.stop_propagation();
                }
            }))
            .w_full()
            .gap(space::LG)
            .child(toolbar)
            .children(groups.is_empty().then(|| {
                note_text(
                    p,
                    format!("No shortcuts match “{raw_query}”."),
                    SECTION_NOTE_WIDTH,
                )
                .into_any_element()
            }))
            .children(groups)
            .into_any_element()
    }

    fn render_github(&mut self, p: OxidePalette, cx: &mut Context<Self>) -> AnyElement {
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

        let account_row = row(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_start()
                .gap(space::MD)
                .child(
                    div()
                        .flex_none()
                        .mt(space::XXS)
                        .child(Icon::new(LucideIcon::Github).size_5().text_color(p.text)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(space::XS)
                        .child(
                            h_flex()
                                .items_center()
                                .gap(space::SM)
                                .child(
                                    div()
                                        .text_size(text::SM)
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
                    ))
                })
                .child(button(
                    "settings-gh-recheck",
                    if self.github_checking {
                        "Checking…"
                    } else {
                        "Recheck"
                    },
                    ButtonKind::Normal,
                    busy,
                    Self::click(cx, |this, _, cx| this.load_github(cx)),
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
                            SharedString::from(format!("install-tool-{id}")),
                            if self.installing_tool.as_deref() == Some(tool.id.as_str()) {
                                "Installing…".to_string()
                            } else {
                                format!("Install {name}")
                            },
                            ButtonKind::Normal,
                            busy,
                            Self::click(cx, move |this, _, cx| this.install_tool(id.clone(), cx)),
                        )
                    } else {
                        button(
                            SharedString::from(format!("guide-tool-{id}")),
                            "Installation guide ↗",
                            ButtonKind::Normal,
                            self.installing_tool.is_some(),
                            Self::click(cx, move |this, _, cx| this.open_guide(guide.clone(), cx)),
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
                                        .text_size(text::XS)
                                        .font_family(SharedString::from(
                                            crate::theme::DEFAULT_MONO_FONT,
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
        v_flex()
            .w_full()
            .gap_2()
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
                            "Keep merged pull requests",
                            Some("How long a merged pull request stays visible in the list before disappearing."),
                            &self.merged_pr_linger_select,
                            148.0,
                        ))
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

    fn render_updates(&mut self, p: OxidePalette, cx: &mut Context<Self>) -> AnyElement {
        let state = UpdatesGlobal::read(cx).model.read(cx).state().clone();
        let development = state.channel == InstallChannel::Development;
        let busy = state.checking || !matches!(state.operation, UpdateOperation::Idle);
        let version = if state.current_version.is_empty() {
            env!("CARGO_PKG_VERSION").to_string()
        } else {
            state.current_version.clone()
        };
        let check_failed = state.last_check.is_some_and(|check| !check.succeeded);

        let status = if development {
            "This is a development build: it does not check for updates.".to_string()
        } else if state.checking {
            "Checking…".to_string()
        } else {
            match (state.last_check, &state.available) {
                (None, _) => "Not checked yet".to_string(),
                (Some(check), _) if !check.succeeded => format!(
                    "Last check failed on {}: Oxide could not reach the update server. Check your connection and retry.",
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

        let check_label = if state.checking {
            "Checking…"
        } else if check_failed {
            "Retry"
        } else {
            "Check for updates"
        };
        let mut rows = vec![row(
            label(p, format!("Oxide {version}"), None, SECTION_NOTE_WIDTH)
                .child(
                    note_text(p, status.clone(), SECTION_NOTE_WIDTH)
                        .id("updates-status")
                        .test_support()
                        .aria_label(status),
                )
                .when_some(last_success_note, |col, text| {
                    col.child(note_text(p, text, SECTION_NOTE_WIDTH))
                }),
            controls().when(!development, |el| {
                el.child(
                    Button::new("updates-check-now")
                        .outline()
                        .with_size(ButtonRole::Command.size())
                        .flex_none()
                        .disabled(busy || !state.channel.checks())
                        .material_loading(
                            "updates-check-spinner",
                            state.checking,
                            None,
                            check_label,
                            Size::XSmall,
                        )
                        .on_click(|_, _, cx| updates::check_now(cx)),
                )
            }),
        )];

        if let Some(available) = state.available.clone().filter(|_| !development) {
            let package = update_status::package_install(state.channel);
            let progress = update_status::progress_label(state.operation);
            let pct: Option<f32> = match state.operation {
                UpdateOperation::Downloading { downloaded, total } => total
                    .filter(|t| *t > 0)
                    .map(|t| (downloaded as f64 / t as f64 * 100.0) as f32),
                _ => None,
            };
            let installed_text = match state.operation {
                UpdateOperation::Installed { staged: true } => {
                    Some("Update staged. Restart Oxide to apply.")
                }
                UpdateOperation::Installed { staged: false } => {
                    Some("Update installed. Restart Oxide to apply.")
                }
                _ => None,
            };
            let installed = matches!(state.operation, UpdateOperation::Installed { .. });
            let installing = progress.is_some();
            let failure = state.error.clone().filter(|_| !installing).map(|reason| {
                format!(
                    "The update failed: {}. Oxide {version} keeps running.",
                    reason.trim_end_matches('.')
                )
            });
            let can_install = state.channel == InstallChannel::InApp
                && state.install_location != InstallLocation::MoveToApplications
                && !installed;
            let install_label = if let Some(progress) = &progress {
                progress.clone()
            } else if failure.is_some() {
                "Retry".to_string()
            } else {
                "Install update".to_string()
            };
            let notes_url = available.release_notes_url.clone();
            rows.push(block(
                v_flex()
                    .gap(space::SM)
                    .child(
                        h_flex().child(
                            Button::new("updates-release-notes")
                                .link()
                                .with_size(ButtonRole::Command.size())
                                .icon(Icon::new(IconName::ExternalLink).size(icon::SM))
                                .label(format!("Release notes for {}", available.version))
                                .tooltip(notes_url.clone())
                                .on_click(move |_, _, cx| {
                                    let core = std::sync::Arc::clone(&CoreGlobal::read(cx).core);
                                    oxide_core::diag::best_effort(
                                        "open release notes",
                                        core.open_link(&notes_url),
                                    );
                                }),
                        ),
                    )
                    .when_some(installed_text, |col, text| {
                        col.child(note_text(p, text, SECTION_NOTE_WIDTH))
                    })
                    .when_some(pct, |col, pct| {
                        col.child(Progress::new("updates-download-progress").value(pct))
                    })
                    .when(
                        state.install_location == InstallLocation::MoveToApplications,
                        |col| {
                            col.child(
                                div().text_size(text::XS).text_color(p.warning).child(
                                    "Move Oxide.app to Applications to enable in-app updates.",
                                ),
                            )
                        },
                    )
                    .when_some(failure, |col, text| {
                        col.child(
                            error_text(p, text.clone())
                                .id("updates-install-error")
                                .test_support()
                                .aria_label(text),
                        )
                    })
                    .when_some(package, |col, package| {
                        col.child(self.render_package_install(p, package, cx))
                    })
                    .when(can_install, |col| {
                        col.child(
                            h_flex().child(
                                Button::new("updates-install-now")
                                    .primary()
                                    .with_size(ButtonRole::Command.size())
                                    .flex_none()
                                    .material_loading(
                                        "updates-install-spinner",
                                        installing,
                                        None,
                                        install_label,
                                        Size::XSmall,
                                    )
                                    .on_click(|_, _, cx| updates::install_now(cx)),
                            ),
                        )
                    })
                    .when(installed, |col| {
                        col.child(h_flex().child(button(
                            "updates-restart-now",
                            "Restart to apply",
                            ButtonKind::Primary,
                            false,
                            Box::new(|_, _, cx| updates::restart_to_apply(cx)),
                        )))
                    }),
            ));
        }
        card(p, rows)
    }

    /// A Package install: the sentence that explains the package-manager command, the command,
    /// and the action that types it in a new Terminal without running it (like the `gh` fix).
    fn render_package_install(
        &mut self,
        p: OxidePalette,
        package: update_status::PackageInstall,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let command = package.command;
        v_flex()
            .gap(space::SM)
            .child(
                note_text(p, package.sentence, SECTION_NOTE_WIDTH)
                    .id("updates-package-note")
                    .test_support()
                    .aria_label(package.sentence),
            )
            .child(
                div()
                    .text_size(text::XS)
                    .font_family(SharedString::from(crate::theme::DEFAULT_MONO_FONT))
                    .text_color(p.text)
                    .child(command),
            )
            .child(
                h_flex()
                    .gap(space::SM)
                    .child(button(
                        "updates-type-command",
                        "Open in Terminal",
                        ButtonKind::Normal,
                        false,
                        Self::click(cx, move |_, _, cx| {
                            cx.emit(SettingsEvent::TypeInTerminal(command.to_string()));
                        }),
                    ))
                    .child(
                        Button::new("updates-copy-cmd")
                            .ghost()
                            .with_size(ButtonRole::Command.size())
                            .flex_none()
                            .label(if self.copied_update_cmd {
                                "Copied"
                            } else {
                                "Copy"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    command.to_string(),
                                ));
                                this.copied_update_cmd = true;
                                cx.notify();
                                this._copy_reset_task = Some(cx.spawn(async move |weak, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(1500))
                                        .await;
                                    let _updated = weak.update(cx, |this, cx| {
                                        this.copied_update_cmd = false;
                                        cx.notify();
                                    });
                                }));
                            })),
                    ),
            )
            .into_any_element()
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = OxideTheme::read(cx).palette;
        let on_close = Rc::clone(&self.on_close);
        let section = self.active_section;

        let nav = v_flex()
            .id("settings-nav")
            .test_support()
            .w(NAV_WIDTH)
            .flex_none()
            .h_full()
            .pt(space::XL)
            .pl(space::XL)
            .gap(space::XXS)
            .children(SettingsSectionId::ALL.into_iter().map(|sec| {
                let active = sec == section;
                Button::new(sec.test_id())
                    .ghost()
                    .accessibility_label(sec.label())
                    .selected(active)
                    .w_full()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_section(sec, window, cx);
                    }))
                    .child(
                        h_flex()
                            .w_full()
                            .gap(space::SM)
                            .items_center()
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .child(Icon::new(sec.icon()).size(icon::SM).flex_shrink_0())
                            .child(sec.label()),
                    )
            }));

        let body = match section {
            SettingsSectionId::Appearance => self.render_appearance(p, cx),
            SettingsSectionId::Terminal => self.render_terminal(p, cx),
            SettingsSectionId::Code => self.render_code(p, cx),
            SettingsSectionId::Shortcuts => self.render_shortcuts(p, cx),
            SettingsSectionId::Github => self.render_github(p, cx),
            SettingsSectionId::Updates => self.render_updates(p, cx),
        };

        // The section title is the page heading; Settings itself needs no title band.
        let header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(space::LG)
            .child(
                div()
                    .id("settings-section-title")
                    .test_support()
                    .min_w_0()
                    .text_size(text::LG)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_bright)
                    .child(section.label()),
            )
            .child(
                Button::new("settings-close")
                    .ghost()
                    .with_size(ButtonRole::Toolbar.size())
                    .icon(Icon::new(IconName::Close).size(icon::SM))
                    .accessibility_label("Close Settings")
                    .tooltip("Close Settings (Esc)")
                    .on_click(move |_, window, cx| on_close(window, cx)),
            );

        let content = v_flex()
            .id(("settings-active-section", section as usize))
            .test_support()
            .w_full()
            .gap(space::SM)
            .pt(space::XL)
            .pl(space::XL)
            .pr(space::XL)
            .pb(space::XXL)
            .child(header)
            .when_some(section.description(), |col, text| {
                col.child(note_text(p, text, SECTION_NOTE_WIDTH))
            })
            .child(div().pt(space::SM).child(body));

        v_flex()
            .id("settings-view")
            .test_support()
            .track_focus(&self.focus_handle)
            .key_context(SETTINGS_CONTEXT)
            .on_action(cx.listener(|this, _: &CloseSettings, window, cx| {
                if this.recording_shortcut.take().is_some() {
                    cx.notify();
                } else {
                    (this.on_close)(window, cx);
                }
            }))
            .size_full()
            .bg(p.background)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if this.recording_shortcut.is_some() {
                    this.capture_shortcut_key(ev, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                h_flex()
                    .size_full()
                    .items_start()
                    .child(nav)
                    // The id lives on a wrapper: `overflow_y_scrollbar()` replaces the id of the
                    // element it wraps. The scrollbar runs at this area's edge, past the content's
                    // right padding.
                    .child(
                        div()
                            .id("settings-scroll-area")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(v_flex().size_full().overflow_y_scrollbar().child(content)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_are_listed_in_one_column_with_session_restore_inside_terminal() {
        let labels: Vec<&str> = SettingsSectionId::ALL.iter().map(|s| s.label()).collect();
        assert_eq!(
            labels,
            [
                "Appearance",
                "Terminal",
                "Code",
                "Updates",
                "Shortcuts",
                "GitHub"
            ]
        );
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

        let assets = crate::assets::OxideAssets;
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
}
