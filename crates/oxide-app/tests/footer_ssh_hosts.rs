//! UI integration tests of the Footer's SSH hosts item.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

#[path = "../../oxide-core/tests/support/ssh_server.rs"]
mod ssh_server;

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, TestAppContext, WindowBounds, WindowOptions,
    px, size,
};
use oxide_app_lib::init_app;
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_app_lib::workspace::split_layout::Half;
use oxide_core::{Core, SshAuthMode, SshHost, SshHostDraft};
use oxide_terminal_ui::tab::TerminalTab;
use oxide_ui::storage::UiStorage;
use russh::keys::PublicKeyBase64 as _;
use russh::keys::ssh_key::LineEnding;
use russh::keys::{Algorithm, PrivateKey};
use ssh_server::{TestSshServer, TestSshServerConfig};

struct Harness {
    core: Arc<Core>,
    handle: AnyWindowHandle,
    shell: Entity<WorkspaceShell>,
    user_home: tempfile::TempDir,
    server: TestSshServer,
    _home: tempfile::TempDir,
}

fn harness(cx: &mut TestAppContext) -> Harness {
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
        TestSshServerConfig::new("alice")
            .with_password("pw")
            .with_pubkey(client_key.public_key().clone()),
    );
    let port = server.port();
    let config = format!(
        "Host oxide-test\n  HostName 127.0.0.1\n  User alice\n  Port {port}\n  IdentityFile ~/.ssh/id_test\nHost prod *.lan\n  HostName 127.0.0.1\n  User alice\n  Port {port}\n  IdentityFile ~/.ssh/id_test\n"
    );
    std::fs::write(ssh_dir.join("config"), config).unwrap();
    let core =
        Arc::new(Core::open_with_user_home(home.path(), user_home.path()).expect("open core"));
    let host_key = server.host_public_key();
    let key_b64 = base64::engine::general_purpose::STANDARD.encode(host_key.public_key_bytes());
    core.trust_ssh_host_key("127.0.0.1", port, host_key.algorithm().as_str(), &key_b64)
        .unwrap();
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_window(cx);
    Harness {
        core,
        handle,
        shell,
        user_home,
        server,
        _home: home,
    }
}

fn open_window(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<WorkspaceShell>) {
    use std::future::Future as _;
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
    match task
        .as_mut()
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
    {
        std::task::Poll::Ready(result) => result.expect("open test window"),
        std::task::Poll::Pending => panic!("open_window task did not finish"),
    }
}

impl Harness {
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

    fn keys(&self, cx: &mut TestAppContext, keystrokes: &str) {
        cx.simulate_keystrokes(self.handle, keystrokes);
    }

    fn tabs(&self, cx: &mut TestAppContext) -> Vec<TerminalTab> {
        cx.update(|cx| self.shell.read(cx).model().read(cx).tabs.clone())
    }

    fn selected(&self, cx: &mut TestAppContext) -> TerminalTab {
        cx.update(|cx| {
            let model = self.shell.read(cx).model().read(cx);
            model.selected_tab().expect("a selected Terminal").clone()
        })
    }

    /// The new Terminal of `host`: grouped under `host`, in the home folder, selected, focused and
    /// in the SSH viewport.
    fn assert_connected_to(&self, cx: &mut TestAppContext, host: &str) {
        let tab = self.selected(cx);
        assert_eq!(
            tab.ssh.as_ref().map(|s| s.alias.as_str()),
            Some(host),
            "expected selected Terminal to belong to SSH host {host}"
        );
        assert_eq!(
            (tab.project_id, tab.folder),
            (None, None),
            "the home folder"
        );
        self.update(cx, |window, cx| {
            let view = self
                .shell
                .read(cx)
                .active_terminal_view(cx)
                .expect("terminal view");
            assert!(view.read(cx).has_input_focus(window, cx));
            assert!(window.try_find("footer-ssh-host-list").is_none());
        });
    }

    fn config_snapshot(&self) -> (Vec<u8>, SystemTime, usize) {
        let ssh = self.user_home.path().join(".ssh");
        let config = ssh.join("config");
        (
            std::fs::read(&config).unwrap(),
            std::fs::metadata(&config).unwrap().modified().unwrap(),
            std::fs::read_dir(ssh).unwrap().count(),
        )
    }
}

#[gpui_kit::test]
fn the_item_counts_the_hosts_and_the_list_marks_their_source(cx: &mut TestAppContext) {
    let harness = harness(cx);

    harness.update(cx, |window, cx| {
        assert_eq!(
            window.find("footer-ssh-hosts").label(),
            Some("SSH hosts, 2")
        );
        window.click("footer-ssh-hosts", cx);
    });
    harness.update(cx, |window, _| {
        let first = window.find("footer-ssh-host-oxide-test");
        let second = window.find("footer-ssh-host-prod");
        assert_eq!(first.label(), Some("oxide-test, SSH config"));
        assert_eq!(second.label(), Some("prod, SSH config"));
        assert!(first.bounds().bottom() <= second.bounds().top());
    });
}

#[gpui_kit::test]
fn a_host_added_to_the_config_shows_up(cx: &mut TestAppContext) {
    let harness = harness(cx);
    std::fs::write(harness.user_home.path().join(".ssh/config"), "Host one\n").unwrap();

    cx.executor().advance_clock(Duration::from_secs(10));
    cx.run_until_parked();

    harness.update(cx, |window, _| {
        assert_eq!(
            window.find("footer-ssh-hosts").label(),
            Some("SSH hosts, 1")
        );
    });
}

#[gpui_kit::test]
fn choosing_a_host_over_a_code_workspace_opens_a_terminal_connected_to_it(cx: &mut TestAppContext) {
    let harness = harness(cx);
    open_code_workspace(&harness, cx);
    let before = harness.config_snapshot();
    let previous = harness.tabs(cx);

    harness.update(cx, |window, cx| window.click("footer-ssh-hosts", cx));
    harness.update(cx, |window, cx| {
        window.click("footer-ssh-host-oxide-test", cx)
    });

    harness.assert_connected_to(cx, "oxide-test");
    let tabs = harness.tabs(cx);
    assert_eq!(tabs.len(), previous.len() + 1);
    assert_eq!(
        tabs[..previous.len()],
        previous,
        "the previous Terminals are unchanged"
    );
    assert_eq!(harness.config_snapshot(), before);
}

#[gpui_kit::test]
fn the_list_is_reached_and_used_with_the_keyboard(cx: &mut TestAppContext) {
    let harness = harness(cx);
    let focused =
        |window: &mut gpui_kit::Window| window.find("footer-ssh-hosts").focused() == Some(true);

    // F6 reaches the Footer at its first item, Tab moves along the others.
    for _ in 0..8 {
        harness.keys(cx, "f6");
        if harness.update(cx, |window, _| {
            window.find("footer-oxygen").focused() == Some(true)
        }) {
            break;
        }
    }
    let mut reached = false;
    for _ in 0..4 {
        harness.keys(cx, "tab");
        reached = harness.update(cx, |window, _| focused(window));
        if reached {
            break;
        }
    }
    assert!(reached, "the keyboard never reached the SSH hosts");

    harness.keys(cx, "enter");
    harness.update(cx, |window, _| {
        assert!(window.try_find("footer-ssh-host-list").is_some());
    });
    harness.keys(cx, "escape");
    harness.update(cx, |window, _| {
        assert!(window.try_find("footer-ssh-host-list").is_none());
        assert!(focused(window), "Esc returns focus to the item");
    });

    harness.keys(cx, "space");
    harness.update(cx, |_, _| {});
    harness.keys(cx, "down up down enter");
    harness.update(cx, |_, _| {});
    harness.assert_connected_to(cx, "prod");
}

#[gpui_kit::test]
fn typing_filters_the_list_and_backspace_widens_it_again(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.update(cx, |window, cx| window.click("footer-ssh-hosts", cx));
    let shown = |harness: &Harness, cx: &mut TestAppContext| {
        harness.update(cx, |window, _| {
            ["footer-ssh-host-oxide-test", "footer-ssh-host-prod"]
                .map(|id| window.try_find(id).is_some())
        })
    };

    harness.keys(cx, "p r o");
    assert_eq!(shown(&harness, cx), [false, true]);
    harness.keys(cx, "backspace backspace backspace");
    assert_eq!(shown(&harness, cx), [true, true]);
    harness.keys(cx, "z");
    assert_eq!(shown(&harness, cx), [false, false]);
    harness.update(cx, |window, _| {
        assert!(window.try_find("footer-ssh-add-host").is_some());
    });

    // The first match is highlighted, and Enter connects to it.
    harness.keys(cx, "backspace p r o enter");
    harness.update(cx, |_, _| {});
    harness.assert_connected_to(cx, "prod");
}

#[gpui_kit::test]
fn the_palette_opens_the_list(cx: &mut TestAppContext) {
    let harness = harness(cx);
    open_from_palette(&harness, cx);
    harness.keys(cx, "enter");
    harness.update(cx, |_, _| {});
    harness.assert_connected_to(cx, "oxide-test");
}

#[gpui_kit::test]
fn the_palette_opens_the_list_while_the_footer_is_hidden(cx: &mut TestAppContext) {
    let harness = harness(cx);
    hide_footer(&harness, cx);

    open_from_palette(&harness, cx);
    harness.keys(cx, "down enter");
    harness.update(cx, |_, _| {});
    harness.assert_connected_to(cx, "prod");
}

/// Selects a Terminal of a Project with a file open in its Code workspace, maximized.
fn open_code_workspace(harness: &Harness, cx: &mut TestAppContext) {
    let repo = harness.user_home.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    std::fs::write(repo.join("main.rs"), "fn main() {}\n").unwrap();
    let project = harness
        .core
        .add_project(repo.to_str().unwrap())
        .expect("add project");
    harness.update(cx, |window, cx| {
        harness.shell.update(cx, |shell, cx| {
            shell.model().clone().update(cx, |model, cx| {
                model.open_terminal_for_project(project.id, cx);
            });
            shell.open_file_in_project(project.id, "main.rs".into(), true, window, cx);
            shell.model().clone().update(cx, |model, cx| {
                model.toggle_maximize_half(Half::Code, cx);
            });
        });
    });
}

/// A harness whose Oxide already holds the host `box`.
fn harness_with_box(cx: &mut TestAppContext) -> Harness {
    let harness = harness(cx);
    let key_file = harness
        .user_home
        .path()
        .join(".ssh/id_test")
        .to_string_lossy()
        .into_owned();
    harness
        .core
        .save_ssh_host(
            None,
            &SshHostDraft {
                alias: "box".into(),
                address: "127.0.0.1".into(),
                user: "alice".into(),
                port: harness.server.port().to_string(),
                auth_mode: SshAuthMode::KeyFile,
                key_file,
                ..SshHostDraft::default()
            },
        )
        .unwrap();
    // The list is read again when the next reading is due.
    cx.executor().advance_clock(Duration::from_secs(10));
    cx.run_until_parked();
    harness
}

impl Harness {
    fn saved(&self) -> Vec<SshHost> {
        self.core.oxide_ssh_hosts().unwrap()
    }

    fn present(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        self.update(cx, |window, _| window.try_find(id).is_some())
    }

    /// Presses keys and lets what they started, Core calls included, finish.
    fn press(&self, cx: &mut TestAppContext, keystrokes: &str) {
        let os = cx.read(|cx| cx.platform_info().os);
        for keystroke in keystrokes.split(' ') {
            let keystroke =
                gpui_kit::Keystroke::parse_with_os(keystroke, os).expect("parse keystroke");
            cx.update_window(self.handle, |_, window, cx| {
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
            self.update(cx, |_, _| {});
        }
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        cx.simulate_input(self.handle, text);
        self.update(cx, |_, _| {});
    }

    fn has_field_error(&self, cx: &mut TestAppContext, message: &str) -> bool {
        self.update(cx, |window, _| {
            gpui_kit::base::test_support::texts(window)
                .into_iter()
                .any(|snapshot| snapshot.visible() && snapshot.text() == message)
        })
    }
}

#[gpui_kit::test]
fn a_host_is_added_by_keyboard_and_connected_over_a_code_workspace(cx: &mut TestAppContext) {
    let harness = harness(cx);
    open_code_workspace(&harness, cx);
    let before = harness.config_snapshot();
    let previous = harness.tabs(cx);

    harness.update(cx, |window, cx| window.click("footer-ssh-hosts", cx));
    harness.press(cx, "down down enter");
    assert!(
        harness.present(cx, "ssh-host-form"),
        "Add host opens a form"
    );
    for field in [
        "alias",
        "address",
        "user",
        "port",
        "auth-mode",
        "jump",
        "folder",
        "persistent",
    ] {
        assert!(harness.update(cx, |window, _| {
            window.try_find(format!("ssh-host-{field}")).is_some()
        }));
    }
    assert!(!harness.present(cx, "ssh-host-password"));
    assert!(!harness.present(cx, "ssh-host-password-warning"));

    harness.type_text(cx, "box");
    harness.press(cx, "tab");
    harness.type_text(cx, "localhost");
    harness.press(cx, "tab");
    harness.type_text(cx, "me");
    harness.press(cx, "enter");
    let saved = harness.saved();
    assert_eq!(saved.len(), 1);
    assert_eq!(
        saved,
        [SshHost {
            id: saved[0].id.clone(),
            alias: "box".into(),
            address: "localhost".into(),
            user: Some("me".into()),
            port: 22,
            auth_mode: SshAuthMode::Agent,
            key_file: None,
            jump_host: None,
            default_remote_folder: None,
            persistent_session: true,
        }],
        "Port is prefilled with 22"
    );
    assert!(harness.present(cx, "ssh-host-connect"));
    assert_eq!(harness.tabs(cx), previous, "saving does not connect");

    // Point `box` at the loopback SSH server before connecting.
    let key_file = harness
        .user_home
        .path()
        .join(".ssh/id_test")
        .to_string_lossy()
        .into_owned();
    harness
        .core
        .save_ssh_host(
            Some("box"),
            &SshHostDraft {
                alias: "box".into(),
                address: "127.0.0.1".into(),
                user: "alice".into(),
                port: harness.server.port().to_string(),
                auth_mode: SshAuthMode::KeyFile,
                key_file,
                ..SshHostDraft::default()
            },
        )
        .unwrap();

    harness.press(cx, "enter");
    harness.assert_connected_to(cx, "box");
    assert!(!harness.present(cx, "ssh-host-form"));
    assert_eq!(harness.tabs(cx).len(), previous.len() + 1);
    assert_eq!(harness.config_snapshot(), before);
}

#[gpui_kit::test]
fn the_form_says_why_it_refuses_a_host(cx: &mut TestAppContext) {
    let harness = harness_with_box(cx);
    harness.update(cx, |window, cx| window.click("footer-ssh-hosts", cx));
    harness.update(cx, |window, cx| window.click("footer-ssh-add-host", cx));

    harness.press(cx, "enter");
    assert!(harness.has_field_error(cx, "Alias is required."));
    assert!(harness.has_field_error(cx, "Address is required."));
    harness.type_text(cx, "prod");
    assert!(!harness.has_field_error(cx, "Alias is required."));
    harness.press(cx, "enter");
    assert!(harness.has_field_error(
        cx,
        "Alias \"prod\" is already used by a host in ~/.ssh/config."
    ));
    assert!(harness.has_field_error(cx, "Address is required."));
    harness.press(cx, "tab");
    harness.type_text(cx, "localhost");
    assert!(!harness.has_field_error(cx, "Address is required."));
    harness.press(cx, "enter");
    assert!(harness.has_field_error(
        cx,
        "Alias \"prod\" is already used by a host in ~/.ssh/config."
    ));

    harness.press(cx, "shift-tab");
    harness.press(
        cx,
        if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        },
    );
    harness.type_text(cx, "box");
    harness.press(cx, "enter");
    assert!(harness.has_field_error(
        cx,
        "Alias \"box\" is already used by a host added in Oxide."
    ));

    harness.type_text(cx, "2");
    harness.press(cx, "tab tab tab");
    harness.press(
        cx,
        if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        },
    );
    harness.type_text(cx, "70000");
    harness.press(cx, "enter");
    assert!(harness.has_field_error(cx, "Port must be a number from 1 to 65535."));
    assert_eq!(harness.saved().len(), 1);

    harness.press(cx, "escape");
    assert!(!harness.present(cx, "ssh-host-form"));
}

#[gpui_kit::test]
fn enter_on_cancel_saves_nothing(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.update(cx, |window, cx| window.click("footer-ssh-hosts", cx));
    harness.update(cx, |window, cx| window.click("footer-ssh-add-host", cx));
    harness.type_text(cx, "box");
    harness.press(cx, "tab");
    harness.type_text(cx, "localhost");

    // Address -> User, Port, Authentication, Jump host, Default remote folder, Persistent, then Cancel.
    harness.press(cx, "tab tab tab tab tab tab tab");
    harness.press(cx, "enter");
    assert!(!harness.present(cx, "ssh-host-form"));
    assert_eq!(harness.saved(), []);
}

#[gpui_kit::test]
fn an_oxide_host_is_marked_and_connects_like_any_host(cx: &mut TestAppContext) {
    let harness = harness_with_box(cx);
    harness.update(cx, |window, cx| {
        assert_eq!(
            window.find("footer-ssh-hosts").label(),
            Some("SSH hosts, 3")
        );
        window.click("footer-ssh-hosts", cx);
    });
    harness.update(cx, |window, cx| {
        let row = window.find("footer-ssh-oxide-host-box");
        assert_eq!(row.label(), Some("box, Oxide"));
        assert!(window.try_find("footer-ssh-oxide-host-box-edit").is_some());
        assert!(
            window
                .try_find("footer-ssh-oxide-host-box-delete")
                .is_some()
        );
        assert!(window.try_find("footer-ssh-host-prod-edit").is_none());
        assert!(window.try_find("footer-ssh-host-prod-delete").is_none());
        window.click("footer-ssh-oxide-host-box", cx);
    });
    harness.update(cx, |_, _| {});
    harness.assert_connected_to(cx, "box");
}

#[gpui_kit::test]
fn an_oxide_host_is_edited_and_deleted_from_the_list_by_keyboard(cx: &mut TestAppContext) {
    let harness = harness_with_box(cx);
    let before = harness.config_snapshot();
    harness.update(cx, |window, cx| window.click("footer-ssh-hosts", cx));

    harness.press(cx, "down down right enter");
    assert!(harness.present(cx, "ssh-host-form"));
    harness.press(cx, "tab");
    harness.press(
        cx,
        if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        },
    );
    harness.type_text(cx, "example.com");
    harness.press(cx, "enter");
    assert!(
        !harness.present(cx, "ssh-host-form"),
        "editing closes the form"
    );
    assert_eq!(harness.saved()[0].address, "example.com");
    assert!(
        harness.update(cx, |window, _| {
            window.find("footer-ssh-hosts").focused() == Some(true)
        }),
        "focus returns to the item"
    );

    harness.press(cx, "enter");
    harness.press(cx, "down down right right enter");
    assert_eq!(harness.saved().len(), 1, "deleting asks first");
    harness.press(cx, "tab enter");
    assert_eq!(harness.saved(), []);
    harness.update(cx, |window, _| {
        assert_eq!(
            window.find("footer-ssh-hosts").label(),
            Some("SSH hosts, 2")
        );
    });
    assert_eq!(harness.config_snapshot(), before);
}

#[gpui_kit::test]
fn the_key_file_is_picked_from_dot_ssh(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.update(cx, |window, cx| window.click("footer-ssh-hosts", cx));
    harness.update(cx, |window, cx| window.click("footer-ssh-add-host", cx));

    harness.type_text(cx, "box");
    harness.press(cx, "tab");
    harness.type_text(cx, "127.0.0.1");
    harness.press(cx, "tab");
    harness.type_text(cx, "alice");
    harness.press(cx, "tab");
    harness.press(
        cx,
        if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        },
    );
    harness.type_text(cx, &harness.server.port().to_string());
    // Authentication -> select Key File.
    harness.press(cx, "tab");
    harness.press(cx, "enter");
    harness.press(cx, "down");
    harness.press(cx, "enter");
    // Key file -> first choice is None, the files of ~/.ssh follow it.
    harness.press(cx, "tab");
    harness.press(cx, "enter");
    harness.press(cx, "down");
    harness.press(cx, "enter");
    harness.update(cx, |window, cx| window.click("ssh-host-save", cx));

    let key = harness.saved()[0].key_file.clone().expect("a key file");
    assert!(
        std::path::Path::new(&key).ends_with(".ssh/id_test"),
        "{key}"
    );
    harness.update(cx, |window, cx| window.click("ssh-host-connect", cx));
    harness.update(cx, |_, _| {});
    harness.assert_connected_to(cx, "box");
}

#[gpui_kit::test]
fn the_palette_adds_a_host_while_the_footer_is_hidden(cx: &mut TestAppContext) {
    let harness = harness(cx);
    hide_footer(&harness, cx);
    harness.press(
        cx,
        if cfg!(target_os = "macos") {
            "cmd-shift-p"
        } else {
            "ctrl-shift-p"
        },
    );
    harness.type_text(cx, "Add SSH host");
    harness.update(cx, |window, cx| {
        window.click("command-palette-row-add-ssh-host", cx)
    });
    harness.update(cx, |_, _| {});

    harness.type_text(cx, "box");
    harness.press(cx, "tab");
    harness.type_text(cx, "127.0.0.1");
    harness.press(cx, "tab");
    harness.type_text(cx, "alice");
    harness.press(cx, "tab");
    harness.press(
        cx,
        if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        },
    );
    harness.type_text(cx, &harness.server.port().to_string());
    harness.press(cx, "enter");
    let key_file = harness
        .user_home
        .path()
        .join(".ssh/id_test")
        .to_string_lossy()
        .into_owned();
    harness
        .core
        .save_ssh_host(
            Some("box"),
            &SshHostDraft {
                alias: "box".into(),
                address: "127.0.0.1".into(),
                user: "alice".into(),
                port: harness.server.port().to_string(),
                auth_mode: SshAuthMode::KeyFile,
                key_file,
                ..SshHostDraft::default()
            },
        )
        .unwrap();
    harness.press(cx, "enter");
    harness.assert_connected_to(cx, "box");
}

/// Turns *Show footer* off in Settings and goes back to the Terminals.
fn hide_footer(harness: &Harness, cx: &mut TestAppContext) {
    let toggle_settings = |window: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
        harness.shell.update(cx, |shell, cx| {
            shell
                .model()
                .clone()
                .update(cx, |model, cx| model.toggle_settings(cx));
        });
        window.refresh();
    };
    harness.update(cx, toggle_settings);
    harness.update(cx, |window, cx| {
        window.click("settings-show-footer-switch", cx)
    });
    harness.update(cx, |window, _| {
        assert!(window.try_find("workspace-footer").is_none());
    });
}

fn open_from_palette(harness: &Harness, cx: &mut TestAppContext) {
    harness.keys(
        cx,
        if cfg!(target_os = "macos") {
            "cmd-shift-p"
        } else {
            "ctrl-shift-p"
        },
    );
    harness.update(cx, |_, _| {});
    cx.simulate_input(harness.handle, "Connect to SSH host");
    harness.update(cx, |window, cx| {
        window.click("command-palette-row-connect-ssh-host", cx)
    });
    harness.update(cx, |_, _| {});
    harness.update(cx, |window, _| {
        assert!(window.try_find("command-palette").is_none());
        assert!(window.try_find("footer-ssh-host-list").is_some());
    });
}
