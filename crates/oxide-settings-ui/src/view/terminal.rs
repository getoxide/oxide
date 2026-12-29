//! The Terminal page's values, which Core keeps: the shell, its configuration and the SSH upload
//! limit.

use gpui_kit::component::input::InputState;
use gpui_kit::component::select::SearchableVec;
use gpui_kit::{App, Context, Entity, Window};
use oxide_core::{
    AvailableShell, MAX_SSH_UPLOAD_MAX_MB, MIN_SSH_UPLOAD_MAX_MB, ShellKind, TerminalSettings,
};
use oxide_ui::bridge::run_core;

use super::{SettingsView, menu_choices};
use crate::catalogue::OptionId;

pub(super) struct TerminalPage {
    shells: Vec<AvailableShell>,
    pub(super) settings: TerminalSettings,
    pub(super) error: Option<String>,
    pub(super) upload_error: Option<String>,
    upload_limit: Entity<InputState>,
}

impl TerminalPage {
    pub(super) fn new(upload_limit: Entity<InputState>) -> Self {
        Self {
            shells: Vec::new(),
            settings: TerminalSettings::default(),
            error: None,
            upload_error: None,
            upload_limit,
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
                match settings {
                    Ok(settings) => {
                        this.terminal.settings = settings;
                        this.terminal.error = None;
                    }
                    Err(error) => this.terminal.error = Some(error.to_string()),
                }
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
        let limit = self.terminal.settings.ssh_upload_max_mb.to_string();
        self.terminal.upload_error = None;
        self.terminal
            .upload_limit
            .update(cx, |input, cx| input.set_value(limit, window, cx));
    }

    pub(super) fn apply_upload_limit(&mut self, typed: &str, cx: &mut Context<Self>) {
        match parse_upload_limit(typed) {
            Ok(limit) => {
                self.terminal.upload_error = None;
                if limit != self.terminal.settings.ssh_upload_max_mb {
                    let mut next = self.terminal.settings;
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
        let mut next = self.terminal.settings;
        next.ssh_upload_max_mb = limit;
        self.save_terminal_settings(next, cx);
        self.show_upload_limit(window, cx);
    }

    pub(super) fn set_shell(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(shell) = self.terminal.shells.get(index) {
            let mut next = self.terminal.settings;
            next.shell = shell.kind;
            self.save_terminal_settings(next, cx);
        }
    }

    pub(super) fn reset_terminal_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_terminal_settings(TerminalSettings::default(), cx);
        self.show_upload_limit(window, cx);
        self.sync_menus(window, cx);
    }

    /// Shows `next` at once and stores it; what Core refuses is said under the shell.
    pub(super) fn save_terminal_settings(
        &mut self,
        next: TerminalSettings,
        cx: &mut Context<Self>,
    ) {
        self.terminal.settings = next;
        self.terminal.error = None;
        run_core(
            cx,
            move |core| core.set_terminal_settings(next),
            |this, saved, cx| {
                if let Err(error) = saved {
                    this.terminal.error = Some(error.to_string());
                    cx.notify();
                }
            },
        )
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::parse_upload_limit;

    #[test]
    fn the_upload_limit_is_a_whole_number_in_range() {
        assert_eq!(parse_upload_limit(" 1 "), Ok(1));
        assert_eq!(parse_upload_limit("512"), Ok(512));
        for refused in ["", "0", "513", "2.5", "many", "-3"] {
            assert!(parse_upload_limit(refused).is_err(), "{refused}");
        }
    }
}
