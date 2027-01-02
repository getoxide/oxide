//! Reads and writes every option with a value, whatever stores it, so pages, search results and the
//! reset buttons treat all of them alike.

use gpui_kit::component::IndexPath;
use gpui_kit::{App, Context, SharedString, Window};
use oxide_core::DEFAULT_SSH_UPLOAD_MAX_MB;
use oxide_ui::bridge::CoreGlobal;
use oxide_ui::preferences::{
    self, CodeEditorSettings, CursorMovement, DEFAULT_MERGED_PR_LINGER_SECS,
    MERGED_PR_LINGER_OPTIONS, OxygenMode,
};
use oxide_ui::shortcuts::ShortcutsGlobal;
use oxide_ui::theme::{
    Appearance, FontRole, OxideTheme, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT, THEME_SYSTEM,
    apply_theme,
};

use super::SettingsView;
use crate::catalogue::{Control, OPTIONS, OptionId, OptionSpec, SettingsPage};
use crate::code_options::{code_choice, code_switch, set_code_choice, set_code_switch};
use crate::shortcuts::has_changes;

// The stored values, in the order the catalogue names the choices.
const THEMES: [&str; 3] = [THEME_OXIDE_DARK, THEME_OXIDE_LIGHT, THEME_SYSTEM];
const OXYGEN: [OxygenMode; 3] = [
    OxygenMode::Off,
    OxygenMode::WhileWorking,
    OxygenMode::Always,
];

fn font_text(family: &str, size: u16) -> String {
    format!("{family}, {size} px")
}

/// Whether `role` has a font of its own, or one other than the default for the roles that always do.
fn font_changed(appearance: &Appearance, role: FontRole) -> bool {
    if role == FontRole::Surfaces {
        return appearance.fonts.surfaces.is_some() || appearance.typography.surfaces.is_some();
    }
    let default = Appearance::default();
    appearance.font_family(role) != default.font_family(role)
        || appearance.font_style(role) != default.font_style(role)
}

fn reset_font(appearance: &mut Appearance, role: FontRole) {
    let default = Appearance::default();
    let (fonts, sizes) = (&mut appearance.fonts, &mut appearance.typography);
    match role {
        FontRole::Ui => {
            fonts.ui = default.fonts.ui;
            sizes.ui = default.typography.ui;
        }
        FontRole::Code => {
            fonts.code = default.fonts.code;
            sizes.code = default.typography.code;
        }
        FontRole::Terminal => {
            fonts.terminal = default.fonts.terminal;
            sizes.terminal = default.typography.terminal;
        }
        FontRole::Surfaces => {
            fonts.surfaces = None;
            sizes.surfaces = None;
        }
    }
}

impl SettingsView {
    /// Whether the switch `id` is on.
    pub(super) fn switch_value(&self, id: OptionId, cx: &App) -> bool {
        let storage = &CoreGlobal::read(cx).storage;
        match id {
            OptionId::RestoreSession => preferences::restore_session(storage),
            OptionId::ShowFooter => preferences::footer_shown(cx),
            OptionId::HoverSidebar => preferences::PanelHover::read(cx).sidebar,
            OptionId::HoverDock => preferences::PanelHover::read(cx).dock,
            OptionId::ShowCondaEnv => preferences::conda_env_shown(cx),
            OptionId::ServersOutside => preferences::servers_outside(cx),
            OptionId::ShellConfig => self.terminal.values.shown.load_user_config,
            OptionId::AutoOpenPullRequests => preferences::auto_open_pull_requests(storage),
            _ => code_switch(&self.code_settings, id).unwrap_or(false),
        }
    }

    fn default_switch(id: OptionId) -> bool {
        match id {
            OptionId::RestoreSession
            | OptionId::HoverSidebar
            | OptionId::HoverDock
            | OptionId::ShowFooter
            | OptionId::ShellConfig
            | OptionId::AutoOpenPullRequests => true,
            OptionId::ServersOutside | OptionId::ShowCondaEnv => false,
            _ => code_switch(&CodeEditorSettings::default(), id).unwrap_or(false),
        }
    }

    pub(super) fn set_switch(
        &mut self,
        id: OptionId,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let storage = CoreGlobal::read(cx).storage.clone();
        match id {
            OptionId::RestoreSession => preferences::set_restore_session(&storage, on),
            OptionId::ShowFooter => preferences::set_footer_shown(on, cx),
            OptionId::HoverSidebar | OptionId::HoverDock => {
                let mut hover = preferences::PanelHover::read(cx);
                if id == OptionId::HoverSidebar {
                    hover.sidebar = on;
                } else {
                    hover.dock = on;
                }
                hover.save(cx);
            }
            OptionId::ShowCondaEnv => preferences::set_conda_env_shown(on, cx),
            OptionId::ServersOutside => preferences::set_servers_outside(on, cx),
            OptionId::ShellConfig => {
                let mut next = self.terminal.values.shown;
                next.load_user_config = on;
                self.save_terminal_settings(next, cx);
            }
            OptionId::AutoOpenPullRequests => {
                preferences::set_auto_open_pull_requests(&storage, on);
            }
            _ => self.update_code_settings(|code| set_code_switch(code, id, on), window, cx),
        }
        cx.notify();
    }

    /// Which choice of `id` is in use; `None` when the stored value is not one Settings offer.
    pub(super) fn choice_value(&self, id: OptionId, cx: &App) -> Option<usize> {
        match id {
            OptionId::Theme => {
                let name = &OxideTheme::read(cx).appearance.theme_name;
                THEMES.iter().position(|theme| theme == name)
            }
            OptionId::Oxygen => {
                let mode = preferences::oxygen(cx);
                OXYGEN.iter().position(|candidate| *candidate == mode)
            }
            OptionId::MergedLinger => {
                let secs = preferences::merged_pr_linger_secs(&CoreGlobal::read(cx).storage);
                MERGED_PR_LINGER_OPTIONS.iter().position(|s| *s == secs)
            }
            OptionId::Shell => self.terminal.shell_index(self.terminal.values.shown.shell),
            OptionId::CursorMovement => {
                let movement = preferences::cursor_movement(cx);
                CursorMovement::ALL.iter().position(|m| *m == movement)
            }
            _ => code_choice(&self.code_settings, id),
        }
    }

    fn default_choice(&self, id: OptionId) -> Option<usize> {
        match id {
            OptionId::Theme => {
                let name = Appearance::default().theme_name;
                THEMES.iter().position(|theme| *theme == name)
            }
            OptionId::Oxygen => OXYGEN
                .iter()
                .position(|mode| *mode == OxygenMode::default()),
            OptionId::MergedLinger => MERGED_PR_LINGER_OPTIONS
                .iter()
                .position(|secs| *secs == DEFAULT_MERGED_PR_LINGER_SECS),
            OptionId::Shell => self
                .terminal
                .shell_index(oxide_core::TerminalSettings::default().shell),
            OptionId::CursorMovement => CursorMovement::ALL
                .iter()
                .position(|movement| *movement == CursorMovement::default()),
            _ => code_choice(&CodeEditorSettings::default(), id),
        }
    }

    pub(super) fn set_choice(
        &mut self,
        id: OptionId,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match id {
            OptionId::Theme => {
                if let Some(name) = THEMES.get(index) {
                    self.update_appearance(id, |a| a.theme_name = (*name).to_string(), cx);
                }
            }
            OptionId::Oxygen => {
                if let Some(mode) = OXYGEN.get(index) {
                    preferences::set_oxygen(*mode, cx);
                }
            }
            OptionId::MergedLinger => {
                if let Some(secs) = MERGED_PR_LINGER_OPTIONS.get(index) {
                    let storage = CoreGlobal::read(cx).storage.clone();
                    preferences::set_merged_pr_linger_secs(&storage, *secs);
                }
            }
            OptionId::Shell => self.set_shell(index, cx),
            OptionId::CursorMovement => {
                if let Some(movement) = CursorMovement::ALL.get(index) {
                    preferences::set_cursor_movement(*movement, cx);
                }
            }
            _ => self.update_code_settings(|code| set_code_choice(code, id, index), window, cx),
        }
        self.sync_menus(window, cx);
        cx.notify();
    }

    /// Whether `id` is not at its default. Blocks have none.
    pub(super) fn is_changed(&self, id: OptionId, cx: &App) -> bool {
        match id.spec().control {
            Control::Switch => self.switch_value(id, cx) != Self::default_switch(id),
            Control::Choice(_) | Control::DescribedChoice { .. } => {
                self.choice_value(id, cx) != self.default_choice(id)
            }
            Control::Font(role) => font_changed(&OxideTheme::read(cx).appearance, role),
            Control::Shell => {
                self.terminal.values.shown.shell != oxide_core::TerminalSettings::default().shell
            }
            Control::Number => {
                self.terminal.values.shown.ssh_upload_max_mb != DEFAULT_SSH_UPLOAD_MAX_MB
            }
            Control::Block => false,
        }
    }

    /// The default of `id`, in the words its control shows.
    pub(super) fn default_text(&self, id: OptionId) -> SharedString {
        let spec = id.spec();
        match spec.control {
            Control::Switch => if Self::default_switch(id) {
                "On"
            } else {
                "Off"
            }
            .into(),
            Control::Choice(_) | Control::DescribedChoice { .. } => self
                .default_choice(id)
                .map_or("", |index| spec.choices()[index])
                .into(),
            Control::Font(FontRole::Surfaces) => "the interface font".into(),
            Control::Font(role) => {
                let default = Appearance::default();
                font_text(default.font_family(role), default.font_style(role).size).into()
            }
            Control::Shell => "System default".into(),
            Control::Number => format!("{DEFAULT_SSH_UPLOAD_MAX_MB} MiB").into(),
            Control::Block => SharedString::default(),
        }
    }

    pub(super) fn reset(&mut self, id: OptionId, window: &mut Window, cx: &mut Context<Self>) {
        match id.spec().control {
            Control::Switch => self.set_switch(id, Self::default_switch(id), window, cx),
            Control::Choice(_) | Control::DescribedChoice { .. } => {
                if let Some(index) = self.default_choice(id) {
                    self.set_choice(id, index, window, cx);
                }
            }
            Control::Font(role) => self.update_appearance(id, |a| reset_font(a, role), cx),
            Control::Shell => {
                let mut next = self.terminal.values.shown;
                next.shell = oxide_core::TerminalSettings::default().shell;
                self.save_terminal_settings(next, cx);
                self.sync_menus(window, cx);
            }
            Control::Number => self.set_upload_limit(DEFAULT_SSH_UPLOAD_MAX_MB, window, cx),
            Control::Block => {}
        }
        cx.notify();
    }

    /// Whether `page` offers to go back to its defaults.
    pub(super) fn page_changed(&self, page: SettingsPage, cx: &App) -> bool {
        if page == SettingsPage::Shortcuts {
            return has_changes(cx.global::<ShortcutsGlobal>(), cfg!(target_os = "macos"));
        }
        options_of(page).any(|option| self.is_shown(option.id) && self.is_changed(option.id, cx))
    }

    pub(super) fn reset_page(
        &mut self,
        page: SettingsPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match page {
            SettingsPage::Shortcuts => self.reset_shortcuts(cx),
            // Written once: each write of Terminal settings goes through Core on its own.
            SettingsPage::Terminal => {
                self.update_appearance(
                    OptionId::TerminalFont,
                    |a| reset_font(a, FontRole::Terminal),
                    cx,
                );
                self.reset(OptionId::CursorMovement, window, cx);
                self.reset_terminal_settings(window, cx);
            }
            _ => {
                let changed: Vec<OptionId> = options_of(page)
                    .filter(|option| self.is_changed(option.id, cx))
                    .map(|option| option.id)
                    .collect();
                for id in changed {
                    self.reset(id, window, cx);
                }
            }
        }
        cx.notify();
    }

    /// Whether the option has an effect as things are, and so belongs on its page.
    pub(super) fn is_shown(&self, id: OptionId) -> bool {
        id != OptionId::AutoSaveDelay
            || self.code_settings.auto_save == preferences::AutoSaveOption::AfterDelay
    }

    /// The text of a font's control: its family and size.
    pub(super) fn font_value(role: FontRole, cx: &App) -> String {
        let appearance = &OxideTheme::read(cx).appearance;
        font_text(
            appearance.font_family(role),
            appearance.font_style(role).size,
        )
    }

    pub(super) fn update_appearance(
        &mut self,
        id: OptionId,
        change: impl FnOnce(&mut Appearance),
        cx: &mut Context<Self>,
    ) {
        let storage = CoreGlobal::read(cx).storage.clone();
        let mut next = OxideTheme::read(cx).appearance.clone();
        change(&mut next);
        match preferences::set_appearance(&storage, &next) {
            Ok(()) => {
                self.appearance_error = None;
                apply_theme(next, cx);
            }
            Err(error) => self.appearance_error = Some((id, error.to_string())),
        }
        cx.notify();
    }

    fn update_code_settings(
        &mut self,
        change: impl FnOnce(&mut CodeEditorSettings),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let storage = CoreGlobal::read(cx).storage.clone();
        let mut next = self.code_settings.clone();
        change(&mut next);
        self.code_settings = preferences::set_code_editor(&storage, &next);
        (self.on_code_settings_changed)(window, cx);
    }

    /// Makes every menu show the value in use.
    pub(super) fn sync_menus(&self, window: &mut Window, cx: &mut App) {
        for (id, menu) in &self.menus {
            let index = self
                .choice_value(*id, cx)
                .map(|index| IndexPath::default().row(index));
            menu.update(cx, |menu, cx| menu.set_selected_index(index, window, cx));
        }
    }
}

pub(super) fn options_of(page: SettingsPage) -> impl Iterator<Item = &'static OptionSpec> {
    OPTIONS.iter().filter(move |option| option.page == page)
}
