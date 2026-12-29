//! End-to-end UI tests for #919: connected SSH hosts as Project-like groups in sidebar,
//! New Terminal picker, and Session restore.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

#[path = "../../oxide-core/tests/support/ssh_server.rs"]
mod ssh_server;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, TestAppContext, WindowBounds, WindowOptions,
    px, size,
};
use oxide_app_lib::init_app;
use oxide_app_lib::workspace::session::{
    PersistedSshHost, PersistedTerminalTab, PersistedTerminals, SessionSnapshot, write_session,
};
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_core::{Core, SshAuthMode, SshHostDraft, SshHostTarget};
use oxide_terminal_ui::picker_search::{
    PickerRow, PickerSshHost, initial_highlight_with_ssh, picker_rows_with_remote,
};
use oxide_terminal_ui::saved_session::{TerminalSession, TerminalSessionBlock};
use oxide_terminal_ui::sidebar_entries::{
    SidebarEntry, SidebarTopKey, sidebar_entries, ssh_host_key,
};
use oxide_terminal_ui::status::TerminalStatus;
use oxide_terminal_ui::tab::SshConnectionState;
use oxide_ui::storage::{UiStorage, keys};
use russh::keys::ssh_key::LineEnding;
use russh::keys::{Algorithm, PrivateKey};
use ssh_server::{TestSshServer, TestSshServerConfig};

struct UiHarness {
    core: Arc<Core>,
    handle: AnyWindowHandle,
    shell: Entity<WorkspaceShell>,
    server: TestSshServer,
    _user_home: tempfile::TempDir,
    home: tempfile::TempDir,
}

fn setup_with_storage(
    cx: &mut TestAppContext,
    storage: &UiStorage,
    trust_host_key: bool,
) -> UiHarness {
    let home = tempfile::tempdir().expect("tempdir");
    let user_home = tempfile::tempdir().expect("tempdir");
    let ssh_dir = user_home.path().join(".ssh");
    std::fs::create_dir(&ssh_dir).unwrap();
    let client_key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let key_path = ssh_dir.join("id_test");
    client_key
        .write_openssh_file(&key_path, LineEnding::LF)
        .unwrap();

    let server = TestSshServer::start(
        TestSshServerConfig::new("alice").with_pubkey(client_key.public_key().clone()),
    );

    let core =
        Arc::new(Core::open_with_user_home(home.path(), user_home.path()).expect("open core"));
    core.save_ssh_host(
        None,
        &SshHostDraft {
            alias: "prod-ssh".into(),
            address: "127.0.0.1".into(),
            user: "alice".into(),
            port: server.port().to_string(),
            auth_mode: SshAuthMode::KeyFile,
            key_file: key_path.to_string_lossy().into_owned(),
            ..SshHostDraft::default()
        },
    )
    .unwrap();

    if trust_host_key {
        let outcome = core
            .connect_ssh_host(
                &SshHostTarget::Oxide("prod-ssh".into()),
                oxide_core::SshConnectOptions::default(),
            )
            .unwrap();
        if let oxide_core::SshConnectOutcome::HostKeyUnknown {
            host,
            port,
            algorithm,
            key_base64,
            ..
        } = outcome
        {
            core.trust_ssh_host_key(&host, port, &algorithm, &key_base64)
                .unwrap();
            core.disconnect_ssh_host("oxide:prod-ssh").unwrap();
        }
    }

    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let task = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1280.), px(800.)),
                ))),
                ..Default::default()
            },
            cx,
            |window, cx| cx.new(|cx| WorkspaceShell::new_without_pty(window, cx)),
        )
    });
    cx.run_until_parked();
    let mut task = std::pin::pin!(task);
    let (handle, shell) = match Future::poll(
        task.as_mut(),
        &mut std::task::Context::from_waker(std::task::Waker::noop()),
    ) {
        std::task::Poll::Ready(result) => result.expect("open test window"),
        std::task::Poll::Pending => panic!("open_window task did not finish"),
    };

    UiHarness {
        core,
        handle,
        shell,
        server,
        _user_home: user_home,
        home,
    }
}

async fn wait_for(
    cx: &mut TestAppContext,
    timeout: Duration,
    mut predicate: impl FnMut(&mut TestAppContext) -> bool,
) -> bool {
    let start = std::time::Instant::now();
    loop {
        cx.run_until_parked();
        if predicate(cx) {
            return true;
        }
        if start.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[gpui_kit::test]
async fn ssh_host_groups_fold_reorder_disconnect_reconnect_and_close(cx: &mut TestAppContext) {
    let h = setup_with_storage(cx, &UiStorage::in_memory(), true);
    let key = "oxide:prod-ssh";
    let host_key = ssh_host_key(key);

    // Open first remote Terminal
    h.handle
        .update(cx, |_, window, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.open_ssh_terminal_on_host(key, window, cx);
            });
        })
        .unwrap();
    assert!(
        wait_for(cx, Duration::from_secs(5), |cx| {
            h.shell.read_with(cx, |s, cx| {
                s.model()
                    .read(cx)
                    .tabs
                    .iter()
                    .any(|t| t.ssh.as_ref().is_some_and(|ssh| ssh.connection_key == key))
            })
        })
        .await,
        "expected first SSH terminal"
    );

    // Single SSH terminal renders as a two-line row with SSH chip
    h.handle
        .update(cx, |_, window, cx| {
            let _arena = window.draw(cx);
            let tab_id = h.shell.read(cx).model().read(cx).tabs[1].id;
            assert!(
                window.try_find(("sidebar-ssh-host-chip", tab_id)).is_some(),
                "expected two-line SSH row chip for single SSH terminal"
            );
            assert!(
                window.try_find(("sidebar-ssh-group", host_key)).is_none(),
                "single SSH terminal must not render as a group yet"
            );
        })
        .unwrap();

    // Open second remote Terminal over the same multiplexed connection
    h.handle
        .update(cx, |_, window, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.open_ssh_terminal_on_host(key, window, cx);
            });
        })
        .unwrap();
    assert!(
        wait_for(cx, Duration::from_secs(5), |cx| {
            h.shell.read_with(cx, |s, cx| {
                s.model()
                    .read(cx)
                    .tabs
                    .iter()
                    .filter(|t| t.ssh.as_ref().is_some_and(|ssh| ssh.connection_key == key))
                    .count()
                    == 2
            })
        })
        .await,
        "expected second SSH terminal"
    );
    assert_eq!(h.server.auth_count(), 1, "expected multiplexed single auth");

    // Transitions to foldable group with connected state
    h.handle
        .update(cx, |_, window, cx| {
            let _arena = window.draw(cx);
            assert!(
                window.try_find(("sidebar-ssh-group", host_key)).is_some(),
                "expected foldable SSH group header"
            );
            assert!(
                window.try_find(("ssh-state-connected", host_key)).is_some(),
                "expected connected state indicator"
            );
        })
        .unwrap();

    // Fold group, verify count badge & urgent status mark, then unfold by selecting child
    h.shell.update(cx, |shell, cx| {
        let model = shell.model().clone();
        model.update(cx, |m, cx| {
            let ssh_ids: Vec<u32> = m
                .tabs
                .iter()
                .filter(|t| t.ssh.is_some())
                .map(|t| t.id)
                .collect();
            m.set_terminal_status(ssh_ids[0], Some(TerminalStatus::Failed), cx);
            m.toggle_ssh_host_fold(key, cx);
        });
    });
    h.handle
        .update(cx, |_, window, cx| {
            let _arena = window.draw(cx);
            assert!(window.try_find(("ssh-group-count", host_key)).is_some());
            assert!(
                window
                    .try_find(("terminal-status-failed", host_key as u32))
                    .is_some(),
                "expected urgent status mark on folded SSH group"
            );
        })
        .unwrap();

    // Selecting a child unfolds the SSH host group
    h.shell.update(cx, |shell, cx| {
        let model = shell.model().clone();
        model.update(cx, |m, cx| {
            let first_ssh_id = m.tabs.iter().find(|t| t.ssh.is_some()).unwrap().id;
            m.select_terminal(first_ssh_id, cx);
            assert!(!m.folded_ssh_hosts.contains(key));
        });
    });

    // Inline rename + reorder inside group + top-level reorder alongside a Project
    let project_dir = h.home.path().join("local-proj");
    std::fs::create_dir(&project_dir).unwrap();
    let project = h.core.add_project(&project_dir.to_string_lossy()).unwrap();
    h.shell.update(cx, |shell, cx| {
        let model = shell.model().clone();
        model.update(cx, |m, cx| {
            m.projects.push(project.clone());
            m.open_terminal_for_project(project.id, cx);
            let ssh_ids: Vec<u32> = m
                .tabs
                .iter()
                .filter(|t| t.ssh.is_some())
                .map(|t| t.id)
                .collect();
            m.rename_terminal(ssh_ids[0], "API logs", cx);
            assert_eq!(
                m.tabs.iter().find(|t| t.id == ssh_ids[0]).unwrap().name,
                "API logs"
            );
            assert!(m.reorder_ssh_terminal(key, ssh_ids[1], 0, cx));
            let reordered_ssh: Vec<u32> = m
                .tabs
                .iter()
                .filter(|t| t.ssh.is_some())
                .map(|t| t.id)
                .collect();
            assert_eq!(reordered_ssh, vec![ssh_ids[1], ssh_ids[0]]);

            // Move SSH group to slot 0 (before default local terminal)
            assert!(m.reorder_sidebar_entry(SidebarTopKey::SshHost(host_key), 0, cx));
            let entries = sidebar_entries(&m.tabs, &m.projects);
            assert!(matches!(entries[0], SidebarEntry::SshGroup { .. }));
        });
    });

    // Disconnect -> Disconnected state -> Reconnect -> Connected state
    h.shell.update(cx, |shell, cx| {
        shell.disconnect_ssh_host(key, cx);
    });
    assert!(
        wait_for(cx, Duration::from_secs(5), |_cx| {
            !h.core.is_ssh_host_connected(key)
        })
        .await
    );
    h.handle
        .update(cx, |_, window, cx| {
            let _arena = window.draw(cx);
            assert!(
                window
                    .try_find(("ssh-state-disconnected", host_key))
                    .is_some(),
                "expected Disconnected badge"
            );
        })
        .unwrap();

    h.handle
        .update(cx, |_, window, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.reconnect_ssh_host(key, window, cx);
            });
        })
        .unwrap();
    assert!(
        wait_for(cx, Duration::from_secs(5), |cx| {
            h.core.is_ssh_host_connected(key)
                && h.shell.read_with(cx, |s, cx| {
                    s.model().read(cx).ssh_host_state(key) == SshConnectionState::Connected
                })
        })
        .await
    );

    // Close all SSH terminals for the host
    h.handle
        .update(cx, |_, window, cx| {
            h.shell.update(cx, |shell, cx| {
                let model = shell.model().clone();
                model.update(cx, |m, cx| {
                    m.request_close_ssh_terminals(key, window, cx);
                });
            });
        })
        .unwrap();
    assert!(
        wait_for(cx, Duration::from_secs(5), |cx| {
            h.shell.read_with(cx, |s, cx| {
                !s.model().read(cx).tabs.iter().any(|t| t.ssh.is_some())
            })
        })
        .await
    );
}

#[gpui_kit::test]
async fn new_terminal_picker_highlights_and_filters_ssh_hosts(_cx: &mut TestAppContext) {
    let target = SshHostTarget::Oxide("prod-ssh".into());
    let ssh_hosts = vec![PickerSshHost {
        connection_key: target.connection_key(),
        target,
        alias: "prod-ssh".into(),
        detail: "alice@127.0.0.1".into(),
        connected: true,
    }];
    let rows = picker_rows_with_remote(&[], &[], &ssh_hosts, "");
    assert_eq!(rows.len(), 2);
    assert!(matches!(rows[1], PickerRow::SshHost(_)));
    assert_eq!(
        initial_highlight_with_ssh(&rows, None, Some("oxide:prod-ssh")),
        1
    );
    let filtered = picker_rows_with_remote(&[], &[], &ssh_hosts, "prod");
    assert_eq!(filtered, vec![rows[1].clone()]);
}

#[gpui_kit::test]
async fn session_restore_restores_ssh_groups_and_connects_only_when_asked(cx: &mut TestAppContext) {
    let storage = UiStorage::in_memory();
    let key = "oxide:prod-ssh";
    let host_key = ssh_host_key(key);

    write_session(
        &storage,
        &SessionSnapshot {
            terminals: PersistedTerminals {
                tabs: vec![
                    PersistedTerminalTab {
                        id: 1,
                        project_id: None,
                        ssh: Some(PersistedSshHost {
                            connection_key: key.into(),
                            alias: "prod-ssh".into(),
                            endpoint: "alice@127.0.0.1".into(),
                        }),
                        remote_session_id: Some("oxide-pty-1".into()),
                        name: "API logs".into(),
                        custom_name: true,
                    },
                    PersistedTerminalTab {
                        id: 2,
                        project_id: None,
                        ssh: Some(PersistedSshHost {
                            connection_key: key.into(),
                            alias: "prod-ssh".into(),
                            endpoint: "alice@127.0.0.1".into(),
                        }),
                        remote_session_id: None,
                        name: "Terminal 2".into(),
                        custom_name: false,
                    },
                ],
                selected_id: Some(1),
                next_id: 3,
            },
            last_half: BTreeMap::new(),
            folded: vec![],
            folded_ssh: vec![key.into()],
        },
    );
    storage.write(
        &keys::terminal_session("1"),
        &TerminalSession {
            cwd: Some("/srv/api".into()),
            blocks: vec![TerminalSessionBlock {
                command: "ls -la".into(),
                output: "Cargo.toml".into(),
                exit_code: Some(0),
                at: 100,
                completed_at: 101,
            }],
        },
    );

    let h = setup_with_storage(cx, &storage, true);
    cx.run_until_parked();
    assert!(
        !h.core.is_ssh_host_connected(key),
        "a launch connects to no host by itself, a trusted one included"
    );
    h.shell.read_with(cx, |s, cx| {
        let m = s.model().read(cx);
        assert_eq!(m.ssh_host_state(key), SshConnectionState::Disconnected);
        assert!(m.folded_ssh_hosts.contains(key));
        assert_eq!(m.tabs.len(), 2);
        assert_eq!(m.tabs[0].name, "API logs");
        assert_eq!(m.tabs[0].folder.as_deref(), Some("/srv/api"));
    });
    h.handle
        .update(cx, |_, window, cx| {
            let _arena = window.draw(cx);
            assert!(
                window
                    .try_find(("ssh-state-disconnected", host_key))
                    .is_some(),
                "expected the one-click Reconnect badge"
            );
            h.shell.update(cx, |shell, cx| {
                shell.reconnect_ssh_host(key, window, cx);
            });
        })
        .unwrap();
    assert!(
        wait_for(cx, Duration::from_secs(5), |cx| {
            h.core.is_ssh_host_connected(key)
                && h.shell.read_with(cx, |s, cx| {
                    s.model().read(cx).ssh_host_state(key) == SshConnectionState::Connected
                })
        })
        .await
    );
}

#[gpui_kit::test]
async fn pure_sshv2_fallback_shows_subtle_indicator_and_disconnect_keeps_remote_session_id(
    cx: &mut TestAppContext,
) {
    let storage = UiStorage::in_memory();
    let h = setup_with_storage(cx, &storage, true);
    let key = "oxide:prod-ssh";
    let host_key = ssh_host_key(key);

    h.handle
        .update(cx, |_, window, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.model().update(cx, |model, cx| {
                    let tab = model.open_ssh_terminal(
                        oxide_core::TerminalSshHost {
                            connection_key: key.into(),
                            alias: "prod-ssh".into(),
                            endpoint: "alice@127.0.0.1".into(),
                        },
                        cx,
                    );
                    let _tab2 = model.open_ssh_terminal(
                        oxide_core::TerminalSshHost {
                            connection_key: key.into(),
                            alias: "prod-ssh".into(),
                            endpoint: "alice@127.0.0.1".into(),
                        },
                        cx,
                    );
                    model.set_tab_remote_session_id(tab.id, Some("oxide-pty-9".into()), cx);
                    model.set_ssh_transport_mode(
                        key,
                        oxide_core::SshTransportMode::DirectFallback {
                            reason: Some("Persistent sessions disabled".into()),
                        },
                        cx,
                    );
                });
            });
            let _arena = window.draw(cx);
            assert!(
                window.try_find(("ssh-state-connected", host_key)).is_some(),
                "expected connected dot"
            );
            assert!(
                window.try_find(("ssh-state-fallback", host_key)).is_some(),
                "expected subtle SSHv2 fallback indicator"
            );
        })
        .unwrap();

    // Switching to Persistent hides the fallback badge, and Disconnect preserves remote_session_id.
    h.handle
        .update(cx, |_, window, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.model().update(cx, |model, cx| {
                    model.set_ssh_transport_mode(key, oxide_core::SshTransportMode::Persistent, cx);
                });
                shell.disconnect_ssh_host(key, cx);
            });
            let _arena = window.draw(cx);
            assert!(
                window.try_find(("ssh-state-fallback", host_key)).is_none(),
                "fallback badge should disappear in Persistent mode"
            );
            assert!(
                window
                    .try_find(("ssh-state-disconnected", host_key))
                    .is_some(),
                "expected Reconnect badge after Disconnect (keep running)"
            );
            let persisted = oxide_app_lib::workspace::session::read_session(&storage).unwrap();
            assert!(
                persisted
                    .terminals
                    .tabs
                    .iter()
                    .any(|t| t.remote_session_id.as_deref() == Some("oxide-pty-9")),
                "expected persisted remote_session_id"
            );
        })
        .unwrap();
}

#[gpui_kit::test]
async fn reopening_oxide_does_not_auto_connect_restored_ssh_hosts(cx: &mut TestAppContext) {
    let storage = UiStorage::in_memory();
    let key = "oxide:prod-ssh";
    write_session(
        &storage,
        &SessionSnapshot {
            terminals: PersistedTerminals {
                tabs: vec![PersistedTerminalTab {
                    id: 1,
                    project_id: None,
                    ssh: Some(PersistedSshHost {
                        connection_key: key.into(),
                        alias: "prod-ssh".into(),
                        endpoint: "alice@127.0.0.1".into(),
                    }),
                    remote_session_id: Some("oxide-pty-1".into()),
                    name: "Remote shell".into(),
                    custom_name: false,
                }],
                selected_id: Some(1),
                next_id: 2,
            },
            last_half: BTreeMap::new(),
            folded: vec![],
            folded_ssh: vec![],
        },
    );

    let home = tempfile::tempdir().expect("tempdir");
    let user_home = tempfile::tempdir().expect("tempdir");
    let ssh_dir = user_home.path().join(".ssh");
    std::fs::create_dir(&ssh_dir).unwrap();
    let client_key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let key_path = ssh_dir.join("id_test");
    client_key
        .write_openssh_file(&key_path, LineEnding::LF)
        .unwrap();
    let server = TestSshServer::start(
        TestSshServerConfig::new("alice").with_pubkey(client_key.public_key().clone()),
    );
    let core =
        Arc::new(Core::open_with_user_home(home.path(), user_home.path()).expect("open core"));
    core.save_ssh_host(
        None,
        &SshHostDraft {
            alias: "prod-ssh".into(),
            address: "127.0.0.1".into(),
            user: "alice".into(),
            port: server.port().to_string(),
            auth_mode: SshAuthMode::KeyFile,
            key_file: key_path.to_string_lossy().into_owned(),
            ..SshHostDraft::default()
        },
    )
    .unwrap();
    let outcome = core
        .connect_ssh_host(
            &SshHostTarget::Oxide("prod-ssh".into()),
            oxide_core::SshConnectOptions::default(),
        )
        .unwrap();
    if let oxide_core::SshConnectOutcome::HostKeyUnknown {
        host,
        port,
        algorithm,
        key_base64,
        ..
    } = outcome
    {
        core.trust_ssh_host_key(&host, port, &algorithm, &key_base64)
            .unwrap();
        core.disconnect_ssh_host("oxide:prod-ssh").unwrap();
    }

    cx.update(|cx| init_app(&core, storage, cx));
    let task = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1280.), px(800.)),
                ))),
                ..Default::default()
            },
            cx,
            |window, cx| cx.new(|cx| WorkspaceShell::new(window, cx)),
        )
    });
    cx.run_until_parked();
    let mut task = std::pin::pin!(task);
    let (_handle, shell) = match Future::poll(
        task.as_mut(),
        &mut std::task::Context::from_waker(std::task::Waker::noop()),
    ) {
        std::task::Poll::Ready(result) => result.expect("open test window"),
        std::task::Poll::Pending => panic!("open_window task did not finish"),
    };
    cx.run_until_parked();

    shell.read_with(cx, |s, cx| {
        let m = s.model().read(cx);
        assert_eq!(m.ssh_host_state(key), SshConnectionState::Disconnected);
        assert_eq!(m.tabs.len(), 1);
        assert!(m.tabs[0].ssh.is_some());
        assert_eq!(m.tabs[0].shell_id, None);
    });
    assert!(core.connected_ssh_hosts().is_empty());
    core.shutdown();
    drop(server);
}

#[gpui_kit::test]
async fn new_terminal_on_selected_ssh_terminal_opens_another_ssh_terminal_on_same_host(
    cx: &mut TestAppContext,
) {
    let h = setup_with_storage(cx, &UiStorage::in_memory(), true);
    let key = "oxide:prod-ssh";

    h.handle
        .update(cx, |_, window, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.open_ssh_terminal_on_host(key, window, cx);
            });
        })
        .unwrap();
    assert!(
        wait_for(cx, Duration::from_secs(5), |cx| {
            h.shell.read_with(cx, |s, cx| {
                s.model()
                    .read(cx)
                    .selected_tab()
                    .and_then(|t| t.ssh.as_ref())
                    .is_some()
            })
        })
        .await,
        "expected the first SSH terminal to open and become selected"
    );

    let (tabs_before, local_before) = h.shell.read_with(cx, |s, cx| {
        let m = s.model().read(cx);
        (
            m.tabs.len(),
            m.tabs.iter().filter(|t| t.ssh.is_none()).count(),
        )
    });

    h.handle
        .update(cx, |_, window, cx| {
            window.dispatch_action(Box::new(oxide_ui::shortcuts::NewTerminal), cx);
        })
        .unwrap();

    assert!(
        wait_for(cx, Duration::from_secs(5), |cx| {
            h.shell.read_with(cx, |s, cx| {
                let m = s.model().read(cx);
                m.tabs
                    .iter()
                    .filter(|t| t.ssh.as_ref().is_some_and(|ssh| ssh.connection_key == key))
                    .count()
                    == 2
            })
        })
        .await,
        "NewTerminal on an SSH terminal must open another SSH terminal on the same host"
    );

    let (tabs_after, local_after) = h.shell.read_with(cx, |s, cx| {
        let m = s.model().read(cx);
        (
            m.tabs.len(),
            m.tabs.iter().filter(|t| t.ssh.is_none()).count(),
        )
    });
    assert_eq!(
        tabs_after,
        tabs_before + 1,
        "exactly one new terminal must open"
    );
    assert_eq!(
        local_after, local_before,
        "no local terminal may open while an SSH terminal is selected"
    );
}
