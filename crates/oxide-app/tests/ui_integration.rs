#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::IconName;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, IntoElement, MouseButton, ParentElement as _, Render,
    Styled as _, TestAppContext, Window, WindowBounds, WindowOptions, div, px, size,
};
use oxide_app_lib::editor::workbench::CodeWorkbenchView;
use oxide_app_lib::shared::menu::context_menu_item;
use oxide_app_lib::shortcuts::{ShortcutActionId, ShortcutsGlobal};
use oxide_app_lib::storage::UiStorage;
use oxide_app_lib::theme::{OxideTheme, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT};
use oxide_app_lib::workspace::model::RightTool;
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_app_lib::{init_app, schedule_startup_check};
use oxide_core::Core;

#[gpui_kit::test]
fn workspace_shell_vertical_slice_flows(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    let mut shell_slot: Option<Entity<WorkspaceShell>> = None;
    let (handle, _) = cx.update(|cx| {
        init_app(&core, storage, cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1280.), px(800.)),
                ))),
                ..Default::default()
            },
            cx,
            |window, cx| {
                let shell = cx.new(|cx| WorkspaceShell::new_without_pty(window, cx));
                shell_slot = Some(shell.clone());
                shell
            },
        )
        .expect("open test window")
    });
    let shell = shell_slot.expect("shell created");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        assert!(window.try_find("workspace-sidebar").is_some());
        assert!(window.try_find("workspace-centre").is_some());
        assert!(window.try_find("workspace-tools-dock").is_none());
        // Code split must stay closed when no files are open.
        assert!(window.try_find("code-workbench").is_none());

        // Sidebar and tools dock width persistence + reset.
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.set_sidebar_width(Some(280.4), cx);
            assert_eq!(m.sidebar_width, Some(280.0));
            m.set_sidebar_width(None, cx);
            assert_eq!(m.sidebar_width, None);

            m.set_tools_width(Some(420.6), cx);
            assert_eq!(m.tools_width, Some(421.0));
            m.set_tools_width(None, cx);
            assert_eq!(m.tools_width, None);
        });

        // Toggle right dock open, verify IssuesSurface & PullRequestsSurface mount.
        window.click("titlebar-toggle-dock", cx);
        assert!(window.try_find("workspace-tools-dock").is_some());
        assert!(window.try_find("issues-surface").is_some());
        window.click("dock-tab-prs", cx);
        assert!(window.try_find("prs-surface").is_some());
        assert_eq!(
            shell.read(cx).model().read(cx).active_tool,
            RightTool::PullRequests
        );

        // Collapse and restore sidebar.
        // The titlebar has no hide button any more (only the shortcut hides the sidebar), so toggle the model.
        let toggle_model = shell.read(cx).model().clone();
        toggle_model.update(cx, |m, cx| m.toggle_sidebar(cx));
        window.render_frame(cx);
        assert!(window.try_find("workspace-sidebar").is_none());
        window.click("titlebar-show-sidebar", cx);
        assert!(window.try_find("workspace-sidebar").is_some());

        // The sidebar shows the Terminals and the Files view together, split by a divider whose
        // share is clamped and resets to half.
        assert!(window.try_find("sidebar-terminals").is_some());
        assert!(window.try_find("sidebar-files").is_some());
        assert!(window.try_find("files-view").is_some());
        assert!(window.try_find("sidebar-files-resize-handle").is_some());
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            assert_eq!(m.files_fraction(), 0.5);
            m.set_files_fraction(Some(0.99), cx);
            assert_eq!(m.files_fraction(), 0.85);
            m.set_files_fraction(Some(0.3), cx);
            assert_eq!(m.files_fraction(), 0.3);
            m.set_files_fraction(None, cx);
            assert_eq!(m.files_fraction(), 0.5);
        });
        window.render_frame(cx);

        // Settings opens from the app menu (Oxide > Settings…), not from a sidebar button.
        assert!(window.try_find("sidebar-settings").is_none());
        // Open Settings, verify sections & restore-session toggle, and toggle Oxide Light <-> Dark.
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.toggle_settings(cx));
        window.render_frame(cx);
        assert!(window.try_find("workspace-settings-centre").is_some());
        assert!(window.try_find("settings-view").is_some());
        window.click("theme-oxide-light", cx);
        assert_eq!(
            OxideTheme::read(cx).appearance.theme_name,
            THEME_OXIDE_LIGHT
        );
        window.click("theme-oxide-dark", cx);
        assert_eq!(OxideTheme::read(cx).appearance.theme_name, THEME_OXIDE_DARK);
        window.click("appearance-restore-defaults", cx);
        assert_eq!(OxideTheme::read(cx).appearance.theme_name, THEME_OXIDE_DARK);
        assert!(
            !cx.global::<ShortcutsGlobal>()
                .binding(ShortcutActionId::SaveFile)
                .is_empty()
        );

        window.click("settings-tab-code", cx);
        window.click("settings-tab-session", cx);
        window.click("settings-restore-session", cx);
        window.click("settings-restore-session", cx);
        window.click("settings-tab-shortcuts", cx);
        window.click("settings-tab-updates", cx);

        window.click("settings-close", cx);
        assert!(window.try_find("workspace-centre").is_some());

        // Open NewTerminalPicker, select Home, and close the created terminal.
        window.click("sidebar-new-terminal", cx);
        assert!(window.try_find("new-terminal-picker").is_some());
        window.click("picker-row-home", cx);
        assert_eq!(shell.read(cx).model().read(cx).tabs.len(), 2);
        window.click(("sidebar-close-terminal", 2u32), cx);
        assert_eq!(shell.read(cx).model().read(cx).tabs.len(), 1);
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_open_edit_and_save_file(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let file_path = repo_dir.join("hello.txt");
    std::fs::write(&file_path, "initial content\n").expect("write initial file");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    let storage = UiStorage::in_memory();
    let mut workbench_slot: Option<Entity<CodeWorkbenchView>> = None;
    let (handle, _) = cx.update(|cx| {
        init_app(&core, storage, cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1000.), px(700.)),
                ))),
                ..Default::default()
            },
            cx,
            |_, cx| {
                let wb = cx.new(|cx| {
                    CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
                });
                workbench_slot = Some(wb.clone());
                wb
            },
        )
        .expect("open workbench window")
    });
    let wb = workbench_slot.expect("workbench created");

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("hello.txt".to_string(), true, window, cx);
        });
    })
    .unwrap();

    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor_state = wb
            .read(cx)
            .active_editor_state()
            .expect("active editor state")
            .clone();
        assert_eq!(
            editor_state.read(cx).value().to_string(),
            "initial content\n"
        );
        assert!(!wb.read(cx).is_active_dirty());

        editor_state.update(cx, |state, cx| {
            state.replace_all("updated content\n", window, cx);
        });
    })
    .unwrap();

    cx.run_until_parked();

    cx.update_window(handle, |_, _, cx| {
        assert!(wb.read(cx).is_active_dirty());

        wb.update(cx, |view, cx| {
            view.save_active(cx);
        });
    })
    .unwrap();

    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!wb.read(cx).is_active_dirty());
    })
    .unwrap();

    let on_disk = std::fs::read_to_string(&file_path).expect("read saved file");
    assert_eq!(on_disk, "updated content\n");
}

#[gpui_kit::test]
fn context_menu_item_renders_and_dispatches_click(cx: &mut TestAppContext) {
    use std::cell::Cell;

    struct MenuHost {
        menu: Entity<PopupMenu>,
    }

    impl Render for MenuHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().flex().items_start().child(self.menu.clone())
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    let clicked = Rc::new(Cell::new(0usize));
    let clicked_cb = Rc::clone(&clicked);

    let (handle, _) = cx.update(|cx| {
        init_app(&core, storage, cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(400.), px(300.)),
                ))),
                ..Default::default()
            },
            cx,
            |window, cx| {
                let menu = PopupMenu::build(window, cx, |menu, _, _| {
                    menu.item(context_menu_item(
                        "ctx-test-rename",
                        "Rename",
                        None,
                        true,
                        move |_, _, _| {
                            clicked_cb.set(clicked_cb.get() + 1);
                        },
                    ))
                    .item(context_menu_item(
                        "ctx-test-new",
                        "New terminal here",
                        Some(IconName::Plus),
                        true,
                        |_, _, _| {},
                    ))
                });
                cx.new(|_| MenuHost { menu })
            },
        )
        .expect("open menu host window")
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let item_bounds = window
            .try_find("ctx-test-rename")
            .expect("context menu item rendered")
            .bounds();
        let other_bounds = window
            .try_find("ctx-test-new")
            .expect("second context menu item rendered")
            .bounds();
        assert_eq!(item_bounds.size.width, other_bounds.size.width);
        let center = item_bounds.center();
        window.pointer_down(center, MouseButton::Left, cx);
        window.pointer_up(center, MouseButton::Left, cx);
    })
    .unwrap();

    cx.run_until_parked();
    assert_eq!(clicked.get(), 1);
}

#[gpui_kit::test]
fn startup_check_runs_on_ready_and_leaves_normal_mode_alone(cx: &mut TestAppContext) {
    use std::cell::Cell;

    let normal_called = Rc::new(Cell::new(false));
    let normal_flag = Rc::clone(&normal_called);
    cx.update(|cx| {
        schedule_startup_check(false, cx, move || normal_flag.set(true));
    });
    cx.run_until_parked();
    assert!(!normal_called.get(), "disabled startup check must not run");

    let ready_called = Rc::new(Cell::new(false));
    let ready_flag = Rc::clone(&ready_called);

    cx.update(|cx| {
        schedule_startup_check(true, cx, move || ready_flag.set(true));
    });
    cx.run_until_parked();
    assert!(ready_called.get(), "enabled startup check must print ready");
}
