//! End-to-end UI tests for native SSHv2 host-key verification, multiplexing, and SSH indicators.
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
use oxide_core::{Core, SshAuthMode, SshHostDraft};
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
    home: tempfile::TempDir,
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
        home,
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
fn trust_prompt_multiplexing_and_ssh_indicators(cx: &mut TestAppContext) {
    let h = setup(cx);

    // 1. Click SSH host -> unknown host key prompt appears.
    h.update(cx, |window, cx| window.click("footer-ssh-hosts", cx));
    h.update(cx, |window, cx| {
        window.click("footer-ssh-oxide-host-prod-ssh", cx)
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

    // Verify known_hosts was created in Oxide home.
    assert!(h.home.path().join("known_hosts").is_file());

    // Verify first managed SSH Terminal opened with header & sidebar chips.
    let tab1 = cx.update(|cx| {
        h.shell
            .read(cx)
            .model()
            .read(cx)
            .selected_tab()
            .unwrap()
            .clone()
    });
    assert_eq!(tab1.name, "Terminal 2");
    assert_eq!(
        tab1.ssh.as_ref().map(|ssh| ssh.alias.as_str()),
        Some("prod-ssh")
    );
    assert_eq!(h.server.auth_count(), 1);

    // Advance clock so Footer refreshes connected hosts.
    cx.executor().advance_clock(Duration::from_secs(6));
    cx.run_until_parked();

    h.update(cx, |window, _| {
        assert!(
            window
                .try_find(("terminal-ssh-host-chip", tab1.id))
                .is_some(),
            "missing remote Terminal header SSH chip"
        );
        assert!(
            window
                .try_find(("sidebar-ssh-host-chip", tab1.id))
                .is_some(),
            "missing sidebar row SSH chip"
        );
        assert!(
            window.try_find("footer-ssh-connected-chip").is_none(),
            "Footer SSH button must not show a clipped connected host alias chip"
        );
    });

    // 2. Clicking the Terminal header SSH chip opens the SSH hosts list; connecting again
    // multiplexes without re-authenticating.
    h.update(cx, |window, cx| {
        window.click(("terminal-ssh-host-chip", tab1.id), cx)
    });
    h.update(cx, |window, cx| {
        window.click("footer-ssh-oxide-host-prod-ssh", cx)
    });
    h.update(cx, |_, _| {});

    let tab_count = cx.update(|cx| h.shell.read(cx).model().read(cx).tabs.len());
    assert_eq!(tab_count, 3);
    assert_eq!(h.server.auth_count(), 1, "must multiplex without re-auth");
}

#[gpui_kit::test]
fn host_key_mismatch_aborts_connection_with_warning(cx: &mut TestAppContext) {
    let h = setup(cx);
    std::fs::write(
        h.home.path().join("known_hosts"),
        format!(
            "[127.0.0.1]:{} ssh-ed25519 AAAAwrongkey==\n",
            h.server.port()
        ),
    )
    .unwrap();

    let tabs_before = cx.update(|cx| h.shell.read(cx).model().read(cx).tabs.len());
    h.update(cx, |window, cx| window.click("footer-ssh-hosts", cx));
    h.update(cx, |window, cx| {
        window.click("footer-ssh-oxide-host-prod-ssh", cx)
    });
    h.update(cx, |_, _| {});

    // Connection must be aborted (no new tab opened) and mismatch dialog is shown.
    let tabs_after = cx.update(|cx| h.shell.read(cx).model().read(cx).tabs.len());
    assert_eq!(tabs_after, tabs_before);
    assert!(h.core.connected_ssh_hosts().is_empty());
}

#[gpui_kit::test]
fn managed_ssh_terminal_uploads_clipboard_image_and_dropped_files_over_sftp(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{ClipboardEntry, ClipboardItem, Image, ImageFormat};
    use russh::keys::PublicKeyBase64 as _;

    let h = setup(cx);
    // Trust host key and connect to the loopback SSH+SFTP server.
    let host_key = h.server.host_public_key();
    let key_b64 = host_key.public_key_base64();
    h.core
        .trust_ssh_host_key(
            "127.0.0.1",
            h.server.port(),
            host_key.algorithm().as_str(),
            &key_b64,
        )
        .unwrap();

    h.update(cx, |window, cx| window.click("footer-ssh-hosts", cx));
    h.update(cx, |window, cx| {
        window.click("footer-ssh-oxide-host-prod-ssh", cx)
    });
    h.update(cx, |_, _| {});

    let tv = cx
        .update(|cx| h.shell.read(cx).active_terminal_view(cx))
        .expect("active managed SSH terminal view");

    // 1. Paste a clipboard image -> streams over SFTP into 0700 drop dir -> echoes remote path.
    let png_bytes = vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4];
    let img = Image::from_bytes(ImageFormat::Png, png_bytes);
    h.update(cx, |window, cx| {
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::Image(img)],
        });
        tv.update(cx, |v, cx| {
            assert!(v.paste_from_clipboard(window, cx, false));
        });
    });

    // Wait for background SFTP upload and remote echo to settle.
    for _ in 0..40 {
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        let uploading = cx.update(|cx| tv.read(cx).ssh_upload_snapshot().is_some());
        if !uploading {
            break;
        }
    }
    cx.run_until_parked();

    assert_eq!(
        h.server.sftp_permissions("/home/test/.oxide-drops"),
        Some(0o700)
    );

    // 2. Drop multiple local files -> streams over SFTP -> echoes POSIX-quoted remote paths.
    let local_dir = tempfile::tempdir().unwrap();
    let f1 = local_dir.path().join("alpha.txt");
    let f2 = local_dir.path().join("beta file.log");
    std::fs::write(&f1, b"alpha-bytes").unwrap();
    std::fs::write(&f2, b"beta-bytes").unwrap();

    h.update(cx, |window, cx| {
        tv.update(cx, |v, cx| {
            v.insert_dropped_paths(&[f1.clone(), f2.clone()], window, cx);
        });
    });
    for _ in 0..40 {
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        let uploading = cx.update(|cx| tv.read(cx).ssh_upload_snapshot().is_some());
        if !uploading {
            break;
        }
    }
    cx.run_until_parked();
    assert!(
        f1.exists() && f2.exists(),
        "dropped local files must remain"
    );
}
