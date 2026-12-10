//! The Terminals view from the keyboard and the pointer: reaching its rows and Project groups,
//! renaming a Terminal in place, its row and group buttons, and closing a group's Terminals.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::sync::Arc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, TestAppContext, WindowBounds, WindowOptions,
    px, size,
};
use oxide_app_lib::init_app;
use oxide_app_lib::storage::UiStorage;
use oxide_app_lib::workspace::model::TerminalTab;
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_core::Core;

/// A 1280×800 window on a fresh Core, with no shell started.
fn open_window(
    cx: &mut TestAppContext,
    core: &Arc<Core>,
) -> (AnyWindowHandle, Entity<WorkspaceShell>) {
    use std::future::Future as _;
    cx.update(|cx| init_app(core, UiStorage::in_memory(), cx));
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
    let (handle, shell) = match task
        .as_mut()
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
    {
        std::task::Poll::Ready(res) => res.expect("open test window"),
        std::task::Poll::Pending => panic!("open_window task did not finish"),
    };
    // Focus moves only report a blur in the window in front.
    cx.update_window(handle, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    (handle, shell)
}

fn tab(shell: &Entity<WorkspaceShell>, tab_id: u32, cx: &gpui_kit::App) -> TerminalTab {
    shell
        .read(cx)
        .model()
        .read(cx)
        .tabs
        .iter()
        .find(|t| t.id == tab_id)
        .expect("terminal tab")
        .clone()
}

#[gpui_kit::test]
fn clicking_elsewhere_during_a_rename_keeps_the_typed_name(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let (handle, shell) = open_window(cx, &core);

    let tab_id = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let tab_id = shell.read(cx).model().read(cx).tabs[0].id;
            window.double_click(("sidebar-terminal", tab_id), cx);
            tab_id
        })
        .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("terminal-rename-input").is_some());
        window.input("buildwatch", cx);
        // Somewhere else that takes focus: the Files view.
        window.click("files-view", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("terminal-rename-input").is_none(),
            "the field closes once it loses focus"
        );
        let tab = tab(&shell, tab_id, cx);
        assert_eq!(tab.name, "buildwatch", "the typed name is kept");
        assert!(tab.custom_name);
    })
    .unwrap();
}

/// A window with a Project `demo` holding one Terminal.
fn open_with_project(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    AnyWindowHandle,
    Entity<WorkspaceShell>,
    u32,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = temp.path().join("demo");
    std::fs::create_dir_all(&repo).unwrap();
    let core = Arc::new(Core::open(temp.path().join("oxide")).expect("open core"));
    let project = core
        .add_project(repo.to_str().unwrap())
        .expect("add project");
    let (handle, shell) = open_window(cx, &core);
    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.load_projects(cx);
            m.open_terminal(Some(project.id), cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    (temp, handle, shell, project.id)
}

#[gpui_kit::test]
fn row_close_and_group_new_are_named_24_px_targets_without_hover(cx: &mut TestAppContext) {
    let (_temp, handle, shell, project_id) = open_with_project(cx);

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tab = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.project_id == Some(project_id))
            .expect("project terminal")
            .clone();

        let close = window.find(("sidebar-close-terminal", tab.id));
        assert!(
            close.visible(),
            "the row's close button shows without hover"
        );
        assert!(close.bounds().size.width >= px(24.) && close.bounds().size.height >= px(24.));
        assert_eq!(
            close.label(),
            Some(format!("Close terminal \"{}\"", tab.name).as_str())
        );

        let new = window.find(("group-new", project_id));
        assert!(
            new.visible(),
            "the group's new terminal button shows without hover"
        );
        assert!(new.bounds().size.width >= px(24.) && new.bounds().size.height >= px(24.));
        assert_eq!(new.label(), Some("New terminal in demo"));
    })
    .unwrap();
}

/// Starts a bash Terminal in Core and waits for its prompt.
fn start_shell(core: &Core) -> u32 {
    let terminal = core.start_block_terminal(None).expect("start terminal");
    let places = core
        .subscribe_terminal_place(terminal.id)
        .expect("subscribe place");
    places
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("shell ready");
    terminal.id
}

#[gpui_kit::test]
fn close_all_terminals_asks_only_when_a_command_runs(cx: &mut TestAppContext) {
    // PowerShell's sleep is a cmdlet, not a program the platform layer can see.
    if cfg!(windows) {
        return;
    }
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("user");
    let busy_repo = temp.path().join("busy");
    let idle_repo = temp.path().join("idle");
    for dir in [&home, &busy_repo, &idle_repo] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let core =
        Arc::new(Core::open_with_user_home(temp.path().join("oxide"), &home).expect("open core"));
    core.set_terminal_settings(oxide_core::TerminalSettings {
        shell: oxide_core::ShellKind::Bash,
        load_user_config: false,
    })
    .unwrap();
    let busy = core.add_project(busy_repo.to_str().unwrap()).unwrap();
    let idle = core.add_project(idle_repo.to_str().unwrap()).unwrap();
    let shells: Vec<u32> = (0..4).map(|_| start_shell(&core)).collect();
    core.run_terminal_block(shells[0], "sleep 60", "sleeper")
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !core
        .terminal_running_programs(&[shells[0]])
        .iter()
        .any(|p| p == "sleep")
    {
        assert!(std::time::Instant::now() < deadline, "sleep never started");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    let (handle, shell) = open_window(cx, &core);
    let model = cx
        .update_window(handle, |_, _, cx| shell.read(cx).model().clone())
        .unwrap();
    cx.update(|cx| {
        model.update(cx, |m, cx| {
            m.load_projects(cx);
            for (project, shell_ids) in [(busy.id, &shells[0..2]), (idle.id, &shells[2..4])] {
                for shell_id in shell_ids {
                    m.open_terminal(Some(project), cx);
                    let tab_id = m.tabs.last().unwrap().id;
                    m.set_terminal_shell_id(tab_id, *shell_id, cx);
                }
            }
        });
    });
    let count_in = |project: u32, cx: &mut TestAppContext| {
        cx.update(|cx| {
            model
                .read(cx)
                .tabs
                .iter()
                .filter(|t| t.project_id == Some(project))
                .count()
        })
    };

    // Idle shells only: they close at once.
    cx.update_window(handle, |_, window, cx| {
        model.update(cx, |m, cx| {
            m.request_close_project_terminals(idle.id, window, cx)
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt(), "nothing runs, so nothing to ask");
    assert_eq!(count_in(idle.id, cx), 0);

    // One of the two runs `sleep`: the question says how many run a command.
    cx.update_window(handle, |_, window, cx| {
        model.update(cx, |m, cx| {
            m.request_close_project_terminals(busy.id, window, cx)
        });
    })
    .unwrap();
    cx.run_until_parked();
    let (message, detail) = cx.pending_prompt().expect("asks before closing");
    assert_eq!(message, "Close 2 terminals?");
    assert!(
        detail.starts_with("1 of 2 terminals is running a command: sleep."),
        "{detail}"
    );
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(count_in(busy.id, cx), 2, "Cancel keeps them");

    cx.update_window(handle, |_, window, cx| {
        model.update(cx, |m, cx| {
            m.request_close_project_terminals(busy.id, window, cx)
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("Close");
    cx.run_until_parked();
    assert_eq!(count_in(busy.id, cx), 0, "Close closes both");
}

#[gpui_kit::test]
fn the_terminals_view_is_reached_and_used_from_the_keyboard(cx: &mut TestAppContext) {
    let (_temp, handle, shell, project_id) = open_with_project(cx);
    let model = cx
        .update_window(handle, |_, _, cx| shell.read(cx).model().clone())
        .unwrap();
    cx.update(|cx| model.update(cx, |m, cx| m.open_terminal(Some(project_id), cx)));
    cx.run_until_parked();
    // The projectless Terminal the window opened with, then the Project group and its two.
    let (first, a, b) = cx.update(|cx| {
        let tabs = &model.read(cx).tabs;
        let in_project: Vec<u32> = tabs
            .iter()
            .filter(|t| t.project_id == Some(project_id))
            .map(|t| t.id)
            .collect();
        let first = tabs.iter().find(|t| t.project_id.is_none()).unwrap().id;
        (first, in_project[0], in_project[1])
    });
    let group = ("sidebar-group", project_id);
    let row = |id: u32| ("sidebar-terminal", id);
    let focused = |window: &gpui_kit::Window, id: (&'static str, u32)| {
        window.find(id).focused() == Some(true)
    };

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell.read(cx).active_terminal_view(cx).unwrap();
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "starts in the Terminal"
        );

        // From the Terminal, the shortcut lands on the selected row.
        window.press("secondary-shift-j", cx);
        assert!(focused(window, row(b)), "the selected row takes focus");

        // The arrows walk rows and group headers in the order they are shown.
        window.press("up", cx);
        assert!(focused(window, row(a)));
        window.press("up", cx);
        assert!(focused(window, group), "the group header is reached");
        window.press("up", cx);
        assert!(focused(window, row(first)));
        window.press("up", cx);
        assert!(focused(window, row(first)), "the walk stops at the top");

        // Tab reaches every header and row after it.
        let mut reached = Vec::new();
        for _ in 0..8 {
            window.press("tab", cx);
            for id in [group, row(a), row(b)] {
                if focused(window, id) && !reached.contains(&id) {
                    reached.push(id);
                }
            }
        }
        assert_eq!(reached, vec![group, row(a), row(b)]);

        // Enter on a group header folds it, and again unfolds it.
        window.press("secondary-shift-j", cx);
        window.press("up", cx);
        window.press("up", cx);
        assert!(focused(window, group));
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert!(model.read(cx).folded_projects.contains(&project_id)));

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        // Enter on a row selects its Terminal and gives it the keyboard.
        window.press("down", cx);
        assert!(focused(window, row(a)));
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!model.read(cx).folded_projects.contains(&project_id));
        assert_eq!(model.read(cx).selected_tab_id, Some(a));
        let tv = shell.read(cx).active_terminal_view(cx).unwrap();
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "back in the Terminal"
        );
    })
    .unwrap();
}
