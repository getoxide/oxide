//! End-to-end UI tests for remote Files view and per-SSH-host Code workspace over SFTP.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

#[path = "../../oxide-core/tests/support/ssh_server.rs"]
mod ssh_server;

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, TestAppContext, WindowBounds, WindowOptions,
    px, size,
};
use oxide_app_lib::init_app;
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_app_lib::workspace::split_layout::{CodeTarget, Half};
use oxide_core::{Core, SshAuthMode, SshHostDraft, TerminalFileTarget};
use oxide_ui::storage::UiStorage;
use russh::keys::ssh_key::LineEnding;
use russh::keys::{Algorithm, PrivateKey};
use ssh_server::{TestSshServer, TestSshServerConfig};

struct UiHarness {
    core: Arc<Core>,
    handle: AnyWindowHandle,
    shell: Entity<WorkspaceShell>,
    server: TestSshServer,
    _user_home: tempfile::TempDir,
    _home: tempfile::TempDir,
}

fn setup(cx: &mut TestAppContext) -> UiHarness {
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
    server.seed_dir("/home/test/src");
    server.seed_file(
        "/home/test/src/app.rs",
        b"fn main() {\n    println!(\"v1\");\n}\n",
        Some(0o755),
    );
    server.seed_file("/home/test/README.md", b"# Remote App\n", None);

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

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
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
        _home: home,
    }
}

impl UiHarness {
    fn update<R>(
        &self,
        cx: &mut TestAppContext,
        run: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App) -> R,
    ) -> R {
        let result = cx
            .update_window(self.handle, |_, window, cx| {
                window.render_frame(cx);
                run(window, cx)
            })
            .expect("update window");
        cx.run_until_parked();
        result
    }
}

#[gpui_kit::test]
fn remote_files_view_and_retained_ssh_code_workspace_work_end_to_end(cx: &mut TestAppContext) {
    let h = setup(cx);

    // Connect SSH host via Footer SSH popover and trust host key.
    h.update(cx, |window, cx| {
        window.click("footer-ssh-hosts", cx);
    });
    h.update(cx, |window, cx| {
        window.click("footer-ssh-oxide-host-prod-ssh", cx);
    });
    h.update(cx, |_, _| {});
    // Dialog focuses Cancel first; Tab to "Trust & Connect" then press Enter (KeyDown + KeyUp).
    let os = cx.read(|cx| cx.platform_info().os);
    for key in ["tab", "enter"] {
        let keystroke = gpui_kit::Keystroke::parse_with_os(key, os).expect("parse keystroke");
        cx.update_window(h.handle, |_, window, cx| {
            window.dispatch_event(
                gpui_kit::PlatformInput::KeyDown(gpui_kit::KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
            window.dispatch_event(
                gpui_kit::PlatformInput::KeyUp(gpui_kit::KeyUpEvent { keystroke }),
                cx,
            );
        })
        .expect("dispatch keystroke");
        h.update(cx, |_, _| {});
    }
    for _ in 0..40 {
        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
        let has_tab = h.update(cx, |_, cx| {
            h.shell
                .read(cx)
                .model()
                .read(cx)
                .selected_tab()
                .is_some_and(|t| t.ssh.is_some())
        });
        if has_tab {
            break;
        }
    }

    // Attach a real multiplexed SSH terminal session in Core (since `new_without_pty` skips PTY auto-start).
    let (conn_key, shell_id) = h.update(cx, |_, cx| {
        let m = h.shell.read(cx).model().read(cx);
        let tab = m.selected_tab().expect("selected SSH tab");
        let ssh = tab.ssh.as_ref().expect("SSH host on tab").clone();
        let summary = h
            .core
            .open_ssh_terminal_in_cwd(&ssh.connection_key, 80, 24, None)
            .unwrap();
        let tab_id = tab.id;
        let conn_key = ssh.connection_key;
        let cwd = summary.cwd;
        let shell_id = summary.id;
        h.shell.update(cx, |s, cx| {
            s.model().update(cx, |m, cx| {
                if let Some(t) = m.tabs.iter_mut().find(|t| t.id == tab_id) {
                    t.folder = Some(cwd);
                }
                m.set_terminal_shell_id(tab_id, shell_id, cx);
            });
        });
        (conn_key, shell_id)
    });

    for _ in 0..40 {
        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
        let ready = h.update(cx, |window, _| window.try_find("files-ssh-badge").is_some());
        if ready {
            break;
        }
    }

    // FilesView shows SSH badge and omits local reveal action.
    h.update(cx, |window, _| {
        assert!(window.try_find("files-ssh-badge").is_some());
        assert!(window.try_find("files-reveal-project").is_none());
    });

    // Verify active_code_target is SshHost and open a remote file via Core's TerminalFileTarget::Ssh.
    h.update(cx, |_, cx| {
        let m = h.shell.read(cx).model().read(cx);
        assert_eq!(
            m.active_code_target(),
            Some(CodeTarget::SshHost(conn_key.clone()))
        );
    });

    let target = h
        .core
        .terminal_file_target(shell_id, "/home/test", "src/app.rs")
        .unwrap();
    assert!(matches!(target, TerminalFileTarget::Ssh { .. }));

    h.update(cx, |window, cx| {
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
    });

    for _ in 0..40 {
        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
        let loaded = h.update(cx, |window, cx| {
            let tab_loaded = h
                .shell
                .read(cx)
                .active_code_view(cx)
                .is_some_and(|cv| cv.read(cx).is_active_tab_loaded());
            tab_loaded
                && window.try_find("code-breadcrumb-ssh-badge").is_some()
                && window.try_find("code-status-ssh-badge").is_some()
        });
        if loaded {
            break;
        }
    }

    // Verify SSH badges, maximize/restore state, dirty buffer tracking, and atomic SFTP save.
    h.update(cx, |window, cx| {
        assert!(window.try_find("code-breadcrumb-ssh-badge").is_some());
        assert!(window.try_find("code-status-ssh-badge").is_some());
        let cv = h
            .shell
            .read(cx)
            .active_code_view(cx)
            .expect("active code view");
        cv.update(cx, |v, cx| {
            v.focus(window, cx);
        });
    });
    cx.simulate_keystrokes(h.handle, "abc");
    h.update(cx, |_, _| {});
    assert_eq!(h.core.dirty_editor_count(), 1);

    h.update(cx, |window, cx| {
        let cv = h
            .shell
            .read(cx)
            .active_code_view(cx)
            .expect("active code view");
        cv.update(cx, |v, cx| {
            v.save_active(window, cx);
        });
    });
    for _ in 0..30 {
        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
        if h.core.dirty_editor_count() == 0 {
            break;
        }
    }
    assert_eq!(h.core.dirty_editor_count(), 0);
    let (saved_bytes, saved_perms) = h.server.read_remote_file("/home/test/src/app.rs").unwrap();
    let saved_str = String::from_utf8_lossy(&saved_bytes);
    assert!(
        saved_str.contains("abc"),
        "unexpected saved content: {saved_str:?}"
    );
    assert_eq!(saved_perms & 0o777, 0o755);

    // Split/maximize memory works per SSH host.
    h.update(cx, |_, cx| {
        h.shell.update(cx, |s, cx| {
            s.model()
                .update(cx, |m, cx| m.toggle_maximize_half(Half::Code, cx));
        });
        let m = h.shell.read(cx).model().read(cx);
        assert_eq!(
            m.layout_for_target(&CodeTarget::SshHost(conn_key.clone()))
                .maximized,
            Some(Half::Code)
        );
    });
}
