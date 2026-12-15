//! UI integration tests of the Footer: the bar, its Settings switch and its items.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::io;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, TestAppContext, WindowBounds, WindowOptions,
    px, size,
};
use oxide_app_lib::init_app;
use oxide_app_lib::storage::UiStorage;
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_core::{Core, LockExt as _, ProcessRow, TerminalSummary};

const MIB: u64 = 1024 * 1024;

/// A process table the test sets, counting how often it is read.
#[derive(Default)]
struct FakeProcesses {
    rows: Mutex<Vec<ProcessRow>>,
    reads: AtomicUsize,
}

impl oxide_core::System for FakeProcesses {
    fn process_table(&self) -> io::Result<Vec<ProcessRow>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.rows.lock_recover().clone())
    }
}

impl FakeProcesses {
    /// Sets the table from (pid, parent, resident MiB).
    fn set(&self, rows: &[(u32, u32, u64)]) {
        *self.rows.lock_recover() = rows
            .iter()
            .map(|&(pid, parent, mib)| ProcessRow {
                pid,
                parent,
                session: None,
                group: None,
                name: "p".into(),
                memory: mib * MIB,
            })
            .collect();
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

struct Harness {
    core: Arc<Core>,
    processes: Arc<FakeProcesses>,
    storage: UiStorage,
    handle: AnyWindowHandle,
    shell: Entity<WorkspaceShell>,
    _home: tempfile::TempDir,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.core.close_all_terminals();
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

fn harness(cx: &mut TestAppContext) -> Harness {
    let home = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(home.path()).expect("open core"));
    let processes = Arc::new(FakeProcesses::default());
    processes.set(&[(std::process::id(), 0, 200)]);
    core.set_system(Arc::clone(&processes) as Arc<dyn oxide_core::System>);
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let (handle, shell) = open_window(cx);
    Harness {
        core,
        processes,
        storage,
        handle,
        shell,
        _home: home,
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

    /// Two Terminals with real shells: Terminal 1 uses 100 MB, Terminal 2 800 MB with a child.
    fn two_terminals(&self, cx: &mut TestAppContext) -> [TerminalSummary; 2] {
        let shells = [(); 2].map(|()| self.core.start_block_terminal(None).expect("start shell"));
        self.update(cx, |_, cx| {
            let model = self.shell.read(cx).model().clone();
            model.update(cx, |model, cx| {
                model.open_terminal(None, cx);
                let tabs: Vec<u32> = model.tabs.iter().map(|tab| tab.id).collect();
                for (tab, shell) in tabs.into_iter().zip(&shells) {
                    model.set_terminal_shell_id(tab, shell.id, cx);
                }
                model.select_terminal(1, cx);
            });
        });
        let own = std::process::id();
        self.processes.set(&[
            (own, 0, 200),
            (shells[0].pid, own, 100),
            (shells[1].pid, own, 300),
            (u32::MAX - 1, shells[1].pid, 500),
        ]);
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
        shells
    }

    fn selected(&self, cx: &mut TestAppContext) -> Option<u32> {
        self.update(cx, |_, cx| {
            self.shell.read(cx).model().read(cx).selected_tab_id
        })
    }
}

#[gpui_kit::test]
fn the_footer_runs_below_the_window_and_shows_memory_refreshed_every_three_seconds(
    cx: &mut TestAppContext,
) {
    let harness = harness(cx);

    harness.update(cx, |window, _| {
        let footer = window.find("workspace-footer").bounds();
        assert_eq!(footer.size.width, px(1280.));
        assert_eq!(footer.bottom(), px(800.));
        assert!(footer.size.height < px(oxide_app_lib::workspace::WORKSPACE_FOOTER_HEIGHT));
        assert!(window.find("workspace-sidebar").bounds().bottom() <= footer.top());
        assert!(window.find("workspace-centre").bounds().bottom() <= footer.top());
        assert_eq!(
            window.find("footer-memory").label().as_deref(),
            Some("200 MB")
        );
    });

    harness.processes.set(&[(std::process::id(), 0, 1536)]);
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();

    harness.update(cx, |window, _| {
        assert_eq!(
            window.find("footer-memory").label().as_deref(),
            Some("1.5 GB")
        );
    });
}

#[gpui_kit::test]
fn the_show_footer_switch_hides_the_footer_stops_the_reads_and_is_remembered(
    cx: &mut TestAppContext,
) {
    let harness = harness(cx);

    harness.update(cx, |window, cx| window.click("titlebar-open-settings", cx));
    harness.update(cx, |window, cx| {
        window.click("settings-show-footer-switch", cx)
    });
    harness.update(cx, |window, _| {
        assert!(window.try_find("workspace-footer").is_none());
    });
    let reads = harness.processes.reads();
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    assert_eq!(harness.processes.reads(), reads, "read while hidden");

    // The next launch reads the stored choice, shows no Footer and reads nothing.
    cx.update(|cx| init_app(&harness.core, harness.storage.clone(), cx));
    let (next, _) = open_window(cx);
    cx.update_window(next, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-footer").is_none());
    })
    .expect("update window");
    assert_eq!(harness.processes.reads(), reads, "read while hidden");

    harness.update(cx, |window, cx| {
        window.click("settings-show-footer-switch", cx)
    });
    harness.update(cx, |window, _| {
        assert!(window.try_find("workspace-footer").is_some());
    });
    assert!(harness.processes.reads() > reads);
}

#[gpui_kit::test]
fn the_memory_breakdown_lists_oxide_then_terminals_and_a_click_selects_one(
    cx: &mut TestAppContext,
) {
    let harness = harness(cx);
    harness.two_terminals(cx);
    assert_eq!(harness.selected(cx), Some(1));

    harness.update(cx, |window, cx| {
        assert_eq!(
            window.find("footer-memory").label().as_deref(),
            Some("1.1 GB")
        );
        window.click("footer-memory", cx);
    });
    harness.update(cx, |window, cx| {
        let oxide = window.find("footer-memory-oxide");
        let first = window.find(("footer-memory-terminal", 2u32));
        let second = window.find(("footer-memory-terminal", 1u32));
        assert_eq!(oxide.label().as_deref(), Some("Oxide, 200 MB"));
        assert_eq!(first.label().as_deref(), Some("Terminal 2, 800 MB"));
        assert_eq!(second.label().as_deref(), Some("Terminal 1, 100 MB"));
        assert!(oxide.bounds().bottom() <= first.bounds().top());
        assert!(first.bounds().bottom() <= second.bounds().top());
        window.click(("footer-memory-terminal", 2u32), cx);
    });

    assert_eq!(harness.selected(cx), Some(2));
    harness.update(cx, |window, _| {
        assert!(window.try_find("footer-memory-breakdown").is_none());
    });
}

#[gpui_kit::test]
fn the_memory_item_is_reached_and_used_with_the_keyboard(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.two_terminals(cx);

    // The Footer is the last region of the focus cycle.
    let mut focused = false;
    for _ in 0..8 {
        cx.simulate_keystrokes(harness.handle, "f6");
        focused = harness.update(cx, |window, _| {
            window.find("footer-memory").focused() == Some(true)
        });
        if focused {
            break;
        }
    }
    assert!(focused, "F6 never reached the Footer");

    cx.simulate_keystrokes(harness.handle, "enter");
    harness.update(cx, |window, _| {
        assert!(window.try_find("footer-memory-breakdown").is_some());
    });
    cx.simulate_keystrokes(harness.handle, "escape");
    harness.update(cx, |window, _| {
        assert!(window.try_find("footer-memory-breakdown").is_none());
        assert_eq!(window.find("footer-memory").focused(), Some(true));
    });

    cx.simulate_keystrokes(harness.handle, "space");
    harness.update(cx, |window, _| {
        assert!(window.try_find("footer-memory-breakdown").is_some());
    });
    // Down to Terminal 2, then to Terminal 1, and back up.
    cx.simulate_keystrokes(harness.handle, "down down up enter");
    harness.update(cx, |window, _| {
        assert!(window.try_find("footer-memory-breakdown").is_none());
    });
    assert_eq!(harness.selected(cx), Some(2));
}
