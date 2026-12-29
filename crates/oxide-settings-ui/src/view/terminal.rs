//! The Terminal page's values, which Core keeps: the shell, its configuration and the SSH upload
//! limit.

use gpui_kit::component::input::InputState;
use gpui_kit::component::select::SearchableVec;
use gpui_kit::{AnyWindowHandle, App, Context, Entity, Window};
use oxide_core::{
    AvailableShell, MAX_SSH_UPLOAD_MAX_MB, MIN_SSH_UPLOAD_MAX_MB, ShellKind, TerminalSettings,
};
use oxide_ui::bridge::run_core;

use super::{SettingsView, menu_choices};
use crate::catalogue::OptionId;

pub(super) struct TerminalPage {
    shells: Vec<AvailableShell>,
    pub(super) values: Values,
    /// What is wrong with the limit as typed.
    pub(super) upload_error: Option<String>,
    upload_limit: Entity<InputState>,
    window: AnyWindowHandle,
}

/// The settings on screen, which change at once, and the ones Core holds, which they go back to
/// when Core refuses a change.
#[derive(Default)]
pub(super) struct Values {
    pub(super) shown: TerminalSettings,
    stored: TerminalSettings,
    /// How many changes Core has not answered yet.
    saving: usize,
    /// The option that could not be read or saved, and why.
    pub(super) error: Option<(OptionId, String)>,
}

impl Values {
    fn loaded(&mut self, read: Result<TerminalSettings, String>) {
        match read {
            Ok(settings) => {
                self.shown = settings;
                self.stored = settings;
                self.error = None;
            }
            Err(error) => self.error = Some((OptionId::Shell, error)),
        }
    }

    /// Shows `next` and returns the first option it changes.
    fn change(&mut self, next: TerminalSettings) -> OptionId {
        let before = std::mem::replace(&mut self.shown, next);
        self.saving += 1;
        self.error = None;
        if before.load_user_config != next.load_user_config && before.shell == next.shell {
            OptionId::ShellConfig
        } else if before.ssh_upload_max_mb != next.ssh_upload_max_mb && before.shell == next.shell {
            OptionId::SshUpload
        } else {
            OptionId::Shell
        }
    }

    /// Takes Core's answer to a change of `option`. True when what is on screen went back.
    fn saved(&mut self, option: OptionId, answer: Result<TerminalSettings, String>) -> bool {
        self.saving = self.saving.saturating_sub(1);
        match answer {
            Ok(settings) => self.stored = settings,
            Err(error) => self.error = Some((option, error)),
        }
        let back = self.saving == 0 && self.shown != self.stored;
        if back {
            self.shown = self.stored;
        }
        back
    }
}

impl TerminalPage {
    pub(super) fn new(upload_limit: Entity<InputState>, window: AnyWindowHandle) -> Self {
        Self {
            shells: Vec::new(),
            values: Values::default(),
            upload_error: None,
            upload_limit,
            window,
        }
    }

    pub(super) fn upload_limit(&self) -> &Entity<InputState> {
        &self.upload_limit
    }

    pub(super) fn shell_index(&self, kind: ShellKind) -> Option<usize> {
        self.shells.iter().position(|shell| shell.kind == kind)
    }
}

/// The limit typed as `text`, or what is wrong with it.
fn parse_upload_limit(text: &str) -> Result<u32, String> {
    text.trim()
        .parse()
        .ok()
        .filter(|limit| (MIN_SSH_UPLOAD_MAX_MB..=MAX_SSH_UPLOAD_MAX_MB).contains(limit))
        .ok_or_else(|| {
            format!(
                "Enter a whole number from {MIN_SSH_UPLOAD_MAX_MB} to {MAX_SSH_UPLOAD_MAX_MB} MiB."
            )
        })
}

impl SettingsView {
    pub(super) fn load_terminal_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let window_handle = window.window_handle();
        run_core(
            cx,
            |core| (core.available_shells(), core.terminal_settings()),
            move |this, (shells, settings), cx| {
                this.terminal.shells = shells;
                this.terminal
                    .values
                    .loaded(settings.map_err(|error| error.to_string()));
                // The window may be closing.
                let _updated = window_handle.update(cx, |_, window, cx| {
                    let choices =
                        menu_choices(this.terminal.shells.iter().map(|s| s.label.clone()));
                    this.menus[&OptionId::Shell].update(cx, |menu, cx| {
                        menu.set_items(SearchableVec::new(choices), window, cx);
                    });
                    this.sync_menus(window, cx);
                    this.show_upload_limit(window, cx);
                });
                cx.notify();
            },
        )
        .detach();
    }

    fn show_upload_limit(&mut self, window: &mut Window, cx: &mut App) {
        let limit = self.terminal.values.shown.ssh_upload_max_mb.to_string();
        self.terminal.upload_error = None;
        self.terminal
            .upload_limit
            .update(cx, |input, cx| input.set_value(limit, window, cx));
    }

    pub(super) fn apply_upload_limit(&mut self, typed: &str, cx: &mut Context<Self>) {
        match parse_upload_limit(typed) {
            Ok(limit) => {
                self.terminal.upload_error = None;
                if limit != self.terminal.values.shown.ssh_upload_max_mb {
                    let mut next = self.terminal.values.shown;
                    next.ssh_upload_max_mb = limit;
                    self.save_terminal_settings(next, cx);
                }
            }
            Err(error) => self.terminal.upload_error = Some(error),
        }
        cx.notify();
    }

    pub(super) fn set_upload_limit(
        &mut self,
        limit: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.terminal.values.shown;
        next.ssh_upload_max_mb = limit;
        self.save_terminal_settings(next, cx);
        self.show_upload_limit(window, cx);
    }

    pub(super) fn set_shell(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(shell) = self.terminal.shells.get(index) {
            let mut next = self.terminal.values.shown;
            next.shell = shell.kind;
            self.save_terminal_settings(next, cx);
        }
    }

    pub(super) fn reset_terminal_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_terminal_settings(TerminalSettings::default(), cx);
        self.show_upload_limit(window, cx);
        self.sync_menus(window, cx);
    }

    /// Shows `next` at once and stores it. When Core refuses it, the row says why and shows what
    /// is stored again.
    pub(super) fn save_terminal_settings(
        &mut self,
        next: TerminalSettings,
        cx: &mut Context<Self>,
    ) {
        let option = self.terminal.values.change(next);
        run_core(
            cx,
            move |core| core.set_terminal_settings(next),
            move |this, saved, cx| {
                let saved = saved.map_err(|error| error.to_string());
                if this.terminal.values.saved(option, saved) {
                    // The window may be closing.
                    let _updated = this.terminal.window.update(cx, |_, window, cx| {
                        this.sync_menus(window, cx);
                        this.show_upload_limit(window, cx);
                    });
                }
                cx.notify();
            },
        )
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_upload_limit_is_a_whole_number_in_range() {
        assert_eq!(parse_upload_limit(" 1 "), Ok(1));
        assert_eq!(parse_upload_limit("512"), Ok(512));
        for refused in ["", "0", "513", "2.5", "many", "-3"] {
            assert!(parse_upload_limit(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_refused_change_goes_back_to_what_is_stored() {
        let mut values = Values::default();
        let stored = TerminalSettings {
            ssh_upload_max_mb: 40,
            ..TerminalSettings::default()
        };
        values.loaded(Ok(stored));

        let mut next = values.shown;
        next.load_user_config = !next.load_user_config;
        let option = values.change(next);
        assert_eq!(option, OptionId::ShellConfig);
        assert_eq!(values.shown, next);
        assert!(values.saved(option, Err("disk full".into())));
        assert_eq!(values.shown, stored);
        assert_eq!(
            values.error,
            Some((OptionId::ShellConfig, "disk full".into()))
        );

        next = values.shown;
        next.ssh_upload_max_mb = 50;
        let option = values.change(next);
        assert_eq!(option, OptionId::SshUpload);
        assert_eq!(values.error, None);
        assert!(!values.saved(option, Ok(next)));
        assert_eq!(values.shown, next);
    }

    #[test]
    fn an_answer_does_not_undo_a_later_change() {
        let mut values = Values::default();
        let (mut first, mut second) = (values.shown, values.shown);
        first.ssh_upload_max_mb = 1;
        second.ssh_upload_max_mb = 12;
        let one = values.change(first);
        let two = values.change(second);
        assert!(!values.saved(one, Ok(first)));
        assert_eq!(values.shown, second);
        assert!(!values.saved(two, Ok(second)));
        assert_eq!(values.shown, second);
    }
}
