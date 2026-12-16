//! Connecting to an SSH host (ADR-0031): a new Terminal whose first Command block runs `ssh`.

use gpui_kit::{Context, Window};

use super::WorkspaceShell;
use crate::bridge::run_core_in;

impl WorkspaceShell {
    /// Opens a new Terminal in the home folder, named after `alias`, that connects to it.
    pub(super) fn connect_ssh_host(
        &mut self,
        alias: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = alias.clone();
        run_core_in(
            window,
            cx,
            move |core| core.ssh_command(&host),
            move |this, command, window, cx| match command {
                Ok(command) => this.open_terminal_running(None, &alias, command, window, cx),
                Err(error) => this.model.update(cx, |model, cx| {
                    model.open_error = Some(error.to_string());
                    cx.notify();
                }),
            },
        )
        .detach();
    }

    /// Opens a Terminal in `folder` (the home folder when `None`) named `name`, selected and
    /// focused, and runs `command` as its first Command block once its shell is ready.
    fn open_terminal_running(
        &mut self,
        folder: Option<String>,
        name: &str,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = self.model.update(cx, |model, cx| {
            model.open_named_terminal(folder, name, cx);
            model.selected_tab().cloned()
        });
        let Some(tab) = tab else {
            return;
        };
        let view = self.ensure_terminal_view(&tab, window, cx);
        view.update(cx, |view, cx| view.run_first_command(command, cx));
        self.focus_active_terminal(window, cx);
    }

    /// Opens the list of SSH hosts, from the command palette.
    pub(super) fn open_ssh_hosts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let footer = self.footer.clone();
        // The palette is still closing: what it restores must not take the focus back.
        window.defer(cx, move |window, cx| {
            footer.update(cx, |footer, cx| footer.open_ssh_hosts(window, cx));
        });
    }
}
