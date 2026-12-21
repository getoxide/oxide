//! Connecting to an SSH host (ADR-0034): native multiplexed SSHv2 with host-key verification.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AppContext as _, Context, Focusable as _, ParentElement as _, Styled as _, Window, div, px,
};
use oxide_core::{
    RemoteDaemonInstallPolicy, SshConnectOptions, SshConnectOutcome, SshConnectionInfo,
    SshHostTarget, SshTrustedHostKey, TerminalSshHost,
};
use oxide_footer_ui::SshHostRef;
use oxide_terminal_ui::tab::SshConnectionState;
use oxide_ui::bridge::run_core_in;
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::loading::MaterialSpinner;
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
        self.connect_ssh_host_with_options(
            target,
            SshConnectOptions {
                remote_daemon_install: RemoteDaemonInstallPolicy::Prompt,
                ..Default::default()
            },
            window,
            cx,
        );
    }

    pub(super) fn connect_ssh_host_with_options(
        &mut self,
        target: SshHostTarget,
        options: SshConnectOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let connection_key = target.connection_key();
        self.model.update(cx, |model, cx| {
            if model.tabs.iter().any(|t| {
                t.ssh
                    .as_ref()
                    .is_some_and(|s| s.connection_key == connection_key)
            }) {
                model.set_ssh_host_state(&connection_key, SshConnectionState::Reconnecting, cx);
            }
        });
        let retry_target = target.clone();
        let installing_dialog = options.remote_daemon_install == RemoteDaemonInstallPolicy::Auto;
        run_core_in(
            window,
            cx,
            move |core| core.connect_ssh_host(&target, options),
            move |this, outcome, window, cx| {
                if installing_dialog && window.has_active_dialog(cx) {
                    window.close_dialog(cx);
                }
                match outcome {
                    Ok(SshConnectOutcome::Connected(info)) => {
                        let show_installed = installing_dialog
                            && matches!(
                                info.transport_mode,
                                oxide_core::SshTransportMode::Persistent
                            );
                        let installed_alias = info.alias.clone();
                        this.model.update(cx, |model, cx| {
                            model.set_ssh_host_state(
                                &info.connection_key,
                                SshConnectionState::Connected,
                                cx,
                            );
                            model.set_ssh_transport_mode(
                                &info.connection_key,
                                info.transport_mode.clone(),
                                cx,
                            );
                        });
                        this.open_ssh_terminal_for_connection(info, window, cx);
                        if show_installed {
                            this.show_oxide_remote_installed_dialog(&installed_alias, window, cx);
                        }
                    }
                    Ok(SshConnectOutcome::HostKeyUnknown {
                        host,
                        port,
                        algorithm,
                        fingerprint_sha256,
                        key_base64,
                    }) => {
                        this.model.update(cx, |model, cx| {
                            model.set_ssh_host_state(
                                &connection_key,
                                SshConnectionState::Disconnected,
                                cx,
                            );
                        });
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
                        this.model.update(cx, |model, cx| {
                            model.set_ssh_host_state(
                                &connection_key,
                                SshConnectionState::Disconnected,
                                cx,
                            );
                        });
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
                        this.model.update(cx, |model, cx| {
                            model.set_ssh_host_state(
                                &connection_key,
                                SshConnectionState::Disconnected,
                                cx,
                            );
                        });
                        this.prompt_ssh_key_passphrase(retry_target, key_path, window, cx);
                    }
                    Ok(SshConnectOutcome::NeedsRemoteDaemonInstall { version }) => {
                        this.model.update(cx, |model, cx| {
                            model.set_ssh_host_state(
                                &connection_key,
                                SshConnectionState::Disconnected,
                                cx,
                            );
                        });
                        this.prompt_install_oxide_remote(retry_target, version, window, cx);
                    }
                    Err(error) => this.model.update(cx, |model, cx| {
                        model.set_ssh_host_state(
                            &connection_key,
                            SshConnectionState::Disconnected,
                            cx,
                        );
                        model.open_error = Some(error.to_string());
                        cx.notify();
                    }),
                }
            },
        )
        .detach();
    }

    /// Opens a new remote Terminal on `connection_key`, reusing the active connection if open.
    pub fn open_ssh_terminal_on_host(
        &mut self,
        connection_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = SshHostTarget::from_connection_key(connection_key) else {
            return;
        };
        self.connect_ssh_host_with_options(
            target,
            SshConnectOptions {
                remote_daemon_install: RemoteDaemonInstallPolicy::Prompt,
                ..Default::default()
            },
            window,
            cx,
        );
    }

    /// Opens a new remote Terminal on `connection_key`, optionally starting inside `folder`
    /// (for remote project selection in the New Terminal picker).
    pub fn open_ssh_terminal_in_folder(
        &mut self,
        connection_key: &str,
        folder: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let core = std::sync::Arc::clone(&oxide_ui::bridge::CoreGlobal::read(cx).core);
        let Some(info) = core
            .connected_ssh_hosts()
            .into_iter()
            .find(|c| c.connection_key == connection_key)
        else {
            self.open_ssh_terminal_on_host(connection_key, window, cx);
            return;
        };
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
        let tab = self.model.update(cx, |model, cx| {
            let tab = model.open_ssh_terminal(ssh, cx);
            if let Some(ref path) = folder {
                let name = path
                    .rsplit('/')
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(path.as_str())
                    .to_owned();
                model.rename_terminal(tab.id, &name, cx);
            }
            tab
        });
        let view = self.ensure_terminal_view(&tab, window, cx);
        if self.auto_start_terminals {
            view.update(cx, |view, cx| {
                view.attach_ssh_shell_in_cwd(info.connection_key, None, folder, cx);
            });
        }
        self.focus_active_terminal(window, cx);
    }

    /// Reconnects `connection_key` and attaches SSH PTY channels for any disconnected tabs on it.
    ///
    /// When `interactive` is `false` (used during Session restore), hosts that require host-key
    /// approval or a passphrase stay in [`SshConnectionState::Disconnected`] without modal prompts.
    pub fn reconnect_ssh_host(
        &mut self,
        connection_key: &str,
        interactive: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = SshHostTarget::from_connection_key(connection_key) else {
            return;
        };
        let key = connection_key.to_string();
        self.model.update(cx, |model, cx| {
            model.set_ssh_host_state(&key, SshConnectionState::Reconnecting, cx);
        });
        let retry_target = target.clone();
        let key_cb = key.clone();
        let install_policy = if interactive {
            RemoteDaemonInstallPolicy::Prompt
        } else {
            RemoteDaemonInstallPolicy::Skip
        };
        run_core_in(
            window,
            cx,
            move |core| {
                core.connect_ssh_host(
                    &target,
                    SshConnectOptions {
                        remote_daemon_install: install_policy,
                        ..Default::default()
                    },
                )
            },
            move |this, outcome, window, cx| match outcome {
                Ok(SshConnectOutcome::Connected(info)) => {
                    this.model.update(cx, |model, cx| {
                        model.set_ssh_host_state(
                            &info.connection_key,
                            SshConnectionState::Connected,
                            cx,
                        );
                        model.set_ssh_transport_mode(
                            &info.connection_key,
                            info.transport_mode.clone(),
                            cx,
                        );
                    });
                    this.attach_ssh_shells_for_host(&info.connection_key, window, cx);
                }
                Ok(SshConnectOutcome::HostKeyUnknown {
                    host,
                    port,
                    algorithm,
                    fingerprint_sha256,
                    key_base64,
                }) => {
                    this.model.update(cx, |model, cx| {
                        model.set_ssh_host_state(&key_cb, SshConnectionState::Disconnected, cx);
                    });
                    if interactive {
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
                }
                Ok(SshConnectOutcome::HostKeyMismatch {
                    host,
                    port,
                    algorithm,
                    expected_fingerprint,
                    actual_fingerprint,
                }) => {
                    this.model.update(cx, |model, cx| {
                        model.set_ssh_host_state(&key_cb, SshConnectionState::Disconnected, cx);
                    });
                    if interactive {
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
                }
                Ok(SshConnectOutcome::PassphraseRequired { key_path }) => {
                    this.model.update(cx, |model, cx| {
                        model.set_ssh_host_state(&key_cb, SshConnectionState::Disconnected, cx);
                    });
                    if interactive {
                        this.prompt_ssh_key_passphrase(retry_target, key_path, window, cx);
                    }
                }
                Ok(SshConnectOutcome::NeedsRemoteDaemonInstall { version }) => {
                    this.model.update(cx, |model, cx| {
                        model.set_ssh_host_state(&key_cb, SshConnectionState::Disconnected, cx);
                    });
                    if interactive {
                        this.prompt_install_oxide_remote(retry_target, version, window, cx);
                    }
                }
                Err(error) => {
                    this.model.update(cx, |model, cx| {
                        model.set_ssh_host_state(&key_cb, SshConnectionState::Disconnected, cx);
                        if interactive {
                            model.open_error = Some(error.to_string());
                            cx.notify();
                        }
                    });
                }
            },
        )
        .detach();
    }

    /// Starts SSH PTY channels for restored or disconnected tabs belonging to `connection_key`.
    fn attach_ssh_shells_for_host(
        &mut self,
        connection_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tabs: Vec<_> = self
            .model
            .read(cx)
            .tabs
            .iter()
            .filter(|t| {
                t.ssh
                    .as_ref()
                    .is_some_and(|s| s.connection_key == connection_key)
                    && (t.shell_id.is_none()
                        || self
                            .terminal_views
                            .get(&t.id)
                            .is_some_and(|v| v.read(cx).is_closed()))
            })
            .cloned()
            .collect();
        let attached = !tabs.is_empty();
        for tab in tabs {
            let view = self.ensure_terminal_view(&tab, window, cx);
            if self.auto_start_terminals {
                let remote_session_id = tab.remote_session_id.clone();
                view.update(cx, |view, cx| {
                    view.attach_ssh_shell(connection_key.to_string(), remote_session_id, cx);
                });
            }
        }
        if attached {
            self.focus_active_terminal(window, cx);
        }
    }

    /// Triggers automatic reconnect with exponential backoff after an unexpected connection drop.
    ///
    /// If the underlying SSH connection is still open, the remote shell exited normally (e.g.
    /// `Ctrl-D` / `exit`), so we clear its remote session ID and do not reconnect.
    pub(super) fn handle_unexpected_ssh_drop(
        &mut self,
        tab_id: u32,
        connection_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.read(cx).ssh_host_state(connection_key) != SshConnectionState::Connected {
            return;
        }
        let still_connected = oxide_ui::bridge::CoreGlobal::read(cx)
            .core
            .is_ssh_host_connected(connection_key);
        if still_connected {
            let has_other_live_shell = {
                let model = self.model.read(cx);
                model.tabs.iter().any(|t| {
                    t.id != tab_id
                        && t.ssh
                            .as_ref()
                            .is_some_and(|s| s.connection_key == connection_key)
                        && (t.remote_session_id.is_some()
                            || self.terminal_views.get(&t.id).is_some_and(|v| {
                                let view = v.read(cx);
                                view.shell_id().is_some() && !view.is_closed()
                            }))
                })
            };
            self.model.update(cx, |model, cx| {
                model.set_tab_remote_session_id(tab_id, None, cx);
            });
            if !has_other_live_shell {
                self.disconnect_ssh_host(connection_key, cx);
            }
            return;
        }
        let key = connection_key.to_string();
        self.model.update(cx, |model, cx| {
            model.set_ssh_host_state(&key, SshConnectionState::Reconnecting, cx);
        });
        let Some(target) = SshHostTarget::from_connection_key(connection_key) else {
            return;
        };
        let key_task = connection_key.to_string();
        cx.spawn_in(window, async move |this, cx| {
            const BACKOFF_SECS: [u64; 5] = [1, 2, 4, 8, 16];
            for delay in BACKOFF_SECS {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(delay))
                    .await;
                let should_continue = this
                    .update(cx, |shell, cx| {
                        shell.model.read(cx).ssh_host_state(&key_task)
                            == SshConnectionState::Reconnecting
                    })
                    .unwrap_or(false);
                if !should_continue {
                    return;
                }
                let core = this
                    .update(cx, |_, cx| {
                        std::sync::Arc::clone(&oxide_ui::bridge::CoreGlobal::read(cx).core)
                    })
                    .ok();
                let Some(core) = core else { return };
                let target_clone = target.clone();
                let outcome = cx
                    .background_executor()
                    .spawn(async move {
                        core.connect_ssh_host(&target_clone, SshConnectOptions::default())
                    })
                    .await;
                if let Ok(SshConnectOutcome::Connected(info)) = outcome {
                    oxide_core::diag::best_effort(
                        "attach SSH shells after auto-reconnect",
                        this.update_in(cx, |shell, window, cx| {
                            shell.model.update(cx, |model, cx| {
                                model.set_ssh_host_state(
                                    &info.connection_key,
                                    SshConnectionState::Connected,
                                    cx,
                                );
                                model.set_ssh_transport_mode(
                                    &info.connection_key,
                                    info.transport_mode.clone(),
                                    cx,
                                );
                            });
                            shell.attach_ssh_shells_for_host(&info.connection_key, window, cx);
                        }),
                    );
                    return;
                }
            }
            oxide_core::diag::best_effort(
                "mark SSH host disconnected after backoff",
                this.update(cx, |shell, cx| {
                    shell.model.update(cx, |model, cx| {
                        if model.ssh_host_state(&key_task) == SshConnectionState::Reconnecting {
                            model.set_ssh_host_state(
                                &key_task,
                                SshConnectionState::Disconnected,
                                cx,
                            );
                        }
                    });
                }),
            );
        })
        .detach();
    }

    /// Disconnects the multiplexed SSH connection for `connection_key`, keeping its tabs in
    /// [`SshConnectionState::Disconnected`] so the user can one-click reconnect later.
    pub fn disconnect_ssh_host(&mut self, connection_key: &str, cx: &mut Context<Self>) {
        let key = connection_key.to_string();
        self.model.update(cx, |model, cx| {
            model.set_ssh_host_state(&key, SshConnectionState::Disconnected, cx);
        });
        let core = std::sync::Arc::clone(&oxide_ui::bridge::CoreGlobal::read(cx).core);
        cx.background_executor()
            .spawn(async move {
                oxide_core::diag::best_effort(
                    "disconnect SSH host",
                    core.disconnect_ssh_host(&key),
                );
            })
            .detach();
    }

    /// Fully disconnects `connection_key`, clearing saved `remote_session_id`s so reconnecting
    /// starts fresh shells instead of reattaching detached ones.
    pub fn disconnect_ssh_host_full(&mut self, connection_key: &str, cx: &mut Context<Self>) {
        let key = connection_key.to_string();
        self.model.update(cx, |model, cx| {
            let ids: Vec<u32> = model
                .tabs
                .iter()
                .filter(|t| t.ssh.as_ref().is_some_and(|s| s.connection_key == key))
                .map(|t| t.id)
                .collect();
            for id in ids {
                model.set_tab_remote_session_id(id, None, cx);
            }
        });
        self.disconnect_ssh_host(connection_key, cx);
    }

    /// Restores SSH connections for tabs loaded from Session restore (non-interactively).
    pub fn restore_ssh_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut keys = Vec::new();
        for tab in &self.model.read(cx).tabs {
            if tab.shell_id.is_none()
                && let Some(ssh) = &tab.ssh
                && !keys.contains(&ssh.connection_key)
            {
                keys.push(ssh.connection_key.clone());
            }
        }
        for key in keys {
            self.reconnect_ssh_host(&key, false, window, cx);
        }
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
        window.open_alert_dialog(cx, move |dialog, _, _| {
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
                .width(px(440.0))
                .confirm()
                .ok_text("Trust & Connect")
                .on_ok(move |_, window, cx| {
                    oxide_core::diag::best_effort(
                        "connect ssh host after trusting host key",
                        shell.update(cx, |this, cx| {
                            this.connect_ssh_host_with_options(
                                target.clone(),
                                SshConnectOptions {
                                    trust_host_key: Some(trust.clone()),
                                    remote_daemon_install: RemoteDaemonInstallPolicy::Prompt,
                                    ..Default::default()
                                },
                                window,
                                cx,
                            );
                        }),
                    );
                    true
                })
                .description(format!(
                    "The authenticity of host '{host}:{port}' cannot be established.\n\
                     {algorithm} key fingerprint is {fingerprint_sha256}.\n\
                     Trusting will save this key to Oxide's private known_hosts store."
                ))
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
        window.open_alert_dialog(cx, move |dialog, _, _| {
            dialog
                .title("SSH host key mismatch")
                .width(px(460.0))
                .show_cancel(false)
                .ok_text("Close")
                .description(format!(
                    "WARNING: Remote host identification has changed for '{host}:{port}' ({algorithm})!\n\
                     Expected: {expected_fingerprint}\n\
                     Actual:   {actual_fingerprint}\n\
                     Connection aborted."
                ))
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
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let shell = shell.clone();
            let target = target.clone();
            let input_submit = input.clone();
            let key_path = key_path.clone();
            dialog
                .title("SSH key passphrase")
                .width(px(420.0))
                .confirm()
                .ok_text("Unlock & Connect")
                .on_ok(move |_, window, cx| {
                    let passphrase = Zeroizing::new(input_submit.read(cx).value().to_string());
                    oxide_core::diag::best_effort(
                        "connect ssh host with key passphrase",
                        shell.update(cx, |this, cx| {
                            this.connect_ssh_host_with_options(
                                target.clone(),
                                SshConnectOptions {
                                    key_passphrase: Some(passphrase.clone()),
                                    remote_daemon_install: RemoteDaemonInstallPolicy::Prompt,
                                    ..Default::default()
                                },
                                window,
                                cx,
                            );
                        }),
                    );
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

    /// Installs `oxide-remote` on `connection_key` (either over the live SSH connection or by
    /// reconnecting with [`RemoteDaemonInstallPolicy::Auto`]).
    pub fn install_oxide_remote_on_host(
        &mut self,
        connection_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = SshHostTarget::from_connection_key(connection_key) else {
            return;
        };
        let version = env!("CARGO_PKG_VERSION").to_owned();
        self.open_installing_oxide_remote_dialog(&version, window, cx);
        let is_connected =
            self.model.read(cx).ssh_host_state(connection_key) == SshConnectionState::Connected;
        if !is_connected {
            self.connect_ssh_host_with_options(
                target,
                SshConnectOptions {
                    remote_daemon_install: RemoteDaemonInstallPolicy::Auto,
                    ..Default::default()
                },
                window,
                cx,
            );
            return;
        }
        let key = connection_key.to_owned();
        run_core_in(
            window,
            cx,
            move |core| core.install_remote_daemon(&key),
            move |this, result, window, cx| {
                if window.has_active_dialog(cx) {
                    window.close_dialog(cx);
                }
                match result {
                    Ok(info) => {
                        let is_persistent = matches!(
                            info.transport_mode,
                            oxide_core::SshTransportMode::Persistent
                        );
                        let fallback_reason = match &info.transport_mode {
                            oxide_core::SshTransportMode::DirectFallback { reason } => {
                                reason.clone()
                            }
                            oxide_core::SshTransportMode::Persistent => None,
                        };
                        let alias = info.alias.clone();
                        this.model.update(cx, |model, cx| {
                            model.set_ssh_transport_mode(
                                &info.connection_key,
                                info.transport_mode.clone(),
                                cx,
                            );
                            if let Some(reason) = fallback_reason {
                                model.open_error = Some(reason);
                                cx.notify();
                            }
                        });
                        if is_persistent {
                            this.show_oxide_remote_installed_dialog(&alias, window, cx);
                        }
                    }
                    Err(error) => this.model.update(cx, |model, cx| {
                        model.open_error = Some(error.to_string());
                        cx.notify();
                    }),
                }
            },
        )
        .detach();
    }

    fn prompt_install_oxide_remote(
        &mut self,
        target: SshHostTarget,
        version: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shell_ok = cx.entity().downgrade();
        let shell_cancel = cx.entity().downgrade();
        let target_ok = target.clone();
        let target_cancel = target;
        let version_body = version.clone();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let shell_ok = shell_ok.clone();
            let shell_cancel = shell_cancel.clone();
            let target_ok = target_ok.clone();
            let target_cancel = target_cancel.clone();
            let version_ok = version.clone();
            dialog
                .title("Would you like to install oxide-remote?")
                .width(px(460.0))
                .confirm()
                .ok_text("Install & Connect")
                .cancel_text("Continue without it")
                .on_ok(move |_, window, cx| {
                    let shell_ok = shell_ok.clone();
                    let target_ok = target_ok.clone();
                    let version_ok = version_ok.clone();
                    window.defer(cx, move |window, cx| {
                        oxide_core::diag::best_effort(
                            "install oxide-remote and connect",
                            shell_ok.update(cx, |this, cx| {
                                this.open_installing_oxide_remote_dialog(&version_ok, window, cx);
                                this.connect_ssh_host_with_options(
                                    target_ok,
                                    SshConnectOptions {
                                        remote_daemon_install: RemoteDaemonInstallPolicy::Auto,
                                        ..Default::default()
                                    },
                                    window,
                                    cx,
                                );
                            }),
                        );
                    });
                    true
                })
                .on_cancel(move |_, window, cx| {
                    let shell_cancel = shell_cancel.clone();
                    let target_cancel = target_cancel.clone();
                    window.defer(cx, move |window, cx| {
                        oxide_core::diag::best_effort(
                            "connect ssh host without oxide-remote",
                            shell_cancel.update(cx, |this, cx| {
                                this.connect_ssh_host_with_options(
                                    target_cancel,
                                    SshConnectOptions {
                                        remote_daemon_install: RemoteDaemonInstallPolicy::Skip,
                                        ..Default::default()
                                    },
                                    window,
                                    cx,
                                );
                            }),
                        );
                    });
                    true
                })
                .description(format!(
                    "oxide-remote (v{version_body}) is not installed on this host yet.\n\n\
                     Installing it enables:\n\
                     • Persistent sessions that survive disconnects, sleep, and app restarts\n\
                     • Detach & reattach (like tmux) without stopping running programs\n\
                     • Real-time foreground process and status tracking without polling\n\
                     • Faster remote file watching for Files and Code\n\n\
                     Oxide downloads the signed binary from GitHub Releases, verifies its \
                     signature and SHA-256, and installs it to ~/.oxide/remote/oxide-remote (0700). \
                     You can also continue normally using direct SSHv2 fallback."
                ))
        });
    }

    fn show_oxide_remote_installed_dialog(
        &mut self,
        alias: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let alias = alias.to_owned();
        let version = env!("CARGO_PKG_VERSION").to_owned();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            dialog
                .title("oxide-remote installed")
                .width(px(420.0))
                .show_cancel(false)
                .ok_text("OK")
                .description(format!(
                    "oxide-remote v{version} is installed and active on '{alias}'.\n\n\
                     Persistent sessions, detach/reattach, real-time status tracking, \
                     and remote file watching are now enabled."
                ))
        });
    }

    fn open_installing_oxide_remote_dialog(
        &mut self,
        version: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let version = version.to_owned();
        window.open_dialog(cx, move |dialog, _, cx| {
            let palette = OxideTheme::read(cx).palette;
            dialog
                .title("Installing oxide-remote…")
                .w(px(400.0))
                .close_button(false)
                .overlay_closable(false)
                .child(
                    v_flex()
                        .w_full()
                        .gap_3()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    MaterialSpinner::new("oxide-remote-install-spinner")
                                        .small()
                                        .color(palette.accent),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(format!(
                                            "Downloading, verifying, and installing oxide-remote v{version}…"
                                        )),
                                ),
                        )
                        .child(Progress::new("oxide-remote-install-progress").value(60.0)),
                )
        });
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
