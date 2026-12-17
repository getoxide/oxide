//! Connecting to an SSH host (ADR-0034): a new Terminal whose first Command block runs `ssh`.

use gpui_kit::{Context, Window};

use super::WorkspaceShell;
use oxide_footer_ui::SshHostRef;
use oxide_ui::bridge::run_core_in;

impl WorkspaceShell {
    /// Opens a new Terminal in the home folder, named after the host, that connects to it.
    pub(super) fn connect_ssh_host(
        &mut self,
        host: SshHostRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        run_core_in(
            window,
            cx,
            move |core| match host {
                SshHostRef::Config(alias) => (core.ssh_command(&alias), alias),
                SshHostRef::Oxide(alias) => (core.oxide_ssh_command(&alias), alias),
            },
            |this, (command, alias), window, cx| match command {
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

    /// Opens the form that adds an SSH host, from the command palette.
    pub(super) fn add_ssh_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shell = cx.entity();
        // The palette is still closing: what it restores must not take the focus back.
        window.defer(cx, move |window, cx| {
            shell.update(cx, |shell, cx| {
                // Where the form gives the focus back when the Footer is hidden.
                shell.focus_active_terminal(window, cx);
                shell
                    .footer
                    .update(cx, |footer, cx| footer.add_ssh_host(window, cx));
            });
        });
    }
}
