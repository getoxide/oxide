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
    AnyWindowHandle, AppContext as _, Bounds, Entity, SharedString, TestAppContext, WindowBounds,
    WindowOptions, px, size,
};
use oxide_app_lib::init_app;
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_core::{Core, ListeningPort, LockExt as _, ProcessRow, TerminalSummary};
use oxide_ui::storage::UiStorage;

const MIB: u64 = 1024 * 1024;

/// A process table the test sets, counting how often it is read.
#[derive(Default)]
struct FakeProcesses {
    rows: Mutex<Vec<ProcessRow>>,
    reads: AtomicUsize,
    ports: Mutex<Vec<ListeningPort>>,
    opened: Mutex<Vec<String>>,
    /// The programs Stop interrupted, as (pid, shell pid): no signal is sent to a fake pid.
    interrupted: Mutex<Vec<(u32, u32)>>,
}

impl oxide_core::System for FakeProcesses {
    fn process_table(&self) -> io::Result<Vec<ProcessRow>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.rows.lock_recover().clone())
    }

    fn listening_ports(&self) -> io::Result<Vec<ListeningPort>> {
        Ok(self.ports.lock_recover().clone())
    }

    fn interrupt_program(&self, pid: u32, _group: Option<u32>, shell: u32) -> io::Result<()> {
        self.interrupted.lock_recover().push((pid, shell));
        Ok(())
    }

    fn open_url(&self, url: &str) {
        self.opened.lock_recover().push(url.to_string());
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
fn the_footer_sits_under_the_sidebar_and_shows_memory_refreshed_every_three_seconds(
    cx: &mut TestAppContext,
) {
    let harness = harness(cx);

    harness.update(cx, |window, _| {
        let sidebar = window.find("workspace-sidebar").bounds();
        let footer = window.find("workspace-footer").bounds();
        assert_eq!(footer.size.width, sidebar.size.width);
        assert_eq!(footer.left(), sidebar.left());
        assert_eq!(footer.bottom(), sidebar.bottom());
        assert_eq!(footer.bottom(), px(800.));
        assert!(footer.size.height < px(oxide_ui::theme::BOTTOM_BAR_HEIGHT));
        assert_eq!(window.find("workspace-centre").bounds().bottom(), px(800.));
        assert_eq!(window.find("footer-memory").label(), Some("200 MB"));
    });

    harness.processes.set(&[(std::process::id(), 0, 1536)]);
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();

    harness.update(cx, |window, _| {
        assert_eq!(window.find("footer-memory").label(), Some("1.5 GB"));
    });
}

#[gpui_kit::test]
fn the_footer_items_fit_when_the_sidebar_is_resized_to_minimum_and_hide_with_sidebar(
    cx: &mut TestAppContext,
) {
    let harness = harness(cx);

    for width in [210.0_f32, 160.0] {
        harness.update(cx, |_, cx| {
            let model = harness.shell.read(cx).model().clone();
            model.update(cx, |m, cx| m.set_sidebar_width(Some(width), cx));
        });

        harness.update(cx, |window, _| {
            let footer = window.find("workspace-footer").bounds();
            assert_eq!(footer.size.width, px(width));
            for id in [
                "footer-oxygen",
                "footer-memory",
                "footer-local-servers",
                "footer-ssh-hosts",
            ] {
                let item = window.find(id).bounds();
                assert!(
                    item.left() >= footer.left(),
                    "{id} left {:?} < footer left {:?} at width {width}",
                    item.left(),
                    footer.left()
                );
                assert!(
                    item.right() <= footer.right(),
                    "{id} right {:?} > footer right {:?} at width {width}",
                    item.right(),
                    footer.right()
                );
            }
            assert_eq!(window.find("footer-memory").label(), Some("200 MB"));
        });
    }

    harness.update(cx, |_, cx| {
        let model = harness.shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.toggle_sidebar(cx));
    });
    harness.update(cx, |window, _| {
        assert!(window.try_find("workspace-footer").is_none());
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
        assert_eq!(window.find("footer-memory").label(), Some("1.1 GB"));
        window.click("footer-memory", cx);
    });
    harness.update(cx, |window, cx| {
        let oxide = window.find("footer-memory-oxide");
        let first = window.find(("footer-memory-terminal", 2u32));
        let second = window.find(("footer-memory-terminal", 1u32));
        assert_eq!(oxide.label(), Some("Oxide, 200 MB"));
        assert_eq!(first.label(), Some("Terminal 2, 800 MB"));
        assert_eq!(second.label(), Some("Terminal 1, 100 MB"));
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
fn an_open_memory_breakdown_follows_a_terminals_new_name(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.two_terminals(cx);
    harness.update(cx, |window, cx| window.click("footer-memory", cx));

    harness.update(cx, |_, cx| {
        let model = harness.shell.read(cx).model().clone();
        model.update(cx, |model, cx| model.rename_terminal(2, "Build", cx));
    });

    harness.update(cx, |window, _| {
        let row = window.find(("footer-memory-terminal", 2u32));
        assert_eq!(row.label(), Some("Build, 800 MB"));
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
            window.find("footer-oxygen").focused() == Some(true)
        });
        if focused {
            break;
        }
    }
    assert!(focused, "F6 never reached the Footer");
    cx.simulate_keystrokes(harness.handle, "tab");
    harness.update(cx, |window, _| {
        assert_eq!(window.find("footer-memory").focused(), Some(true));
    });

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

impl FakeProcesses {
    /// Sets the table from (pid, parent, name) and the listening ports from (pid, port).
    fn set_servers(&self, rows: &[(u32, u32, &str)], ports: &[(u32, u16)]) {
        *self.rows.lock_recover() = rows
            .iter()
            .map(|&(pid, parent, name)| ProcessRow {
                pid,
                parent,
                session: None,
                group: None,
                name: name.into(),
                memory: MIB,
            })
            .collect();
        *self.ports.lock_recover() = ports
            .iter()
            .map(|&(pid, port)| ListeningPort { pid, port })
            .collect();
    }

    fn opened(&self) -> Vec<String> {
        std::mem::take(&mut *self.opened.lock_recover())
    }
}

/// Pids no real process has, for the programs of the tables below.
const PYTHON: u32 = u32::MAX - 11;
const SLEEP: u32 = u32::MAX - 12;
const POSTGRES: u32 = u32::MAX - 13;
const LANGUAGE_SERVER: u32 = u32::MAX - 14;

impl Harness {
    /// Two Terminals: a server on 8123 in Terminal 1 and a `sleep` in Terminal 2, a database
    /// started outside Oxide on 5432 and a language server of Oxide's own.
    fn local_servers(&self, cx: &mut TestAppContext) -> [TerminalSummary; 2] {
        let shells = self.two_terminals(cx);
        let own = std::process::id();
        self.processes.set_servers(
            &[
                (own, 0, "oxide"),
                (shells[0].pid, own, "zsh"),
                (shells[1].pid, own, "zsh"),
                (PYTHON, shells[0].pid, "python3"),
                (SLEEP, shells[1].pid, "sleep"),
                (POSTGRES, 1, "postgres"),
                (LANGUAGE_SERVER, own, "rust-analyzer"),
            ],
            &[(PYTHON, 8123), (POSTGRES, 5432), (LANGUAGE_SERVER, 9257)],
        );
        self.refresh(cx);
        shells
    }

    fn refresh(&self, cx: &mut TestAppContext) {
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
    }

    /// Whether the popover is open and, if not, whether its item has the focus again.
    fn popover(&self, cx: &mut TestAppContext) -> (bool, bool) {
        self.update(cx, |window, _| {
            (
                window.try_find("footer-local-servers-list").is_some(),
                window.find("footer-local-servers").focused() == Some(true),
            )
        })
    }

    fn clipboard(&self, cx: &mut TestAppContext) -> Option<String> {
        self.update(cx, |_, cx| {
            cx.read_from_clipboard().and_then(|item| item.text())
        })
    }
}

fn entry(pid: u32, port: u16) -> String {
    format!("footer-local-server-{pid}-{port}")
}

/// Sends the keystrokes one at a time, drawing a frame after each.
fn press(harness: &Harness, cx: &mut TestAppContext, keystrokes: &str) {
    let os = cx.read(|cx| cx.platform_info().os);
    for keystroke in keystrokes.split(' ') {
        let keystroke = gpui_kit::Keystroke::parse_with_os(keystroke, os).expect("parse keystroke");
        cx.update_window(harness.handle, |_, window, cx| {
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
        harness.update(cx, |_, _| {});
    }
}

#[gpui_kit::test]
fn the_local_servers_badge_counts_only_ports_in_oxide_and_is_blank_with_none(
    cx: &mut TestAppContext,
) {
    let harness = harness(cx);
    harness.update(cx, |window, _| {
        let memory = window.find("footer-memory").bounds();
        let servers = window.find("footer-local-servers");
        assert!(memory.right() <= servers.bounds().left());
        assert_eq!(
            servers.label(),
            Some("Local servers: no port listening in Oxide")
        );
    });

    // The database started outside Oxide does not count, shown or not.
    harness.local_servers(cx);
    let one_port = |harness: &Harness, cx: &mut TestAppContext| {
        harness.update(cx, |window, _| {
            assert_eq!(
                window.find("footer-local-servers").label(),
                Some("Local servers: 1 port listening in Oxide")
            );
        });
    };
    one_port(&harness, cx);
    harness.update(cx, |window, cx| window.click("footer-local-servers", cx));
    harness.update(cx, |window, cx| {
        window.click("footer-local-servers-others", cx)
    });
    one_port(&harness, cx);

    harness.processes.set_servers(&[], &[]);
    harness.refresh(cx);
    harness.update(cx, |window, _| {
        assert_eq!(
            window.find("footer-local-servers").label(),
            Some("Local servers: no port listening in Oxide")
        );
    });
}

#[gpui_kit::test]
fn the_local_servers_popover_lists_both_sections_and_runs_their_actions(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.local_servers(cx);
    let python = entry(PYTHON, 8123);
    let sleep = format!("footer-local-server-{SLEEP}");
    let postgres = entry(POSTGRES, 5432);

    // What runs outside Oxide waits behind its switch.
    harness.update(cx, |window, cx| window.click("footer-local-servers", cx));
    harness.update(cx, |window, _| {
        assert!(
            window
                .try_find(SharedString::from(python.clone()))
                .is_some()
        );
        assert!(window.try_find("footer-local-servers-other").is_none());
        assert!(
            window
                .try_find(SharedString::from(postgres.clone()))
                .is_none()
        );
    });
    harness.update(cx, |window, cx| {
        window.click("footer-local-servers-others", cx)
    });
    harness.update(cx, |window, _| {
        let top = |id: String| window.find(SharedString::from(id)).bounds().top();
        let order = [
            top("footer-local-servers-in-oxide".into()),
            top("footer-local-servers-terminal-1".into()),
            top(python.clone()),
            top("footer-local-servers-terminal-2".into()),
            top(sleep.clone()),
            top("footer-local-servers-other".into()),
            top(postgres.clone()),
        ];
        assert!(order.is_sorted(), "{order:?}");
        for (id, label) in [
            (&python, "python3, port 8123"),
            (&sleep, "sleep"),
            (&postgres, "postgres, port 5432"),
        ] {
            assert_eq!(
                window.find(SharedString::from(id.clone())).label(),
                Some(label)
            );
        }
        assert!(
            window
                .try_find(SharedString::from(entry(LANGUAGE_SERVER, 9257)))
                .is_none()
        );
        // No port, nothing to open; outside Oxide, no Terminal to go to.
        let absent = |id: String| window.try_find(SharedString::from(id)).is_none();
        assert!(absent(format!("{sleep}-open")));
        assert!(absent(format!("{sleep}-copy")));
        assert!(absent(format!("{postgres}-terminal")));
    });

    harness.update(cx, |window, cx| {
        window.click(SharedString::from(format!("{postgres}-open")), cx)
    });
    assert_eq!(harness.processes.opened(), ["http://localhost:5432"]);

    harness.update(cx, |window, cx| window.click("footer-local-servers", cx));
    harness.update(cx, |window, cx| {
        window.click(SharedString::from(format!("{python}-copy")), cx)
    });
    assert_eq!(
        harness.clipboard(cx).as_deref(),
        Some("http://localhost:8123")
    );

    harness.update(cx, |window, cx| window.click("footer-local-servers", cx));
    harness.update(cx, |window, cx| {
        window.click(SharedString::from(format!("{sleep}-terminal")), cx)
    });
    assert_eq!(harness.selected(cx), Some(2));
    assert!(!harness.popover(cx).0);
}

#[gpui_kit::test]
fn memory_and_local_servers_share_one_reading_every_three_seconds(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.local_servers(cx);
    let before = harness.processes.reads();

    harness.refresh(cx);

    assert_eq!(harness.processes.reads(), before + 1);
    harness.update(cx, |window, _| {
        assert_eq!(
            window.find("footer-local-servers").label(),
            Some("Local servers: 1 port listening in Oxide")
        );
        assert!(window.find("footer-memory").label().is_some());
    });
}

#[gpui_kit::test]
fn the_choice_to_show_servers_outside_oxide_is_remembered(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.local_servers(cx);
    let postgres = SharedString::from(entry(POSTGRES, 5432));
    harness.update(cx, |window, cx| window.click("footer-local-servers", cx));
    harness.update(cx, |window, cx| {
        window.click("footer-local-servers-others", cx)
    });
    harness.update(cx, |window, _| {
        assert!(window.try_find(postgres.clone()).is_some());
    });

    // The next launch lists them at once.
    cx.update(|cx| init_app(&harness.core, harness.storage.clone(), cx));
    let (next, _) = open_window(cx);
    cx.update_window(next, |_, window, cx| {
        window.render_frame(cx);
        window.click("footer-local-servers", cx);
    })
    .expect("update window");
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    cx.update_window(next, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("footer-local-servers-other").is_some());
        assert!(window.try_find(postgres.clone()).is_some());
    })
    .expect("update window");
}

#[gpui_kit::test]
fn the_local_servers_item_and_its_actions_are_used_with_the_keyboard(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.local_servers(cx);

    // F6 enters the Footer on its first item and Tab moves to the next.
    let mut focused = false;
    for _ in 0..8 {
        press(&harness, cx, "f6");
        focused = harness.update(cx, |window, _| {
            window.find("footer-oxygen").focused() == Some(true)
        });
        if focused {
            break;
        }
    }
    assert!(focused, "F6 never reached the Footer");
    press(&harness, cx, "tab tab");
    assert_eq!(harness.popover(cx), (false, true));

    press(&harness, cx, "enter");
    assert!(harness.popover(cx).0);
    press(&harness, cx, "escape");
    assert_eq!(harness.popover(cx), (false, true));

    // The first action of the first entry: open in browser.
    press(&harness, cx, "space enter");
    assert_eq!(harness.processes.opened(), ["http://localhost:8123"]);
    assert_eq!(harness.popover(cx), (false, true));

    // Right to Copy URL.
    press(&harness, cx, "enter right enter");
    assert_eq!(
        harness.clipboard(cx).as_deref(),
        Some("http://localhost:8123")
    );

    // Down past `sleep` to the switch, up again, and on to `sleep`'s Terminal.
    press(&harness, cx, "enter down down up enter");
    assert_eq!(harness.selected(cx), Some(2));
    assert!(!harness.popover(cx).0);
    assert!(harness.processes.opened().is_empty());
}

#[gpui_kit::test]
fn the_highlighted_entry_stays_highlighted_when_the_list_changes(cx: &mut TestAppContext) {
    let harness = harness(cx);
    let shells = harness.local_servers(cx);
    harness.update(cx, |window, cx| window.click("footer-local-servers", cx));
    // The switch, last, shows the database, which comes just above it.
    press(&harness, cx, "down down enter up");

    // The server in Terminal 1 ends, so every entry after it moves up.
    let own = std::process::id();
    harness.processes.set_servers(
        &[
            (own, 0, "oxide"),
            (shells[1].pid, own, "zsh"),
            (SLEEP, shells[1].pid, "sleep"),
            (POSTGRES, 1, "postgres"),
        ],
        &[(POSTGRES, 5432)],
    );
    harness.refresh(cx);
    press(&harness, cx, "enter");

    assert_eq!(harness.processes.opened(), ["http://localhost:5432"]);
}

#[gpui_kit::test]
fn show_local_servers_in_the_command_palette_opens_the_popover(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.local_servers(cx);
    let palette = if cfg!(target_os = "macos") {
        "cmd-shift-p"
    } else {
        "ctrl-shift-p"
    };

    for hidden in [false, true] {
        if hidden {
            harness.update(cx, |window, cx| window.click("titlebar-open-settings", cx));
            harness.update(cx, |window, cx| {
                window.click("settings-show-footer-switch", cx)
            });
        }
        press(&harness, cx, palette);
        cx.simulate_input(harness.handle, "Show local servers");
        press(&harness, cx, "enter");
        let listed = harness.update(cx, |window, _| {
            window.try_find("footer-local-servers-list").is_some()
        });
        assert!(listed, "hidden footer: {hidden}");
        // A hidden Footer stays hidden: the list comes in a dialog.
        harness.update(cx, |window, _| {
            assert_eq!(window.try_find("workspace-footer").is_none(), hidden);
        });

        // The list has the focus, and Esc hands it back.
        press(&harness, cx, "enter");
        assert_eq!(harness.processes.opened(), ["http://localhost:8123"]);
        press(&harness, cx, palette);
        cx.simulate_input(harness.handle, "Show local servers");
        press(&harness, cx, "enter escape");
        if !hidden {
            assert_eq!(harness.popover(cx), (false, true));
            continue;
        }
        harness.update(cx, |window, _| {
            assert!(window.try_find("footer-local-servers-list").is_none());
        });
        // Nothing is read once the dialog is closed.
        let reads = harness.processes.reads();
        cx.executor().advance_clock(Duration::from_secs(30));
        cx.run_until_parked();
        assert_eq!(harness.processes.reads(), reads, "read while hidden");
        // Go to Terminal from the dialog leaves the focus on the Terminal.
        press(&harness, cx, palette);
        cx.simulate_input(harness.handle, "Show local servers");
        press(&harness, cx, "enter down enter");
        assert_eq!(harness.selected(cx), Some(2));
        harness.update(cx, |window, _| {
            assert!(window.try_find("footer-local-servers-list").is_none());
        });
    }
}

/// The text of the Stop confirmation, or `None` while none is asked.
fn stop_prompt(harness: &Harness, cx: &mut TestAppContext) -> Option<String> {
    harness.update(cx, |window, _| {
        window
            .try_find("footer-local-servers-stop-prompt")
            .and_then(|prompt| prompt.label().map(str::to_string))
    })
}

#[gpui_kit::test]
fn stop_is_confirmed_or_cancelled_with_the_keyboard_and_is_not_offered_outside_oxide(
    cx: &mut TestAppContext,
) {
    let harness = harness(cx);
    let shells = harness.local_servers(cx);
    harness.update(cx, |window, cx| window.click("footer-local-servers", cx));
    harness.update(cx, |window, cx| {
        window.click("footer-local-servers-others", cx)
    });
    harness.update(cx, |window, _| {
        assert!(
            window
                .try_find(SharedString::from(entry(POSTGRES, 5432)))
                .is_some()
        );
        let offered = |id: String| {
            window
                .try_find(SharedString::from(format!("{id}-stop")))
                .is_some()
        };
        assert!(offered(entry(PYTHON, 8123)));
        assert!(offered(format!("footer-local-server-{SLEEP}")));
        assert!(!offered(entry(POSTGRES, 5432)));
    });
    // Stop is the last action of an entry: after open, copy and go to Terminal.
    press(&harness, cx, "right right right enter");

    let prompt = stop_prompt(&harness, cx).expect("a confirmation");
    assert!(prompt.contains("Terminal 1"), "{prompt}");
    assert!(!harness.popover(cx).0);
    assert!(harness.processes.interrupted.lock_recover().is_empty());

    press(&harness, cx, "escape");
    assert_eq!(stop_prompt(&harness, cx), None);
    assert_eq!(harness.popover(cx), (false, true));
    assert!(harness.processes.interrupted.lock_recover().is_empty());

    press(&harness, cx, "space right right right space");
    assert!(stop_prompt(&harness, cx).is_some());
    press(&harness, cx, "tab enter");

    assert_eq!(stop_prompt(&harness, cx), None);
    assert_eq!(
        *harness.processes.interrupted.lock_recover(),
        [(PYTHON, shells[0].pid)]
    );
    assert_eq!(harness.popover(cx), (false, true));
}

#[gpui_kit::test]
fn a_program_that_ended_before_the_confirmation_is_not_signalled(cx: &mut TestAppContext) {
    let harness = harness(cx);
    let shells = harness.local_servers(cx);
    harness.update(cx, |window, cx| window.click("footer-local-servers", cx));
    press(&harness, cx, "right right right enter");
    assert!(stop_prompt(&harness, cx).is_some());

    let own = std::process::id();
    harness
        .processes
        .set_servers(&[(own, 0, "oxide"), (shells[0].pid, own, "zsh")], &[]);
    press(&harness, cx, "enter");

    assert!(harness.processes.interrupted.lock_recover().is_empty());
}

#[gpui_kit::test]
fn a_shell_listed_because_it_listens_has_no_stop(cx: &mut TestAppContext) {
    let harness = harness(cx);
    let shells = harness.local_servers(cx);
    let own = std::process::id();
    harness.processes.set_servers(
        &[(own, 0, "oxide"), (shells[0].pid, own, "zsh")],
        &[(shells[0].pid, 8000)],
    );
    harness.refresh(cx);
    harness.update(cx, |window, cx| window.click("footer-local-servers", cx));

    harness.update(cx, |window, _| {
        let id = entry(shells[0].pid, 8000);
        assert!(window.try_find(SharedString::from(id.clone())).is_some());
        assert!(
            window
                .try_find(SharedString::from(format!("{id}-stop")))
                .is_none()
        );
    });
}

#[gpui_kit::test]
fn stop_is_reached_from_the_list_of_a_hidden_footer(cx: &mut TestAppContext) {
    let harness = harness(cx);
    let shells = harness.local_servers(cx);
    harness.update(cx, |window, cx| window.click("titlebar-open-settings", cx));
    harness.update(cx, |window, cx| {
        window.click("settings-show-footer-switch", cx)
    });
    let palette = if cfg!(target_os = "macos") {
        "cmd-shift-p"
    } else {
        "ctrl-shift-p"
    };
    press(&harness, cx, palette);
    cx.simulate_input(harness.handle, "Show local servers");
    press(&harness, cx, "enter right right right enter");

    assert!(stop_prompt(&harness, cx).is_some());
    assert!(harness.processes.interrupted.lock_recover().is_empty());
    press(&harness, cx, "tab enter");

    assert_eq!(
        *harness.processes.interrupted.lock_recover(),
        [(PYTHON, shells[0].pid)]
    );
}
