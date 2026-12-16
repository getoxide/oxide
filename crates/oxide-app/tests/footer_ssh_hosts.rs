//! UI integration tests of the Footer's SSH hosts item.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, TestAppContext, WindowBounds, WindowOptions,
    px, size,
};
use oxide_app_lib::init_app;
use oxide_app_lib::storage::UiStorage;
use oxide_app_lib::workspace::model::TerminalTab;
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_app_lib::workspace::split_layout::Half;
use oxide_core::Core;

const CONFIG: &str = "Host oxide-test\n  HostName localhost\nHost prod *.lan\n";

struct Harness {
    core: Arc<Core>,
    handle: AnyWindowHandle,
    shell: Entity<WorkspaceShell>,
    user_home: tempfile::TempDir,
    _home: tempfile::TempDir,
}

fn harness(cx: &mut TestAppContext) -> Harness {
    let home = tempfile::tempdir().expect("tempdir");
    let user_home = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(user_home.path().join(".ssh")).unwrap();
    std::fs::write(user_home.path().join(".ssh/config"), CONFIG).unwrap();
    let core =
        Arc::new(Core::open_with_user_home(home.path(), user_home.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_window(cx);
    Harness {
        core,
        handle,
        shell,
        user_home,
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

    /// The new Terminal of `host`: named after it, in the home folder, selected, focused and in the
    /// SSH viewport.
    fn assert_connected_to(&self, cx: &mut TestAppContext, host: &str) {
        let tab = self.selected(cx);
        assert_eq!(tab.name, host);
        assert!(
            tab.custom_name,
            "a running program must not replace the name"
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
            assert!(
                window
                    .try_find(("terminal-alt-container", tab.id))
                    .is_some(),
                "not in the SSH viewport"
            );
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
        assert_eq!(window.find("footer-ssh-hosts").label(), Some("2"));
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
        assert_eq!(window.find("footer-ssh-hosts").label(), Some("1"));
    });
}

#[gpui_kit::test]
fn choosing_a_host_over_a_code_workspace_opens_a_terminal_connected_to_it(cx: &mut TestAppContext) {
    let harness = harness(cx);
    let repo = harness.user_home.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    std::fs::write(repo.join("main.rs"), "fn main() {}\n").unwrap();
    let project = harness
        .core
        .add_project(repo.to_str().unwrap())
        .expect("add project");
    let before = harness.config_snapshot();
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
            window.find("footer-caffeinate").focused() == Some(true)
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
    harness.keys(cx, "down down up down enter");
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
    harness.update(cx, |window, cx| {
        harness.shell.update(cx, |shell, cx| {
            shell
                .model()
                .clone()
                .update(cx, |model, cx| model.toggle_settings(cx));
        });
        window.refresh();
    });
    harness.update(cx, |window, cx| {
        window.click("settings-show-footer-switch", cx)
    });
    harness.update(cx, |window, _| {
        assert!(window.try_find("workspace-footer").is_none());
    });

    open_from_palette(&harness, cx);
    harness.keys(cx, "down enter");
    harness.update(cx, |_, _| {});
    harness.assert_connected_to(cx, "prod");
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
