//! Connecting to an SSH host (ADR-0034): native multiplexed SSHv2 with host-key verification.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    AppContext as _, Context, Focusable as _, ParentElement as _, Styled as _, Window, div, px,
};
use oxide_core::{
    SshConnectOptions, SshConnectOutcome, SshConnectionInfo, SshHostTarget, SshTrustedHostKey,
    TerminalSshHost,
};
use oxide_footer_ui::SshHostRef;
use oxide_ui::bridge::run_core_in;
use zeroize::Zeroizing;

use super::WorkspaceShell;

impl WorkspaceShell {
    /// Connects to an SSH host over native SSHv2, handling host-key verification and key
    /// passphrases, then opens a multiplexed remote Terminal.
    pub(super) fn connect_ssh_host(
        &mut self,
        host: SshHostRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = match host {
            SshHostRef::Config(alias) => SshHostTarget::Config(alias),
            SshHostRef::Oxide(alias) => SshHostTarget::Oxide(alias),
        };
        self.connect_ssh_host_with_options(target, SshConnectOptions::default(), window, cx);
    }

    pub(super) fn connect_ssh_host_with_options(
        &mut self,
        target: SshHostTarget,
        options: SshConnectOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let retry_target = target.clone();
        run_core_in(
            window,
            cx,
            move |core| core.connect_ssh_host(&target, options),
            move |this, outcome, window, cx| match outcome {
                Ok(SshConnectOutcome::Connected(info)) => {
                    this.open_ssh_terminal_for_connection(info, window, cx);
                }
                Ok(SshConnectOutcome::HostKeyUnknown {
                    host,
                    port,
                    algorithm,
                    fingerprint_sha256,
                    key_base64,
                }) => {
                    this.prompt_trust_ssh_host_key(
                        retry_target,
                        host,
                        port,
                        algorithm,
                        fingerprint_sha256,
                        key_base64,
                        window,
                        cx,
                    );
                }
                Ok(SshConnectOutcome::HostKeyMismatch {
                    host,
                    port,
                    algorithm,
                    expected_fingerprint,
                    actual_fingerprint,
                }) => {
                    this.show_ssh_host_key_mismatch(
                        host,
                        port,
                        algorithm,
                        expected_fingerprint,
                        actual_fingerprint,
                        window,
                        cx,
                    );
                }
                Ok(SshConnectOutcome::PassphraseRequired { key_path }) => {
                    this.prompt_ssh_key_passphrase(retry_target, key_path, window, cx);
                }
                Err(error) => this.model.update(cx, |model, cx| {
                    model.open_error = Some(error.to_string());
                    cx.notify();
                }),
            },
        )
        .detach();
    }

    fn open_ssh_terminal_for_connection(
        &mut self,
        info: SshConnectionInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let endpoint = match &info.user {
            Some(user) if info.port != 22 => format!("{user}@{}:{}", info.host, info.port),
            Some(user) => format!("{user}@{}", info.host),
            None if info.port != 22 => format!("{}:{}", info.host, info.port),
            None => info.host.clone(),
        };
        let ssh = TerminalSshHost {
            connection_key: info.connection_key.clone(),
            alias: info.alias,
            endpoint,
        };
        let tab = self
            .model
            .update(cx, |model, cx| model.open_ssh_terminal(ssh, cx));
        let view = self.ensure_terminal_view(&tab, window, cx);
        if self.auto_start_terminals {
            view.update(cx, |view, cx| view.start_ssh_shell(info.connection_key, cx));
        }
        self.focus_active_terminal(window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn prompt_trust_ssh_host_key(
        &mut self,
        target: SshHostTarget,
        host: String,
        port: u16,
        algorithm: String,
        fingerprint_sha256: String,
        key_base64: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shell = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let shell = shell.clone();
            let target = target.clone();
            let trust = SshTrustedHostKey {
                host: host.clone(),
                port,
                algorithm: algorithm.clone(),
                key_base64: key_base64.clone(),
            };
            dialog
                .title("Trust SSH host key?")
                .w(px(440.0))
                .button_props(DialogButtonProps::default().ok_text("Trust & Connect"))
                .on_ok(move |_, window, cx| {
                    let _ = shell
                        .update(cx, |this, cx| {
                            this.connect_ssh_host_with_options(
                                target.clone(),
                                SshConnectOptions {
                                    trust_host_key: Some(trust.clone()),
                                    ..Default::default()
                                },
                                window,
                                cx,
                            );
                        })
                        .ok();
                    true
                })
                .child(div().text_sm().child(format!(
                    "The authenticity of host '{host}:{port}' cannot be established.\n\
                             {algorithm} key fingerprint is {fingerprint_sha256}.\n\
                             Trusting will save this key to Oxide's private known_hosts store."
                )))
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn show_ssh_host_key_mismatch(
        &mut self,
        host: String,
        port: u16,
        algorithm: String,
        expected_fingerprint: String,
        actual_fingerprint: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("SSH host key mismatch")
                .w(px(460.0))
                .button_props(DialogButtonProps::default().show_cancel(false).ok_text("Close"))
                .child(div().text_sm().child(format!(
                    "WARNING: Remote host identification has changed for '{host}:{port}' ({algorithm})!\n\
                     Expected: {expected_fingerprint}\n\
                     Actual:   {actual_fingerprint}\n\
                     Connection aborted."
                )))
        });
    }

    fn prompt_ssh_key_passphrase(
        &mut self,
        target: SshHostTarget,
        key_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Key passphrase")
                .masked(true)
        });
        let focus = input.read(cx).focus_handle(cx);
        let shell = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let shell = shell.clone();
            let target = target.clone();
            let input_submit = input.clone();
            let key_path = key_path.clone();
            dialog
                .title("SSH key passphrase")
                .w(px(420.0))
                .button_props(DialogButtonProps::default().ok_text("Unlock & Connect"))
                .on_ok(move |_, window, cx| {
                    let passphrase = Zeroizing::new(input_submit.read(cx).value().to_string());
                    let _ = shell
                        .update(cx, |this, cx| {
                            this.connect_ssh_host_with_options(
                                target.clone(),
                                SshConnectOptions {
                                    key_passphrase: Some(passphrase.clone()),
                                    ..Default::default()
                                },
                                window,
                                cx,
                            );
                        })
                        .ok();
                    true
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .child(format!("Enter passphrase for {key_path}")),
                        )
                        .child(Input::new(&input).mask_toggle()),
                )
        });
        focus.focus(window, cx);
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
