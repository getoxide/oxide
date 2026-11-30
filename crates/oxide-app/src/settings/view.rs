//! Retained [`SettingsView`] entity with all 7 Oxide settings sections.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _, StyledExt as _,
    h_flex, scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClipboardItem, Context, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, TestSupportExt as _,
    Window, div, px,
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
    Appearance, DEFAULT_MONO_FONT, DEFAULT_UI_FONT, FontRole, OxideTheme, THEME_OXIDE_DARK,
    THEME_OXIDE_LIGHT, apply_theme,
};
use crate::updates::{self, UpdatesGlobal};
use crate::workspace::session::{restore_session_enabled, set_restore_session};

pub type SettingsCallback = Rc<dyn Fn(&mut Window, &mut App)>;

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

/// Full Settings surface mounted in the centre pane.
pub struct SettingsView {
    active_section: SettingsSectionId,
    restore_session: bool,
    appearance_error: Option<String>,
    system_fonts: Option<Vec<String>>,
    system_fonts_loading: bool,

    shells: Vec<AvailableShell>,
    terminal_settings: Option<TerminalSettings>,
    terminal_error: Option<String>,

    code_settings: CodeEditorSettings,
    language_tools: Vec<LanguageTool>,
    installing_language: Option<String>,
    language_error: Option<String>,

    recording_shortcut: Option<ShortcutActionId>,
    shortcut_error: Option<String>,

    github_status: Option<GithubAccountStatus>,
    github_loading: bool,

    focus_handle: FocusHandle,
    on_close: SettingsCallback,
    on_code_settings_changed: SettingsCallback,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    pub fn new(
        on_close: SettingsCallback,
        on_code_settings_changed: SettingsCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        let storage = CoreGlobal::read(cx).storage.clone();
        let restore_session = restore_session_enabled(&storage);
        let code_settings = CodeEditorSettings::load(&storage);
        let update_model = UpdatesGlobal::read(cx).model.clone();
        let _subscriptions = vec![
            cx.observe(&update_model, |_, _, cx| cx.notify()),
            cx.observe_global::<OxideTheme>(|_, cx| cx.notify()),
            cx.observe_global::<ShortcutsGlobal>(|_, cx| cx.notify()),
        ];

        Self {
            active_section: SettingsSectionId::Appearance,
            restore_session,
            appearance_error: None,
            system_fonts: None,
            system_fonts_loading: false,
            shells: Vec::new(),
            terminal_settings: None,
            terminal_error: None,
            code_settings,
            language_tools: Vec::new(),
            installing_language: None,
            language_error: None,
            recording_shortcut: None,
            shortcut_error: None,
            github_status: None,
            github_loading: false,
            focus_handle: cx.focus_handle(),
            on_close,
            on_code_settings_changed,
            _subscriptions,
        }
    }

    pub fn select_section(&mut self, section: SettingsSectionId, cx: &mut Context<Self>) {
        self.active_section = section;
        self.recording_shortcut = None;
        self.shortcut_error = None;
        match section {
            SettingsSectionId::Terminal => self.load_terminal_settings(cx),
            SettingsSectionId::Code => self.load_language_tools(cx),
            SettingsSectionId::Github => self.load_github_status(cx),
            _ => {}
        }
        cx.notify();
    }

    fn load_system_fonts(&mut self, cx: &mut Context<Self>) {
        if self.system_fonts_loading || self.system_fonts.is_some() {
            return;
        }
        self.system_fonts_loading = true;
        cx.notify();
        run_core(
            cx,
            |_| oxide_core::system_fonts(),
            |this, fonts, cx| {
                this.system_fonts_loading = false;
                this.system_fonts = Some(fonts);
                cx.notify();
            },
        )
        .detach();
    }

    fn load_terminal_settings(&mut self, cx: &mut Context<Self>) {
        run_core(
            cx,
            |core| (core.available_shells(), core.terminal_settings()),
            |this, (shells, settings_res), cx| {
                this.shells = shells;
                match settings_res {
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

    fn capture_shortcut_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(target_id) = self.recording_shortcut else {
            return;
        };
        if ev.keystroke.key == "escape"
            && !ev.keystroke.modifiers.control
            && !ev.keystroke.modifiers.platform
            && !ev.keystroke.modifiers.alt
            && !ev.keystroke.modifiers.shift
        {
            self.recording_shortcut = None;
            self.shortcut_error = None;
            cx.notify();
            return;
        }
        let key = ev.keystroke.key.as_str();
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

    fn render_appearance(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let appearance = OxideTheme::read(cx).appearance.clone();
        let is_dark = OxideTheme::read(cx).palette.is_dark;
        let roles = [
            (
                FontRole::Ui,
                "UI",
                appearance.fonts.ui.clone(),
                appearance.typography.ui,
            ),
            (
                FontRole::Code,
                "Code",
                appearance.fonts.code.clone(),
                appearance.typography.code,
            ),
            (
                FontRole::Terminal,
                "Terminal",
                appearance.fonts.terminal.clone(),
                appearance.typography.terminal,
            ),
        ];

        v_flex()
            .gap_4()
            .when_some(self.appearance_error.clone(), |col, err| {
                col.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_sm().font_semibold().child("Theme"))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div().id("theme-oxide-dark").test_support().child(
                                    Button::new("theme-oxide-dark-btn")
                                        .small()
                                        .selected(is_dark)
                                        .label(THEME_OXIDE_DARK)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.update_appearance(
                                                |a| a.theme_name = THEME_OXIDE_DARK.to_string(),
                                                cx,
                                            );
                                        })),
                                ),
                            )
                            .child(
                                div().id("theme-oxide-light").test_support().child(
                                    Button::new("theme-oxide-light-btn")
                                        .small()
                                        .selected(!is_dark)
                                        .label(THEME_OXIDE_LIGHT)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.update_appearance(
                                                |a| a.theme_name = THEME_OXIDE_LIGHT.to_string(),
                                                cx,
                                            );
                                        })),
                                ),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(div().text_sm().font_semibold().child("Typography"))
                            .when(self.system_fonts.is_none(), |row| {
                                row.child(
                                    Button::new("load-system-fonts")
                                        .ghost()
                                        .xsmall()
                                        .disabled(self.system_fonts_loading)
                                        .label(if self.system_fonts_loading {
                                            "Loading fonts…"
                                        } else {
                                            "Load system fonts"
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.load_system_fonts(cx);
                                        })),
                                )
                            }),
                    )
                    .children(roles.into_iter().enumerate().map(
                        |(idx, (role, label, family, typo))| {
                            let default_fam = match role {
                                FontRole::Ui => DEFAULT_UI_FONT,
                                _ => DEFAULT_MONO_FONT,
                            };
                            v_flex()
                                .p_3()
                                .gap_2()
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(theme.border)
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .child(div().text_xs().font_semibold().child(label))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(format!(
                                                    "{family} · {}px · {}",
                                                    typo.size, typo.weight
                                                )),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .flex_wrap()
                                        .gap(px(4.0))
                                        .items_center()
                                        .child(
                                            Button::new(("font-dec", idx))
                                                .outline()
                                                .xsmall()
                                                .label("A-")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.update_appearance(
                                                        |a| {
                                                            let t = match role {
                                                                FontRole::Ui => {
                                                                    &mut a.typography.ui
                                                                }
                                                                FontRole::Code => {
                                                                    &mut a.typography.code
                                                                }
                                                                FontRole::Terminal => {
                                                                    &mut a.typography.terminal
                                                                }
                                                                FontRole::Surfaces => return,
                                                            };
                                                            t.size =
                                                                t.size.saturating_sub(1).max(10);
                                                        },
                                                        cx,
                                                    );
                                                })),
                                        )
                                        .child(
                                            Button::new(("font-inc", idx))
                                                .outline()
                                                .xsmall()
                                                .label("A+")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.update_appearance(
                                                        |a| {
                                                            let t = match role {
                                                                FontRole::Ui => {
                                                                    &mut a.typography.ui
                                                                }
                                                                FontRole::Code => {
                                                                    &mut a.typography.code
                                                                }
                                                                FontRole::Terminal => {
                                                                    &mut a.typography.terminal
                                                                }
                                                                FontRole::Surfaces => return,
                                                            };
                                                            t.size = (t.size + 1).min(24);
                                                        },
                                                        cx,
                                                    );
                                                })),
                                        )
                                        .child(
                                            Button::new(("font-reset", idx))
                                                .ghost()
                                                .xsmall()
                                                .label(format!("Default ({default_fam})"))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.update_appearance(
                                                        |a| match role {
                                                            FontRole::Ui => {
                                                                a.fonts.ui =
                                                                    DEFAULT_UI_FONT.to_string()
                                                            }
                                                            FontRole::Code => {
                                                                a.fonts.code =
                                                                    DEFAULT_MONO_FONT.to_string()
                                                            }
                                                            FontRole::Terminal => {
                                                                a.fonts.terminal =
                                                                    DEFAULT_MONO_FONT.to_string()
                                                            }
                                                            FontRole::Surfaces => {}
                                                        },
                                                        cx,
                                                    );
                                                })),
                                        ),
                                )
                                .when_some(self.system_fonts.as_ref(), |col, fonts| {
                                    col.child(h_flex().flex_wrap().gap(px(4.0)).children(
                                        fonts.iter().take(12).enumerate().map(|(f_idx, f_name)| {
                                            let f_owned = f_name.clone();
                                            let active = f_name == &family;
                                            let btn = Button::new(SharedString::from(format!(
                                                "sysfont-{idx}-{f_idx}"
                                            )))
                                            .xsmall();
                                            let btn =
                                                if active { btn.primary() } else { btn.ghost() };
                                            btn.label(f_name.clone()).on_click(cx.listener(
                                                move |this, _, _, cx| {
                                                    let chosen = f_owned.clone();
                                                    this.update_appearance(
                                                        |a| match role {
                                                            FontRole::Ui => a.fonts.ui = chosen,
                                                            FontRole::Code => a.fonts.code = chosen,
                                                            FontRole::Terminal => {
                                                                a.fonts.terminal = chosen
                                                            }
                                                            FontRole::Surfaces => {}
                                                        },
                                                        cx,
                                                    );
                                                },
                                            ))
                                        }),
                                    ))
                                })
                        },
                    )),
            )
    }

    fn render_terminal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let current = self.terminal_settings;
        v_flex()
            .gap_3()
            .when_some(self.terminal_error.clone(), |col, err| {
                col.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(div().text_sm().font_semibold().child("Shell"))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .children(self.shells.iter().enumerate().map(|(idx, sh)| {
                        let active = current.is_some_and(|c| c.shell == sh.kind);
                        let kind = sh.kind;
                        let btn = Button::new(("term-shell", idx)).small();
                        let btn = if active { btn.primary() } else { btn.outline() };
                        btn.label(sh.label.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(mut next) = this.terminal_settings {
                                    next.shell = kind;
                                    this.save_terminal_settings(next, cx);
                                }
                            }))
                    })),
            )
            .when_some(current, |col, cur| {
                col.child(
                    Button::new("term-load-user-cfg")
                        .outline()
                        .small()
                        .selected(cur.load_user_config)
                        .label(if cur.load_user_config {
                            "Load user shell configuration: On"
                        } else {
                            "Load user shell configuration: Off"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut next = cur;
                            next.load_user_config = !next.load_user_config;
                            this.save_terminal_settings(next, cx);
                        })),
                )
            })
    }

    fn render_code(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let s = self.code_settings.clone();
        v_flex()
            .gap_4()
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_sm().font_semibold().child("Editor"))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Tab size:"),
                            )
                            .children(TAB_SIZE_OPTIONS.iter().enumerate().map(|(idx, &sz)| {
                                let btn = Button::new(("code-tab-sz", idx)).xsmall();
                                let btn = if s.tab_size == sz {
                                    btn.primary()
                                } else {
                                    btn.outline()
                                };
                                btn.label(format!("{sz}")).on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.update_code_settings(|c| c.tab_size = sz, window, cx);
                                    },
                                ))
                            })),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                Button::new("code-word-wrap")
                                    .outline()
                                    .xsmall()
                                    .selected(s.word_wrap != WordWrapOption::Off)
                                    .label("Word wrap")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.update_code_settings(
                                            |c| {
                                                c.word_wrap = if c.word_wrap == WordWrapOption::Off
                                                {
                                                    WordWrapOption::On
                                                } else {
                                                    WordWrapOption::Off
                                                };
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("code-line-numbers")
                                    .outline()
                                    .xsmall()
                                    .selected(s.line_numbers != LineNumbersOption::Off)
                                    .label("Line numbers")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.update_code_settings(
                                            |c| {
                                                c.line_numbers =
                                                    if c.line_numbers == LineNumbersOption::Off {
                                                        LineNumbersOption::On
                                                    } else {
                                                        LineNumbersOption::Off
                                                    };
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("code-ligatures")
                                    .outline()
                                    .xsmall()
                                    .selected(s.font_ligatures)
                                    .label("Font ligatures")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.update_code_settings(
                                            |c| c.font_ligatures = !c.font_ligatures,
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("code-whitespace")
                                    .outline()
                                    .xsmall()
                                    .selected(s.render_whitespace != RenderWhitespaceOption::None)
                                    .label("Show whitespace")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.update_code_settings(
                                            |c| {
                                                c.render_whitespace = if c.render_whitespace
                                                    == RenderWhitespaceOption::None
                                                {
                                                    RenderWhitespaceOption::Selection
                                                } else {
                                                    RenderWhitespaceOption::None
                                                };
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("code-auto-indent")
                                    .outline()
                                    .xsmall()
                                    .selected(s.auto_indent != AutoIndentOption::None)
                                    .label("Auto-indent")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.update_code_settings(
                                            |c| {
                                                c.auto_indent =
                                                    if c.auto_indent == AutoIndentOption::None {
                                                        AutoIndentOption::Full
                                                    } else {
                                                        AutoIndentOption::None
                                                    };
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("code-cursor-style")
                                    .outline()
                                    .xsmall()
                                    .label(format!("Cursor: {:?}", s.cursor_style))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.update_code_settings(
                                            |c| {
                                                c.cursor_style = match c.cursor_style {
                                                    CursorStyleOption::Line => {
                                                        CursorStyleOption::Block
                                                    }
                                                    CursorStyleOption::Block => {
                                                        CursorStyleOption::Underline
                                                    }
                                                    _ => CursorStyleOption::Line,
                                                };
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("code-cursor-blink")
                                    .outline()
                                    .xsmall()
                                    .label(format!("Blink: {:?}", s.cursor_blinking))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.update_code_settings(
                                            |c| {
                                                c.cursor_blinking = match c.cursor_blinking {
                                                    CursorBlinkingOption::Blink => {
                                                        CursorBlinkingOption::Smooth
                                                    }
                                                    CursorBlinkingOption::Smooth => {
                                                        CursorBlinkingOption::Solid
                                                    }
                                                    _ => CursorBlinkingOption::Blink,
                                                };
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Line height:"),
                            )
                            .children(LINE_HEIGHT_OPTIONS.iter().enumerate().map(|(idx, &lh)| {
                                let label = if lh == 0.0 {
                                    "Auto".to_string()
                                } else {
                                    format!("{lh:.1}")
                                };
                                let active = (s.line_height - lh).abs() < 0.05;
                                let btn = Button::new(("code-lh", idx)).xsmall();
                                let btn = if active { btn.primary() } else { btn.ghost() };
                                btn.label(label).on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.update_code_settings(
                                            |c| c.line_height = lh,
                                            window,
                                            cx,
                                        );
                                    },
                                ))
                            })),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_sm().font_semibold().child("Language support"))
                    .when_some(self.language_error.clone(), |col, err| {
                        col.child(div().text_xs().text_color(theme.danger).child(err))
                    })
                    .children(self.language_tools.iter().enumerate().map(|(idx, tool)| {
                        let lang = tool.language.clone();
                        let busy = self.installing_language.as_deref() == Some(lang.as_str());
                        h_flex()
                            .p_2()
                            .justify_between()
                            .items_center()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(theme.border)
                            .child(
                                v_flex()
                                    .child(div().text_xs().font_medium().child(tool.name.clone()))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(tool.config.command.clone()),
                                    ),
                            )
                            .child(if tool.installed {
                                div()
                                    .text_xs()
                                    .text_color(theme.success)
                                    .child("Installed")
                                    .into_any_element()
                            } else {
                                Button::new(("install-lang-tool", idx))
                                    .outline()
                                    .xsmall()
                                    .disabled(busy)
                                    .label(if busy { "Installing…" } else { "Install" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.install_language_tool(lang.clone(), cx);
                                    }))
                                    .into_any_element()
                            })
                    })),
            )
    }

    fn render_session(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .p_3()
            .gap_3()
            .rounded(px(6.0))
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .child("Restore Terminals and files at launch"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Reopens each Project's Terminals with their folder and recent output, and the files open in Code. Turning this off forgets the saved session."),
            )
            .child(
                div().id("settings-restore-session").test_support().child(
                    Button::new("settings-restore-session-btn")
                        .outline()
                        .small()
                        .selected(self.restore_session)
                        .label(if self.restore_session {
                            "Restore session: On"
                        } else {
                            "Restore session: Off"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            let next = !this.restore_session;
                            let storage = CoreGlobal::read(cx).storage.clone();
                            set_restore_session(&storage, next);
                            this.restore_session = next;
                            cx.notify();
                        })),
                ),
            )
    }

    fn render_shortcuts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let shortcuts = cx.global::<ShortcutsGlobal>();
        let is_macos = cfg!(target_os = "macos");

        v_flex()
            .gap_3()
            .when_some(self.shortcut_error.clone(), |col, err| {
                col.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Click a binding to record a new shortcut (Esc cancels)."),
                    )
                    .child(
                        Button::new("shortcuts-reset-all")
                            .ghost()
                            .xsmall()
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
            .children(ShortcutCategory::ALL.into_iter().map(|cat| {
                let specs: Vec<_> = SHORTCUT_SPECS
                    .iter()
                    .filter(|s| s.category == cat)
                    .collect();
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child(cat.label()),
                    )
                    .children(specs.into_iter().enumerate().map(|(idx, spec)| {
                        let id = spec.id;
                        let is_recording = self.recording_shortcut == Some(id);
                        let is_override = shortcuts.is_explicit_override(id);
                        let formatted = format_shortcut(shortcuts.binding(id), is_macos);
                        h_flex()
                            .px_2()
                            .py_1()
                            .justify_between()
                            .items_center()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(theme.border)
                            .child(div().text_xs().child(spec.label))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .when(is_override, |row| {
                                        row.child(
                                            Button::new(SharedString::from(format!(
                                                "sc-reset-{}-{idx}",
                                                cat.label()
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .label("Reset")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let mut next = cx
                                                    .global::<ShortcutsGlobal>()
                                                    .overrides
                                                    .clone();
                                                next.remove(&id);
                                                let storage = CoreGlobal::read(cx).storage.clone();
                                                ShortcutsGlobal::save_and_apply(next, &storage, cx);
                                                this.shortcut_error = None;
                                                cx.notify();
                                            })),
                                        )
                                    })
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "sc-bind-{}-{idx}",
                                            cat.label()
                                        )))
                                        .outline()
                                        .xsmall()
                                        .selected(is_recording)
                                        .label(if is_recording {
                                            "Press keys…".to_string()
                                        } else if formatted.is_empty() {
                                            "Unbound".to_string()
                                        } else {
                                            formatted
                                        })
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.recording_shortcut = Some(id);
                                                this.shortcut_error = None;
                                                cx.notify();
                                            }),
                                        ),
                                    ),
                            )
                    }))
            }))
    }

    fn render_github(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .p_3()
            .gap_3()
            .rounded(px(6.0))
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(div().text_sm().font_semibold().child("GitHub CLI"))
                    .child(
                        Button::new("settings-gh-refresh")
                            .ghost()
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
        let state = UpdatesGlobal::read(cx).model.read(cx).state().clone();
        let pkg_cmd = package_manager_command(state.channel);
        let can_check = state.channel.checks()
            && !state.checking
            && !matches!(
                state.operation,
                UpdateOperation::Downloading { .. } | UpdateOperation::Installing
            );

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
                UpdateOperation::Downloading { downloaded, total } => {
                    if let Some(tot) = total
                        && tot > 0
                    {
                        let pct = (downloaded as f64 / tot as f64 * 100.0).round() as u32;
                        format!("Downloading update ({pct}%)…")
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
            .p_3()
            .gap_3()
            .rounded(px(6.0))
            .border_1()
            .border_color(theme.border)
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
                                .icon(IconName::Copy)
                                .label("Copy")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        cmd.to_string(),
                                    ));
                                }),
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
                            .disabled(!can_check)
                            .label("Check for updates")
                            .on_click(|_, _, cx| updates::check_now(cx)),
                    )
                    .when(
                        state.available.is_some()
                            && state.channel == InstallChannel::InApp
                            && !matches!(state.operation, UpdateOperation::Installed { .. }),
                        |row| {
                            row.child(
                                Button::new("updates-install-now")
                                    .primary()
                                    .small()
                                    .label("Install update")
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
                                    .on_click(|_, _, _| {
                                        oxide_core::diag::best_effort(
                                            "relaunch app",
                                            oxide_platform::system::relaunch_current_app(),
                                        );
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

        h_flex()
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
            // Left navigation rail
            .child(
                v_flex()
                    .w(px(176.0))
                    .h_full()
                    .flex_shrink_0()
                    .p_3()
                    .gap_1()
                    .border_r_1()
                    .border_color(theme.border)
                    .bg(theme.sidebar)
                    .child(
                        div()
                            .px_2()
                            .pb_2()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child("SETTINGS"),
                    )
                    .children(SettingsSectionId::ALL.into_iter().map(|sec| {
                        let active = sec == section;
                        div().id(sec.test_id()).test_support().child(
                            Button::new(format!("{}-btn", sec.test_id()))
                                .ghost()
                                .small()
                                .w_full()
                                .selected(active)
                                .label(sec.label())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select_section(sec, cx);
                                })),
                        )
                    })),
            )
            // Content pane
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .p_6()
                    .gap_4()
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(div().text_lg().font_semibold().child(section.label()))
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
                    .child(
                        v_flex()
                            .id("settings-body-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .child(match section {
                                SettingsSectionId::Appearance => {
                                    self.render_appearance(cx).into_any_element()
                                }
                                SettingsSectionId::Terminal => {
                                    self.render_terminal(cx).into_any_element()
                                }
                                SettingsSectionId::Code => self.render_code(cx).into_any_element(),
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
