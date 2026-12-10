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
