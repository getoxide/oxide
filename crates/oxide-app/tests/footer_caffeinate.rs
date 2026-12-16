//! UI integration tests of the Footer's Caffeinate item.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, TestAppContext, Window, WindowBounds,
    WindowOptions, px, size,
};
use oxide_app_lib::init_app;
use oxide_app_lib::storage::UiStorage;
use oxide_app_lib::terminal::status::TerminalStatus;
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_core::{Core, SleepAssertion};

/// A power service that counts the assertions held right now.
#[derive(Default)]
struct FakePower {
    held: Arc<AtomicUsize>,
    unavailable: bool,
}

struct Held(Arc<AtomicUsize>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl oxide_core::System for FakePower {
    fn can_prevent_idle_sleep(&self) -> bool {
        !self.unavailable
    }

    fn prevent_idle_sleep(&self) -> io::Result<SleepAssertion> {
        if self.unavailable {
            return Err(io::ErrorKind::Unsupported.into());
        }
        self.held.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Held(Arc::clone(&self.held))))
    }
}

struct Harness {
    held: Arc<AtomicUsize>,
    storage: UiStorage,
    handle: AnyWindowHandle,
    shell: Entity<WorkspaceShell>,
    _core: Arc<Core>,
    _home: tempfile::TempDir,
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

fn harness_with(cx: &mut TestAppContext, unavailable: bool, storage: UiStorage) -> Harness {
    let home = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(home.path()).expect("open core"));
    let power = FakePower {
        unavailable,
        ..FakePower::default()
    };
    let held = Arc::clone(&power.held);
    core.set_system(Arc::new(power));
    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let (handle, shell) = open_window(cx);
    Harness {
        held,
        storage,
        handle,
        shell,
        _core: core,
        _home: home,
    }
}

fn harness(cx: &mut TestAppContext) -> Harness {
    harness_with(cx, false, UiStorage::in_memory())
}

impl Harness {
    fn update<R>(
        &self,
        cx: &mut TestAppContext,
        run: impl FnOnce(&mut Window, &mut gpui_kit::App) -> R,
    ) -> R {
        cx.run_until_parked();
        let result = cx
            .update_window(self.handle, |_, window, cx| {
                window.render_frame(cx);
                run(window, cx)
            })
            .expect("update window");
        cx.run_until_parked();
        result
    }

    fn press(&self, cx: &mut TestAppContext, keystrokes: &str) {
        for keystroke in keystrokes.split(' ') {
            cx.simulate_keystrokes(self.handle, keystroke);
            self.update(cx, |_, _| {});
        }
    }

    /// Opens the menu with the pointer and picks the mode at `index`.
    fn pick(&self, cx: &mut TestAppContext, index: usize) {
        self.update(cx, |window, cx| window.click("footer-caffeinate", cx));
        self.update(cx, |window, cx| {
            window.within("popup-menu").click(index, cx)
        });
    }

    /// Checks the label, the dot and what is held.
    #[track_caller]
    fn assert_shows(&self, cx: &mut TestAppContext, mode: &str, awake: bool) {
        self.update(cx, |window, _| {
            assert_eq!(window.find("footer-caffeinate").label(), Some(mode));
            assert_eq!(
                window.try_find("footer-caffeinate-dot-lit").is_some(),
                awake
            );
            assert_eq!(window.try_find("footer-caffeinate-dot").is_some(), !awake);
        });
        assert_eq!(self.held.load(Ordering::SeqCst), usize::from(awake));
    }

    /// The modes the open menu lists, with whether each is marked.
    fn menu(&self, cx: &mut TestAppContext) -> Vec<(String, bool)> {
        self.update(cx, |window, _| {
            if window.try_find("popup-menu").is_none() {
                return Vec::new();
            }
            let menu = window.within("popup-menu");
            (0..3usize)
                .map(|index| {
                    let row = menu.find(index);
                    (
                        row.label().unwrap_or_default().to_string(),
                        row.checked() == Some(true),
                    )
                })
                .collect()
        })
    }

    fn set_status(&self, cx: &mut TestAppContext, tab: u32, status: Option<TerminalStatus>) {
        self.update(cx, |_, cx| {
            let model = self.shell.read(cx).model().clone();
            model.update(cx, |model, cx| model.set_terminal_status(tab, status, cx));
        });
    }

    fn focused(&self, cx: &mut TestAppContext) -> bool {
        self.update(cx, |window, _| {
            window.find("footer-caffeinate").focused() == Some(true)
        })
    }
}

fn marked(mode: usize) -> Vec<(String, bool)> {
    ["Off", "On", "While working"]
        .iter()
        .enumerate()
        .map(|(index, label)| (label.to_string(), index == mode))
        .collect()
}

#[gpui_kit::test]
fn caffeinate_starts_off_at_the_left_of_the_footers_right_side(cx: &mut TestAppContext) {
    let harness = harness(cx);

    harness.assert_shows(cx, "Off", false);
    harness.update(cx, |window, _| {
        assert!(
            window.find("footer-caffeinate").bounds().right()
                <= window.find("footer-memory").bounds().left()
        );
    });
}

#[gpui_kit::test]
fn the_caffeinate_menu_is_used_with_the_keyboard(cx: &mut TestAppContext) {
    let harness = harness(cx);
    // F6 cycles the regions; the Footer is entered at its first item.
    let mut focused = false;
    for _ in 0..8 {
        harness.press(cx, "f6");
        focused = harness.focused(cx);
        if focused {
            break;
        }
    }
    assert!(focused, "F6 never reached Caffeinate");

    harness.press(cx, "enter");
    assert_eq!(harness.menu(cx), marked(0));
    harness.press(cx, "down down enter");
    harness.assert_shows(cx, "On", true);
    assert_eq!(harness.menu(cx), Vec::new());
    assert!(harness.focused(cx), "focus after picking");

    harness.press(cx, "space");
    assert_eq!(harness.menu(cx), marked(1));
    harness.press(cx, "escape");
    assert_eq!(harness.menu(cx), Vec::new());
    assert!(harness.focused(cx), "focus after Esc");
    harness.assert_shows(cx, "On", true);
}

#[gpui_kit::test]
fn while_working_holds_the_assertion_only_while_a_terminal_is_working(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.update(cx, |_, cx| {
        let model = harness.shell.read(cx).model().clone();
        model.update(cx, |model, cx| model.open_terminal(None, cx));
    });

    harness.pick(cx, 2);
    harness.assert_shows(cx, "While working", false);
    harness.set_status(cx, 1, Some(TerminalStatus::Working));
    harness.assert_shows(cx, "While working", true);
    harness.set_status(cx, 2, Some(TerminalStatus::Working));
    harness.set_status(cx, 1, None);
    harness.assert_shows(cx, "While working", true);
    harness.set_status(cx, 2, Some(TerminalStatus::NeedsInput));
    harness.assert_shows(cx, "While working", false);

    harness.set_status(cx, 1, Some(TerminalStatus::Working));
    harness.pick(cx, 0);
    harness.assert_shows(cx, "Off", false);
}

#[gpui_kit::test]
fn caffeinate_keeps_following_the_terminals_while_the_footer_is_hidden(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.pick(cx, 2);
    harness.update(cx, |window, cx| window.click("titlebar-open-settings", cx));
    harness.update(cx, |window, cx| {
        window.click("settings-show-footer-switch", cx)
    });
    harness.update(cx, |window, _| {
        assert!(window.try_find("workspace-footer").is_none());
    });

    harness.set_status(cx, 1, Some(TerminalStatus::Working));
    assert_eq!(harness.held.load(Ordering::SeqCst), 1);
    harness.set_status(cx, 1, None);
    assert_eq!(harness.held.load(Ordering::SeqCst), 0);
}

#[gpui_kit::test]
fn the_caffeinate_mode_is_remembered_across_launches(cx: &mut TestAppContext) {
    let first = harness_with(cx, false, UiStorage::in_memory());
    first.pick(cx, 1);
    first.assert_shows(cx, "On", true);

    let second = harness_with(cx, false, first.storage.clone());
    second.assert_shows(cx, "On", true);
}

#[gpui_kit::test]
fn the_command_palette_sets_each_caffeinate_mode(cx: &mut TestAppContext) {
    let harness = harness(cx);
    let palette = if cfg!(target_os = "macos") {
        "cmd-shift-p"
    } else {
        "ctrl-shift-p"
    };

    for (mode, awake) in [("On", true), ("While working", false), ("Off", false)] {
        harness.press(cx, palette);
        cx.simulate_input(harness.handle, &format!("Caffeinate: {mode}"));
        harness.press(cx, "enter");
        harness.assert_shows(cx, mode, awake);
    }
}

#[gpui_kit::test]
fn caffeinate_says_it_is_unavailable_where_sleep_cannot_be_prevented(cx: &mut TestAppContext) {
    let harness = harness_with(cx, true, UiStorage::in_memory());
    harness.assert_shows(cx, "Unavailable", false);
    harness.pick(cx, 1);
    harness.assert_shows(cx, "Unavailable", false);
}
