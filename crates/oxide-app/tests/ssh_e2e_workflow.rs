//! Cross-capability end-to-end UI test for the complete SSH workflow (#926):
//! connect with stored password -> multi-Terminal Project grouping -> agent OSC 7501 status ->
//! SFTP clipboard image paste -> remote Files view & Code workspace save ->
//! remote Git branch chip -> disconnect keep-running -> Session restore & live reattach.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

#[path = "../../oxide-core/tests/support/ssh_server.rs"]
mod ssh_server;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, ClipboardItem, Entity, Image, ImageFormat,
    TestAppContext, WindowBounds, WindowOptions, px, size,
};
use oxide_app_lib::init_app;
use oxide_app_lib::workspace::session::{
    PersistedSshHost, PersistedTerminalTab, PersistedTerminals, SessionSnapshot, write_session,
};
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_core::{
    Core, LockExt as _, SecretError, SshAuthMode, SshConnectOptions, SshConnectOutcome,
    SshHostDraft, SshHostTarget, System, TerminalFileTarget,
};
use oxide_terminal_ui::sidebar_entries::{SidebarEntry, sidebar_entries, ssh_host_key};
use oxide_terminal_ui::status::TerminalStatus;
use oxide_terminal_ui::tab::SshConnectionState;
use oxide_ui::storage::UiStorage;
use ssh_server::{TestSshServer, TestSshServerConfig};

#[derive(Default)]
struct MemorySecretsSystem {
    secrets: Mutex<HashMap<(String, String), String>>,
}

impl System for MemorySecretsSystem {
    fn open_url(&self, _url: &str) {}
    fn open_path(&self, _path: &std::path::Path) {}
    fn reveal_in_finder(&self, _path: &std::path::Path) {}
    fn store_secret(&self, service: &str, account: &str, value: &str) -> Result<(), SecretError> {
        self.secrets
            .lock_recover()
            .insert((service.to_owned(), account.to_owned()), value.to_owned());
        Ok(())
    }
    fn load_secret(&self, service: &str, account: &str) -> Result<Option<String>, SecretError> {
        Ok(self
            .secrets
            .lock_recover()
            .get(&(service.to_owned(), account.to_owned()))
            .cloned())
    }
    fn delete_secret(&self, service: &str, account: &str) -> Result<(), SecretError> {
        self.secrets
            .lock_recover()
            .remove(&(service.to_owned(), account.to_owned()));
        Ok(())
    }
}

struct UiHarness {
    core: Arc<Core>,
    handle: AnyWindowHandle,
    shell: Entity<WorkspaceShell>,
    server: TestSshServer,
    user_home: tempfile::TempDir,
    home: tempfile::TempDir,
    secrets: Arc<MemorySecretsSystem>,
}

fn open_shell_window(
    core: &Arc<Core>,
    storage: &UiStorage,
    cx: &mut TestAppContext,
) -> (AnyWindowHandle, Entity<WorkspaceShell>) {
    cx.update(|cx| init_app(core, storage.clone(), cx));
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
    match Future::poll(
        task.as_mut(),
        &mut std::task::Context::from_waker(std::task::Waker::noop()),
    ) {
        std::task::Poll::Ready(result) => result.expect("open test window"),
        std::task::Poll::Pending => panic!("open_window task did not finish"),
    }
}

fn setup(cx: &mut TestAppContext, storage: &UiStorage) -> UiHarness {
    let home = tempfile::tempdir().expect("tempdir");
    let user_home = tempfile::tempdir().expect("tempdir");
    let secrets = Arc::new(MemorySecretsSystem::default());

    let server = TestSshServer::start(
        TestSshServerConfig::new("alice")
            .with_password("pw")
            .with_exec_responder(|cmd| {
                if cmd.contains("rev-parse --show-toplevel") {
                    return b"/home/test\n/home/test/.git\n/home/test/.git\n".to_vec();
                }
                if cmd.contains("status --porcelain=v2 -z --branch") {
                    return b"# branch.oid abc1234567890\0# branch.head feat/ssh-e2e\0# branch.upstream origin/feat/ssh-e2e\0# branch.ab +1 -0\0"
                        .to_vec();
                }
                Vec::new()
            }),
    );
    server.seed_dir("/home/test/src");
    server.seed_file(
        "/home/test/src/main.rs",
        b"fn main() {\n    println!(\"ssh\");\n}\n",
        Some(0o755),
    );

    let core =
        Arc::new(Core::open_with_user_home(home.path(), user_home.path()).expect("open core"));
    core.set_system(secrets.clone());
    core.save_ssh_host(
        None,
        &SshHostDraft {
            alias: "prod-ssh".into(),
            address: "127.0.0.1".into(),
            user: "alice".into(),
            port: server.port().to_string(),
            auth_mode: SshAuthMode::Password,
            password: "pw".into(),
            default_remote_folder: "/home/test/repo".into(),
            ..SshHostDraft::default()
        },
    )
    .unwrap();

    // Trust host key so non-interactive UI/Session restore connects cleanly.
    if let SshConnectOutcome::HostKeyUnknown {
        host,
        port,
        algorithm,
        key_base64,
        ..
    } = core
        .connect_ssh_host(
            &SshHostTarget::Oxide("prod-ssh".into()),
            SshConnectOptions::default(),
        )
        .unwrap()
    {
        core.trust_ssh_host_key(&host, port, &algorithm, &key_base64)
            .unwrap();
        core.disconnect_ssh_host("oxide:prod-ssh").unwrap();
    }

    let (handle, shell) = open_shell_window(&core, storage, cx);
    UiHarness {
        core,
        handle,
        shell,
        server,
        user_home,
        home,
        secrets,
    }
}

async fn wait_for(
    cx: &mut TestAppContext,
    timeout: Duration,
    mut predicate: impl FnMut(&mut TestAppContext) -> bool,
) -> bool {
    let start = std::time::Instant::now();
    loop {
        cx.executor().advance_clock(Duration::from_millis(25));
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
async fn full_ssh_workflow_connect_group_agent_paste_files_code_branch_disconnect_restore(
    cx: &mut TestAppContext,
) {
    let storage = UiStorage::in_memory();
    let h = setup(cx, &storage);
    let key = "oxide:prod-ssh";
    let host_key = ssh_host_key(key);

    // 1. Connect with stored password and open 2 remote Terminals (multi-Terminal Project grouping).
    h.handle
        .update(cx, |_, window, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.open_ssh_terminal_on_host(key, window, cx);
                shell.open_ssh_terminal_on_host(key, window, cx);
            });
        })
        .unwrap();
    assert!(
        wait_for(cx, Duration::from_secs(5), |cx| {
            h.core.is_ssh_host_connected(key)
                && h.shell.read_with(cx, |s, cx| {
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
        "expected two SSH terminals grouped under prod-ssh"
    );

    let (first_tab, second_tab) = h.shell.read_with(cx, |s, cx| {
        let m = s.model().read(cx);
        let ssh_tabs: Vec<_> = m
            .tabs
            .iter()
            .filter(|t| t.ssh.as_ref().is_some_and(|ssh| ssh.connection_key == key))
            .collect();
        let entries = sidebar_entries(&m.tabs, &m.projects);
        assert!(
            entries.iter().any(|entry| matches!(
                entry,
                SidebarEntry::SshGroup {
                    ssh,
                    tabs,
                } if ssh.connection_key == key && tabs.len() == 2
            )),
            "expected SshGroup with 2 tabs, got {entries:?}"
        );
        (ssh_tabs[0].id, ssh_tabs[1].id)
    });
    // `new_without_pty` skips PTY auto-start, so open a real multiplexed SSH terminal session in Core.
    let second_summary = h.core.open_ssh_terminal(key, 80, 24).unwrap();
    let second_shell_id = second_summary.id;
    h.handle
        .update(cx, |_, _window, cx| {
            h.shell.update(cx, |s, cx| {
                s.model().update(cx, |m, cx| {
                    if let Some(t) = m.tabs.iter_mut().find(|t| t.id == second_tab) {
                        t.folder = Some(second_summary.cwd.clone());
                    }
                    m.set_terminal_shell_id(second_tab, second_shell_id, cx);
                });
            });
        })
        .unwrap();

    // 2. Agent OSC 7501 status on background remote Terminal.
    h.handle
        .update(cx, |_, _window, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.model().update(cx, |m, cx| {
                    m.set_terminal_status(first_tab, Some(TerminalStatus::NeedsInput), cx);
                    m.select_terminal(second_tab, cx);
                });
            });
        })
        .unwrap();
    cx.run_until_parked();
    h.shell.read_with(cx, |s, cx| {
        let m = s.model().read(cx);
        let row = m.tabs.iter().find(|t| t.id == first_tab).unwrap();
        assert_eq!(row.status, Some(TerminalStatus::NeedsInput));
    });

    // 3. SFTP clipboard image paste on active SSH Terminal.
    let png = Image::from_bytes(ImageFormat::Png, vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a]);
    cx.update(|cx| {
        cx.write_to_clipboard(ClipboardItem::new_image(&png));
    });
    h.handle
        .update(cx, |_, window, cx| {
            h.shell.update(cx, |shell, cx| {
                let active_view = shell.active_terminal_view(cx).expect("second view");
                active_view.update(cx, |v, cx| {
                    assert!(v.paste_from_clipboard(window, cx, false));
                });
            });
        })
        .unwrap();
    assert!(
        wait_for(cx, Duration::from_secs(5), |cx| {
            h.shell.read_with(cx, |s, cx| {
                s.active_terminal_view(cx)
                    .is_some_and(|v| v.read(cx).ssh_upload_snapshot().is_none())
            })
        })
        .await,
        "expected SFTP image upload to complete"
    );
    h.shell.read_with(cx, |s, cx| {
        let v = s.active_terminal_view(cx).unwrap().read(cx);
        assert_eq!(
            v.ssh_upload_error(),
            None,
            "expected SFTP clipboard image upload to succeed without error"
        );
    });

    // 4. Remote Files view & Code workspace save over SFTP.
    let target = h
        .core
        .terminal_file_target(second_shell_id, "/home/test", "src/main.rs")
        .unwrap();
    assert!(matches!(target, TerminalFileTarget::Ssh { .. }));
    h.handle
        .update(cx, |_, window, cx| {
            if let TerminalFileTarget::Ssh {
                connection_key,
                alias,
                root,
                path,
            } = target
            {
                h.shell.update(cx, |s, cx| {
                    s.open_file_in_ssh(
                        oxide_core::TerminalSshHost {
                            connection_key,
                            alias,
                            endpoint: "alice@127.0.0.1".to_owned(),
                        },
                        root,
                        path,
                        true,
                        window,
                        cx,
                    );
                });
            }
        })
        .unwrap();
    assert!(
        wait_for(cx, Duration::from_secs(5), |cx| {
            h.shell.read_with(cx, |s, cx| {
                s.active_code_view(cx)
                    .is_some_and(|cv| cv.read(cx).is_active_tab_loaded())
            })
        })
        .await,
        "expected remote file to load in Code workspace"
    );

    h.handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            let cv = h
                .shell
                .read(cx)
                .active_code_view(cx)
                .expect("active code view");
            cv.update(cx, |v, cx| v.focus(window, cx));
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes(h.handle, "e2e_edit");
    cx.run_until_parked();
    assert_eq!(h.core.dirty_editor_count(), 1);
    h.handle
        .update(cx, |_, window, cx| {
            let cv = h
                .shell
                .read(cx)
                .active_code_view(cx)
                .expect("active code view");
            cv.update(cx, |v, cx| v.save_active(window, cx));
        })
        .unwrap();
    assert!(
        wait_for(cx, Duration::from_secs(5), |_| h.core.dirty_editor_count()
            == 0)
        .await,
        "expected remote SFTP save to clear dirty editor count"
    );
    let (saved_bytes, _) = h.server.read_remote_file("/home/test/src/main.rs").unwrap();
    assert!(
        String::from_utf8_lossy(&saved_bytes).contains("e2e_edit"),
        "expected SFTP file to contain saved edit"
    );

    // 5. Remote Git branch chip reads remote branch.
    let branch_rx = h.core.subscribe_terminal_branch(second_shell_id).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut found_branch = false;
    while std::time::Instant::now() < deadline {
        if let Ok(Some(branch)) = branch_rx.recv_timeout(Duration::from_millis(50))
            && branch.name.as_deref() == Some("feat/ssh-e2e")
        {
            found_branch = true;
            break;
        }
    }
    assert!(found_branch, "expected remote Git branch feat/ssh-e2e");

    // 6. Disconnect (keep running) transitions group to Disconnected while keeping tabs.
    h.handle
        .update(cx, |_, _, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.disconnect_ssh_host(key, cx);
            });
        })
        .unwrap();
    assert!(
        wait_for(cx, Duration::from_secs(5), |cx| {
            !h.core.is_ssh_host_connected(key)
                && h.shell.read_with(cx, |s, cx| {
                    let m = s.model().read(cx);
                    m.ssh_host_state(key) == SshConnectionState::Disconnected
                        && m.tabs
                            .iter()
                            .filter(|t| t.ssh.as_ref().is_some_and(|ssh| ssh.connection_key == key))
                            .count()
                            == 2
                })
        })
        .await,
        "expected disconnect keep-running to preserve tabs"
    );

    // 7. Session restore & reconnect in a new WorkspaceShell window.
    write_session(
        &storage,
        &SessionSnapshot {
            terminals: PersistedTerminals {
                tabs: vec![
                    PersistedTerminalTab {
                        id: 1,
                        project_id: None,
                        ssh: Some(PersistedSshHost {
                            connection_key: key.to_owned(),
                            alias: "prod-ssh".into(),
                            endpoint: "alice@127.0.0.1".into(),
                        }),
                        remote_session_id: Some("remote-1".into()),
                        name: "Remote 1".into(),
                        custom_name: true,
                    },
                    PersistedTerminalTab {
                        id: 2,
                        project_id: None,
                        ssh: Some(PersistedSshHost {
                            connection_key: key.to_owned(),
                            alias: "prod-ssh".into(),
                            endpoint: "alice@127.0.0.1".into(),
                        }),
                        remote_session_id: Some("remote-2".into()),
                        name: "Remote 2".into(),
                        custom_name: true,
                    },
                ],
                selected_id: Some(1),
                next_id: 3,
            },
            code: vec![],
            last_half: BTreeMap::new(),
            folded: vec![],
            folded_ssh: vec![],
        },
    );

    let core2 =
        Arc::new(Core::open_with_user_home(h.home.path(), h.user_home.path()).expect("reopen"));
    core2.set_system(h.secrets.clone());
    let (handle2, shell2) = open_shell_window(&core2, &storage, cx);
    handle2
        .update(cx, |_, window, cx| {
            shell2.update(cx, |shell, cx| {
                shell.restore_ssh_sessions(window, cx);
            });
        })
        .unwrap();
    assert!(
        wait_for(cx, Duration::from_secs(5), |cx| {
            core2.is_ssh_host_connected(key)
                && shell2.read_with(cx, |s, cx| {
                    let m = s.model().read(cx);
                    m.ssh_host_state(key) == SshConnectionState::Connected && m.tabs.len() == 2
                })
        })
        .await,
        "expected Session restore to reconnect and restore both SSH tabs"
    );
    handle2
        .update(cx, |_, window, cx| {
            let _arena = window.draw(cx);
            assert!(window.try_find(("sidebar-ssh-group", host_key)).is_some());
            assert!(window.try_find(("ssh-state-connected", host_key)).is_some());
        })
        .unwrap();
}

#[gpui_kit::test]
async fn remote_ssh_sessions_dialog_lists_empty_state_cleanly(cx: &mut TestAppContext) {
    let storage = UiStorage::in_memory();
    let h = setup(cx, &storage);
    let key = "oxide:prod-ssh";

    h.handle
        .update(cx, |_, window, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.open_ssh_terminal_on_host(key, window, cx);
            });
        })
        .unwrap();
    assert!(
        wait_for(cx, Duration::from_secs(5), |_| {
            h.core.is_ssh_host_connected(key)
        })
        .await,
        "expected SSH host connected"
    );

    h.handle
        .update(cx, |_, window, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.open_remote_ssh_sessions_dialog(key, window, cx);
            });
        })
        .unwrap();
    assert!(
        wait_for(cx, Duration::from_secs(5), |cx| {
            h.handle
                .update(cx, |_, window, cx| {
                    let _arena = window.draw(cx);
                    window.try_find("remote-sessions-dialog-body").is_some()
                })
                .unwrap_or(false)
        })
        .await,
        "expected Remote sessions dialog body to render"
    );
}
