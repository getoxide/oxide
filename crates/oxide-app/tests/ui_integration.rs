#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::sync::Arc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, TestAppContext, WindowBounds, WindowOptions, px, size};
use oxide_app_lib::init_app;
use oxide_app_lib::storage::UiStorage;
use oxide_app_lib::theme::{OxideTheme, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT};
use oxide_app_lib::workspace::model::RightTool;
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_core::Core;

#[gpui_kit::test]
fn workspace_shell_vertical_slice_flows(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    let (handle, shell) = cx.update(|cx| {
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
            |window, cx| cx.new(|cx| WorkspaceShell::new(window, cx)),
        )
        .expect("open test window")
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        assert!(window.try_find("workspace-sidebar").is_some());
        assert!(window.try_find("workspace-centre").is_some());
        assert!(window.try_find("workspace-tools-dock").is_none());

        // Toggle right dock open and switch to Pull request surface.
        window.click("titlebar-toggle-dock", cx);
        assert!(window.try_find("workspace-tools-dock").is_some());
        window.click("dock-tab-prs", cx);
        assert_eq!(
            shell.read(cx).model().read(cx).active_tool,
            RightTool::PullRequests
        );

        // Collapse and restore sidebar.
        window.click("sidebar-collapse", cx);
        assert!(window.try_find("workspace-sidebar").is_none());
        window.click("titlebar-show-sidebar", cx);
        assert!(window.try_find("workspace-sidebar").is_some());

        // Open Settings and toggle Oxide Light <-> Oxide Dark.
        window.click("sidebar-settings", cx);
        assert!(window.try_find("workspace-settings-centre").is_some());
        window.click("theme-oxide-light", cx);
        assert_eq!(
            OxideTheme::read(cx).appearance.theme_name,
            THEME_OXIDE_LIGHT
        );
        window.click("theme-oxide-dark", cx);
        assert_eq!(OxideTheme::read(cx).appearance.theme_name, THEME_OXIDE_DARK);
        window.click("settings-close", cx);
        assert!(window.try_find("workspace-centre").is_some());

        // Create a second terminal and close it.
        window.click("sidebar-new-terminal", cx);
        assert_eq!(shell.read(cx).model().read(cx).tabs.len(), 2);
        window.click(("sidebar-close-terminal", 2u32), cx);
        assert_eq!(shell.read(cx).model().read(cx).tabs.len(), 1);
    })
    .unwrap();
}
