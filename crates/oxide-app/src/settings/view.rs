//! Retained [`SettingsView`] entity with all 7 Oxide settings sections.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, IndexPath, Selectable as _, Sizable as _,
    StyledExt as _, h_flex, scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, Window,
    div, px, rgb,
};
use oxide_core::{
    AvailableShell, GithubAccountStatus, InstallChannel, InstallLocation, LanguageTool,
    TerminalSettings, UpdateOperation,
};

use crate::bridge::{CoreGlobal, run_core};
use crate::editor::settings::{
    AutoIndentOption, CodeEditorSettings, CursorBlinkingOption, CursorStyleOption,
    LINE_HEIGHT_OPTIONS, LineNumbersOption, RenderWhitespaceOption, TAB_SIZE_OPTIONS,
    WordWrapOption,
};
use crate::shortcuts::{
    SHORTCUT_SPECS, ShortcutActionId, ShortcutCategory, ShortcutsGlobal, format_shortcut,
};
use crate::theme::{
    Appearance, FontRole, OxidePalette, OxideTheme, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT,
    apply_theme,
};
use crate::updates::{self, UpdatesGlobal};
use crate::workspace::session::{restore_session_enabled, set_restore_session};

pub type SettingsCallback = Rc<dyn Fn(&mut Window, &mut App)>;

const RECOMMENDED_FONTS: &[&str] = &[
    "Inter",
    "JetBrains Mono",
    "Geist",
    "Geist Mono",
    "SF Pro Text",
    "SF Mono",
    "Segoe UI",
    "Cascadia Code",
    "Fira Code",
    "IBM Plex Mono",
    "Roboto",
    "Ubuntu",
    "Menlo",
    "Consolas",
];

const FONT_WEIGHTS: &[(u16, &str)] = &[
    (400, "Regular"),
    (500, "Medium"),
    (600, "Semibold"),
    (700, "Bold"),
];

const FONT_SIZES: &[u16] = &[11, 12, 13, 14, 15, 16, 17, 18, 19, 20];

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
    Session,
    Shortcuts,
    Github,
    Updates,
}

impl SettingsSectionId {
    pub const ALL: [Self; 7] = [
        Self::Appearance,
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
            Self::Terminal => "Terminal",
            Self::Code => "Code",
            Self::Session => "Session",
            Self::Shortcuts => "Shortcuts",
            Self::Github => "GitHub",
            Self::Updates => "Updates",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Appearance => "Changes apply right away.",
            Self::Terminal => "Default shell and startup environment.",
            Self::Code => "Editor behavior and language server tooling.",
            Self::Session => "Startup restoration for Projects, Terminals, and Code.",
            Self::Shortcuts => {
                "Click a binding to record a new shortcut (Esc cancels, Backspace clears)."
            }
            Self::Github => "GitHub CLI authentication used by Issues and Pull requests.",
            Self::Updates => "Application version and update channel.",
        }
    }

    pub fn test_id(self) -> &'static str {
        match self {
            Self::Appearance => "settings-tab-appearance",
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

struct FontRoleSelects {
    role: FontRole,
    family: Entity<SelectState<SearchableVec<SelectOption>>>,
    weight: Entity<SelectState<SearchableVec<SelectOption>>>,
    size: Entity<SelectState<SearchableVec<SelectOption>>>,
}

/// Full Settings surface mounted in the centre pane.
pub struct SettingsView {
    active_section: SettingsSectionId,
    restore_session: bool,
    appearance_error: Option<String>,
    show_all_fonts: bool,
    system_fonts: Option<Vec<String>>,
    system_fonts_loading: bool,
    font_selects: [FontRoleSelects; 4],

    shells: Vec<AvailableShell>,
    terminal_settings: Option<TerminalSettings>,
    terminal_error: Option<String>,
    shell_select: Entity<SelectState<SearchableVec<SelectOption>>>,

    code_settings: CodeEditorSettings,
    tab_size_select: Entity<SelectState<SearchableVec<SelectOption>>>,
    line_height_select: Entity<SelectState<SearchableVec<SelectOption>>>,
    cursor_style_select: Entity<SelectState<SearchableVec<SelectOption>>>,
    cursor_blink_select: Entity<SelectState<SearchableVec<SelectOption>>>,
    language_tools: Vec<LanguageTool>,
    installing_language: Option<String>,
    language_error: Option<String>,

    shortcut_search: Entity<InputState>,
    recording_shortcut: Option<ShortcutActionId>,
    shortcut_error: Option<String>,

    github_status: Option<GithubAccountStatus>,
    github_loading: bool,
    copied_update_cmd: bool,
    _copy_reset_task: Option<Task<()>>,

    focus_handle: FocusHandle,
    record_focus: FocusHandle,
    on_close: SettingsCallback,
    on_code_settings_changed: SettingsCallback,
    _subscriptions: Vec<Subscription>,
}

fn font_options(
    current: &str,
    show_all: bool,
    system_fonts: Option<&Vec<String>>,
) -> Vec<SelectOption> {
    let mut names: Vec<String> = RECOMMENDED_FONTS.iter().map(|s| (*s).to_string()).collect();
    if show_all && let Some(sys) = system_fonts {
        for f in sys {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(f)) {
                names.push(f.clone());
            }
        }
    }
    if !current.is_empty() && !names.iter().any(|n| n == current) {
        names.insert(0, current.to_string());
    }
    names
        .into_iter()
        .map(|n| SelectOption::new(n.clone(), n))
        .collect()
}

fn weight_options() -> Vec<SelectOption> {
    FONT_WEIGHTS
        .iter()
        .map(|(w, label)| SelectOption::new(*label, w.to_string()))
        .collect()
}

fn size_options() -> Vec<SelectOption> {
    FONT_SIZES
        .iter()
        .map(|s| SelectOption::new(format!("{s} px"), s.to_string()))
        .collect()
}

fn cursor_style_value(style: CursorStyleOption) -> &'static str {
    match style {
        CursorStyleOption::Line => "line",
        CursorStyleOption::Block => "block",
        CursorStyleOption::Underline => "underline",
        _ => "line",
    }
}

fn cursor_style_from_value(val: &str) -> CursorStyleOption {
    match val {
        "block" => CursorStyleOption::Block,
        "underline" => CursorStyleOption::Underline,
        _ => CursorStyleOption::Line,
    }
}

fn cursor_blink_value(blink: CursorBlinkingOption) -> &'static str {
    match blink {
        CursorBlinkingOption::Blink => "blink",
        CursorBlinkingOption::Smooth => "smooth",
        CursorBlinkingOption::Solid => "solid",
        _ => "blink",
    }
}

fn cursor_blink_from_value(val: &str) -> CursorBlinkingOption {
    match val {
        "smooth" => CursorBlinkingOption::Smooth,
        "solid" => CursorBlinkingOption::Solid,
        _ => CursorBlinkingOption::Blink,
    }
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
                let fam_str = appearance.font_family(role).to_string();
                let typo = appearance.font_style(role);
                let f_opts = font_options(&fam_str, false, None);
                let f_idx = f_opts.iter().position(|o| o.value.as_ref() == fam_str);
                let family = cx.new(|cx| {
                    SelectState::new(
                        SearchableVec::new(f_opts),
                        f_idx.map(|i| IndexPath::default().row(i)),
                        window,
                        cx,
                    )
                    .searchable(true)
                });

                let w_opts = weight_options();
                let w_str = typo.weight.to_string();
                let w_idx = w_opts.iter().position(|o| o.value.as_ref() == w_str);
                let weight = cx.new(|cx| {
                    SelectState::new(
                        SearchableVec::new(w_opts),
                        w_idx.map(|i| IndexPath::default().row(i)),
                        window,
                        cx,
                    )
                });

                let s_opts = size_options();
                let s_str = typo.size.to_string();
                let s_idx = s_opts.iter().position(|o| o.value.as_ref() == s_str);
                let size = cx.new(|cx| {
                    SelectState::new(
                        SearchableVec::new(s_opts),
                        s_idx.map(|i| IndexPath::default().row(i)),
                        window,
                        cx,
                    )
                });

                FontRoleSelects {
                    role,
                    family,
                    weight,
                    size,
                }
            };

        let font_selects = [
            make_role_selects(FontRole::Ui, window, cx),
            make_role_selects(FontRole::Code, window, cx),
            make_role_selects(FontRole::Terminal, window, cx),
            make_role_selects(FontRole::Surfaces, window, cx),
        ];

        let shell_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(Vec::<SelectOption>::new()),
                None,
                window,
                cx,
            )
        });

        let tab_opts: Vec<SelectOption> = TAB_SIZE_OPTIONS
            .iter()
            .map(|sz| SelectOption::new(format!("{sz} spaces"), sz.to_string()))
            .collect();
        let tab_idx = tab_opts
            .iter()
            .position(|o| o.value.as_ref() == code_settings.tab_size.to_string());
        let tab_size_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(tab_opts),
                tab_idx.map(|i| IndexPath::default().row(i)),
                window,
                cx,
            )
        });

        let lh_opts: Vec<SelectOption> = LINE_HEIGHT_OPTIONS
            .iter()
            .map(|lh| {
                let label = if *lh == 0.0 {
                    "Auto".to_string()
                } else {
                    format!("{lh:.1}")
                };
                SelectOption::new(label, format!("{lh:.1}"))
            })
            .collect();
        let lh_idx = LINE_HEIGHT_OPTIONS
            .iter()
            .position(|lh| (code_settings.line_height - lh).abs() < 0.05);
        let line_height_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(lh_opts),
                lh_idx.map(|i| IndexPath::default().row(i)),
                window,
                cx,
            )
        });

        let cs_opts = vec![
            SelectOption::new("Line", "line"),
            SelectOption::new("Block", "block"),
            SelectOption::new("Underline", "underline"),
        ];
        let cs_val = cursor_style_value(code_settings.cursor_style);
        let cs_idx = cs_opts.iter().position(|o| o.value.as_ref() == cs_val);
        let cursor_style_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(cs_opts),
                cs_idx.map(|i| IndexPath::default().row(i)),
                window,
                cx,
            )
        });

        let cb_opts = vec![
            SelectOption::new("Blink", "blink"),
            SelectOption::new("Smooth", "smooth"),
            SelectOption::new("Solid", "solid"),
        ];
        let cb_val = cursor_blink_value(code_settings.cursor_blinking);
        let cb_idx = cb_opts.iter().position(|o| o.value.as_ref() == cb_val);
        let cursor_blink_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(cb_opts),
                cb_idx.map(|i| IndexPath::default().row(i)),
                window,
                cx,
            )
        });

        let shortcut_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search shortcuts…"));

        let mut subscriptions = vec![
            cx.observe(&update_model, |_, _, cx| cx.notify()),
            cx.observe_global::<OxideTheme>(|_, cx| cx.notify()),
            cx.observe_global::<ShortcutsGlobal>(|_, cx| cx.notify()),
        ];

        for fs in &font_selects {
            let role = fs.role;
            subscriptions.push(cx.subscribe(
                &fs.family,
                move |this, _, ev: &SelectEvent<SearchableVec<SelectOption>>, cx| {
                    if let SelectEvent::Confirm(Some(val)) = ev {
                        let fam = val.to_string();
                        this.update_appearance(
                            |a| match role {
                                FontRole::Ui => a.fonts.ui = fam,
                                FontRole::Code => a.fonts.code = fam,
                                FontRole::Terminal => a.fonts.terminal = fam,
                                FontRole::Surfaces => a.fonts.surfaces = Some(fam),
                            },
                            cx,
                        );
                    }
                },
            ));
            subscriptions.push(cx.subscribe(
                &fs.weight,
                move |this, _, ev: &SelectEvent<SearchableVec<SelectOption>>, cx| {
                    if let SelectEvent::Confirm(Some(val)) = ev
                        && let Ok(w) = val.parse::<u16>()
                    {
                        this.update_appearance(
                            |a| match role {
                                FontRole::Ui => a.typography.ui.weight = w,
                                FontRole::Code => a.typography.code.weight = w,
                                FontRole::Terminal => a.typography.terminal.weight = w,
                                FontRole::Surfaces => {
                                    let mut t = a.typography.surfaces.unwrap_or(a.typography.ui);
                                    t.weight = w;
                                    a.typography.surfaces = Some(t);
                                }
                            },
                            cx,
                        );
                    }
                },
            ));
            subscriptions.push(cx.subscribe(
                &fs.size,
                move |this, _, ev: &SelectEvent<SearchableVec<SelectOption>>, cx| {
                    if let SelectEvent::Confirm(Some(val)) = ev
                        && let Ok(sz) = val.parse::<u16>()
                    {
                        this.update_appearance(
                            |a| match role {
                                FontRole::Ui => a.typography.ui.size = sz,
                                FontRole::Code => a.typography.code.size = sz,
                                FontRole::Terminal => a.typography.terminal.size = sz,
                                FontRole::Surfaces => {
                                    let mut t = a.typography.surfaces.unwrap_or(a.typography.ui);
                                    t.size = sz;
                                    a.typography.surfaces = Some(t);
                                }
                            },
                            cx,
                        );
                    }
                },
            ));
        }

        subscriptions.push(cx.subscribe(
            &shell_select,
            |this, _, ev: &SelectEvent<SearchableVec<SelectOption>>, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev
                    && let Some(sh) = this.shells.iter().find(|s| s.label == val.as_ref())
                    && let Some(mut next) = this.terminal_settings
                {
                    next.shell = sh.kind;
                    this.save_terminal_settings(next, cx);
                }
            },
        ));

        subscriptions.push(cx.subscribe_in(
            &tab_size_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<SelectOption>>, window, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev
                    && let Ok(sz) = val.parse::<u16>()
                {
                    this.update_code_settings(|c| c.tab_size = sz, window, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &line_height_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<SelectOption>>, window, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev
                    && let Ok(lh) = val.parse::<f32>()
                {
                    this.update_code_settings(|c| c.line_height = lh, window, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &cursor_style_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<SelectOption>>, window, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev {
                    let style = cursor_style_from_value(val.as_ref());
                    this.update_code_settings(|c| c.cursor_style = style, window, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &cursor_blink_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<SelectOption>>, window, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev {
                    let blink = cursor_blink_from_value(val.as_ref());
                    this.update_code_settings(|c| c.cursor_blinking = blink, window, cx);
                }
            },
        ));

        Self {
            active_section: SettingsSectionId::Appearance,
            restore_session,
            appearance_error: None,
            show_all_fonts: false,
            system_fonts: None,
            system_fonts_loading: false,
            font_selects,
            shells: Vec::new(),
            terminal_settings: None,
            terminal_error: None,
            shell_select,
            code_settings,
            tab_size_select,
            line_height_select,
            cursor_style_select,
            cursor_blink_select,
            language_tools: Vec::new(),
            installing_language: None,
            language_error: None,
            shortcut_search,
            recording_shortcut: None,
            shortcut_error: None,
            github_status: None,
            github_loading: false,
            copied_update_cmd: false,
            _copy_reset_task: None,
            focus_handle: cx.focus_handle(),
            record_focus: cx.focus_handle(),
            on_close,
            on_code_settings_changed,
            _subscriptions: subscriptions,
        }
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
            SettingsSectionId::Github => self.load_github_status(cx),
            _ => {}
        }
        cx.notify();
    }

    fn sync_font_selects(&self, window: &mut Window, cx: &mut App) {
        let appearance = OxideTheme::read(cx).appearance.clone();
        let show_all = self.show_all_fonts;
        let sys_fonts = self.system_fonts.as_ref();
        for fs in &self.font_selects {
            let fam = appearance.font_family(fs.role).to_string();
            let typo = appearance.font_style(fs.role);
            let opts = font_options(&fam, show_all, sys_fonts);
            let idx = opts.iter().position(|o| o.value.as_ref() == fam);
            fs.family.update(cx, |s, cx| {
                s.set_items(SearchableVec::new(opts), window, cx);
                s.set_selected_index(idx.map(|i| IndexPath::default().row(i)), window, cx);
            });
            fs.weight.update(cx, |s, cx| {
                s.set_selected_value(&SharedString::from(typo.weight.to_string()), window, cx);
            });
            fs.size.update(cx, |s, cx| {
                s.set_selected_value(&SharedString::from(typo.size.to_string()), window, cx);
            });
        }
    }

    fn load_system_fonts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.system_fonts_loading || self.system_fonts.is_some() {
            self.sync_font_selects(window, cx);
            return;
        }
        self.system_fonts_loading = true;
        cx.notify();
        let window_handle = window.window_handle();
        run_core(
            cx,
            |_| oxide_core::system_fonts(),
            move |this, fonts, cx| {
                this.system_fonts_loading = false;
                this.system_fonts = Some(fonts);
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
            move |this, (shells, settings_res), cx| {
                this.shells = shells.clone();
                match settings_res {
                    Ok(s) => {
                        this.terminal_settings = Some(s);
                        this.terminal_error = None;
                        let opts: Vec<SelectOption> = shells
                            .iter()
                            .map(|sh| SelectOption::new(sh.label.clone(), sh.label.clone()))
                            .collect();
                        let idx = shells.iter().position(|sh| sh.kind == s.shell);
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            this.shell_select.update(cx, |sel, cx| {
                                sel.set_items(SearchableVec::new(opts), window, cx);
                                sel.set_selected_index(
                                    idx.map(|i| IndexPath::default().row(i)),
                                    window,
                                    cx,
                                );
                            });
                        });
                    }
                    Err(e) => this.terminal_error = Some(e.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn save_terminal_settings(&mut self, next: TerminalSettings, cx: &mut Context<Self>) {
        run_core(
            cx,
            move |core| core.set_terminal_settings(next),
            |this, res, cx| {
                match res {
                    Ok(s) => {
                        this.terminal_settings = Some(s);
                        this.terminal_error = None;
                    }
                    Err(e) => this.terminal_error = Some(e.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn load_language_tools(&mut self, cx: &mut Context<Self>) {
        run_core(
            cx,
            |core| core.language_tools(),
            |this, tools, cx| {
                this.language_tools = tools;
                cx.notify();
            },
        )
        .detach();
    }

    fn install_language_tool(&mut self, language: String, cx: &mut Context<Self>) {
        if self.installing_language.is_some() {
            return;
        }
        self.installing_language = Some(language.clone());
        self.language_error = None;
        cx.notify();
        run_core(
            cx,
            move |core| core.install_language_support(&language, |_| {}),
            |this, res, cx| {
                this.installing_language = None;
                if let Err(err) = res {
                    this.language_error = Some(err.to_string());
                }
                this.load_language_tools(cx);
                cx.notify();
            },
        )
        .detach();
    }

    fn load_github_status(&mut self, cx: &mut Context<Self>) {
        if self.github_loading {
            return;
        }
        self.github_loading = true;
        cx.notify();
        run_core(
            cx,
            |core| core.github_account_status(),
            |this, status, cx| {
                this.github_loading = false;
                this.github_status = Some(status);
                cx.notify();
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
        next = next.normalized();
        next.save(&storage);
        self.code_settings = next;
        (self.on_code_settings_changed)(window, cx);
        cx.notify();
    }

    fn sync_code_selects(&self, window: &mut Window, cx: &mut Context<Self>) {
        let s = &self.code_settings;
        self.tab_size_select.update(cx, |sel, cx| {
            sel.set_selected_value(&SharedString::from(s.tab_size.to_string()), window, cx);
        });
        self.line_height_select.update(cx, |sel, cx| {
            sel.set_selected_value(
                &SharedString::from(format!("{:.1}", s.line_height)),
                window,
                cx,
            );
        });
        self.cursor_style_select.update(cx, |sel, cx| {
            sel.set_selected_value(
                &SharedString::from(cursor_style_value(s.cursor_style)),
                window,
                cx,
            );
        });
        self.cursor_blink_select.update(cx, |sel, cx| {
            sel.set_selected_value(
                &SharedString::from(cursor_blink_value(s.cursor_blinking)),
                window,
                cx,
            );
        });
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
        let has_mod = if cfg!(target_os = "macos") {
            m.platform
        } else {
            m.control
        };
        let mut parts = Vec::new();
        if has_mod {
            parts.push("Mod".to_string());
        } else if m.control {
            parts.push("Ctrl".to_string());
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
        if let Some((other_id, _)) = shortcuts
            .resolved
            .iter()
            .find(|(id, b)| **id != target_id && b.eq_ignore_ascii_case(&candidate))
        {
            let other_label = SHORTCUT_SPECS
                .iter()
                .find(|s| s.id == *other_id)
                .map(|s| s.label)
                .unwrap_or("another action");
            self.shortcut_error = Some(format!("{candidate} is already bound to {other_label}."));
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

    fn render_theme_card(
        &self,
        test_id: &'static str,
        label: &'static str,
        selected: bool,
        dark_preview: bool,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let preview_bg = if dark_preview {
            rgb(0x1e1e1e)
        } else {
            rgb(0xffffff)
        };
        let preview_fg = if dark_preview {
            rgb(0xe4e4e7)
        } else {
            rgb(0x18181b)
        };
        let preview_border = if dark_preview {
            rgb(0x303036)
        } else {
            rgb(0xe4e4e7)
        };

        div()
            .id(test_id)
            .test_support()
            .w(px(156.0))
            .p_2()
            .rounded(px(8.0))
            .border_1()
            .border_color(if selected {
                theme.primary
            } else {
                theme.border
            })
            .bg(theme.background)
            .cursor_pointer()
            .hover(|el| el.border_color(theme.primary.opacity(0.7)))
            .active(|el| el.bg(theme.list_active))
            .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .w_full()
                            .h(px(54.0))
                            .px_3()
                            .py_2()
                            .rounded(px(5.0))
                            .border_1()
                            .border_color(preview_border)
                            .bg(preview_bg)
                            .items_end()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(preview_fg)
                                    .child("Aa"),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(div().size(px(8.0)).rounded_full().bg(theme.primary))
                                    .child(div().size(px(8.0)).rounded_full().bg(theme.success)),
                            ),
                    )
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(theme.foreground)
                                    .child(label),
                            )
                            .when(selected, |row| {
                                row.child(
                                    Icon::new(IconName::Check)
                                        .xsmall()
                                        .text_color(theme.primary),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_appearance(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = OxideTheme::read(cx).palette;
        let appearance = OxideTheme::read(cx).appearance.clone();
        let is_dark = palette.is_dark;
        let dark_card = self.render_theme_card(
            "theme-oxide-dark",
            THEME_OXIDE_DARK,
            is_dark,
            true,
            |this, _, cx| {
                this.update_appearance(|a| a.theme_name = THEME_OXIDE_DARK.to_string(), cx);
            },
            cx,
        );
        let light_card = self.render_theme_card(
            "theme-oxide-light",
            THEME_OXIDE_LIGHT,
            !is_dark,
            false,
            |this, _, cx| {
                this.update_appearance(|a| a.theme_name = THEME_OXIDE_LIGHT.to_string(), cx);
            },
            cx,
        );
        let theme = cx.theme();

        let role_rows: Vec<(FontRole, &'static str, &'static str, &FontRoleSelects)> = vec![
            (
                FontRole::Ui,
                "Interface",
                "Projects, tabs and buttons",
                &self.font_selects[0],
            ),
            (
                FontRole::Code,
                "Code editor",
                "const answer = 42;",
                &self.font_selects[1],
            ),
            (
                FontRole::Terminal,
                "Terminal",
                "~/project $ git status",
                &self.font_selects[2],
            ),
            (
                FontRole::Surfaces,
                "Issues & Pull requests",
                "Reviewing #544 · ready for merge",
                &self.font_selects[3],
            ),
        ];

        v_flex()
            .gap_3()
            .when_some(self.appearance_error.clone(), |col, err| {
                col.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(
                v_flex()
                    .w_full()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(palette.surface)
                    // Theme row
                    .child(
                        v_flex()
                            .p_4()
                            .gap_3()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(theme.foreground)
                                    .child("Theme"),
                            )
                            .child(
                                h_flex()
                                    .gap_3()
                                    .child(dark_card)
                                    .child(light_card),
                            ),
                    )
                    // Show all system fonts row
                    .child(
                        h_flex()
                            .px_4()
                            .py_3()
                            .justify_between()
                            .items_center()
                            .gap_4()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                v_flex()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_medium()
                                            .text_color(theme.foreground)
                                            .child("Show all system fonts"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child("Reveal every font installed on your system alongside Oxide's recommended fonts."),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .when(self.system_fonts_loading, |row| {
                                        row.child(Spinner::new().xsmall()).child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child("Loading fonts…"),
                                        )
                                    })
                                    .child(
                                        Switch::new("show-all-system-fonts")
                                            .small()
                                            .checked(self.show_all_fonts)
                                            .on_change(cx.listener(|this, checked: &bool, window, cx| {
                                                this.show_all_fonts = *checked;
                                                if *checked {
                                                    this.load_system_fonts(window, cx);
                                                } else {
                                                    this.sync_font_selects(window, cx);
                                                    cx.notify();
                                                }
                                            })),
                                    ),
                            ),
                    )
                    // 4 Font role rows
                    .children(role_rows.into_iter().map(|(role, title, preview, selects)| {
                        let fam = appearance.font_family(role).to_string();
                        let typo = appearance.font_style(role);
                        let weight = OxidePalette::font_weight_from_u16(typo.weight);
                        let use_mono = matches!(role, FontRole::Code | FontRole::Terminal);
                        h_flex()
                            .px_4()
                            .py_3()
                            .justify_between()
                            .items_center()
                            .gap_4()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_medium()
                                            .text_color(theme.foreground)
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .font_family(SharedString::from(fam))
                                            .font_weight(if use_mono {
                                                weight
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .truncate()
                                            .child(preview),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .flex_shrink_0()
                                    .items_center()
                                    .child(div().w(px(148.0)).child(Select::new(&selects.family).small()))
                                    .child(div().w(px(100.0)).child(Select::new(&selects.weight).small()))
                                    .child(div().w(px(76.0)).child(Select::new(&selects.size).small())),
                            )
                    }))
                    // Restore defaults footer row
                    .child(
                        h_flex()
                            .px_4()
                            .py_3()
                            .justify_end()
                            .child(
                                div()
                                    .id("appearance-restore-defaults")
                                    .test_support()
                                    .child(
                                        Button::new("appearance-restore-defaults-btn")
                                            .outline()
                                            .small()
                                            .label("Restore defaults")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.update_appearance(
                                                    |a| *a = Appearance::default(),
                                                    cx,
                                                );
                                                this.sync_font_selects(window, cx);
                                            })),
                                    ),
                            ),
                    ),
            )
    }

    fn render_terminal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let current = self.terminal_settings;
        v_flex()
            .gap_3()
            .when_some(self.terminal_error.clone(), |col, err| {
                col.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(
                v_flex()
                    .w_full()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(palette.surface)
                    .child(
                        h_flex()
                            .px_4()
                            .py_3()
                            .justify_between()
                            .items_center()
                            .gap_4()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                v_flex()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_medium()
                                            .text_color(theme.foreground)
                                            .child("Shell"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child("Program launched for new Terminals."),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(200.0))
                                    .child(Select::new(&self.shell_select).small().placeholder("Default shell")),
                            ),
                    )
                    .when_some(current, |col, cur| {
                        col.child(
                            h_flex()
                                .px_4()
                                .py_3()
                                .justify_between()
                                .items_center()
                                .gap_4()
                                .child(
                                    v_flex()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_medium()
                                                .text_color(theme.foreground)
                                                .child("Load user configuration"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child("Source your shell profile (.bashrc, .zshrc, config.fish) on startup."),
                                        ),
                                )
                                .child(
                                    Switch::new("term-load-user-cfg")
                                        .small()
                                        .checked(cur.load_user_config)
                                        .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                                            let mut next = cur;
                                            next.load_user_config = *checked;
                                            this.save_terminal_settings(next, cx);
                                        })),
                                ),
                        )
                    }),
            )
    }

    fn setting_switch_row(
        &self,
        id: &'static str,
        title: &'static str,
        subtitle: &'static str,
        checked: bool,
        on_change: impl Fn(&mut Self, &bool, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        h_flex()
            .px_4()
            .py_3()
            .justify_between()
            .items_center()
            .gap_4()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.foreground)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(subtitle),
                    ),
            )
            .child(
                Switch::new(id)
                    .small()
                    .checked(checked)
                    .on_change(cx.listener(on_change)),
            )
            .into_any_element()
    }

    fn render_code(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let muted_fg = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let palette = OxideTheme::read(cx).palette;
        let s = self.code_settings.clone();

        v_flex()
            .gap_4()
            .child(
                v_flex()
                    .w_full()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(border)
                    .bg(palette.surface)
                    .child(
                        h_flex()
                            .px_4()
                            .py_3()
                            .justify_between()
                            .items_center()
                            .border_b_1()
                            .border_color(border)
                            .child(
                                v_flex()
                                    .gap_0p5()
                                    .child(div().text_xs().font_medium().child("Tab size"))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted_fg)
                                            .child("Number of spaces per indentation level."),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(140.0))
                                    .child(Select::new(&self.tab_size_select).small()),
                            ),
                    )
                    .child(
                        h_flex()
                            .px_4()
                            .py_3()
                            .justify_between()
                            .items_center()
                            .border_b_1()
                            .border_color(border)
                            .child(
                                v_flex()
                                    .gap_0p5()
                                    .child(div().text_xs().font_medium().child("Line height"))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted_fg)
                                            .child("Vertical spacing multiplier for editor lines."),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(140.0))
                                    .child(Select::new(&self.line_height_select).small()),
                            ),
                    )
                    .child(self.setting_switch_row(
                        "code-word-wrap",
                        "Word wrap",
                        "Wrap long lines to fit the editor viewport.",
                        s.word_wrap != WordWrapOption::Off,
                        |this, checked, window, cx| {
                            let val = if *checked {
                                WordWrapOption::On
                            } else {
                                WordWrapOption::Off
                            };
                            this.update_code_settings(|c| c.word_wrap = val, window, cx);
                        },
                        cx,
                    ))
                    .child(self.setting_switch_row(
                        "code-line-numbers",
                        "Line numbers",
                        "Display line numbers in the editor gutter.",
                        s.line_numbers != LineNumbersOption::Off,
                        |this, checked, window, cx| {
                            let val = if *checked {
                                LineNumbersOption::On
                            } else {
                                LineNumbersOption::Off
                            };
                            this.update_code_settings(|c| c.line_numbers = val, window, cx);
                        },
                        cx,
                    ))
                    .child(self.setting_switch_row(
                        "code-ligatures",
                        "Font ligatures",
                        "Render programming ligatures when supported by the font.",
                        s.font_ligatures,
                        |this, checked, window, cx| {
                            this.update_code_settings(|c| c.font_ligatures = *checked, window, cx);
                        },
                        cx,
                    ))
                    .child(self.setting_switch_row(
                        "code-whitespace",
                        "Show whitespace",
                        "Render whitespace characters inside selections.",
                        s.render_whitespace != RenderWhitespaceOption::None,
                        |this, checked, window, cx| {
                            let val = if *checked {
                                RenderWhitespaceOption::Selection
                            } else {
                                RenderWhitespaceOption::None
                            };
                            this.update_code_settings(|c| c.render_whitespace = val, window, cx);
                        },
                        cx,
                    ))
                    .child(self.setting_switch_row(
                        "code-auto-indent",
                        "Auto-indent",
                        "Automatically indent new lines.",
                        s.auto_indent != AutoIndentOption::None,
                        |this, checked, window, cx| {
                            let val = if *checked {
                                AutoIndentOption::Full
                            } else {
                                AutoIndentOption::None
                            };
                            this.update_code_settings(|c| c.auto_indent = val, window, cx);
                        },
                        cx,
                    ))
                    .child(
                        h_flex()
                            .px_4()
                            .py_3()
                            .justify_between()
                            .items_center()
                            .border_b_1()
                            .border_color(border)
                            .child(div().text_xs().font_medium().child("Cursor style"))
                            .child(
                                div()
                                    .w(px(140.0))
                                    .child(Select::new(&self.cursor_style_select).small()),
                            ),
                    )
                    .child(
                        h_flex()
                            .px_4()
                            .py_3()
                            .justify_between()
                            .items_center()
                            .border_b_1()
                            .border_color(border)
                            .child(div().text_xs().font_medium().child("Cursor blinking"))
                            .child(
                                div()
                                    .w(px(140.0))
                                    .child(Select::new(&self.cursor_blink_select).small()),
                            ),
                    )
                    .child(
                        h_flex().px_4().py_3().justify_end().child(
                            Button::new("code-restore-defaults")
                                .outline()
                                .small()
                                .label("Restore defaults")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.update_code_settings(
                                        |c| *c = CodeEditorSettings::default(),
                                        window,
                                        cx,
                                    );
                                    this.sync_code_selects(window, cx);
                                })),
                        ),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(muted_fg)
                            .child("Language support"),
                    )
                    .when_some(self.language_error.clone(), |col, err| {
                        col.child(div().text_xs().text_color(danger).child(err))
                    })
                    .child(
                        v_flex()
                            .w_full()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(border)
                            .bg(palette.surface)
                            .children(self.language_tools.iter().enumerate().map(|(idx, tool)| {
                                let lang = tool.language.clone();
                                let busy =
                                    self.installing_language.as_deref() == Some(lang.as_str());
                                h_flex()
                                    .px_4()
                                    .py_2p5()
                                    .justify_between()
                                    .items_center()
                                    .border_b_1()
                                    .border_color(border)
                                    .child(
                                        v_flex()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_medium()
                                                    .child(tool.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(muted_fg)
                                                    .child(tool.config.command.clone()),
                                            ),
                                    )
                                    .child(if tool.installed {
                                        Tag::success()
                                            .xsmall()
                                            .child("Installed")
                                            .into_any_element()
                                    } else {
                                        Button::new(("install-lang-tool", idx))
                                            .outline()
                                            .xsmall()
                                            .loading(busy)
                                            .disabled(busy)
                                            .label(if busy { "Installing…" } else { "Install" })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.install_language_tool(lang.clone(), cx);
                                            }))
                                            .into_any_element()
                                    })
                            })),
                    ),
            )
    }

    fn render_session(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        v_flex()
            .w_full()
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border)
            .bg(palette.surface)
            .child(
                h_flex()
                    .px_4()
                    .py_3p5()
                    .justify_between()
                    .items_center()
                    .gap_4()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(theme.foreground)
                                    .child("Restore Terminals and files at launch"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Reopens each Project's Terminals with their folder and recent output, and the files open in Code. Turning this off forgets the saved session."),
                            ),
                    )
                    .child(
                        div().id("settings-restore-session").test_support().flex_shrink_0().child(
                            Switch::new("settings-restore-session-switch")
                                .small()
                                .checked(self.restore_session)
                                .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                    let storage = CoreGlobal::read(cx).storage.clone();
                                    set_restore_session(&storage, *checked);
                                    this.restore_session = *checked;
                                    cx.notify();
                                })),
                        ),
                    ),
            )
    }

    fn render_shortcuts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let shortcuts = cx.global::<ShortcutsGlobal>();
        let is_macos = cfg!(target_os = "macos");
        let query = self
            .shortcut_search
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();

        v_flex()
            .track_focus(&self.record_focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if this.recording_shortcut.is_some() {
                    this.capture_shortcut_key(ev, cx);
                    cx.stop_propagation();
                }
            }))
            .gap_3()
            .when_some(self.shortcut_error.clone(), |col, err| {
                col.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.shortcut_search)
                                .small()
                                .cleanable(true)
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .xsmall()
                                        .text_color(theme.muted_foreground),
                                ),
                        ),
                    )
                    .child(
                        Button::new("shortcuts-reset-all")
                            .outline()
                            .small()
                            .label("Reset all")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let storage = CoreGlobal::read(cx).storage.clone();
                                ShortcutsGlobal::save_and_apply(BTreeMap::new(), &storage, cx);
                                this.recording_shortcut = None;
                                this.shortcut_error = None;
                                cx.notify();
                            })),
                    ),
            )
            .children(ShortcutCategory::ALL.into_iter().filter_map(|cat| {
                let specs: Vec<_> = SHORTCUT_SPECS
                    .iter()
                    .filter(|s| {
                        s.category == cat
                            && (query.is_empty() || s.label.to_ascii_lowercase().contains(&query))
                    })
                    .collect();
                if specs.is_empty() {
                    return None;
                }
                Some(
                    v_flex()
                        .gap_1p5()
                        .child(
                            div()
                                .text_xs()
                                .font_semibold()
                                .text_color(theme.muted_foreground)
                                .child(cat.label()),
                        )
                        .child(
                            v_flex()
                                .w_full()
                                .rounded(px(8.0))
                                .border_1()
                                .border_color(theme.border)
                                .bg(palette.surface)
                                .children(specs.into_iter().enumerate().map(|(idx, spec)| {
                                    let id = spec.id;
                                    let is_recording = self.recording_shortcut == Some(id);
                                    let is_override = shortcuts.is_explicit_override(id);
                                    let formatted =
                                        format_shortcut(shortcuts.binding(id), is_macos);
                                    h_flex()
                                        .px_3()
                                        .py_2()
                                        .justify_between()
                                        .items_center()
                                        .border_b_1()
                                        .border_color(theme.border)
                                        .child(div().text_xs().child(spec.label))
                                        .child(
                                            h_flex()
                                                .gap_1p5()
                                                .items_center()
                                                .when(is_override, |row| {
                                                    row.child(
                                                        Button::new(SharedString::from(format!(
                                                            "sc-reset-{}-{idx}",
                                                            cat.label()
                                                        )))
                                                        .ghost()
                                                        .xsmall()
                                                        .label("Reset")
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                let mut next = cx
                                                                    .global::<ShortcutsGlobal>()
                                                                    .overrides
                                                                    .clone();
                                                                next.remove(&id);
                                                                let storage = CoreGlobal::read(cx)
                                                                    .storage
                                                                    .clone();
                                                                ShortcutsGlobal::save_and_apply(
                                                                    next, &storage, cx,
                                                                );
                                                                this.shortcut_error = None;
                                                                cx.notify();
                                                            },
                                                        )),
                                                    )
                                                })
                                                .child(
                                                    Button::new(SharedString::from(format!(
                                                        "sc-bind-{}-{idx}",
                                                        cat.label()
                                                    )))
                                                    .ghost()
                                                    .xsmall()
                                                    .selected(is_recording)
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.recording_shortcut = Some(id);
                                                            this.shortcut_error = None;
                                                            this.record_focus.focus(window, cx);
                                                            cx.notify();
                                                        },
                                                    ))
                                                    .child(if is_recording {
                                                        div()
                                                            .text_xs()
                                                            .text_color(theme.primary)
                                                            .child("Press keys…")
                                                            .into_any_element()
                                                    } else if formatted.is_empty() {
                                                        div()
                                                            .text_xs()
                                                            .text_color(theme.muted_foreground)
                                                            .child("Unbound")
                                                            .into_any_element()
                                                    } else {
                                                        Kbd::label(formatted).into_any_element()
                                                    }),
                                                ),
                                        )
                                })),
                        ),
                )
            }))
    }

    fn render_github(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let is_auth = self
            .github_status
            .as_ref()
            .is_some_and(|st| st.authenticated);
        v_flex()
            .w_full()
            .p_4()
            .gap_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border)
            .bg(palette.surface)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(div().text_sm().font_semibold().child("GitHub CLI"))
                            .child(if is_auth {
                                Tag::success().xsmall().child("Connected")
                            } else {
                                Tag::secondary().xsmall().child("Not signed in")
                            }),
                    )
                    .child(
                        Button::new("settings-gh-refresh")
                            .outline()
                            .xsmall()
                            .disabled(self.github_loading)
                            .label(if self.github_loading {
                                "Checking…"
                            } else {
                                "Refresh"
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.load_github_status(cx))),
                    ),
            )
            .child(match &self.github_status {
                Some(st) if st.authenticated => div()
                    .text_xs()
                    .text_color(theme.foreground)
                    .child(format!(
                        "Signed in as @{} ({})",
                        st.username.as_deref().unwrap_or("unknown"),
                        st.host.as_deref().unwrap_or("github.com")
                    ))
                    .into_any_element(),
                _ => div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Not signed in. Run `gh auth login` in a Terminal to enable Issues and Pull requests.")
                    .into_any_element(),
            })
    }

    fn render_updates(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let state = UpdatesGlobal::read(cx).model.read(cx).state().clone();
        let pkg_cmd = package_manager_command(state.channel);
        let can_check = state.channel.checks()
            && !state.checking
            && !matches!(
                state.operation,
                UpdateOperation::Downloading { .. } | UpdateOperation::Installing
            );

        let download_pct: Option<f32> = match state.operation {
            UpdateOperation::Downloading { downloaded, total } => total
                .filter(|t| *t > 0)
                .map(|t| (downloaded as f64 / t as f64 * 100.0) as f32),
            _ => None,
        };

        let status_text = if state.checking {
            "Checking for updates…".to_string()
        } else if let Some(err) = &state.error {
            format!("Update failed: {err}")
        } else {
            match state.operation {
                UpdateOperation::Idle => match &state.available {
                    Some(avail) => format!("Update available: v{}", avail.version),
                    None => "Up to date".to_string(),
                },
                UpdateOperation::Downloading { .. } => {
                    if let Some(pct) = download_pct {
                        format!("Downloading update ({:.0}%)…", pct)
                    } else {
                        "Downloading update…".to_string()
                    }
                }
                UpdateOperation::Installing => "Installing update…".to_string(),
                UpdateOperation::Installed { staged: true } => {
                    "Update staged. Restart Oxide to apply.".to_string()
                }
                UpdateOperation::Installed { staged: false } => {
                    "Update installed. Restart Oxide to apply.".to_string()
                }
            }
        };

        v_flex()
            .w_full()
            .p_4()
            .gap_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border)
            .bg(palette.surface)
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .child(format!("Oxide v{}", env!("CARGO_PKG_VERSION"))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(status_text),
            )
            .when_some(download_pct, |col, pct| {
                col.child(Progress::new("updates-download-progress").value(pct))
            })
            .when(
                state.install_location == InstallLocation::MoveToApplications,
                |col| {
                    col.child(
                        div()
                            .text_xs()
                            .text_color(theme.warning)
                            .child("Move Oxide.app to Applications to enable in-app updates."),
                    )
                },
            )
            .when_some(pkg_cmd, |col, cmd| {
                col.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().text_xs().child(cmd))
                        .child(
                            Button::new("updates-copy-cmd")
                                .ghost()
                                .xsmall()
                                .icon(if self.copied_update_cmd {
                                    IconName::Check
                                } else {
                                    IconName::Copy
                                })
                                .label(if self.copied_update_cmd {
                                    "Copied"
                                } else {
                                    "Copy"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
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
                                })),
                        ),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("updates-check-now")
                            .outline()
                            .small()
                            .loading(state.checking)
                            .disabled(!can_check)
                            .label("Check for updates")
                            .on_click(|_, _, cx| updates::check_now(cx)),
                    )
                    .when(
                        state.available.is_some()
                            && state.channel == InstallChannel::InApp
                            && !matches!(state.operation, UpdateOperation::Installed { .. }),
                        |row| {
                            let installing = matches!(
                                state.operation,
                                UpdateOperation::Downloading { .. } | UpdateOperation::Installing
                            );
                            row.child(
                                Button::new("updates-install-now")
                                    .primary()
                                    .small()
                                    .loading(installing)
                                    .disabled(installing)
                                    .label(if installing {
                                        "Installing…"
                                    } else {
                                        "Install update"
                                    })
                                    .on_click(|_, _, cx| updates::install_now(cx)),
                            )
                        },
                    )
                    .when(
                        matches!(state.operation, UpdateOperation::Installed { .. }),
                        |row| {
                            row.child(
                                Button::new("updates-restart-now")
                                    .primary()
                                    .small()
                                    .label("Restart to apply")
                                    .on_click(|_, _, cx| {
                                        oxide_core::diag::best_effort(
                                            "relaunch app",
                                            oxide_platform::system::relaunch_current_app(),
                                        );
                                        cx.quit();
                                    }),
                            )
                        },
                    ),
            )
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let on_close = Rc::clone(&self.on_close);
        let section = self.active_section;

        // The id lives on a wrapper: `overflow_y_scrollbar()` replaces the id of
        // the element it wraps, so "settings-view" would vanish from the tree.
        v_flex()
            .id("settings-view")
            .test_support()
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(theme.background)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if this.recording_shortcut.is_some() {
                    this.capture_shortcut_key(ev, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                v_flex().size_full().overflow_y_scrollbar().child(
                    v_flex()
                        .w_full()
                        .max_w(px(920.0))
                        .mx_auto()
                        .px_8()
                        .py_8()
                        .gap_6()
                        // Header row
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_xl()
                                        .font_semibold()
                                        .text_color(theme.foreground)
                                        .child("Settings"),
                                )
                                .child(
                                    div().id("settings-close").test_support().child(
                                        Button::new("settings-close-btn")
                                            .ghost()
                                            .small()
                                            .icon(IconName::Close)
                                            .on_click(move |_, window, cx| on_close(window, cx)),
                                    ),
                                ),
                        )
                        // Two-column body: left nav + right content
                        .child(
                            h_flex()
                                .w_full()
                                .items_start()
                                .gap_8()
                                .child(v_flex().w(px(180.0)).flex_shrink_0().gap_0p5().children(
                                    SettingsSectionId::ALL.into_iter().map(|sec| {
                                        let active = sec == section;
                                        div().id(sec.test_id()).test_support().child(
                                            Button::new(format!("{}-btn", sec.test_id()))
                                                .ghost()
                                                .small()
                                                .w_full()
                                                .justify_start()
                                                .selected(active)
                                                .label(sec.label())
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.select_section(sec, window, cx);
                                                    },
                                                )),
                                        )
                                    }),
                                ))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_4()
                                        .child(
                                            v_flex()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_semibold()
                                                        .text_color(theme.foreground)
                                                        .child(section.label()),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(section.subtitle()),
                                                ),
                                        )
                                        .child(match section {
                                            SettingsSectionId::Appearance => {
                                                self.render_appearance(cx).into_any_element()
                                            }
                                            SettingsSectionId::Terminal => {
                                                self.render_terminal(cx).into_any_element()
                                            }
                                            SettingsSectionId::Code => {
                                                self.render_code(cx).into_any_element()
                                            }
                                            SettingsSectionId::Session => {
                                                self.render_session(cx).into_any_element()
                                            }
                                            SettingsSectionId::Shortcuts => {
                                                self.render_shortcuts(cx).into_any_element()
                                            }
                                            SettingsSectionId::Github => {
                                                self.render_github(cx).into_any_element()
                                            }
                                            SettingsSectionId::Updates => {
                                                self.render_updates(cx).into_any_element()
                                            }
                                        }),
                                ),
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
}
