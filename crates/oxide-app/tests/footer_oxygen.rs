//! UI integration tests of the Footer's Oxygen item.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, TestAppContext, Window, WindowBounds,
    WindowOptions, px, size,
};
use oxide_app_lib::init_app;
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_core::{Core, SleepAssertion};
use oxide_terminal_ui::status::TerminalStatus;
use oxide_ui::storage::UiStorage;

/// A power service that counts the assertions held right now and remembers the display flag the
/// most recent one was taken with.
#[derive(Default)]
struct FakePower {
    held: Arc<AtomicUsize>,
    keep_display_on: Arc<AtomicBool>,
    unavailable: bool,
}

struct Held(Arc<AtomicUsize>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl FakePower {
    fn take(&self, keep_display_on: bool) -> io::Result<SleepAssertion> {
        if self.unavailable {
            return Err(io::ErrorKind::Unsupported.into());
        }
        self.keep_display_on
            .store(keep_display_on, Ordering::SeqCst);
        self.held.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Held(Arc::clone(&self.held))))
    }
}

impl oxide_core::System for FakePower {
    fn can_prevent_idle_sleep(&self) -> bool {
        !self.unavailable
    }

    fn prevent_idle_sleep(&self) -> io::Result<SleepAssertion> {
        self.take(false)
    }

    fn prevent_idle_sleep_with_display(&self, keep_display_on: bool) -> io::Result<SleepAssertion> {
        self.take(keep_display_on)
    }
}

struct Harness {
    held: Arc<AtomicUsize>,
    keep_display_on: Arc<AtomicBool>,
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
    let keep_display_on = Arc::clone(&power.keep_display_on);
    core.set_system(Arc::new(power));
    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let (handle, shell) = open_window(cx);
    Harness {
        held,
        keep_display_on,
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

    /// Opens the popover with the pointer and picks the mode at `index`.
    fn pick(&self, cx: &mut TestAppContext, index: usize) {
        self.update(cx, |window, cx| window.click("footer-oxygen", cx));
        self.update(cx, |window, cx| window.click(MODES[index].0, cx));
    }

    /// Checks the label, the mark and what is held.
    #[track_caller]
    fn assert_shows(&self, cx: &mut TestAppContext, mode: &str, awake: bool) {
        self.update(cx, |window, _| {
            let label = format!("Oxygen: {mode}");
            assert_eq!(window.find("footer-oxygen").label(), Some(label.as_str()));
            assert_eq!(window.try_find("footer-oxygen-mark-lit").is_some(), awake);
            assert_eq!(window.try_find("footer-oxygen-mark").is_some(), !awake);
        });
        assert_eq!(self.held.load(Ordering::SeqCst), usize::from(awake));
    }

    /// The modes the open popover lists, with whether each is chosen.
    fn menu(&self, cx: &mut TestAppContext) -> Vec<(String, bool)> {
        self.update(cx, |window, _| {
            if window.try_find("footer-oxygen-modes").is_none() {
                return Vec::new();
            }
            MODES
                .iter()
                .map(|(id, _)| {
                    let card = window.find(*id);
                    let chosen = window
                        .within(*id)
                        .try_find("footer-oxygen-chosen")
                        .is_some();
                    (card.label().unwrap_or_default().to_string(), chosen)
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
            window.find("footer-oxygen").focused() == Some(true)
        })
    }
}

/// The cards of the popover, by element id, and the mode each sets.
const MODES: [(&str, &str); 3] = [
    ("footer-oxygen-mode-off", "Off"),
    ("footer-oxygen-mode-always", "Always"),
    ("footer-oxygen-mode-while-working", "While working"),
];

fn marked(mode: usize) -> Vec<(String, bool)> {
    MODES
        .iter()
        .enumerate()
        .map(|(index, (_, label))| (label.to_string(), index == mode))
        .collect()
}

#[gpui_kit::test]
fn oxygen_starts_off_at_the_left_of_the_footers_right_side(cx: &mut TestAppContext) {
    let harness = harness(cx);

    harness.assert_shows(cx, "Off", false);
    harness.update(cx, |window, _| {
        assert!(
            window.find("footer-oxygen").bounds().right()
                <= window.find("footer-memory").bounds().left()
        );
    });
}

#[gpui_kit::test]
fn the_oxygen_popover_is_used_with_the_keyboard(cx: &mut TestAppContext) {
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
    assert!(focused, "F6 never reached Oxygen");

    harness.press(cx, "enter");
    assert_eq!(harness.menu(cx), marked(0));
    // The popover opens on the chosen mode.
    harness.press(cx, "down enter");
    harness.assert_shows(cx, "Always", true);
    assert_eq!(harness.menu(cx), Vec::new());
    assert!(harness.focused(cx), "focus after picking");

    harness.press(cx, "space");
    assert_eq!(harness.menu(cx), marked(1));
    harness.press(cx, "escape");
    assert_eq!(harness.menu(cx), Vec::new());
    assert!(harness.focused(cx), "focus after Esc");
    harness.assert_shows(cx, "Always", true);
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
fn oxygen_keeps_following_the_terminals_while_the_footer_is_hidden(cx: &mut TestAppContext) {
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
fn the_oxygen_mode_is_remembered_across_launches(cx: &mut TestAppContext) {
    let first = harness_with(cx, false, UiStorage::in_memory());
    first.pick(cx, 1);
    first.assert_shows(cx, "Always", true);

    let second = harness_with(cx, false, first.storage.clone());
    second.assert_shows(cx, "Always", true);
}

#[gpui_kit::test]
fn the_keep_display_on_toggle_is_passed_to_the_assertion_and_remembered(cx: &mut TestAppContext) {
    let first = harness(cx);
    // Off by default: the first assertion is taken without the display.
    first.pick(cx, 1);
    first.assert_shows(cx, "Always", true);
    assert!(!first.keep_display_on.load(Ordering::SeqCst));

    // The toggle lives in the popover and turns the display setting on.
    first.update(cx, |window, cx| window.click("footer-oxygen", cx));
    first.update(cx, |window, _| {
        assert!(window.try_find("footer-oxygen-keep-display-on").is_some());
    });
    first.update(cx, |window, cx| {
        window.click("footer-oxygen-keep-display-on", cx)
    });
    first.assert_shows(cx, "Always", true);
    assert!(first.keep_display_on.load(Ordering::SeqCst));

    // The next launch reads the stored preference and asks for the display too.
    let second = harness_with(cx, false, first.storage.clone());
    second.pick(cx, 1);
    second.assert_shows(cx, "Always", true);
    assert!(second.keep_display_on.load(Ordering::SeqCst));
}

#[gpui_kit::test]
fn the_command_palette_sets_each_oxygen_mode(cx: &mut TestAppContext) {
    let harness = harness(cx);
    let palette = if cfg!(target_os = "macos") {
        "cmd-shift-p"
    } else {
        "ctrl-shift-p"
    };

    for (mode, awake) in [("Always", true), ("While working", false), ("Off", false)] {
        harness.press(cx, palette);
        cx.simulate_input(harness.handle, &format!("Oxygen: {mode}"));
        harness.press(cx, "enter");
        harness.assert_shows(cx, mode, awake);
    }
}

#[gpui_kit::test]
fn oxygen_says_it_is_unavailable_where_sleep_cannot_be_prevented(cx: &mut TestAppContext) {
    let harness = harness_with(cx, true, UiStorage::in_memory());
    harness.assert_shows(cx, "Unavailable", false);
    harness.pick(cx, 1);
    harness.assert_shows(cx, "Unavailable", false);
}
