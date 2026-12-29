#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "integration tests: a failed unwrap or panic is a test failure; fixtures start their own repositories"
)]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{ActiveTheme as _, IconName};
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, Focusable as _, IntoElement, MouseButton,
    ParentElement as _, Render, Styled as _, TestAppContext, Window, WindowBounds, WindowOptions,
    div, point, px, size,
};
use oxide_app_lib::workspace::model::{RightTool, WorkspaceModel};
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_app_lib::workspace::split_layout::Half;
use oxide_app_lib::{init_app, schedule_startup_check};
use oxide_code::test_support::{
    write_code_action_fixture_lsp, write_diagnostics_fixture_lsp, write_intelligence_fixture_lsp,
    write_nav_fixture_lsp, write_rename_format_fixture_lsp, write_sync_fixture_lsp,
};
use oxide_code_ui::preview::FileViewMode;
use oxide_code_ui::workbench::CodeWorkbenchView;
use oxide_core::Core;
use oxide_terminal_ui::session_view::PullRequestSighting;
use oxide_terminal_ui::status::TerminalStatus;
use oxide_terminal_ui::tab::RunningProgram;
use oxide_ui::shortcuts::{SHORTCUT_SPECS, ShortcutActionId, ShortcutCategory, ShortcutsGlobal};
use oxide_ui::storage::UiStorage;
use oxide_ui::test_support::{mod_dot_keystroke, wait_until};
use oxide_ui::theme::{OxideTheme, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT};
use oxide_ui::widgets::menu::context_menu_item;

fn open_test_window<V: Render + 'static>(
    cx: &mut TestAppContext,
    width: f32,
    height: f32,
    build: impl FnOnce(&mut Window, &mut gpui_kit::App) -> Entity<V> + 'static,
) -> (gpui_kit::AnyWindowHandle, Entity<V>) {
    use std::future::Future as _;
    let task = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(width), px(height)),
                ))),
                ..Default::default()
            },
            cx,
            build,
        )
    });
    cx.run_until_parked();
    let mut task = std::pin::pin!(task);
    match task
        .as_mut()
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
    {
        std::task::Poll::Ready(res) => res.expect("open test window"),
        std::task::Poll::Pending => panic!("open_window task did not finish"),
    }
}

#[gpui_kit::test]
fn workspace_shell_vertical_slice_flows(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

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
            shell.read(cx).model().read(cx).active_tool(),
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

        // Settings opens from the titlebar settings button (and app menu), not from a sidebar button.
        assert!(window.try_find("sidebar-settings").is_none());
        // Open Settings via the titlebar button, verify sections & restore-session toggle, and toggle Oxide Light <-> Dark.
        window.click("titlebar-open-settings", cx);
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
        // The close button has no width until the pointer is over its row.
        window.hover(("sidebar-terminal", 2u32), cx);
        window.click(("sidebar-close-terminal", 2u32), cx);
        assert_eq!(shell.read(cx).model().read(cx).tabs.len(), 1);
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_shell_markdown_split_resizes_and_collapses_on_restore(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-split");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("README.md"), "# Resizable preview\n").expect("write README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    shell.update(window, |shell, cx| {
        shell.model().update(cx, |model, cx| {
            model.open_terminal(Some(project.id), cx);
        });
    });
    window.run_until_parked();
    let (code, model) = window.read_entity(&shell, |shell, _| {
        (
            shell
                .code_view_for_project(project.id)
                .expect("code view")
                .clone(),
            shell.model().clone(),
        )
    });
    window.update(|window, cx| {
        code.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    });
    window.run_until_parked();

    window.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("split-view-mode").is_none());
        assert!(window.try_find("workspace-terminal-half").is_some());
        assert!(window.try_find("workspace-code-half").is_some());
        model.update(cx, |model, cx| {
            model.toggle_maximize_half(Half::Code, cx);
        });
    });
    window.run_until_parked();

    window.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("code-breadcrumb-bar").is_none());
        assert!(window.try_find("split-view-mode").is_some());
        window.click("split-view-mode", cx);
        assert_eq!(code.read(cx).active_view_mode(), Some(FileViewMode::Split));
        assert!(window.try_find("code-breadcrumb-bar").is_none());
        assert!(window.try_find("markdown-split").is_some());
        assert!(window.try_find("code-editor-view").is_some());
        assert!(window.try_find("markdown-preview").is_some());
        assert!(window.try_find("workspace-terminal-half").is_none());
        assert!(window.try_find("workspace-code-half").is_some());
        // The only two visible centre columns are the same file's Code and Preview.
        assert!(window.try_find("code-editor-view").is_some());
        assert!(window.try_find("markdown-preview").is_some());

        let code_bounds = window.find("markdown-code-pane").bounds();
        let editor_bounds = window.find("code-editor-view").bounds();
        assert!(
            editor_bounds.size.height >= code_bounds.size.height - px(4.)
                && editor_bounds.size.height > px(200.),
            "split editor height {:?} must fill pane height {:?}",
            editor_bounds.size.height,
            code_bounds.size.height
        );
        let preview_bounds = window.find("markdown-preview-pane").bounds();
        assert!((code_bounds.size.width - preview_bounds.size.width).abs() < px(2.));
        let start = code_bounds.right();
        let y = code_bounds.center().y;
        window.pointer_down(point(start, y), MouseButton::Left, cx);
        window.pointer_move(point(start + px(80.), y), Some(MouseButton::Left), cx);
        window.pointer_up(point(start + px(80.), y), MouseButton::Left, cx);
        let resized_code = window.find("markdown-code-pane").bounds();
        assert!(resized_code.size.width > code_bounds.size.width + px(40.));

        let handle_pt = point(resized_code.right(), resized_code.center().y);
        for click_count in [1usize, 2usize] {
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                    button: MouseButton::Left,
                    position: handle_pt,
                    modifiers: gpui_kit::Modifiers::none(),
                    click_count,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                    button: MouseButton::Left,
                    position: handle_pt,
                    modifiers: gpui_kit::Modifiers::none(),
                    click_count,
                }),
                cx,
            );
        }
        window.render_frame(cx);
        let reset_code = window.find("markdown-code-pane").bounds();
        let reset_preview = window.find("markdown-preview-pane").bounds();
        assert!(
            (reset_code.size.width - reset_preview.size.width).abs() < px(2.),
            "expected double-click on split handle to reset 50/50: code={:?}, preview={:?}",
            reset_code.size.width,
            reset_preview.size.width
        );

        model.update(cx, |model, cx| {
            model.toggle_maximize_half(Half::Code, cx);
        });
    });
    window.run_until_parked();

    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            code.read(cx).active_view_mode(),
            Some(FileViewMode::Preview)
        );
        assert!(window.try_find("markdown-split").is_none());
        assert!(window.try_find("code-editor-view").is_none());
        assert!(window.try_find("workspace-terminal-half").is_some());
        assert!(window.try_find("workspace-code-half").is_some());

        model.update(cx, |model, cx| {
            model.toggle_maximize_half(Half::Code, cx);
        });
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(code.read(cx).active_view_mode(), Some(FileViewMode::Split));
    });
}

#[gpui_kit::test]
fn workspace_shell_markdown_external_link_uses_confirmation_flow(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-external-shell");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("README.md"),
        "[External](https://example.com/docs)\n",
    )
    .expect("write README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            shell.model().update(cx, |model, cx| {
                model.open_terminal(Some(project.id), cx);
            });
        });
    });
    cx.run_until_parked();
    let code = cx.update(|cx| {
        shell
            .read(cx)
            .code_view_for_project(project.id)
            .expect("code view")
            .clone()
    });
    cx.update_window(handle, |_, window, cx| {
        code.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        let link = texts
            .iter()
            .find(|text| text.text() == "External")
            .expect("painted WorkspaceShell external link");
        let point = point(link.bounds().left() + px(4.), link.bounds().center().y);
        window.pointer_down(point, MouseButton::Left, cx);
        window.pointer_up(point, MouseButton::Left, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        assert!(window.has_active_dialog(cx));
    })
    .unwrap();
}

#[gpui_kit::test]
fn markdown_preview_shortcuts_respect_terminal_priority(cx: &mut TestAppContext) {
    for (id, label) in [
        (ShortcutActionId::TogglePreview, "Toggle preview"),
        (ShortcutActionId::ToggleSplitPreview, "Toggle split preview"),
    ] {
        let spec = SHORTCUT_SPECS
            .iter()
            .find(|spec| spec.id == id)
            .expect("preview shortcut spec");
        assert_eq!(spec.category, ShortcutCategory::Code);
        assert_eq!(spec.label, label);
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-terminal-priority");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("README.md"), "# Terminal priority\n").expect("write README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |shell, cx| {
        shell.model().update(cx, |model, cx| {
            model.open_terminal(Some(project.id), cx);
            model.selected_tab_id.expect("selected Terminal")
        })
    });
    window.run_until_parked();
    let code = window.read_entity(&shell, |shell, _| {
        shell
            .code_view_for_project(project.id)
            .expect("code view")
            .clone()
    });
    window.update(|window, cx| {
        code.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        window.click(("terminal-session", tab_id), cx);
    });
    window.run_until_parked();
    window.simulate_keystrokes("shift-secondary-v");
    window.simulate_keystrokes("alt-secondary-v");
    window.run_until_parked();
    window.read_entity(&code, |view, _| {
        assert_eq!(view.active_view_mode(), Some(FileViewMode::Preview));
    });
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

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, _) = open_test_window(cx, 400., 300., |window, cx| {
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

#[gpui_kit::test]
fn github_issues_and_prs_loading_stale_flash_and_scroll_reset(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, ScrollEvent, point};
    use std::path::Path;

    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let gh_fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide-core/fixtures/gh");
    for launcher in ["gh", "gh.cmd"] {
        std::fs::copy(gh_fixtures.join(launcher), bin_dir.join(launcher))
            .expect("copy fake gh launcher");
    }

    let barrier_issue_2 = bin_dir.join("barrier_issue_2");
    std::fs::write(&barrier_issue_2, "hold").expect("write barrier");

    let fake_gh_py = r#"#!/usr/bin/env python3
import json
import os
import sys
import time

here = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]

long_body = "\n\n".join(
    f"Paragraph {i}: detailed issue description line for scroll testing."
    for i in range(1, 35)
)

issues = [
    {
        "number": 1,
        "title": "First long issue",
        "body": long_body,
        "state": "OPEN",
        "stateReason": "",
        "author": {"login": "alice"},
        "url": "https://github.com/fake/repo/issues/1",
        "createdAt": "2026-01-01T00:00:00Z",
        "comments": [{"id": "c1"}],
        "assignees": [{"login": "alice"}],
        "labels": [{"name": "bug", "color": "d73a4a"}],
    },
    {
        "number": 2,
        "title": "Second uncached issue",
        "body": "Second issue body loaded after barrier.",
        "state": "OPEN",
        "stateReason": "",
        "author": {"login": "bob"},
        "url": "https://github.com/fake/repo/issues/2",
        "createdAt": "2026-01-02T00:00:00Z",
        "comments": [],
        "assignees": [],
        "labels": [{"name": "ux", "color": "0e8a16"}],
    },
]

prs = [
    {
        "number": 10,
        "title": "First PR",
        "body": long_body,
        "url": "https://github.com/fake/repo/pull/10",
        "state": "OPEN",
        "isDraft": False,
        "baseRefName": "main",
        "headRefName": "feat/first",
        "author": {"login": "alice"},
        "createdAt": "2026-01-01T00:00:00Z",
        "additions": 10,
        "deletions": 2,
        "changedFiles": 1,
        "mergeStateStatus": "CLEAN",
        "reviewDecision": None,
        "statusCheckRollup": [],
        "reviews": [],
        "reviewRequests": [],
        "assignees": [],
        "labels": [],
        "comments": [],
    },
    {
        "number": 11,
        "title": "Second uncached PR",
        "body": "Second PR body.",
        "url": "https://github.com/fake/repo/pull/11",
        "state": "OPEN",
        "isDraft": True,
        "baseRefName": "main",
        "headRefName": "feat/second",
        "author": {"login": "bob"},
        "createdAt": "2026-01-02T00:00:00Z",
        "additions": 4,
        "deletions": 1,
        "changedFiles": 1,
        "mergeStateStatus": "CLEAN",
        "reviewDecision": None,
        "statusCheckRollup": [],
        "reviews": [],
        "reviewRequests": [],
        "assignees": [],
        "labels": [],
        "comments": [],
    },
]

if args[:2] == ["auth", "status"]:
    print("Logged in to github.com account fake (keyring)")
    sys.exit(0)
if args[:2] == ["repo", "view"]:
    print(json.dumps({
        "mergeCommitAllowed": True,
        "squashMergeAllowed": True,
        "rebaseMergeAllowed": True,
        "deleteBranchOnMerge": False,
        "defaultBranchRef": {"name": "main"},
    }))
    sys.exit(0)
if args[:2] == ["api", "user"]:
    print("me")
    sys.exit(0)
if args[:2] == ["api", "graphql"]:
    print(json.dumps({"data": {"repository": None}}))
    sys.exit(0)
if args[:2] == ["issue", "list"]:
    print(json.dumps(issues))
    sys.exit(0)
if args[:2] == ["issue", "view"]:
    num = int(args[2])
    if num == 2:
        barrier = os.path.join(here, "barrier_issue_2")
        deadline = time.monotonic() + 3.0
        while os.path.exists(barrier) and time.monotonic() < deadline:
            time.sleep(0.01)
    for item in issues:
        if item["number"] == num:
            print(json.dumps(item))
            sys.exit(0)
    sys.exit(1)
if args[:2] == ["pr", "list"]:
    print(json.dumps(prs))
    sys.exit(0)
if args[:2] == ["pr", "view"]:
    num = int(args[2])
    for item in prs:
        if item["number"] == num:
            print(json.dumps(item))
            sys.exit(0)
    sys.exit(1)
sys.exit(0)
"#;
    std::fs::write(bin_dir.join("gh.py"), fake_gh_py).expect("write fake gh.py");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    core.set_gh_search_path(Some(vec![bin_dir]));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 640., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.load_projects(cx);
            m.open_terminal(Some(project.id), cx);
        });
        window.click("titlebar-toggle-dock", cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.run_until_parked();

    // Open Issue #1 and scroll it down.
    let initial_header_y = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("issues-list-skeleton").is_none());
            assert!(window.try_find("issue-row-1").is_some());
            assert!(window.try_find("issue-row-2").is_some());
            window.click("issue-row-1", cx);
            window.render_frame(cx);
            px(0.)
        })
        .unwrap();
    let _ = initial_header_y;

    cx.run_until_parked();

    let top_y_issue_1 = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("issue-detail-loaded").is_some());
            assert!(window.try_find("issue-detail-skeleton").is_none());
            let header = window
                .try_find("issue-detail-header-meta")
                .expect("issue 1 header meta");
            let top_y = header.bounds().top();
            window.click("issue-tab-description", cx);
            window.render_frame(cx);
            let body = window
                .try_find("issue-detail-description")
                .expect("issue 1 description");
            let body_y = body.bounds().top();
            window.dispatch_event(
                gpui_kit::PlatformInput::Scroll(ScrollEvent {
                    position: body.bounds().center(),
                    delta: ScrollDelta::Pixels(point(px(0.), px(-10.))),
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            let scrolled_y = window
                .try_find("issue-detail-description")
                .expect("issue 1 description after scroll")
                .bounds()
                .top();
            assert!(
                scrolled_y < body_y,
                "expected issue 1 detail to scroll down (top {body_y:?} -> {scrolled_y:?})"
            );
            assert_eq!(
                window.find("issue-detail-header-meta").bounds().top(),
                top_y,
                "the header stays in place"
            );

            // Navigate back to list and click uncached Issue #2 (held by barrier).
            window.click("issue-detail-back", cx);
            window.render_frame(cx);
            window.click("issue-row-2", cx);
            window.render_frame(cx);

            // Immediately while Issue #2 is loading:
            // 1. Issue #1's description must NOT be displayed.
            // 2. Animated skeleton + Issue #2's list header metadata must be displayed.
            // 3. Scroll position must be reset to the top.
            assert!(window.try_find("issue-detail-loaded").is_none());
            assert!(window.try_find("issue-detail-description").is_none());
            assert!(window.try_find("issue-detail-skeleton").is_some());
            assert!(window.try_find("issue-detail-title").is_some());
            let loading_header_y = window
                .try_find("issue-detail-header-meta")
                .expect("issue 2 summary header meta")
                .bounds()
                .top();
            assert_eq!(loading_header_y, top_y);
            top_y
        })
        .unwrap();

    // Release barrier so Issue #2 finishes loading.
    std::fs::remove_file(&barrier_issue_2).expect("remove barrier");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("issue-detail-skeleton").is_none());
        assert!(window.try_find("issue-detail-loaded").is_some());
        assert_eq!(
            window
                .try_find("issue-detail-header-meta")
                .expect("issue 2 loaded header")
                .bounds()
                .top(),
            top_y_issue_1
        );

        // Return to list and click cached Issue #1: must render immediately without skeleton
        // and with scroll reset to top.
        window.click("issue-detail-back", cx);
        window.render_frame(cx);
        window.click("issue-row-1", cx);
        window.render_frame(cx);
        assert!(window.try_find("issue-detail-skeleton").is_none());
        assert!(window.try_find("issue-detail-loaded").is_some());
        assert_eq!(
            window
                .try_find("issue-detail-header-meta")
                .expect("cached issue 1 header")
                .bounds()
                .top(),
            top_y_issue_1
        );

        // Switch to PRs tab and verify PR list & detail rendering without static text.
        window.click("dock-tab-prs", cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("prs-list-skeleton").is_none());
        assert!(window.try_find("pr-row-10").is_some());
        window.click("pr-row-10", cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-detail-loaded").is_some());
        assert!(window.try_find("pr-detail-skeleton").is_none());
        let tab_left = window.find("dock-tab-issues").bounds().left();
        assert_eq!(
            tab_left,
            window.find("workspace-tools-dock").bounds().left(),
            "the first dock tab starts at the dock edge"
        );
        assert_eq!(
            window.find("pr-detail-title").bounds().left(),
            window.find("dock-tab-issues-content").bounds().left(),
            "the dock tab labels and the pull request detail share one left inset"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn terminal_font_zoom_via_shortcuts(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| {
        init_app(&core, storage, cx);
    });

    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);

    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(None, cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();

    window.update(|window, cx| {
        window.render_frame(cx);
        window.click(("terminal-session", tab_id), cx);
        window.render_frame(cx);
    });
    window.run_until_parked();

    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 13);
    });

    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    window.simulate_keystrokes(&format!("{mod_key}-+"));
    window.run_until_parked();
    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 14);
    });

    window.simulate_keystrokes(&format!("{mod_key}-="));
    window.run_until_parked();
    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 15);
    });

    window.simulate_keystrokes(&format!("shift-{mod_key}-="));
    window.run_until_parked();
    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 16);
    });

    window.simulate_keystrokes(&format!("{mod_key}--"));
    window.run_until_parked();
    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 15);
    });

    window.simulate_keystrokes(&format!("{mod_key}-0"));
    window.run_until_parked();
    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 13);
    });

    // Clamps at MIN_FONT_SIZE (10) and MAX_FONT_SIZE (32).
    for _ in 0..10 {
        window.simulate_keystrokes(&format!("{mod_key}--"));
    }
    window.run_until_parked();
    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 10);
    });

    for _ in 0..30 {
        window.simulate_keystrokes(&format!("{mod_key}-+"));
    }
    window.run_until_parked();
    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 32);
    });
}

#[gpui_kit::test]
fn opening_terminal_and_activating_window_focuses_terminal_composer(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| {
        init_app(&core, storage, cx);
    });
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    window.run_until_parked();

    window.update(|_window, cx| {
        // Opening a new terminal focuses its composer immediately, ready to type.
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal(None, cx);
        });
    });
    window.run_until_parked();

    window.update(|window, cx| {
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "opening a new terminal should focus its input"
        );

        // If focus fell back to the root shell (e.g. app switched away and reactivated),
        // window activation restores focus to the active terminal.
        let fh = shell.read(cx).focus_handle().clone();
        fh.focus(window, cx);
    });
    window.run_until_parked();

    window.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.restore_terminal_focus_if_unfocused(window, cx)
        });
    });
    window.run_until_parked();

    window.update(|window, cx| {
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "activating the window should restore focus to the active terminal"
        );
    });
}

#[gpui_kit::test]
fn a_maximized_code_half_with_no_open_file_does_not_keep_focus_off_a_new_terminal(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let model = window.read_entity(&shell, |s, _| s.model().clone());
    let folder = temp.path().to_string_lossy().into_owned();
    model.update(window, |m, cx| {
        m.open_terminal_with_folder(None, Some(folder.clone()), cx)
    });
    window.run_until_parked();

    // What the layout keeps after the Code half was maximized and its last file closed: the
    // Code half is not on screen, so the Terminal is.
    model.update(window, |m, cx| m.toggle_maximize_half(Half::Code, cx));
    window.run_until_parked();
    model.read_with(window, |m, _| {
        let target = m.active_code_target().expect("code target");
        assert_eq!(m.layout_for_target(&target).maximized, Some(Half::Code));
    });
    model.update(window, |m, cx| {
        m.open_terminal_with_folder(None, Some(folder.clone()), cx)
    });
    window.run_until_parked();

    window.update(|window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "a new terminal that is on screen should be ready to type in"
        );
    });
}

#[gpui_kit::test]
fn a_terminal_status_stays_in_the_sidebar_until_the_terminal_is_seen(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let model = window.read_entity(&shell, |s, _| s.model().clone());
    let (first, second) = model.update(window, |m, cx| {
        let first = m.selected_tab_id.expect("first terminal");
        m.open_terminal(None, cx);
        (first, m.selected_tab_id.expect("second terminal"))
    });
    let shows = |window: &mut gpui_kit::VisualTestContext, id: &'static str, tab: u32| {
        window.run_until_parked();
        window.update(|window, cx| {
            window.render_frame(cx);
            window.try_find((id, tab)).is_some()
        })
    };

    // Work in progress shows wherever the user is.
    model.update(window, |m, cx| {
        m.set_terminal_status(first, Some(TerminalStatus::Working), cx);
        m.set_terminal_status(second, Some(TerminalStatus::Working), cx);
    });
    assert!(shows(window, "terminal-status-working", first));
    assert!(shows(window, "terminal-status-working", second));

    // The selected Terminal is being looked at: its end is not news. The other one's is.
    model.update(window, |m, cx| {
        m.set_terminal_status(first, Some(TerminalStatus::Done), cx);
        m.set_terminal_status(second, Some(TerminalStatus::Failed), cx);
    });
    assert!(shows(window, "terminal-status-done", first));
    assert!(!shows(window, "terminal-status-failed", second));

    model.update(window, |m, cx| m.select_terminal(first, cx));
    assert!(!shows(window, "terminal-status-done", first));

    // With Oxide in the background nothing is seen until the user comes back.
    model.update(window, |m, cx| {
        m.set_window_active(false, cx);
        m.set_terminal_status(first, Some(TerminalStatus::Failed), cx);
    });
    assert!(shows(window, "terminal-status-failed", first));
    model.update(window, |m, cx| m.set_window_active(true, cx));
    assert!(!shows(window, "terminal-status-failed", first));

    // Behind Settings the Terminal is not on screen either.
    model.update(window, |m, cx| {
        m.toggle_settings(cx);
        m.set_terminal_status(first, Some(TerminalStatus::NeedsInput), cx);
    });
    assert!(shows(window, "terminal-status-needs-input", first));
    model.update(window, |m, cx| m.toggle_settings(cx));
    assert!(!shows(window, "terminal-status-needs-input", first));
}

#[gpui_kit::test]
fn mod_w_bound_to_close_terminal_closes_the_terminal_not_the_window(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| {
        init_app(&core, storage.clone(), cx);
        let mut overrides = ShortcutsGlobal::load(&storage).overrides;
        overrides.insert(ShortcutActionId::CloseTerminal, "Mod+W".to_string());
        ShortcutsGlobal::save_and_apply(overrides, &storage, cx);
    });

    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(None, cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        window.click(("terminal-session", tab_id), cx);
        window.render_frame(cx);
    });
    window.run_until_parked();

    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    window.simulate_keystrokes(&format!("{mod_key}-w"));
    window.run_until_parked();

    let open_windows = window.update(|_, cx| cx.windows().len());
    assert_eq!(open_windows, 1, "Mod+W must not close the window");
    window.read_entity(&shell, |s, cx| {
        assert!(
            s.model().read(cx).tabs.iter().all(|t| t.id != tab_id),
            "Mod+W bound to Close terminal must close the selected terminal"
        );
    });
}

#[gpui_kit::test]
fn closing_the_window_quits_instead_of_leaving_oxide_windowless(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));

    let (_shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    window.run_until_parked();

    // The window must not simply close: Oxide would keep running with its shells alive and no
    // window, and the Dock icon could not bring it back. Closing goes through the quit path.
    assert!(
        !window.simulate_close(),
        "closing the window must quit Oxide, not just close the window"
    );
}

#[gpui_kit::test]
fn terminal_priority_unaffected_by_code_indentation_bindings(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "    fn main() {}\n").expect("write file");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let (handle, shell) = open_test_window(cx, 1200., 800., |win, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(win, cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;

    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();

    // Open a file in Code, then focus the Terminal.
    window.update(|win, cx| {
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    window.update(|win, cx| {
        win.render_frame(cx);
        win.click(("terminal-session", tab_id), cx);
        win.render_frame(cx);
    });
    window.run_until_parked();

    cx.simulate_keystrokes(handle, "tab");
    window.simulate_keystrokes("shift-tab");
    window.simulate_keystrokes("backspace");
    window.run_until_parked();

    // Code buffer must remain completely untouched when Terminal is focused.
    let editor_state = window.read_entity(&shell, |s, cx| {
        s.code_view_for_project(project.id)
            .expect("code workbench")
            .read(cx)
            .active_editor_state()
            .expect("active editor")
            .clone()
    });
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "    fn main() {}\n");
    });
}

#[gpui_kit::test]
fn terminal_priority_and_shortcut_rebind_for_code_editing_actions(cx: &mut TestAppContext) {
    use oxide_ui::shortcuts::{SHORTCUT_SPECS, ShortcutCategory, ShortcutScope};

    // 1. All new editing actions are registered in Settings -> Shortcuts -> Code with Code scope.
    for id in [
        ShortcutActionId::FindInFile,
        ShortcutActionId::FindAndReplace,
        ShortcutActionId::ToggleLineComment,
        ShortcutActionId::ToggleBlockComment,
        ShortcutActionId::MoveLineUp,
        ShortcutActionId::MoveLineDown,
        ShortcutActionId::DuplicateLineUp,
        ShortcutActionId::DuplicateLineDown,
        ShortcutActionId::DeleteLine,
        ShortcutActionId::InsertLineBelow,
        ShortcutActionId::SelectNextOccurrence,
        ShortcutActionId::SelectAllOccurrences,
        ShortcutActionId::Fold,
        ShortcutActionId::Unfold,
        ShortcutActionId::FoldAll,
        ShortcutActionId::UnfoldAll,
    ] {
        let spec = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == id)
            .expect("shortcut spec present");
        assert_eq!(spec.category, ShortcutCategory::Code);
        assert_eq!(spec.scope, ShortcutScope::Code);
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "let foo = 1;\nlet bar = foo;\n").expect("write file");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let (handle, shell) = open_test_window(cx, 1200., 800., |win, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(win, cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;

    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();

    window.update(|win, cx| {
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    // Focus Terminal and fire Code shortcuts: Code buffer and search state must stay untouched.
    window.update(|win, cx| {
        win.render_frame(cx);
        win.click(("terminal-session", tab_id), cx);
        win.render_frame(cx);
    });
    window.run_until_parked();

    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    window.simulate_keystrokes(&format!("{mod_key}-/"));
    window.simulate_keystrokes("shift-alt-a");
    window.simulate_keystrokes("alt-up");
    window.simulate_keystrokes("shift-alt-down");
    window.simulate_keystrokes(&format!("{mod_key}-shift-k"));
    window.simulate_keystrokes(&format!("{mod_key}-enter"));
    window.simulate_keystrokes(&format!("{mod_key}-d"));
    window.simulate_keystrokes(&format!("{mod_key}-shift-l"));
    window.simulate_keystrokes(&format!("{mod_key}-f"));
    window.run_until_parked();

    let editor_state = window.read_entity(&shell, |s, cx| {
        s.code_view_for_project(project.id)
            .expect("code workbench")
            .read(cx)
            .active_editor_state()
            .expect("active editor")
            .clone()
    });
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "let foo = 1;\nlet bar = foo;\n");
        assert!(!s.search_session().open);
    });

    // Rebinding a Code shortcut (ToggleLineComment -> Mod+Shift+/) works in Code.
    window.update(|win, cx| {
        let mut overrides = std::collections::BTreeMap::new();
        overrides.insert(
            ShortcutActionId::ToggleLineComment,
            "Mod+Shift+/".to_string(),
        );
        ShortcutsGlobal::save_and_apply(overrides, &storage, cx);
        editor_state.update(cx, |s, cx| {
            s.focus(win, cx);
            s.set_selected_range(0..0, cx);
        });
    });
    window.run_until_parked();
    window.simulate_keystrokes(&format!("{mod_key}-shift-/"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "// let foo = 1;\nlet bar = foo;\n");
    });
}

#[gpui_kit::test]
fn ctrl_space_respects_terminal_priority_in_workspace_shell(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    write_sync_fixture_lsp(temp.path(), None);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("term-prio-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "pr").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        window.click(("terminal-session", tab_id), cx);
        window.render_frame(cx);
    });
    window.run_until_parked();

    // Terminal has focus: Ctrl+Space must NOT trigger Code completions.
    window.simulate_keystrokes("ctrl-space");
    window.run_until_parked();
    window.read_entity(&shell, |s, cx| {
        if let Some(view) = s.code_view_for_project(project.id)
            && let Some(editor) = view.read(cx).active_editor_state()
        {
            assert!(
                !editor.read(cx).completion_menu_state().open,
                "Ctrl+Space must not open Code completions when Terminal has focus"
            );
        }
    });
}

fn open_code_workbench_window(
    core: &Arc<Core>,
    storage: UiStorage,
    project_id: u32,
    repo_dir: &std::path::Path,
    cx: &mut TestAppContext,
) -> (Entity<CodeWorkbenchView>, gpui_kit::VisualTestContext) {
    let root = repo_dir.to_string_lossy().into_owned();
    cx.update(|cx| init_app(core, storage, cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(project_id, root, Rc::new(|_, _| {}), cx))
    });
    let window = gpui_kit::VisualTestContext::from_window(handle, cx);
    (wb, window)
}

#[gpui_kit::test]
fn terminal_priority_prevents_mod_dot_from_opening_code_actions(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let outside_uri = "file:///tmp/outside.py";
    write_code_action_fixture_lsp(temp.path(), outside_uri);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("term-priority-dot");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "broken = 1\n").expect("write main.py");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        window.click(("terminal-session", tab_id), cx);
        window.render_frame(cx);
    });
    window.run_until_parked();

    window.simulate_keystrokes(mod_dot_keystroke());
    window.run_until_parked();

    window.read_entity(&shell, |s, cx| {
        if let Some(view) = s.code_view_for_project(project.id)
            && let Some(editor) = view.read(cx).active_editor_state()
        {
            assert!(
                !editor.read(cx).code_action_menu_state().open,
                "Mod+. must not open Code Actions when Terminal has focus"
            );
        }
    });
}

#[gpui_kit::test]
fn goto_def_hover_and_nav_history_respect_terminal_priority_in_workspace_shell(
    cx: &mut TestAppContext,
) {
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_code_ui::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("term-prio-nav-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    write_nav_fixture_lsp(temp.path(), &repo_dir);

    std::fs::write(
        repo_dir.join("main.py"),
        "from lib import helper\nhelper()\n",
    )
    .expect("write main.py");
    std::fs::write(
        repo_dir.join("lib.py"),
        "def wrapper():\n    x = 1\n    def helper():\n        return 42\n    return helper\n",
    )
    .expect("write lib.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();

    // Open main.py in Code, then jump to lib.py so nav_back is populated.
    let code_view = window.read_entity(&shell, |s, _| {
        s.code_view_for_project(project.id)
            .expect("code view")
            .clone()
    });
    window.update(|win, cx| {
        code_view.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, win, cx);
        });
    });
    wait_until(window, "python server ready in shell", |cx| {
        code_view.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    window.update(|win, cx| {
        code_view.update(cx, |view, cx| {
            view.jump_to("lib.py", 2, 8, win, cx);
        });
    });
    wait_until(window, "lib.py loaded in shell", |cx| {
        code_view.read_with(cx, |view, cx| {
            view.active_path() == Some("lib.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // Focus the Terminal.
    window.update(|win, cx| {
        win.render_frame(cx);
        win.click(("terminal-session", tab_id), cx);
        win.render_frame(cx);
    });
    window.run_until_parked();

    let back_key = if cfg!(target_os = "macos") {
        "ctrl--"
    } else {
        "alt-left"
    };
    let forward_key = if cfg!(target_os = "macos") {
        "ctrl-shift--"
    } else {
        "alt-right"
    };

    window.simulate_keystrokes("f12");
    window.simulate_keystrokes("alt-secondary-i");
    window.simulate_keystrokes(back_key);
    window.simulate_keystrokes(forward_key);
    window.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(80));
    window.run_until_parked();

    window.read_entity(&code_view, |view, cx| {
        assert_eq!(
            view.active_path(),
            Some("lib.py"),
            "Go Back / Go Forward / Go to Definition must not fire when Terminal has focus"
        );
        let editor = view.active_editor_state().expect("lib.py editor").read(cx);
        assert_eq!(editor.cursor_position(), EditorPosition::new(2, 8));
        assert!(
            editor.hover_popover().is_none(),
            "Show Hover must not open when Terminal has focus"
        );
    });
}

#[gpui_kit::test]
fn mod_shift_space_respects_terminal_priority_in_workspace_shell(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    write_intelligence_fixture_lsp(temp.path(), true);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("term-prio-sig-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "greet()").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        window.click(("terminal-session", tab_id), cx);
        window.render_frame(cx);
    });
    window.run_until_parked();

    window.simulate_keystrokes("shift-secondary-space");
    window.run_until_parked();
    window.read_entity(&shell, |s, cx| {
        if let Some(view) = s.code_view_for_project(project.id) {
            assert!(
                view.read(cx).signature_help().is_none(),
                "Mod+Shift+Space must not trigger Signature Help when Terminal has focus"
            );
        }
    });
}

#[gpui_kit::test]
fn lsp_diagnostics_populate_markers_hover_f8_unfold_and_problems_filters(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Position as EditorPosition;
    use lsp_types::DiagnosticSeverity as LspSeverity;
    use oxide_code_ui::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    write_diagnostics_fixture_lsp(temp.path());
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("diag-lsp-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("main.py"),
        "def foo():\n    x = 1\n    broken_err\n    return x\n\n\nunused\n",
    )
    .expect("write main.py");
    std::fs::write(repo_dir.join("other.py"), "bad\n").expect("write other.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("other.py".to_string(), true, window, cx);
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python LSP ready and diagnostics published", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let view = wb.read(cx);
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view.active_diagnostics().len() == 2
                && view.all_problems_diagnostics().len() == 3
        })
        .unwrap()
    });

    // Verify gutter, overview-ruler markers, and hover metadata.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let view = wb.read(cx);
        assert_eq!(view.active_gutter_ranges(cx).len(), 2);
        assert_eq!(view.active_overview_ruler_ranges(cx).len(), 2);

        let editor = view.active_editor_state().expect("active editor").read(cx);
        let diag_set = editor.diagnostics().expect("diagnostic set");
        assert_eq!(diag_set.len(), 2);
        let first_msg = diag_set
            .iter()
            .next()
            .expect("first diag")
            .message
            .to_string();
        assert!(
            first_msg.contains("pyright(E001)") || first_msg.contains("ruff(W002)"),
            "hover diagnostic message should include source(code), got: {first_msg}"
        );
    })
    .unwrap();

    // Fold all and focus editor, then cycle F8 / Shift+F8.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            let ed = view.active_editor_state().expect("active editor").clone();
            ed.update(cx, |s, cx| {
                s.fold_all(cx);
                s.set_cursor_position(EditorPosition::new(0, 0), window, cx);
                s.focus(window, cx);
            });
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "f8");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pos = wb
            .read(cx)
            .active_editor_state()
            .unwrap()
            .read(cx)
            .cursor_position();
        assert_eq!(
            pos,
            EditorPosition::new(2, 4),
            "F8 should jump to line 2 and unfold"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "f8");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pos = wb
            .read(cx)
            .active_editor_state()
            .unwrap()
            .read(cx)
            .cursor_position();
        assert_eq!(
            pos,
            EditorPosition::new(6, 0),
            "second F8 should jump to line 6"
        );
    })
    .unwrap();

    // Wrap around forward, then backward with Shift+F8.
    cx.simulate_keystrokes(handle, "f8");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pos = wb
            .read(cx)
            .active_editor_state()
            .unwrap()
            .read(cx)
            .cursor_position();
        assert_eq!(pos, EditorPosition::new(2, 4), "F8 should wrap to line 2");
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "shift-f8");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pos = wb
            .read(cx)
            .active_editor_state()
            .unwrap()
            .read(cx)
            .cursor_position();
        assert_eq!(
            pos,
            EditorPosition::new(6, 0),
            "Shift+F8 should wrap back to line 6"
        );
    })
    .unwrap();

    // Open Problems drawer and verify sorting + filters + click-to-jump.
    cx.update_window(handle, |_, window, cx| {
        window.click("code-problems-toggle", cx);
        window.render_frame(cx);
        let all = wb.read(cx).all_problems_diagnostics();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].diagnostic.severity, Some(LspSeverity::ERROR));
        assert_eq!(all[1].diagnostic.severity, Some(LspSeverity::ERROR));
        assert_eq!(all[2].diagnostic.severity, Some(LspSeverity::WARNING));

        window.click("problems-filter-errors", cx);
        window.render_frame(cx);
        assert_eq!(wb.read(cx).filtered_problems_diagnostics().len(), 2);

        window.click("problems-filter-warnings", cx);
        window.render_frame(cx);
        assert_eq!(wb.read(cx).filtered_problems_diagnostics().len(), 1);

        window.click("problems-filter-info", cx);
        window.render_frame(cx);
        assert_eq!(wb.read(cx).filtered_problems_diagnostics().len(), 0);

        window.click("problems-filter-all", cx);
        window.click("problems-scope-current", cx);
        window.render_frame(cx);
        assert_eq!(wb.read(cx).filtered_problems_diagnostics().len(), 2);

        window.click("problems-scope-all", cx);
        window.render_frame(cx);
        assert_eq!(wb.read(cx).filtered_problems_diagnostics().len(), 3);

        // Click the second error row (other.py).
        window.click(("problem-row", 1usize), cx);
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_path(), Some("other.py"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn f8_problem_navigation_respects_terminal_priority_in_workspace_shell(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Position as EditorPosition;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("f8-term-prio");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("bad.json"), "\n{\"a\": }").expect("write bad.json");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        let code_view = shell.read(cx).code_view_for_project(project.id).cloned();
        if let Some(code_view) = code_view {
            code_view.update(cx, |v, cx| {
                v.open_file("bad.json".to_string(), true, window, cx);
            });
        }
        window.click(("terminal-session", tab_id), cx);
        window.render_frame(cx);
    });
    window.run_until_parked();

    window.simulate_keystrokes("f8");
    window.simulate_keystrokes("shift-f8");
    window.run_until_parked();

    window.read_entity(&shell, |s, cx| {
        if let Some(view) = s.code_view_for_project(project.id)
            && let Some(editor) = view.read(cx).active_editor_state()
        {
            assert_eq!(
                editor.read(cx).cursor_position(),
                EditorPosition::new(0, 0),
                "F8/Shift+F8 must not move Code cursor when Terminal has focus"
            );
        }
    });
}

#[gpui_kit::test]
fn rename_and_format_respect_terminal_priority_in_workspace_shell(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&repo).expect("create repo");

    let log_path = home.join("lsp_log.jsonl");
    write_rename_format_fixture_lsp(&home, "file:///nonexistent", true, &log_path);
    std::fs::write(repo.join("lib.py"), "old_sym=1\n").expect("write lib.py");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();

    let code_view = window.read_entity(&shell, |s, _| {
        s.code_view_for_project(project.id)
            .expect("code view")
            .clone()
    });

    window.update(|win, cx| {
        code_view.update(cx, |view, cx| {
            view.open_file("lib.py".to_string(), true, win, cx);
        });
    });
    wait_until(window, "lib.py loaded", |cx| {
        code_view.read_with(cx, |view, cx| {
            view.active_path() == Some("lib.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // Focus the Terminal.
    window.update(|win, cx| {
        win.render_frame(cx);
        win.click(("terminal-session", tab_id), cx);
        win.render_frame(cx);
    });
    window.run_until_parked();

    window.simulate_keystrokes("f2");
    window.simulate_keystrokes("alt-shift-f");
    window.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(80));
    window.run_until_parked();

    window.read_entity(&code_view, |view, cx| {
        assert!(
            !view.is_rename_prompt_open(),
            "F2 must not open Rename prompt when Terminal has focus"
        );
        let editor = view.active_editor_state().expect("lib.py editor").read(cx);
        assert_eq!(editor.value().to_string(), "old_sym=1\n");
    });
}

#[gpui_kit::test]
fn goto_line_and_symbol_respect_terminal_priority_in_workspace_shell(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("term-prio-goto-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();

    let code_view = window.read_entity(&shell, |s, _| {
        s.code_view_for_project(project.id)
            .expect("code view")
            .clone()
    });
    window.update(|win, cx| {
        code_view.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    // Focus Terminal.
    window.update(|win, cx| {
        win.render_frame(cx);
        win.click(("terminal-session", tab_id), cx);
        win.render_frame(cx);
    });
    window.run_until_parked();

    window.simulate_keystrokes("ctrl-g");
    window.simulate_keystrokes("shift-secondary-o");
    window.run_until_parked();

    // `WorkspaceShell::new_without_pty` is hosted without `Root`, so if either
    // `Ctrl+G` or `Mod+Shift+O` had reached `CodeWorkbenchView`, `open_dialog`
    // would have panicked; reaching here with `main.rs` still active proves
    // Terminal priority prevented both Code modals from opening.
    window.read_entity(&code_view, |view, _| {
        assert_eq!(view.active_path(), Some("main.rs"));
    });
}

#[gpui_kit::test]
fn titlebar_update_button_starts_install_on_first_click(cx: &mut TestAppContext) {
    use std::cell::Cell;

    use oxide_app_lib::platform_ui::{TitlebarAction, TitlebarProps, render_titlebar};

    struct Harness {
        install_clicks: Rc<Cell<usize>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let install_clicks = Rc::clone(&self.install_clicks);
            div().size_full().child(render_titlebar(
                TitlebarProps {
                    sidebar_visible: true,
                    settings_open: false,
                    dock_visible: true,
                    ssh_uploads: Vec::new(),
                    ssh_upload_popover_open: false,
                    error_text: None,
                    update_available_version: Some("9.9.9"),
                    update_installing: false,
                    update_restart_ready: false,
                    update_tooltip: None,
                    menu_bar: None,
                    on_toggle_sidebar: Box::new(|_, _| {}),
                    on_toggle_settings: Box::new(|_, _| {}),
                    on_toggle_dock: Box::new(|_, _| {}),
                    on_toggle_ssh_upload_popover: Box::new(|_, _, _| {}),
                    on_cancel_ssh_upload: Box::new(|_, _, _| {}),
                    on_click_update: Box::new(move |_: &mut Window, _: &mut gpui_kit::App| {
                        install_clicks.set(install_clicks.get() + 1);
                    }) as TitlebarAction,
                    on_dismiss_error: Box::new(|_, _| {}),
                    on_close_window: Box::new(|_, _| {}),
                },
                cx,
            ))
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let install_clicks = Rc::new(Cell::new(0));
    let clicks_for_view = Rc::clone(&install_clicks);
    let (handle, _) = open_test_window(cx, 1280., 800., move |_, cx| {
        cx.new(|_| Harness {
            install_clicks: clicks_for_view,
        })
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("titlebar-update", cx);
        assert_eq!(
            install_clicks.get(),
            1,
            "the titlebar Update button must start installation directly"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn titlebar_ssh_upload_button_toggles_popover_and_shows_file(cx: &mut TestAppContext) {
    use oxide_app_lib::platform_ui::{TitlebarProps, render_titlebar};
    use oxide_terminal_ui::session_view::SshUploadStatusSnapshot;

    struct Harness {
        open: bool,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity = cx.entity().downgrade();
            div().size_full().child(render_titlebar(
                TitlebarProps {
                    sidebar_visible: true,
                    settings_open: false,
                    dock_visible: true,
                    ssh_uploads: vec![SshUploadStatusSnapshot {
                        tab_id: 1,
                        file_name: "photo.png".to_string(),
                        file_index: 1,
                        file_count: 1,
                        bytes_sent: 512,
                        total_bytes: 1024,
                    }],
                    ssh_upload_popover_open: self.open,
                    error_text: None,
                    update_available_version: None,
                    update_installing: false,
                    update_restart_ready: false,
                    update_tooltip: None,
                    menu_bar: None,
                    on_toggle_sidebar: Box::new(|_, _| {}),
                    on_toggle_settings: Box::new(|_, _| {}),
                    on_toggle_dock: Box::new(|_, _| {}),
                    on_toggle_ssh_upload_popover: Box::new(move |open, _, cx| {
                        let _updated = entity.update(cx, |this, cx| {
                            this.open = open;
                            cx.notify();
                        });
                    }),
                    on_cancel_ssh_upload: Box::new(|_, _, _| {}),
                    on_click_update: Box::new(|_, _| {}),
                    on_dismiss_error: Box::new(|_, _| {}),
                    on_close_window: Box::new(|_, _| {}),
                },
                cx,
            ))
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, view) =
        open_test_window(cx, 1280., 800., |_, cx| cx.new(|_| Harness { open: false }));

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("titlebar-ssh-upload", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).open,
            "clicking titlebar-ssh-upload must open the upload popover"
        );
        window.click("titlebar-ssh-upload", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).open,
            "clicking titlebar-ssh-upload again must close the upload popover"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn menu_update_check_opens_visible_update_status(cx: &mut TestAppContext) {
    use oxide_settings_ui::view::SettingsSectionId;
    use oxide_ui::shortcuts::CheckForUpdates;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, _) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(CheckForUpdates), cx);
    })
    .expect("dispatch menu action");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-settings-centre").is_some());
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Updates as usize,
                ))
                .is_some(),
            "the menu action must reveal the Updates section and its visible status"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn titlebar_menu_bar_renders_expanded_menus_on_non_macos(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, _) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        let menus = cx.get_menus().expect("application menus registered");
        let names: Vec<&str> = menus.iter().map(|m| m.name.as_ref()).collect();
        assert_eq!(names, ["Oxide", "File", "Edit", "Code", "Terminal", "View"]);

        if cfg!(target_os = "macos") {
            assert!(window.try_find_by_label("Oxide").is_none());
        } else {
            for label in ["Oxide", "File", "Edit", "Code", "Terminal", "View"] {
                let snapshot = window.try_find_by_label(label).unwrap_or_else(|| {
                    panic!("{label} menu must be rendered in top-left titlebar")
                });
                let bounds = snapshot.bounds();
                assert!(
                    f32::from(bounds.size.width) > 0.0 && f32::from(bounds.size.height) > 0.0,
                    "{label} menu must have non-zero bounds, got {:?}",
                    bounds
                );
                assert!(f32::from(bounds.origin.y) < 40.0);
            }
        }
    })
    .expect("update window");
}

#[gpui_kit::test]
fn new_terminal_picker_escape_restores_terminal_focus(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("initial terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "terminal must start focused"
        );
    })
    .expect("update window");

    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    if cfg!(target_os = "macos") {
        cx.simulate_keystrokes(handle, "cmd-n");
    } else {
        // On non-macOS, Ctrl+N is yielded to the terminal when it holds focus;
        // opening via the action covers menu / sidebar triggers from a focused terminal.
        cx.update_window(handle, |_, window, cx| {
            window.dispatch_action(Box::new(oxide_ui::shortcuts::NewTerminalPicker), cx);
        })
        .expect("update window");
        cx.run_until_parked();
    }

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("initial terminal view");
        assert!(
            window.try_find("new-terminal-picker").is_some(),
            "Mod+N must open the NewTerminalPicker dialog"
        );
        assert!(
            !tv.read(cx).has_input_focus(window, cx),
            "picker must take focus while open"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("initial terminal view");
        assert!(
            window.try_find("new-terminal-picker").is_none(),
            "Escape must close NewTerminalPicker"
        );
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "terminal must be active again after dismissing NewTerminalPicker with Escape"
        );

        // Also verify when focus was on WorkspaceShell (not the terminal) before opening.
        let shell_focus = shell.read(cx).focus_handle().clone();
        shell_focus.focus(window, cx);
        window.render_frame(cx);
        assert!(!tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, &format!("{mod_key}-n"));

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_some());
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("initial terminal view");
        assert!(window.try_find("new-terminal-picker").is_none());
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "terminal must be active after Mod+N then Escape even when shell held focus"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn new_terminal_picker_browse_tab_traversal_and_focus_restoration(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let proj_dir = temp.path().join("alpha-proj");
    std::fs::create_dir_all(&proj_dir).expect("create project dir");
    // Loading Projects scans the user home for repositories: keep the developer's own out.
    let user_home = temp.path().join("user_home");
    std::fs::create_dir_all(&user_home).expect("create user_home");
    let core = Arc::new(Core::open_with_user_home(temp.path(), &user_home).expect("open core"));
    let project = core
        .add_project(proj_dir.to_str().expect("utf8"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    // Open a project terminal so FilesView is visible and focus FilesView before opening picker.
    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.load_projects(cx);
            m.open_terminal(Some(project.id), cx);
        });
        window.render_frame(cx);
    })
    .expect("open project terminal");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        let files_view = shell.read(cx).files_view().clone();
        files_view.update(cx, |fv, cx| fv.focus(window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("focus files-view");

    // Open NewTerminalPicker via action.
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(oxide_ui::shortcuts::NewTerminalPicker), cx);
    })
    .expect("dispatch NewTerminalPicker");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_some());
    })
    .expect("picker rendered");

    // Cancel with Escape -> focus must restore to files-view (where user was before opening).
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_none());
        assert_eq!(
            window.find("files-view").focused(),
            Some(true),
            "Escape from Browse must restore focus to prior element (files-view)"
        );
    })
    .expect("escape restores prior focus");

    // Re-open picker and traverse Browse items with Tab / Shift+Tab.
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(oxide_ui::shortcuts::NewTerminalPicker), cx);
    })
    .expect("re-open picker");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_some());
        assert_eq!(
            window.find("picker-search").focused(),
            Some(true),
            "picker-search must start focused"
        );
    })
    .expect("search focused");

    // Tab -> Home -> Project -> 4 bottom actions -> Shift+Tab back.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-row-home").focused(),
            Some(true),
            "Tab from search must focus Home row"
        );
    })
    .expect("tab to home");

    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("picker-row-project", project.id)).focused(),
            Some(true),
            "Tab from Home must focus most-recent project row"
        );
    })
    .expect("tab to project");

    let extra_projects = cx
        .update_window(handle, |_, _, cx| {
            shell
                .read(cx)
                .model()
                .read(cx)
                .projects
                .iter()
                .filter(|p| !p.hidden && !p.missing && p.id != project.id)
                .count()
        })
        .expect("extra projects");
    for _ in 0..extra_projects {
        cx.simulate_keystrokes(handle, "tab");
    }

    for action_ix in 0usize..4 {
        cx.simulate_keystrokes(handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find(("picker-action", action_ix)).focused(),
                Some(true),
                "Tab must reach picker-action-{action_ix}"
            );
        })
        .expect("tab to action");
    }

    // Shift+Tab back to Home, then confirm with Enter -> opens Home terminal and focuses it.
    for _ in 0..(4 + extra_projects + 1) {
        cx.simulate_keystrokes(handle, "shift-tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-row-home").focused(),
            Some(true),
            "Shift+Tab must return to Home row"
        );
    })
    .expect("shift-tab to home");

    let initial_tabs = cx
        .update_window(handle, |_, _, cx| {
            shell.read(cx).model().read(cx).tabs.len()
        })
        .expect("tab count");

    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("new-terminal-picker").is_none(),
            "Enter on Home row must close picker"
        );
        assert_eq!(
            shell.read(cx).model().read(cx).tabs.len(),
            initial_tabs + 1,
            "Enter on Home row must open a new terminal"
        );
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("opened terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "confirming picker must focus the newly opened Terminal"
        );
    })
    .expect("confirm focuses terminal");
}

#[gpui_kit::test]
fn new_terminal_picker_new_project_keyboard_flow(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let user_home = temp.path().join("user_home");
    std::fs::create_dir_all(&user_home).expect("create user_home");
    let core = Arc::new(Core::open_with_user_home(temp.path(), &user_home).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(oxide_ui::shortcuts::NewTerminalPicker), cx);
    })
    .expect("open picker");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_some());
    })
    .expect("picker rendered");

    // Filter for "Create a new Project" and press Enter.
    cx.simulate_input(handle, "create a new project");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("filtered");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    // Focus must land immediately in picker-new-project-name.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-new-project-name").focused(),
            Some(true),
            "focus must start in primary input for Create a new Project"
        );
    })
    .expect("name input focused");

    // Tab / Shift+Tab reaches Choose folder, Create, and Back without escaping the dialog.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-choose-parent").focused(),
            Some(true),
            "Tab from name input must reach Choose folder"
        );
    })
    .expect("tab to choose parent");

    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-create-submit").focused(),
            Some(true),
            "Tab from Choose folder must reach Create submit button"
        );
    })
    .expect("tab to submit");

    // Shift+Tab back to name input, then Shift+Tab to Back.
    cx.simulate_keystrokes(handle, "shift-tab shift-tab shift-tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-back").focused(),
            Some(true),
            "Shift+Tab from name input must reach Back"
        );
    })
    .expect("shift-tab to back");

    // Cycle Tab several times and ensure focus never escapes to the terminal behind the dialog.
    for _ in 0..8 {
        cx.simulate_keystrokes(handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let tv = shell
                .read(cx)
                .active_terminal_view(cx)
                .expect("terminal view");
            assert!(
                !tv.read(cx).has_input_focus(window, cx),
                "Tab must stay trapped inside Create a new Project dialog"
            );
        })
        .expect("tab trapped");
    }

    // Escape returns to Browse with focus on search.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-search").focused(),
            Some(true),
            "Escape from Create a new Project must return to Browse with focus on search"
        );
    })
    .expect("escape back to browse");

    // Re-enter Create a new Project, type a name, press Enter -> creates project and focuses Terminal.
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("picker-new-project-name").focused(), Some(true));
    })
    .expect("re-entered new project");

    cx.simulate_input(handle, "fresh-repo");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("new-terminal-picker").is_none(),
            "Enter must submit and close picker"
        );
        assert!(
            user_home.join("fresh-repo/.git").exists(),
            "Create a new Project must git init the new project folder"
        );
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("opened terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "confirming Create a new Project must focus the opened Terminal"
        );
    })
    .expect("created project and focused terminal");
}

#[gpui_kit::test]
fn new_terminal_picker_clone_url_keyboard_flow(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let user_home = temp.path().join("user_home");
    std::fs::create_dir_all(&user_home).expect("create user_home");

    // Create a local source git repository so `git clone` runs offline.
    let upstream = temp.path().join("cloned-repo");
    std::fs::create_dir_all(&upstream).expect("create upstream");
    let git = |args: &[&str]| {
        let out = oxide_platform::command::os_command("git")
            .args(args)
            .current_dir(&upstream)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    std::fs::write(upstream.join("README.md"), "# Test\n").expect("write readme");
    git(&["add", "README.md"]);
    git(&["commit", "-m", "init"]);

    let core = Arc::new(Core::open_with_user_home(temp.path(), &user_home).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(oxide_ui::shortcuts::NewTerminalPicker), cx);
    })
    .expect("open picker");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_some());
    })
    .expect("picker rendered");

    cx.simulate_input(handle, "clone a repository from a git url");
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("filtered");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    // Focus lands immediately in picker-clone-url.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-clone-url").focused(),
            Some(true),
            "focus must start in primary input for Clone from Git URL"
        );
    })
    .expect("url input focused");

    // Tab / Shift+Tab reaches Choose folder, Clone submit, and Back without escaping dialog.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-clone-parent").focused(),
            Some(true),
            "Tab from URL input must reach Choose folder"
        );
    })
    .expect("tab to clone parent");

    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-clone-submit").focused(),
            Some(true),
            "Tab from Choose folder must reach Clone submit"
        );
    })
    .expect("tab to clone submit");

    cx.simulate_keystrokes(handle, "shift-tab shift-tab shift-tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-back-clone").focused(),
            Some(true),
            "Shift+Tab from URL input must reach Back"
        );
    })
    .expect("shift-tab to back");

    for _ in 0..8 {
        cx.simulate_keystrokes(handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let tv = shell
                .read(cx)
                .active_terminal_view(cx)
                .expect("terminal view");
            assert!(
                !tv.read(cx).has_input_focus(window, cx),
                "Tab must stay trapped inside Clone from Git URL dialog"
            );
        })
        .expect("tab trapped");
    }

    // Escape returns to Browse with focus on search.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-search").focused(),
            Some(true),
            "Escape from Clone from Git URL must return to Browse with focus on search"
        );
    })
    .expect("escape back to browse");

    // Re-enter Clone from Git URL, type URL, press Enter -> clones repo and focuses Terminal.
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("picker-clone-url").focused(), Some(true));
    })
    .expect("re-entered clone url");

    let url = upstream.to_string_lossy().to_string();
    cx.simulate_input(handle, &url);
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("new-terminal-picker").is_none(),
            "Enter must submit and close picker"
        );
        assert!(
            user_home.join("cloned-repo/.git").exists(),
            "Clone from Git URL must clone the repository into parent_dir"
        );
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("opened terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "confirming Clone from Git URL must focus the opened Terminal"
        );
        let model = shell.read(cx).model().clone();
        assert!(
            model
                .read(cx)
                .projects
                .iter()
                .any(|p| p.name == "cloned-repo"),
            "the cloned Project must reach the model without a restart"
        );
    })
    .expect("cloned repo and focused terminal");
}

#[gpui_kit::test]
fn new_terminal_picker_clone_github_keyboard_flow(cx: &mut TestAppContext) {
    use std::path::Path;

    let temp = tempfile::tempdir().expect("tempdir");
    let user_home = temp.path().join("user_home");
    std::fs::create_dir_all(&user_home).expect("create user_home");

    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let gh_fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide-core/fixtures/gh");
    for launcher in ["gh", "gh.cmd"] {
        std::fs::copy(gh_fixtures.join(launcher), bin_dir.join(launcher))
            .expect("copy fake gh launcher");
    }

    let fake_gh_py = r#"#!/usr/bin/env python3
import json
import os
import subprocess
import sys

args = sys.argv[1:]
repos = [
    {
        "nameWithOwner": f"fake/repo-{i:02d}",
        "description": f"Sample repository {i:02d}",
        "isPrivate": (i % 3 == 0),
    }
    for i in range(1, 16)
]

if args[:2] == ["auth", "status"]:
    print("Logged in to github.com account fake (keyring)")
    sys.exit(0)
if args[:2] == ["repo", "list"]:
    print(json.dumps(repos))
    sys.exit(0)
if args[:2] == ["repo", "clone"]:
    dest = args[3]
    os.makedirs(dest, exist_ok=True)
    subprocess.run(["git", "init", "-b", "main"], cwd=dest, check=True, stdout=subprocess.DEVNULL)
    sys.exit(0)
sys.exit(0)
"#;
    std::fs::write(bin_dir.join("gh.py"), fake_gh_py).expect("write fake gh.py");

    let core = Arc::new(Core::open_with_user_home(temp.path(), &user_home).expect("open core"));
    core.set_gh_search_path(Some(vec![bin_dir]));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(oxide_ui::shortcuts::NewTerminalPicker), cx);
    })
    .expect("open picker");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_some());
    })
    .expect("picker rendered");

    cx.simulate_input(handle, "clone one of your github repositories");
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("filtered");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    // Focus starts in repository search input; repos load from fake gh.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-gh-search").focused(),
            Some(true),
            "focus must start in GitHub repository search input"
        );
        assert!(
            window.try_find(("picker-gh-repo", 0usize)).is_some(),
            "fake gh repositories must be rendered"
        );
    })
    .expect("gh search focused and repos loaded");

    // Tab / Shift+Tab reaches Choose folder and Back without escaping dialog.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-gh-parent").focused(),
            Some(true),
            "Tab from GH search must reach Choose folder"
        );
    })
    .expect("tab to gh parent");

    cx.simulate_keystrokes(handle, "shift-tab shift-tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-back-gh").focused(),
            Some(true),
            "Shift+Tab from GH search must reach Back"
        );
    })
    .expect("shift-tab to back gh");

    // Escape returns to Browse with focus on search.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-search").focused(),
            Some(true),
            "Escape from Clone a GitHub repository must return to Browse with focus on search"
        );
    })
    .expect("escape back to browse");

    // Re-enter Clone a GitHub repository.
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("picker-gh-search").focused(), Some(true));
        assert!(window.try_find(("picker-gh-repo", 14usize)).is_some());
    })
    .expect("re-entered clone github");

    // End highlights the last repo (index 14) and scrolls it into view.
    press_key(cx, handle, "end");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        let list_bounds = window.find("picker-gh-repo-list").bounds();
        let last_bounds = window.find(("picker-gh-repo", 14usize)).bounds();
        assert!(
            last_bounds.bottom() <= list_bounds.bottom() + px(2.0),
            "End must scroll the last GitHub repo into view (last={:?}, list={:?})",
            last_bounds,
            list_bounds
        );
    })
    .expect("end scrolls last repo into view");

    // Home returns to index 0; filter for "repo-1", wait for debounce, Down to repo-11, Enter clones it.
    press_key(cx, handle, "home");
    cx.simulate_input(handle, "repo-1");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // repo-10..repo-15 = 6 items
        assert!(window.try_find(("picker-gh-repo", 5usize)).is_some());
        assert!(window.try_find(("picker-gh-repo", 6usize)).is_none());
    })
    .expect("filtered github repos");

    press_key(cx, handle, "down");
    press_key(cx, handle, "down");
    press_key(cx, handle, "up");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("new-terminal-picker").is_none(),
            "Enter must clone highlighted GitHub repo and close picker"
        );
        assert!(
            user_home.join("repo-11/.git").exists(),
            "Enter must clone the highlighted filtered GitHub repo (fake/repo-11)"
        );
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("opened terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "confirming Clone a GitHub repository must focus the opened Terminal"
        );
    })
    .expect("cloned github repo and focused terminal");
}

#[gpui_kit::test]
fn narrow_centre_switcher_renders_oxide_tabs_and_switches_half(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("narrow-switcher-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 640., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            if m.show_sidebar {
                m.toggle_sidebar(cx);
            }
            m.open_terminal(Some(project.id), cx);
        });
        window.render_frame(cx);
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, window, cx);
        });
        window.render_frame(cx);
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        assert!(window.try_find("narrow-half-switcher").is_some());
        assert!(window.try_find("narrow-half-terminal").is_some());
        assert!(window.try_find("narrow-half-code").is_some());
        assert!(window.try_find(("code-workbench", project.id)).is_some());

        window.click("narrow-half-terminal", cx);
        window.render_frame(cx);
        assert!(window.try_find(("code-workbench", project.id)).is_none());

        window.click("narrow-half-code", cx);
        window.render_frame(cx);
        assert!(window.try_find(("code-workbench", project.id)).is_some());
    })
    .expect("update window");
}

#[gpui_kit::test]
fn inline_terminal_rename_updates_name_and_restores_focus(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let (tab_id, initial_name, row_bounds_before, title_bounds_before) = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let model = shell.read(cx).model().clone();
            let tab = model
                .read(cx)
                .tabs
                .first()
                .expect("initial terminal tab")
                .clone();
            let row_bounds = window
                .try_find(("sidebar-terminal", tab.id))
                .expect("sidebar terminal row")
                .bounds();
            let title_bounds = window
                .try_find(("sidebar-terminal-title", tab.id))
                .expect("sidebar terminal title")
                .bounds();
            (tab.id, tab.name, row_bounds, title_bounds)
        })
        .expect("update window");

    // Start in-place rename and dismiss with Escape.
    cx.update_window(handle, |_, window, cx| {
        shell.update(cx, |s, cx| s.start_rename_tab(tab_id, window, cx));
        window.render_frame(cx);
        let input_bounds = window
            .try_find("terminal-rename-input")
            .expect("in-place terminal rename input must render")
            .bounds();
        let row_bounds_during = window
            .try_find(("sidebar-terminal", tab_id))
            .expect("sidebar terminal row during rename")
            .bounds();
        assert_eq!(
            row_bounds_during.size.height, row_bounds_before.size.height,
            "sidebar row height must not change during inline rename"
        );
        assert_eq!(
            input_bounds.origin, title_bounds_before.origin,
            "inline rename input origin must match title origin"
        );
        assert_eq!(
            input_bounds.size.height, title_bounds_before.size.height,
            "inline rename input height must match title height"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("terminal-rename-input").is_none(),
            "Escape must close in-place terminal rename"
        );
        let tab = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .expect("terminal tab")
            .clone();
        assert_eq!(tab.name, initial_name);
        assert!(!tab.custom_name);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "terminal must regain focus after Escape"
        );
    })
    .expect("update window");

    // Re-open in-place rename, replace the pre-selected name, and submit with Enter.
    cx.update_window(handle, |_, window, cx| {
        shell.update(cx, |s, cx| s.start_rename_tab(tab_id, window, cx));
        window.render_frame(cx);
        assert!(window.try_find("terminal-rename-input").is_some());
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "backend enter");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("terminal-rename-input").is_none(),
            "Enter must submit and close in-place terminal rename"
        );
        let tab = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .expect("terminal tab")
            .clone();
        assert_eq!(tab.name, "backend");
        assert!(tab.custom_name);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "terminal must regain focus after renaming"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn terminal_rename_starts_from_the_title_the_row_shows(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let tab_id = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let model = shell.read(cx).model().clone();
            let tab_id = model.read(cx).tabs.first().expect("initial tab").id;
            model.update(cx, |m, cx| {
                let running = RunningProgram {
                    // A composer command can span lines; the single-line input drops the break.
                    command: "clau\nde".into(),
                    agent: None,
                    session: None,
                };
                m.set_terminal_running(tab_id, Some(running), cx);
            });
            tab_id
        })
        .expect("update window");
    let tab = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let model = shell.read(cx).model().read(cx);
            model
                .tabs
                .iter()
                .find(|t| t.id == tab_id)
                .expect("tab")
                .clone()
        })
    };
    let start_rename = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            shell.update(cx, |s, cx| s.start_rename_tab(tab_id, window, cx));
            window.render_frame(cx);
        })
        .expect("update window");
    };

    // Confirming the untouched title keeps the row following the running program.
    // The cursor moves first: Enter over a full selection empties the field.
    start_rename(cx);
    cx.simulate_keystrokes(handle, "right enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("terminal-rename-input").is_none());
    })
    .expect("update window");
    assert!(!tab(cx).custom_name);

    // Editing starts from the shown title, not from the stored "Terminal <n>".
    start_rename(cx);
    cx.simulate_keystrokes(handle, "right x enter");
    assert_eq!(tab(cx).name, "claudex");
    assert!(tab(cx).custom_name);
}

/// A Project with a fake `gh` that answers from `prs.json` beside it, so a test can add pull
/// requests while the app runs. `calls.log` records every command.
struct GhProject {
    _temp: tempfile::TempDir,
    core: Arc<Core>,
    project: oxide_core::ProjectSummary,
    repo_dir: std::path::PathBuf,
    bin_dir: std::path::PathBuf,
}

impl GhProject {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo_dir = temp.path().join("repo");
        let bin_dir = temp.path().join("bin");
        std::fs::create_dir_all(&repo_dir).expect("create repo dir");
        std::fs::create_dir_all(&bin_dir).expect("create bin dir");
        for args in [
            &["init", "-q", "-b", "main"][..],
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/fake/repo.git",
            ],
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-qm",
                "init",
                "--allow-empty",
            ],
        ] {
            run_git(&repo_dir, args);
        }
        let gh_fixtures =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide-core/fixtures/gh");
        for launcher in ["gh", "gh.cmd"] {
            std::fs::copy(gh_fixtures.join(launcher), bin_dir.join(launcher))
                .expect("copy fake gh launcher");
        }
        std::fs::write(bin_dir.join("gh.py"), PER_TERMINAL_GH).expect("write fake gh.py");

        let core = Arc::new(Core::open(temp.path().join("home")).expect("open core"));
        core.set_gh_search_path(Some(vec![bin_dir.clone()]));
        let project = core
            .add_project(repo_dir.to_str().expect("utf8 path"))
            .expect("add project");
        let gh = Self {
            _temp: temp,
            core,
            project,
            repo_dir,
            bin_dir,
        };
        gh.set_pull_requests(&[
            (10, "me", "2026-01-01T00:00:00Z", "feat/first"),
            (11, "bob", "2026-01-02T00:00:00Z", "feat/second"),
        ]);
        gh
    }

    /// `(number, author, created_at, head)` for each open pull request of `fake/repo`.
    fn set_pull_requests(&self, prs: &[(u32, &str, &str, &str)]) {
        let rows: Vec<String> = prs
            .iter()
            .map(|(number, author, created_at, head)| {
                format!(
                    r#"{{"number":{number},"title":"PR {number}","url":"https://github.com/fake/repo/pull/{number}","state":"OPEN","isDraft":false,"baseRefName":"main","headRefName":"{head}","author":{{"login":"{author}"}},"createdAt":"{created_at}","body":"","comments":[],"reviews":[],"reviewRequests":[],"assignees":[],"labels":[],"statusCheckRollup":[],"mergeStateStatus":"CLEAN"}}"#
                )
            })
            .collect();
        std::fs::write(
            self.bin_dir.join("prs.json"),
            format!("[{}]", rows.join(",")),
        )
        .expect("write prs.json");
    }
}

fn run_git(dir: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .expect("run git");
    assert!(status.success(), "git {args:?}");
}

const PER_TERMINAL_GH: &str = r#"#!/usr/bin/env python3
import json
import os
import sys

here = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]
with open(os.path.join(here, "calls.log"), "a") as log:
    log.write(" ".join(args) + "\n")
with open(os.path.join(here, "prs.json")) as f:
    prs = json.load(f)

if args[:2] == ["auth", "status"]:
    print("Logged in to github.com account me (keyring)")
elif args[:2] == ["repo", "view"]:
    print(json.dumps({"mergeCommitAllowed": True, "defaultBranchRef": {"name": "main"}}))
elif args[:2] == ["api", "user"]:
    print("me")
elif args[:2] == ["api", "graphql"]:
    print(json.dumps({"data": {"repository": None}}))
elif args[:2] == ["issue", "list"]:
    print("[]")
elif args[:2] == ["pr", "list"]:
    if "--head" in args:
        prs = [p for p in prs if p["headRefName"] == args[args.index("--head") + 1]]
    if "--author" in args:
        prs = [p for p in prs if p["author"]["login"] == "me"]
    print(json.dumps(prs))
elif args[:2] == ["pr", "view"]:
    for item in prs:
        if str(item["number"]) == args[2]:
            print(json.dumps(item))
            sys.exit(0)
    sys.exit(1)
"#;

fn has_dock(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle) -> bool {
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.try_find("workspace-tools-dock").is_some()
    })
    .expect("update window")
}

#[gpui_kit::test]
fn right_dock_is_scoped_per_terminal(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    cx.update(|cx| init_app(&gh.core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    let model = cx.update(|cx| shell.read(cx).model().clone());
    let open = |cx: &mut TestAppContext| {
        model.update(cx, |m, cx| {
            m.open_terminal(Some(gh.project.id), cx);
            m.selected_tab_id.expect("selected tab")
        })
    };
    let select =
        |cx: &mut TestAppContext, tab| model.update(cx, |m, cx| m.select_terminal(tab, cx));

    let first = open(cx);
    let second = open(cx);
    assert!(
        !has_dock(cx, handle),
        "a new Terminal starts with the dock closed"
    );

    select(cx, first);
    model.update(cx, |m, cx| m.select_tool(RightTool::PullRequests, cx));
    model.update(cx, |m, cx| m.set_tools_width(Some(520.0), cx));
    assert!(has_dock(cx, handle));

    select(cx, second);
    assert!(
        !has_dock(cx, handle),
        "opening it on one leaves the other closed"
    );
    model.update(cx, |m, cx| m.select_tool(RightTool::Issues, cx));
    assert!(has_dock(cx, handle));
    assert_eq!(model.read_with(cx, |m, _| m.tools_width), Some(520.0));

    select(cx, first);
    assert!(has_dock(cx, handle));
    assert_eq!(
        model.read_with(cx, |m, _| m.active_tool()),
        RightTool::PullRequests
    );
    model.update(cx, |m, cx| m.toggle_tools(cx));
    assert!(!has_dock(cx, handle));

    select(cx, second);
    assert!(
        has_dock(cx, handle),
        "closing it on one leaves the other open"
    );
    assert_eq!(
        model.read_with(cx, |m, _| m.active_tool()),
        RightTool::Issues
    );
}

#[gpui_kit::test]
fn each_terminal_keeps_its_open_pull_request_and_unsent_comment(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let gh = GhProject::new();
    cx.update(|cx| init_app(&gh.core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 2000., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    let model = cx.update(|cx| shell.read(cx).model().clone());
    let prs = cx.update(|cx| shell.read(cx).prs_view().clone());
    let open = |cx: &mut TestAppContext| {
        model.update(cx, |m, cx| {
            m.load_projects(cx);
            m.open_terminal(Some(gh.project.id), cx);
            m.selected_tab_id.expect("selected tab")
        })
    };
    let draw = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("draw");
    };
    let shown = |cx: &mut TestAppContext| prs.read_with(cx, |p, _| p.open_number());
    let comment = |cx: &mut TestAppContext| prs.read_with(cx, |p, cx| p.comment_text(cx));
    let type_comment = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("pr-tab-conversation", cx);
            window.render_frame(cx);
            prs.update(cx, |p, cx| p.focus_comment(window, cx));
            window.render_frame(cx);
        })
        .expect("focus comment");
        cx.simulate_input(handle, text);
    };

    let first = open(cx);
    model.update(cx, |m, cx| m.select_tool(RightTool::PullRequests, cx));
    draw(cx);
    prs.update(cx, |p, cx| p.open_detail(10, cx));
    draw(cx);
    type_comment(cx, "for ten");

    let second = open(cx);
    model.update(cx, |m, cx| m.select_tool(RightTool::PullRequests, cx));
    draw(cx);
    assert_eq!(shown(cx), None, "a new Terminal shows the list");
    prs.update(cx, |p, cx| p.open_detail(11, cx));
    draw(cx);
    assert_eq!(comment(cx), "", "a comment belongs to its pull request");
    type_comment(cx, "for eleven");

    model.update(cx, |m, cx| m.select_terminal(first, cx));
    draw(cx);
    assert_eq!(shown(cx), Some(10));
    assert_eq!(comment(cx), "for ten");

    model.update(cx, |m, cx| m.select_terminal(second, cx));
    draw(cx);
    assert_eq!(shown(cx), Some(11));
    assert_eq!(comment(cx), "for eleven");
}

/// Newer than any command a test runs, and older than all of them.
const NEW: &str = "2099-01-01T00:00:00Z";
const OLD: &str = "2026-01-01T00:00:00Z";

/// A shell over a [`GhProject`], as the pull request tests drive it.
struct DockHarness {
    handle: gpui_kit::AnyWindowHandle,
    model: Entity<WorkspaceModel>,
    prs: Entity<oxide_github_ui::pull_requests::surface::PullRequestsSurface>,
    /// When the command or turn the sightings come from started.
    since: std::time::SystemTime,
}

impl DockHarness {
    fn new(gh: &GhProject, cx: &mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        cx.update(|cx| init_app(&gh.core, UiStorage::in_memory(), cx));
        let (handle, shell) = open_test_window(cx, 1280., 2000., |window, cx| {
            cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
        });
        let model = cx.update(|cx| shell.read(cx).model().clone());
        let prs = cx.update(|cx| shell.read(cx).prs_view().clone());
        model.update(cx, |m, cx| m.load_projects(cx));
        let harness = Self {
            handle,
            model,
            prs,
            since: std::time::SystemTime::now(),
        };
        harness.draw(cx);
        harness
    }

    fn draw(&self, cx: &mut TestAppContext) {
        cx.run_until_parked();
        cx.update_window(self.handle, |_, window, cx| window.render_frame(cx))
            .expect("draw");
        cx.run_until_parked();
    }

    fn open_terminal(&self, project: Option<u32>, cx: &mut TestAppContext) -> u32 {
        let tab = self.model.update(cx, |m, cx| {
            m.open_terminal(project, cx);
            m.selected_tab_id.expect("selected tab")
        });
        self.draw(cx);
        tab
    }

    fn select(&self, tab: u32, cx: &mut TestAppContext) {
        self.model.update(cx, |m, cx| m.select_terminal(tab, cx));
        self.draw(cx);
    }

    fn link(&self, tab: u32, number: u32, cx: &mut TestAppContext) {
        let sighting = PullRequestSighting::Link {
            url: format!("https://github.com/fake/repo/pull/{number}"),
            since: self.since,
        };
        self.sight(tab, sighting, cx);
    }

    fn turn_ended(&self, tab: u32, cx: &mut TestAppContext) {
        let sighting = PullRequestSighting::TurnEnded { since: self.since };
        self.sight(tab, sighting, cx);
    }

    fn sight(&self, tab: u32, sighting: PullRequestSighting, cx: &mut TestAppContext) {
        self.model
            .update(cx, |m, cx| m.pull_request_sighted(tab, sighting, cx));
        self.draw(cx);
    }

    fn dock_open(&self, cx: &mut TestAppContext) -> bool {
        self.model.read_with(cx, |m, _| m.show_tools())
    }

    fn shown(&self, cx: &mut TestAppContext) -> Option<u32> {
        self.prs.read_with(cx, |p, _| p.open_number())
    }

    fn assert_nothing_opened(&self, why: &str, cx: &mut TestAppContext) {
        assert!(!self.dock_open(cx), "{why}");
        assert_eq!(self.shown(cx), None, "{why}");
    }

    /// Has a reporting agent run in `tab`, in `folder`.
    fn run_agent(&self, gh: &GhProject, tab: u32, cx: &mut TestAppContext) {
        let folder = gh.repo_dir.to_string_lossy().into_owned();
        self.model.update(cx, |m, cx| {
            m.update_terminal_place(
                tab,
                oxide_core::TerminalPlace {
                    folder,
                    project_id: Some(gh.project.id),
                    repository: None,
                },
                cx,
            );
            m.set_terminal_running(
                tab,
                Some(RunningProgram {
                    command: "claude".into(),
                    agent: oxide_terminal_ui::agent_icons::detect_cli_agent(Some("claude")),
                    session: None,
                }),
                cx,
            );
        });
        self.draw(cx);
    }
}

#[gpui_kit::test]
fn a_new_pull_request_waits_in_the_dock_of_its_background_terminal(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    let ui = DockHarness::new(&gh, cx);
    let first = ui.open_terminal(Some(gh.project.id), cx);
    let second = ui.open_terminal(Some(gh.project.id), cx);
    gh.set_pull_requests(&[(10, "me", OLD, "feat/first"), (12, "me", NEW, "feat/new")]);
    let focused = cx
        .update_window(ui.handle, |_, window, cx| window.focused(cx))
        .expect("focus");

    ui.link(first, 12, cx);

    assert_eq!(
        ui.model.read_with(cx, |m, _| m.selected_tab_id),
        Some(second)
    );
    ui.assert_nothing_opened("the other Terminal is left alone", cx);
    let focused_after = cx
        .update_window(ui.handle, |_, window, cx| window.focused(cx))
        .expect("focus");
    assert!(focused == focused_after, "focus stays where it was");

    ui.select(first, cx);
    assert!(ui.dock_open(cx));
    assert_eq!(ui.shown(cx), Some(12));

    // Once shown, the same link opens nothing again, there or elsewhere.
    ui.model.update(cx, |m, cx| m.toggle_tools(cx));
    ui.draw(cx);
    ui.link(first, 12, cx);
    assert!(!ui.dock_open(cx), "a dock the user closed stays closed");
    ui.select(second, cx);
    ui.link(second, 12, cx);
    ui.assert_nothing_opened("the first Terminal to show it keeps it", cx);
}

#[gpui_kit::test]
fn an_open_dock_switches_to_the_new_pull_request_and_the_list_includes_it(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    let ui = DockHarness::new(&gh, cx);
    let tab = ui.open_terminal(Some(gh.project.id), cx);
    ui.model
        .update(cx, |m, cx| m.select_tool(RightTool::Issues, cx));
    ui.draw(cx);
    gh.set_pull_requests(&[
        (10, "me", OLD, "feat/first"),
        (12, "me", NEW, "feat/new"),
        (13, "me", NEW, "feat/newer"),
    ]);

    // Several from one command: the last one stays, however their checks come back.
    ui.link(tab, 13, cx);
    ui.link(tab, 12, cx);

    assert_eq!(
        ui.model.read_with(cx, |m, _| m.active_tool()),
        RightTool::PullRequests
    );
    assert_eq!(ui.shown(cx), Some(13));
    cx.update_window(ui.handle, |_, window, cx| {
        window.click("dock-tab-prs", cx);
        window.render_frame(cx);
    })
    .expect("back to the list");
    ui.draw(cx);
    cx.update_window(ui.handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-row-13").is_some());
    })
    .expect("listed");
}

#[gpui_kit::test]
fn only_the_users_new_pull_requests_of_the_project_open(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    let ui = DockHarness::new(&gh, cx);
    let home = ui.open_terminal(None, cx);
    gh.set_pull_requests(&[
        (10, "me", OLD, "feat/first"),
        (11, "bob", NEW, "feat/theirs"),
        (12, "me", NEW, "feat/new"),
    ]);
    ui.link(home, 12, cx);
    ui.assert_nothing_opened("a Terminal of no Project", cx);

    let tab = ui.open_terminal(Some(gh.project.id), cx);
    ui.link(tab, 11, cx);
    ui.assert_nothing_opened("another author", cx);
    ui.link(tab, 10, cx);
    ui.assert_nothing_opened("opened before the command", cx);
    ui.sight(
        tab,
        PullRequestSighting::Link {
            url: "https://github.com/fake/other/pull/12".into(),
            since: std::time::SystemTime::now(),
        },
        cx,
    );
    ui.assert_nothing_opened("another repository", cx);
}

#[gpui_kit::test]
fn the_end_of_a_turn_finds_the_new_pull_request_of_the_branch(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    let ui = DockHarness::new(&gh, cx);
    let first = ui.open_terminal(Some(gh.project.id), cx);
    let second = ui.open_terminal(Some(gh.project.id), cx);
    ui.run_agent(&gh, first, cx);
    ui.run_agent(&gh, second, cx);
    gh.set_pull_requests(&[(12, "me", NEW, "main")]);

    ui.turn_ended(second, cx);
    ui.assert_nothing_opened("two agents share the branch", cx);

    ui.model
        .update(cx, |m, cx| m.set_terminal_running(first, None, cx));
    ui.turn_ended(second, cx);
    assert!(ui.dock_open(cx));
    assert_eq!(ui.shown(cx), Some(12));
}

#[gpui_kit::test]
fn a_half_filled_new_pull_request_survives_the_switch(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    let ui = DockHarness::new(&gh, cx);
    let tab = ui.open_terminal(Some(gh.project.id), cx);
    ui.model
        .update(cx, |m, cx| m.select_tool(RightTool::PullRequests, cx));
    ui.draw(cx);
    let start_create = |cx: &mut TestAppContext| {
        cx.update_window(ui.handle, |_, window, cx| {
            ui.prs.update(cx, |p, cx| p.start_create(window, cx));
        })
        .expect("start create");
        ui.draw(cx);
    };
    let title = |cx: &mut TestAppContext| ui.prs.read_with(cx, |p, cx| p.create_title(cx));
    start_create(cx);
    cx.update_window(ui.handle, |_, window, cx| {
        ui.prs.update(cx, |p, cx| p.focus_create_title(window, cx));
        window.render_frame(cx);
    })
    .expect("focus title");
    cx.simulate_input(ui.handle, " half written");
    let typed = title(cx);
    assert!(typed.contains("half written"), "{typed}");

    gh.set_pull_requests(&[(12, "me", NEW, "feat/new")]);
    ui.link(tab, 12, cx);
    assert_eq!(ui.shown(cx), Some(12));

    start_create(cx);
    assert_eq!(title(cx), typed);
}

#[gpui_kit::test]
fn with_the_setting_off_no_dock_opens(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    let ui = DockHarness::new(&gh, cx);
    let tab = ui.open_terminal(Some(gh.project.id), cx);
    gh.set_pull_requests(&[(12, "me", NEW, "main")]);
    cx.update(|cx| {
        let storage = &oxide_ui::bridge::CoreGlobal::read(cx).storage;
        assert!(
            oxide_ui::preferences::auto_open_pull_requests(storage),
            "on by default"
        );
        oxide_ui::preferences::set_auto_open_pull_requests(storage, false);
    });
    ui.run_agent(&gh, tab, cx);

    ui.link(tab, 12, cx);
    ui.turn_ended(tab, cx);

    ui.assert_nothing_opened("the setting is off", cx);
}

#[gpui_kit::test]
fn settings_has_a_switch_for_opening_new_pull_requests(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    let ui = DockHarness::new(&gh, cx);
    ui.model.update(cx, |m, cx| m.toggle_settings(cx));
    ui.draw(cx);
    let click = |id: &'static str, cx: &mut TestAppContext| {
        cx.update_window(ui.handle, |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .expect("click");
        ui.draw(cx);
    };
    let enabled = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            oxide_ui::preferences::auto_open_pull_requests(
                &oxide_ui::bridge::CoreGlobal::read(cx).storage,
            )
        })
    };

    click("settings-tab-github", cx);
    click("settings-auto-open-pull-requests", cx);
    assert!(!enabled(cx));
    click("settings-auto-open-pull-requests", cx);
    assert!(enabled(cx));
}

#[gpui_kit::test]
fn empty_terminal_centre_shows_projects_and_opens_on_click(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let p1_dir = temp.path().join("alpha");
    let p2_dir = temp.path().join("beta");
    std::fs::create_dir_all(&p1_dir).expect("create p1 dir");
    std::fs::create_dir_all(&p2_dir).expect("create p2 dir");
    let project1 = core
        .add_project(p1_dir.to_str().expect("utf8 path"))
        .expect("add project1");
    let project2 = core
        .add_project(p2_dir.to_str().expect("utf8 path"))
        .expect("add project2");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let model = shell.read(cx).model().clone();
        let initial_tabs: Vec<u32> = model.read(cx).tabs.iter().map(|t| t.id).collect();
        for id in initial_tabs {
            model.update(cx, |m, cx| m.request_close_terminal(id, window, cx));
        }
        window.render_frame(cx);
        assert!(window.try_find("empty-terminal-centre").is_some());
        assert!(
            window
                .try_find(("empty-state-project", project1.id))
                .is_some()
        );
        assert!(
            window
                .try_find(("empty-state-project", project2.id))
                .is_some()
        );

        // Clicking a project opens a terminal for it and leaves the empty state.
        window.click(("empty-state-project", project2.id), cx);
        assert_eq!(
            shell.read(cx).model().read(cx).tabs.len(),
            1,
            "clicking empty-state-project must open a tab"
        );
    })
    .expect("update window");

    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("empty-terminal-centre").is_none());
        let tab_id = shell
            .read(cx)
            .model()
            .read(cx)
            .selected_tab_id
            .expect("opened tab");

        // Hovering the terminal row reveals its close button immediately.
        window.hover(("sidebar-terminal", tab_id), cx);
        assert!(
            window
                .try_find(("sidebar-close-terminal", tab_id))
                .is_some()
        );
        window.click(("sidebar-close-terminal", tab_id), cx);
    })
    .expect("update window");

    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("empty-terminal-centre").is_some());
        assert!(
            window
                .try_find(("empty-state-project", project2.id))
                .is_some()
        );
        assert!(
            window
                .try_find(("empty-state-project", project1.id))
                .is_none(),
            "once a project has been opened, only recent projects are shown"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn sidebar_terminals_and_projects_reorder_via_drag_and_drop(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
    use oxide_terminal_ui::sidebar_entries::{SidebarEntry, SidebarTopKey, sidebar_entries};
    use oxide_ui::shortcuts::NextTerminal;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let p1_dir = temp.path().join("alpha");
    let p2_dir = temp.path().join("beta");
    let p3_dir = temp.path().join("gamma");
    std::fs::create_dir_all(&p1_dir).expect("create p1 dir");
    std::fs::create_dir_all(&p2_dir).expect("create p2 dir");
    std::fs::create_dir_all(&p3_dir).expect("create p3 dir");
    let p1 = core
        .add_project(p1_dir.to_str().expect("utf8 path"))
        .expect("add p1");
    let p2 = core
        .add_project(p2_dir.to_str().expect("utf8 path"))
        .expect("add p2");
    let p3 = core
        .add_project(p3_dir.to_str().expect("utf8 path"))
        .expect("add p3");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        // Initial tab 1 is projectless. Add 3 tabs in p1, 2 tabs in p2, 1 tab in p3, and 1 projectless.
        model.update(cx, |m, cx| {
            m.open_terminal(Some(p1.id), cx); // 2
            m.open_terminal(Some(p1.id), cx); // 3
            m.open_terminal(Some(p1.id), cx); // 4
            m.open_terminal(Some(p2.id), cx); // 5
            m.open_terminal(Some(p2.id), cx); // 6
            m.open_terminal(Some(p3.id), cx); // 7 (single-terminal project)
            m.open_terminal(None, cx); // 8 (single projectless)
        });
        window.render_frame(cx);

        // 1) Reorder terminals within multi-terminal Project p1: drag tab 2 below tab 4.
        let from_2 = window.find(("sidebar-terminal", 2u32)).bounds().center();
        let b4 = window.find(("sidebar-terminal", 4u32)).bounds();
        let below_4 = point(b4.center().x, b4.bottom() - px(2.0));
        window.drag(from_2, below_4, cx);
        window.render_frame(cx);

        model.read_with(cx, |m, _| {
            let entries = sidebar_entries(&m.tabs, &m.projects);
            let top_keys: Vec<SidebarTopKey> = entries.iter().map(SidebarEntry::top_key).collect();
            assert_eq!(
                top_keys,
                vec![
                    SidebarTopKey::Terminal(1),
                    SidebarTopKey::Project(p1.id),
                    SidebarTopKey::Project(p2.id),
                    SidebarTopKey::Project(p3.id),
                    SidebarTopKey::Terminal(8),
                ]
            );
            match &entries[1] {
                SidebarEntry::Group { tabs, .. } => {
                    let ids: Vec<u32> = tabs.iter().map(|t| t.id).collect();
                    assert_eq!(ids, vec![3, 4, 2]);
                }
                _ => panic!("expected p1 group"),
            }
        });

        // Verify NextTerminal follows the new sidebar order.
        model.update(cx, |m, cx| m.select_terminal(3, cx));
        let focus = shell.read(cx).focus_handle().clone();
        focus.focus(window, cx);
        window.render_frame(cx);
        focus.dispatch_action(&NextTerminal, window, cx);
        window.render_frame(cx);
        assert_eq!(model.read(cx).selected_tab_id, Some(4));
        focus.dispatch_action(&NextTerminal, window, cx);
        window.render_frame(cx);
        assert_eq!(model.read(cx).selected_tab_id, Some(2));

        // 2) Dragging child terminal of p1 outside p1 (onto p2) does NOT move it into p2.
        let from_3 = window.find(("sidebar-terminal", 3u32)).bounds().center();
        let onto_p2 = window.find(("sidebar-group", p2.id)).bounds().center();
        window.drag(from_3, onto_p2, cx);
        window.render_frame(cx);
        model.read_with(cx, |m, _| {
            let p1_ids: Vec<u32> = m
                .tabs
                .iter()
                .filter(|t| t.project_id == Some(p1.id))
                .map(|t| t.id)
                .collect();
            assert_eq!(p1_ids, vec![3, 4, 2]);
        });

        // 3) Reorder unfolded Project group p1 below Project group p2 by dragging group header.
        let p1_header = window.find(("sidebar-group", p1.id)).bounds().center();
        let b6 = window.find(("sidebar-terminal", 6u32)).bounds();
        let p2_last = point(b6.center().x, b6.bottom() - px(2.0));
        window.drag(p1_header, p2_last, cx);
        window.render_frame(cx);

        model.read_with(cx, |m, _| {
            let entries = sidebar_entries(&m.tabs, &m.projects);
            let top_keys: Vec<SidebarTopKey> = entries.iter().map(SidebarEntry::top_key).collect();
            assert_eq!(
                top_keys,
                vec![
                    SidebarTopKey::Terminal(1),
                    SidebarTopKey::Project(p2.id),
                    SidebarTopKey::Project(p1.id),
                    SidebarTopKey::Project(p3.id),
                    SidebarTopKey::Terminal(8),
                ]
            );
        });

        // 4) Fold p1 and reorder folded p1 above p2.
        window.click(("sidebar-group", p1.id), cx);
        window.render_frame(cx);
        assert!(model.read(cx).folded_projects.contains(&p1.id));

        let p1_folded_header = window.find(("sidebar-group", p1.id)).bounds().center();
        let bp2 = window.find(("sidebar-group", p2.id)).bounds();
        let above_p2 = point(bp2.center().x, bp2.top() + px(2.0));
        window.drag(p1_folded_header, above_p2, cx);
        window.render_frame(cx);

        model.read_with(cx, |m, _| {
            let entries = sidebar_entries(&m.tabs, &m.projects);
            let top_keys: Vec<SidebarTopKey> = entries.iter().map(SidebarEntry::top_key).collect();
            assert_eq!(
                top_keys,
                vec![
                    SidebarTopKey::Terminal(1),
                    SidebarTopKey::Project(p1.id),
                    SidebarTopKey::Project(p2.id),
                    SidebarTopKey::Project(p3.id),
                    SidebarTopKey::Terminal(8),
                ]
            );
        });

        // 5) Reorder single open terminals: projectless tab 8 to top, and single-terminal project p3 above p2.
        let from_8 = window.find(("sidebar-terminal", 8u32)).bounds().center();
        let b1 = window.find(("sidebar-terminal", 1u32)).bounds();
        let above_1 = point(b1.center().x, b1.top() + px(2.0));
        window.drag(from_8, above_1, cx);
        window.render_frame(cx);

        let from_p3 = window.find(("sidebar-terminal", 7u32)).bounds().center();
        let bp2_again = window.find(("sidebar-group", p2.id)).bounds();
        let above_p2_again = point(bp2_again.center().x, bp2_again.top() + px(2.0));
        window.drag(from_p3, above_p2_again, cx);
        window.render_frame(cx);

        let expected_top = vec![
            SidebarTopKey::Terminal(8),
            SidebarTopKey::Terminal(1),
            SidebarTopKey::Project(p1.id),
            SidebarTopKey::Project(p3.id),
            SidebarTopKey::Project(p2.id),
        ];
        model.read_with(cx, |m, _| {
            let entries = sidebar_entries(&m.tabs, &m.projects);
            let top_keys: Vec<SidebarTopKey> = entries.iter().map(SidebarEntry::top_key).collect();
            assert_eq!(top_keys, expected_top);
        });

        // Dragging outside the sidebar cancels without reordering.
        let from_8_cancel = window.find(("sidebar-terminal", 8u32)).bounds().center();
        window.drag(from_8_cancel, point(px(600.), from_8_cancel.y), cx);
        window.render_frame(cx);
        model.read_with(cx, |m, _| {
            let entries = sidebar_entries(&m.tabs, &m.projects);
            let top_keys: Vec<SidebarTopKey> = entries.iter().map(SidebarEntry::top_key).collect();
            assert_eq!(top_keys, expected_top);
        });

        // 6) Verify live drop indicator appears mid-drag and disappears on release,
        //    and click/double-click still work normally.
        let start = window.find(("sidebar-terminal", 8u32)).bounds().center();
        let b7 = window.find(("sidebar-terminal", 7u32)).bounds();
        let target = point(b7.center().x, b7.bottom() - px(2.0));
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: start,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: start + point(px(0.), px(12.)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: target,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(
            window.try_find("sidebar-drop-indicator").is_some(),
            "drop indicator must be visible while hovering a valid landing slot"
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: target,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(
            window.try_find("sidebar-drop-indicator").is_none(),
            "drop indicator must disappear after drop"
        );

        // Click selects terminal and double-click opens inline rename.
        window.click(("sidebar-terminal", 1u32), cx);
        window.render_frame(cx);
        assert_eq!(model.read(cx).selected_tab_id, Some(1));
        window.double_click(("sidebar-terminal", 1u32), cx);
        window.render_frame(cx);
        assert!(window.try_find("terminal-rename-input").is_some());
    })
    .expect("update window");
}

fn dispatch_middle_mouse(
    window: &mut Window,
    down_at: gpui_kit::Point<gpui_kit::Pixels>,
    up_at: gpui_kit::Point<gpui_kit::Pixels>,
    cx: &mut gpui_kit::App,
) {
    window.dispatch_event(
        gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
            button: MouseButton::Middle,
            position: down_at,
            modifiers: gpui_kit::Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }),
        cx,
    );
    window.dispatch_event(
        gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
            button: MouseButton::Middle,
            position: up_at,
            modifiers: gpui_kit::Modifiers::default(),
            click_count: 1,
        }),
        cx,
    );
}

#[gpui_kit::test]
fn middle_click_on_sidebar_terminal_closes_it(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project_dir = temp.path().join("proj");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let project = core
        .add_project(project_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            let initial_ids: Vec<u32> = m.tabs.iter().map(|t| t.id).collect();
            for id in initial_ids {
                m.close_terminal(id, cx);
            }
            m.open_terminal(Some(project.id), cx);
            m.open_terminal(Some(project.id), cx);
        });
        window.render_frame(cx);
        let tabs = &model.read(cx).tabs;
        assert_eq!(tabs.len(), 2);
        let first_tab_id = tabs[0].id;
        let second_tab_id = tabs[1].id;

        // Pressing middle mouse on a terminal and releasing outside does not close it.
        let center = window
            .find(("sidebar-terminal", first_tab_id))
            .bounds()
            .center();
        let outside = point(px(1200.0), px(700.0));
        dispatch_middle_mouse(window, center, outside, cx);
        window.render_frame(cx);
        assert_eq!(model.read(cx).tabs.len(), 2);

        // Middle-clicking a terminal row closes it.
        dispatch_middle_mouse(window, center, center, cx);
        window.render_frame(cx);
        let tabs = &model.read(cx).tabs;
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].id, second_tab_id);
        assert!(
            window
                .try_find(("sidebar-terminal", first_tab_id))
                .is_none()
        );
        assert!(
            window
                .try_find(("sidebar-terminal", second_tab_id))
                .is_some()
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn right_dock_tabs_are_keyboard_focusable_and_switchable(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.toggle_tools(cx));
        window.render_frame(cx);
        assert!(window.try_find("dock-tab-issues").is_some());
        assert!(window.try_find("dock-tab-prs").is_some());
        assert_eq!(
            window.find("dock-tab-issues").focused(),
            Some(false),
            "dock-tab-issues must track focus"
        );
        assert_eq!(
            window.find("dock-tab-prs").focused(),
            Some(false),
            "dock-tab-prs must track focus"
        );

        // Focus dock-tab-issues and verify it is focused.
        let issues_tab_fh = shell.read(cx).issues_tab_focus_handle().clone();
        issues_tab_fh.focus(window, cx);
        window.render_frame(cx);
        assert_eq!(window.find("dock-tab-issues").focused(), Some(true));
    })
    .expect("update window");

    // Right arrow moves focus to dock-tab-prs.
    cx.simulate_keystrokes(handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("dock-tab-prs").focused(),
            Some(true),
            "Right arrow must move focus to dock-tab-prs"
        );
    })
    .expect("update window");

    // Enter activates PullRequests tool and focuses PullRequestsSurface.
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).model().read(cx).active_tool(),
            RightTool::PullRequests,
            "Enter on dock-tab-prs must select PullRequests"
        );
        // Re-focus dock-tab-prs, then Left arrow moves focus back to dock-tab-issues.
        let prs_tab_fh = shell.read(cx).prs_tab_focus_handle().clone();
        prs_tab_fh.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("update window");

    // Left arrow moves focus back to dock-tab-issues, Space activates Issues tool.
    cx.simulate_keystrokes(handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("dock-tab-issues").focused(),
            Some(true),
            "Left arrow must move focus back to dock-tab-issues"
        );
    })
    .expect("update window");

    press_key(cx, handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).model().read(cx).active_tool(),
            RightTool::Issues,
            "Space on dock-tab-issues must select Issues"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn titlebar_buttons_are_keyboard_reachable(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.toggle_sidebar(cx);
            m.open_error = Some("Sample error".to_string());
            cx.notify();
        });
        window.render_frame(cx);

        let root_fh = shell.read(cx).focus_handle().clone();
        root_fh.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("update window");

    let mut reached = std::collections::HashSet::new();
    for _ in 0..16 {
        cx.simulate_keystrokes(handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for id in [
                "titlebar-show-sidebar",
                "titlebar-error-dismiss",
                "titlebar-open-settings",
                "titlebar-toggle-dock",
            ] {
                if window.find(id).focused() == Some(true) {
                    reached.insert(id);
                }
            }
        })
        .expect("update window");
        if reached.len() == 4 {
            break;
        }
    }
    assert_eq!(
        reached.len(),
        4,
        "Tab traversal must reach all visible titlebar buttons; reached: {reached:?}"
    );
}

#[gpui_kit::test]
fn f6_and_shift_f6_cycle_across_visible_working_regions(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1500., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
            m.select_tool(RightTool::Issues, cx);
        });
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, window, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // Return focus to the active Terminal to start the cycle.
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        tv.update(cx, |v, cx| v.focus_for_input(window, cx));
        window.render_frame(cx);
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");

    // F6: Terminal -> Code -> Issues -> Footer -> Terminals -> Files -> Terminal.
    cx.simulate_keystrokes(handle, "f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(
            cv.read(cx).has_focus(window, cx),
            "F6 from Terminal must focus Code half"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("issues-surface").focused(),
            Some(true),
            "F6 from Code half must focus active right dock Surface"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("footer-oxygen").focused(),
            Some(true),
            "F6 from Right dock must focus the Footer"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("sidebar-terminals").focused(),
            Some(true),
            "F6 from the Footer must focus Terminals view"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("files-view").focused(),
            Some(true),
            "F6 from Terminals view must focus Files view"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "F6 from Files view must wrap back to Terminal half"
        );
    })
    .expect("update window");

    // Shift+F6 reverses: Terminal -> Files -> Terminals -> Footer -> Issues -> Code -> Terminal.
    cx.simulate_keystrokes(handle, "shift-f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "shift-f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("sidebar-terminals").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "shift-f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("footer-oxygen").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "shift-f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("issues-surface").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "shift-f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(cv.read(cx).has_focus(window, cx));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "shift-f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");
}

#[gpui_kit::test]
fn direct_region_shortcuts_expand_hidden_regions_and_toggle_centre_half(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1500., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
            m.toggle_sidebar(cx); // hide sidebar
        });
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, window, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!shell.read(cx).model().read(cx).show_sidebar);
    })
    .expect("update window");

    // FocusTerminalsView expands hidden sidebar and focuses Terminals view.
    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-u"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_sidebar);
        assert_eq!(window.find("sidebar-terminals").focused(), Some(true));
    })
    .expect("update window");

    // Hide sidebar again, OpenFiles expands it and focuses Files view.
    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.toggle_sidebar(cx));
        window.render_frame(cx);
    })
    .expect("update window");
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-e"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_sidebar);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("update window");

    // OpenIssues / OpenPullRequests open right dock and move focus into the Surface.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-i"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_tools());
        assert_eq!(window.find("issues-surface").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, &format!("{mod_shift}-g"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("prs-surface").focused(), Some(true));
    })
    .expect("update window");

    // OpenSettings focuses SettingsView.
    let mod_comma = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };
    cx.simulate_keystrokes(handle, mod_comma);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_settings);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");

    // Closing Settings restores focus to Terminal.
    cx.simulate_keystrokes(handle, mod_comma);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!shell.read(cx).model().read(cx).show_settings);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");

    // Maximize Terminal half -> Code half hidden -> FocusCodeHalf reveals and focuses Code half.
    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.toggle_maximize_half(Half::Terminal, cx));
        window.render_frame(cx);
        assert!(window.try_find("workspace-code-half").is_none());
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, &format!("{mod_shift}-d"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-code-half").is_some());
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(cv.read(cx).has_focus(window, cx));
    })
    .expect("update window");

    // ToggleCentreHalf bounces between Code half and Terminal half.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-r"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, &format!("{mod_shift}-r"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(cv.read(cx).has_focus(window, cx));
    })
    .expect("update window");
}

#[gpui_kit::test]
fn narrow_window_switches_centre_half_and_focuses_on_toggle_or_direct_jump(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    // 800px wide with sidebar (~240px) leaves < 720px centre -> narrow-half-switcher active.
    let (handle, shell) = open_test_window(cx, 800., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.open_terminal_for_project(project.id, cx));
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, window, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // Reset to Terminal half in narrow mode.
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.set_last_half(Half::Terminal, cx));
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        tv.update(cx, |v, cx| v.focus_for_input(window, cx));
        window.render_frame(cx);
        assert!(window.try_find("narrow-half-switcher").is_some());
        assert!(window.try_find("workspace-code-half").is_none());
    })
    .expect("update window");

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };

    // ToggleCentreHalf switches narrow switcher to Code and focuses Code half.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-r"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-code-half").is_some());
        assert!(window.try_find("workspace-terminal-half").is_none());
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(cv.read(cx).has_focus(window, cx));
    })
    .expect("update window");

    // FocusTerminalHalf switches narrow switcher back to Terminal and focuses Terminal.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-j"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-terminal-half").is_some());
        assert!(window.try_find("workspace-code-half").is_none());
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");
}

#[gpui_kit::test]
fn hiding_focused_region_or_closing_last_tab_restores_focus_deterministically(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1500., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.open_terminal_for_project(project.id, cx));
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, window, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };

    // 1. Focus Files view, then hide sidebar -> focus restores to active Terminal.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-e"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, &format!("{mod_shift}-b"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!shell.read(cx).model().read(cx).show_sidebar);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "hiding focused sidebar must restore focus to active Terminal"
        );
    })
    .expect("update window");

    // 2. Focus IssuesSurface, then hide right dock -> focus restores to active Terminal.
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(oxide_ui::shortcuts::OpenIssues), cx);
    })
    .expect("update window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("issues-surface").focused(), Some(true));
        window.dispatch_action(Box::new(oxide_ui::shortcuts::ToggleTools), cx);
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!shell.read(cx).model().read(cx).show_tools());
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "hiding focused right dock must restore focus to active Terminal"
        );
    })
    .expect("update window");

    // 3. Focus Code half, then maximize Terminal half -> focus restores to active Terminal.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-d"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(cv.read(cx).has_focus(window, cx));
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.toggle_maximize_half(Half::Terminal, cx));
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-code-half").is_none());
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "maximizing Terminal while Code is focused must restore focus to Terminal"
        );
    })
    .expect("update window");

    // 4. Unmaximize, focus Code half, close last file tab -> focus restores to active Terminal.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-d"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(cv.read(cx).has_focus(window, cx));
        cv.update(cx, |v, cx| v.request_close_tab("main.rs", window, cx));
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-code-half").is_none());
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "closing last file tab must restore focus to active Terminal"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn escape_from_non_terminal_landmark_returns_focus_to_active_terminal(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1500., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.open_terminal_for_project(project.id, cx));
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, window, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };

    for (label, shortcut) in [
        ("Terminals view", format!("{mod_shift}-u")),
        ("Files view", format!("{mod_shift}-e")),
        ("Pull requests surface", format!("{mod_shift}-g")),
        ("Code half", format!("{mod_shift}-d")),
    ] {
        cx.simulate_keystrokes(handle, &shortcut);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let tv = shell
                .read(cx)
                .active_terminal_view(cx)
                .expect("terminal view");
            assert!(
                !tv.read(cx).has_input_focus(window, cx),
                "{label} should have taken focus away from Terminal"
            );
        })
        .expect("update window");

        cx.simulate_keystrokes(handle, "escape");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let tv = shell
                .read(cx)
                .active_terminal_view(cx)
                .expect("terminal view");
            assert!(
                tv.read(cx).has_input_focus(window, cx),
                "Escape from {label} must return focus to active Terminal"
            );
        })
        .expect("update window");
    }

    // Also verify Escape from dock tab returns focus to active Terminal.
    cx.update_window(handle, |_, window, cx| {
        let tab_fh = shell.read(cx).issues_tab_focus_handle().clone();
        tab_fh.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "Escape from dock tab must return focus to active Terminal"
        );
    })
    .expect("update window");
}

fn press_key(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle, key: &'static str) {
    let keystroke = gpui_kit::Keystroke::parse(key).expect("parse keystroke");
    cx.update_window(handle, |_, window, cx| {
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
    .expect("press key");
    cx.run_until_parked();
}

#[gpui_kit::test]
fn popup_menu_keyboard_space_and_escape_restore(cx: &mut TestAppContext) {
    use gpui_kit::component::Root;
    use gpui_kit::component::button::Button;
    use gpui_kit::component::menu::ContextMenuExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    struct MenuHost {
        trigger_focus: gpui_kit::FocusHandle,
        activated: Vec<&'static str>,
    }

    impl Render for MenuHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity = cx.entity();
            div().size_full().child(
                Button::new("menu-trigger")
                    .label("Open Menu")
                    .track_focus(&self.trigger_focus)
                    .context_menu(move |menu, _, _| {
                        let e1 = entity.clone();
                        let e2 = entity.clone();
                        menu.item(context_menu_item(
                            "ctx-first",
                            "First action",
                            Some(IconName::Check),
                            true,
                            move |_, _, cx| {
                                e1.update(cx, |this, _| this.activated.push("first"));
                            },
                        ))
                        .item(context_menu_item(
                            "ctx-second",
                            "Second action",
                            None,
                            true,
                            move |_, _, cx| {
                                e2.update(cx, |this, _| this.activated.push("second"));
                            },
                        ))
                    }),
            )
        }
    }

    let view_slot: Rc<RefCell<Option<Entity<MenuHost>>>> = Rc::new(RefCell::new(None));
    let view_slot_init = Rc::clone(&view_slot);
    let (handle, _) = open_test_window(cx, 640., 480., move |window, cx| {
        let view = cx.new(|cx| MenuHost {
            trigger_focus: cx.focus_handle().tab_stop(true),
            activated: Vec::new(),
        });
        *view_slot_init.borrow_mut() = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    });
    let view = view_slot.borrow().clone().expect("menu host");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let fh = view.read(cx).trigger_focus.clone();
        fh.focus(window, cx);
        window.render_frame(cx);
        // Open context menu via right-click at trigger center (no mouse click on menu items).
        let center = window.find("menu-trigger").bounds().center();
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                position: center,
                pressed_button: None,
                modifiers: Default::default(),
            }),
            cx,
        );
        window.render_frame(cx);
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                button: MouseButton::Right,
                position: center,
                click_count: 1,
                modifiers: Default::default(),
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                button: MouseButton::Right,
                position: center,
                click_count: 1,
                modifiers: Default::default(),
            }),
            cx,
        );
    })
    .expect("dispatch right click");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
        assert_eq!(
            window.find("popup-menu").focused(),
            Some(true),
            "PopupMenu must receive focus on open"
        );
    })
    .expect("menu opened");

    // Down twice -> second item, Space activates it.
    cx.simulate_keystrokes(handle, "down down space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).activated, vec!["second"]);
        assert!(window.try_find("popup-menu").is_none());
        assert_eq!(
            window.find("menu-trigger").focused(),
            Some(true),
            "Focus must restore to trigger after activation"
        );
    })
    .expect("space activated");

    // Re-open context menu and dismiss with Escape -> restores focus to trigger.
    cx.update_window(handle, |_, window, cx| {
        let center = window.find("menu-trigger").bounds().center();
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                position: center,
                pressed_button: None,
                modifiers: Default::default(),
            }),
            cx,
        );
        window.render_frame(cx);
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                button: MouseButton::Right,
                position: center,
                click_count: 1,
                modifiers: Default::default(),
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                button: MouseButton::Right,
                position: center,
                click_count: 1,
                modifiers: Default::default(),
            }),
            cx,
        );
    })
    .expect("reopen dispatch");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
    })
    .expect("reopened");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
        assert_eq!(
            window.find("menu-trigger").focused(),
            Some(true),
            "Escape must restore focus to trigger"
        );
    })
    .expect("escape restored");
}

#[gpui_kit::test]
fn popover_keyboard_navigation_and_escape_restore(cx: &mut TestAppContext) {
    use gpui_kit::InteractiveElement as _;
    use gpui_kit::component::Root;
    use gpui_kit::component::button::Button;
    use gpui_kit::component::popover::Popover;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    struct PopoverHost {
        focus_handle: gpui_kit::FocusHandle,
        popover_focus: gpui_kit::FocusHandle,
        picked: Option<&'static str>,
    }

    impl Render for PopoverHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity = cx.entity();
            let pop_focus = self.popover_focus.clone();
            div().size_full().track_focus(&self.focus_handle).child(
                Popover::new("test-popover")
                    .track_focus(&self.popover_focus)
                    .trigger(Button::new("pop-trigger").label("Filter"))
                    .content(move |_, _, _| {
                        let e1 = entity.clone();
                        let e2 = entity.clone();
                        div()
                            .flex()
                            .flex_col()
                            .track_focus(&pop_focus)
                            .on_key_down(|ev, window, cx| match ev.keystroke.key.as_str() {
                                "down" => {
                                    window.focus_next(cx);
                                    cx.stop_propagation();
                                }
                                "up" => {
                                    window.focus_prev(cx);
                                    cx.stop_propagation();
                                }
                                _ => {}
                            })
                            .child(Button::new("pop-opt-a").label("Alpha").on_click(
                                move |_, _, cx| {
                                    e1.update(cx, |this, _| this.picked = Some("alpha"));
                                },
                            ))
                            .child(Button::new("pop-opt-b").label("Beta").on_click(
                                move |_, _, cx| {
                                    e2.update(cx, |this, _| this.picked = Some("beta"));
                                },
                            ))
                    }),
            )
        }
    }

    let view_slot: Rc<RefCell<Option<Entity<PopoverHost>>>> = Rc::new(RefCell::new(None));
    let view_slot_init = Rc::clone(&view_slot);
    let (handle, _) = open_test_window(cx, 640., 480., move |window, cx| {
        let view = cx.new(|cx| PopoverHost {
            focus_handle: cx.focus_handle(),
            popover_focus: cx.focus_handle(),
            picked: None,
        });
        *view_slot_init.borrow_mut() = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    });
    let view = view_slot.borrow().clone().expect("popover host");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let fh = view.read(cx).focus_handle.clone();
        fh.focus(window, cx);
    })
    .expect("init");

    // Tab to trigger, Enter opens popover, Tab/Down navigates to second option, Enter activates.
    cx.simulate_keystrokes(handle, "tab");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pop-opt-a").is_some());
    })
    .expect("popover opened");

    cx.simulate_keystrokes(handle, "down down");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).picked, Some("beta"));
    })
    .expect("option activated");

    // Escape closes popover and restores focus to trigger.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pop-opt-a").is_none());
        assert_eq!(
            window.find("pop-trigger").focused(),
            Some(true),
            "Escape must restore focus to Popover trigger"
        );
    })
    .expect("escape restored");
}

#[gpui_kit::test]
fn dialog_traps_tab_activates_enter_and_restores_focus_on_escape(cx: &mut TestAppContext) {
    use gpui_kit::component::Root;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::button::Button;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    struct DialogHost {
        trigger_focus: gpui_kit::FocusHandle,
        confirmed: usize,
    }

    impl Render for DialogHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity = cx.entity();
            div()
                .size_full()
                .child(Button::new("outside-btn").label("Outside"))
                .child(
                    Button::new("open-dlg-btn")
                        .label("Open Dialog")
                        .track_focus(&self.trigger_focus)
                        .on_click(move |_, window, cx| {
                            let e_ok = entity.clone();
                            window.open_alert_dialog(cx, move |alert, _, _| {
                                let e_ok = e_ok.clone();
                                alert
                                    .title("Confirm action")
                                    .description("Proceed?")
                                    .confirm()
                                    .ok_text("Confirm")
                                    .on_ok(move |_, _, cx| {
                                        e_ok.update(cx, |this, _| this.confirmed += 1);
                                        true
                                    })
                            });
                        }),
                )
        }
    }

    let view_slot: Rc<RefCell<Option<Entity<DialogHost>>>> = Rc::new(RefCell::new(None));
    let view_slot_init = Rc::clone(&view_slot);
    let (handle, _) = open_test_window(cx, 640., 480., move |window, cx| {
        let view = cx.new(|cx| DialogHost {
            trigger_focus: cx.focus_handle().tab_stop(true),
            confirmed: 0,
        });
        *view_slot_init.borrow_mut() = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    });
    let view = view_slot.borrow().clone().expect("dialog host");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let fh = view.read(cx).trigger_focus.clone();
        fh.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("init");

    // Enter on open-dlg-btn opens dialog.
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
    })
    .expect("dialog opened");

    // Tab several times; focus must NEVER leave the dialog to outside-btn or open-dlg-btn.
    for _ in 0..5 {
        cx.simulate_keystrokes(handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_ne!(
                window.find("outside-btn").focused(),
                Some(true),
                "Tab must be trapped inside dialog"
            );
            assert_ne!(
                window.find("open-dlg-btn").focused(),
                Some(true),
                "Tab must not escape back to trigger while dialog is open"
            );
        })
        .expect("tab trapped");
    }

    // Escape cancels dialog and restores focus to open-dlg-btn.
    cx.simulate_keystrokes(handle, "escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert_eq!(
            window.find("open-dlg-btn").focused(),
            Some(true),
            "Escape must restore focus to triggering button"
        );
    })
    .expect("escape restored");

    // Re-open with Space; AlertDialog::confirm() focuses Cancel first, so Tab to Confirm then Enter.
    press_key(cx, handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
    })
    .expect("reopened");

    press_key(cx, handle, "tab");
    press_key(cx, handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert_eq!(view.read(cx).confirmed, 1);
        assert_eq!(window.find("open-dlg-btn").focused(), Some(true));
    })
    .expect("enter confirmed");
}

#[gpui_kit::test]
fn terminals_view_keyboard_navigation_folding_and_scroll_into_view(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1000., 420., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let (proj_id, first_child_id, last_tab_id) = cx
        .update_window(handle, |_, window, cx| {
            let model = shell.read(cx).model().clone();
            let ids = model.update(cx, |m, cx| {
                m.projects = vec![oxide_core::ProjectSummary {
                    id: 10,
                    name: "alpha".into(),
                    path: temp.path().display().to_string(),
                    hidden: false,
                    missing: false,
                    last_used: None,
                }];
                m.open_terminal(Some(10), cx);
                m.open_terminal(Some(10), cx);
                for _ in 0..14 {
                    m.open_terminal(None, cx);
                }
                let first_child = m
                    .tabs
                    .iter()
                    .find(|t| t.project_id == Some(10))
                    .expect("first child")
                    .id;
                let last_tab = m.tabs.last().expect("last tab").id;
                m.select_terminal(first_child, cx);
                (10u32, first_child, last_tab)
            });
            window.render_frame(cx);
            let root_fh = shell.read(cx).focus_handle().clone();
            root_fh.focus(window, cx);
            window.render_frame(cx);
            ids
        })
        .expect("setup");

    let focus_terminals_key = if cfg!(target_os = "macos") {
        "cmd-shift-u"
    } else {
        "ctrl-shift-u"
    };
    press_key(cx, handle, focus_terminals_key);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("sidebar-terminal", first_child_id)).focused(),
            Some(true),
            "focusing Terminals view must highlight the active Terminal row"
        );
    })
    .expect("terminals view focus");

    // Left on child Terminal jumps to parent Project group header.
    press_key(cx, handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("sidebar-group", proj_id)).focused(),
            Some(true),
            "Left on child Terminal must jump to parent Project group"
        );
    })
    .expect("jump to parent group");

    // Left on unfolded group folds it; Right unfolds it; Right again steps into first child.
    press_key(cx, handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .model()
                .read(cx)
                .folded_projects
                .contains(&proj_id),
            "Left on unfolded group must fold it"
        );
        assert!(
            window
                .try_find(("sidebar-terminal", first_child_id))
                .is_none()
        );
    })
    .expect("fold group");

    press_key(cx, handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            !shell
                .read(cx)
                .model()
                .read(cx)
                .folded_projects
                .contains(&proj_id),
            "Right on folded group must unfold it"
        );
        assert_eq!(
            window.find(("sidebar-group", proj_id)).focused(),
            Some(true)
        );
    })
    .expect("unfold group");

    press_key(cx, handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("sidebar-terminal", first_child_id)).focused(),
            Some(true),
            "Right on unfolded group must step into first child Terminal"
        );
    })
    .expect("step into first child");

    // End jumps to the bottom row and scrolls it into view; Home jumps back to top.
    press_key(cx, handle, "end");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("sidebar-terminal", last_tab_id)).focused(),
            Some(true),
            "End must focus the last visible Terminal row"
        );
        let list_bounds = window.find("sidebar-terminals-list").bounds();
        let row_bounds = window.find(("sidebar-terminal", last_tab_id)).bounds();
        assert!(
            row_bounds.bottom() <= list_bounds.bottom() + px(2.0),
            "End must scroll the last row into view: row={row_bounds:?}, list={list_bounds:?}"
        );
    })
    .expect("end and scroll into view");

    press_key(cx, handle, "home");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("sidebar-terminal", 1u32)).focused(),
            Some(true),
            "Home must focus the first visible row"
        );
    })
    .expect("home");

    // Down then Enter selects Terminal and focuses Terminal half.
    press_key(cx, handle, "down");
    press_key(cx, handle, "down");
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).model().read(cx).selected_tab_id,
            Some(first_child_id)
        );
        let tv = shell.read(cx).active_terminal_view(cx).expect("active tv");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "Enter on Terminal row must focus its Terminal half"
        );
    })
    .expect("enter selects and focuses terminal");
}

#[gpui_kit::test]
fn terminals_view_f2_inline_rename_commit_cancel_and_blur(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let target_id = cx
        .update_window(handle, |_, window, cx| {
            let model = shell.read(cx).model().clone();
            let id = model.update(cx, |m, cx| {
                m.rename_terminal(1, "Original", cx);
                1u32
            });
            window.render_frame(cx);
            id
        })
        .expect("setup");

    let focus_terminals_key = if cfg!(target_os = "macos") {
        "cmd-shift-u"
    } else {
        "ctrl-shift-u"
    };
    press_key(cx, handle, focus_terminals_key);
    press_key(cx, handle, "f2");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("terminal-rename-input").is_some());
    })
    .expect("rename input open");

    // Escape cancels and returns focus to the Terminal row without changing name.
    cx.simulate_keystrokes(handle, "Cancelled");
    press_key(cx, handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("terminal-rename-input").is_none());
        let name = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.id == target_id)
            .expect("tab")
            .name
            .clone();
        assert_eq!(name, "Original");
        assert_eq!(
            window.find(("sidebar-terminal", target_id)).focused(),
            Some(true),
            "Escape from inline rename must return focus to the Terminal row"
        );
    })
    .expect("escape cancels rename");

    // F2 -> type -> Enter commits new name.
    press_key(cx, handle, "f2");
    cx.simulate_keystrokes(handle, "alpha");
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("terminal-rename-input").is_none(),
            "blur must close rename input"
        );
        let name = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.id == target_id)
            .expect("tab")
            .name
            .clone();
        assert_eq!(name, "alpha");
        assert_eq!(
            window.find(("sidebar-terminal", target_id)).focused(),
            Some(true)
        );
    })
    .expect("enter commits rename");

    // F2 -> type -> Blur (F6 to next region) commits new name.
    press_key(cx, handle, "f2");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("render rename input");
    cx.simulate_keystrokes(handle, "beta");
    cx.simulate_keystrokes(handle, "f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("render after blur");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("terminal-rename-input").is_none(),
            "blur must close rename input"
        );
        let name = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.id == target_id)
            .expect("tab")
            .name
            .clone();
        assert_eq!(name, "beta", "losing focus must commit typed rename");
    })
    .expect("blur commits rename");
}

#[gpui_kit::test]
fn terminals_view_delete_close_and_alt_arrow_reordering_with_session_restore(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.projects = vec![oxide_core::ProjectSummary {
                id: 10,
                name: "alpha".into(),
                path: temp.path().display().to_string(),
                hidden: false,
                missing: false,
                last_used: None,
            }];
            // Tabs: 1 (standalone), 2 (proj 10), 3 (proj 10)
            m.open_terminal(Some(10), cx);
            m.open_terminal(Some(10), cx);
            m.select_terminal(3, cx);
        });
        window.render_frame(cx);
    })
    .expect("setup");

    // Focus row 3 (second child of proj 10) and Alt+Up to move before 2.
    let focus_terminals_key = if cfg!(target_os = "macos") {
        "cmd-shift-u"
    } else {
        "ctrl-shift-u"
    };
    press_key(cx, handle, focus_terminals_key);
    press_key(cx, handle, "alt-up");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let ids: Vec<u32> = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, vec![1, 3, 2]);
        assert_eq!(
            window.find(("sidebar-terminal", 3u32)).focused(),
            Some(true)
        );
    })
    .expect("alt-up reorders within group");

    // Left to parent group header (proj 10), then Alt+Up to move group before standalone tab 1.
    press_key(cx, handle, "left");
    press_key(cx, handle, "alt-up");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let ids: Vec<u32> = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, vec![3, 2, 1]);
    })
    .expect("alt-up reorders top-level group");

    // Verify Session restore preserves the reordered sequence.
    let restored = cx.new(WorkspaceModel::new);
    cx.run_until_parked();
    restored.read_with(cx, |m, _| {
        let ids: Vec<u32> = m.tabs.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![3, 2, 1]);
    });

    // Step onto tab 3 and press Delete -> closes tab 3 and keeps focus on neighboring row 2.
    press_key(cx, handle, "right");
    press_key(cx, handle, "delete");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let ids: Vec<u32> = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, vec![2, 1]);
        assert_eq!(
            window.find(("sidebar-terminal", 2u32)).focused(),
            Some(true)
        );
    })
    .expect("delete closes focused terminal and preserves row focus");
}

#[gpui_kit::test]
fn terminals_view_shift_f10_context_menu_and_new_terminal_buttons_reachable(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.projects = vec![oxide_core::ProjectSummary {
                id: 10,
                name: "alpha".into(),
                path: temp.path().display().to_string(),
                hidden: false,
                missing: false,
                last_used: None,
            }];
            m.open_terminal(Some(10), cx);
            m.open_terminal(Some(10), cx);
            m.select_terminal(1, cx);
        });
        window.render_frame(cx);
    })
    .expect("setup");

    // Shift+F10 on Terminal row opens row context menu with keyboard focus inside.
    let focus_terminals_key = if cfg!(target_os = "macos") {
        "cmd-shift-u"
    } else {
        "ctrl-shift-u"
    };
    press_key(cx, handle, focus_terminals_key);
    press_key(cx, handle, "shift-f10");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("ctx-term-rename", 1u32)).is_some(),
            "Shift+F10 on Terminal row must open its context menu"
        );
        assert_eq!(
            window.find("popup-menu").focused(),
            Some(true),
            "context menu must take keyboard focus"
        );
    })
    .expect("terminal context menu open");

    press_key(cx, handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("ctx-term-rename", 1u32)).is_none());
        assert_eq!(
            window.find(("sidebar-terminal", 1u32)).focused(),
            Some(true),
            "Escape from context menu must restore focus to Terminal row"
        );
    })
    .expect("escape restores terminal row focus");

    // Down to Project group header, Shift+F10 opens group context menu.
    press_key(cx, handle, "down");
    press_key(cx, handle, "shift-f10");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("ctx-proj-new", 10u32)).is_some(),
            "Shift+F10 on Project group must open group context menu"
        );
    })
    .expect("project context menu open");

    press_key(cx, handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(("sidebar-group", 10u32)).focused(), Some(true));
    })
    .expect("escape restores group focus");

    // Tab traversal from Project group header reaches group + button; Shift+Tab reaches top New terminal button.
    let mut reached_group_plus = false;
    for _ in 0..4 {
        press_key(cx, handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            if window.find(("group-new", 10u32)).focused() == Some(true) {
                reached_group_plus = true;
            }
        })
        .expect("tab check");
        if reached_group_plus {
            break;
        }
    }
    let mut reached_top = false;
    for _ in 0..4 {
        press_key(cx, handle, "shift-tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            if window.find("sidebar-new-terminal-btn").focused() == Some(true) {
                reached_top = true;
            }
        })
        .expect("shift-tab check");
        if reached_top {
            break;
        }
    }
    assert!(
        reached_top,
        "Top New terminal button must be keyboard-reachable"
    );
    assert!(
        reached_group_plus,
        "Project group + button must be keyboard-reachable"
    );
}

#[gpui_kit::test]
fn terminals_view_direct_jump_and_attention_jump_shortcuts(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.projects = vec![oxide_core::ProjectSummary {
                id: 10,
                name: "alpha".into(),
                path: temp.path().display().to_string(),
                hidden: false,
                missing: false,
                last_used: None,
            }];
            // Sidebar order: [1 (Done), 2 (Failed, proj 10), 3 (NeedsInput, proj 10), 4 (None)]
            m.open_terminal(Some(10), cx);
            m.open_terminal(Some(10), cx);
            m.open_terminal(None, cx);
            m.tabs[0].status = Some(TerminalStatus::Done);
            m.tabs[1].status = Some(TerminalStatus::Failed);
            m.tabs[2].status = Some(TerminalStatus::NeedsInput);
            m.folded_projects.insert(10);
            m.select_terminal(4, cx);
        });
        window.render_frame(cx);
        let root_fh = shell.read(cx).focus_handle().clone();
        root_fh.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("setup");

    // Mod+2 selects 2nd Terminal in sidebar order (id 2) and unfolds group 10.
    let mod2 = if cfg!(target_os = "macos") {
        "cmd-2"
    } else {
        "ctrl-2"
    };
    press_key(cx, handle, mod2);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let m = shell.read(cx).model().read(cx);
        assert_eq!(m.selected_tab_id, Some(2));
        assert!(!m.folded_projects.contains(&10));
    })
    .expect("direct jump Mod+2");

    // Re-fold group 10 and jump to attention: selects NeedsInput (id 3) and unfolds group 10.
    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.select_terminal(4, cx);
            m.folded_projects.insert(10);
            cx.notify();
        });
        window.render_frame(cx);
    })
    .expect("refold");

    let attention_key = if cfg!(target_os = "macos") {
        "cmd-shift-a"
    } else {
        "ctrl-shift-a"
    };
    press_key(cx, handle, attention_key);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let m = shell.read(cx).model().read(cx);
        assert_eq!(m.selected_tab_id, Some(3));
        assert!(!m.folded_projects.contains(&10));
    })
    .expect("attention jump selects NeedsInput and unfolds");
}

#[gpui_kit::test]
#[allow(
    clippy::disallowed_methods,
    reason = "test fixture initializes a temporary git repository"
)]
fn terminal_branch_popover_keyboard_flow_and_escape_restore(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let run_git = |args: &[&str]| -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo_dir)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    run_git(&["init", "-b", "main"]);
    std::fs::write(repo_dir.join("README.md"), "hello\n").expect("write readme");
    run_git(&["add", "README.md"]);
    run_git(&["commit", "-m", "init"]);
    run_git(&["branch", "alpha"]);
    run_git(&["branch", "zeta"]);

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let summary = core
        .start_block_terminal(Some(project.id))
        .expect("start block terminal");
    wait_until(cx, "core terminal_branches ready", |_| {
        core.terminal_branches(summary.id).is_ok()
    });
    cx.update_window(handle, |_, window, cx| {
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        tv.update(cx, |tv, cx| {
            tv.attach_shell_branch_for_test(
                summary.id,
                oxide_core::TerminalBranch {
                    name: Some("main".to_string()),
                    commit: None,
                    default_branch: Some("main".to_string()),
                    upstream: None,
                    upstream_gone: false,
                    ahead: 0,
                    behind: 0,
                    behind_default: 0,
                    dirty: false,
                    added: 0,
                    removed: 0,
                    operation: None,
                },
                cx,
            );
        });
        window.render_frame(cx);
    })
    .expect("attach shell branch");

    wait_until(cx, "terminal branch chip ready", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.try_find("terminal-branch-chip").is_some()
        })
        .unwrap_or(false)
    });

    cx.update_window(handle, |_, window, cx| {
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "terminal must start focused"
        );
    })
    .expect("initial terminal focus");

    let branch_shortcut = if cfg!(target_os = "macos") {
        "cmd-alt-b"
    } else {
        "ctrl-alt-b"
    };
    cx.simulate_keystrokes(handle, branch_shortcut);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).is_branch_popover_open(),
            "shortcut {branch_shortcut} must open branch popover"
        );
    })
    .expect("branch popover opened");

    wait_until(cx, "branch popover opens with choices", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(("branch-choice", 0usize)).is_some()
        })
        .unwrap_or(false)
    });

    cx.update_window(handle, |_, window, cx| {
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            !tv.read(cx).has_input_focus(window, cx),
            "opening branch popover must move focus out of terminal"
        );
    })
    .expect("popover took focus");

    // Navigate with Down/End/Home and dismiss with Escape -> restores terminal focus.
    cx.simulate_keystrokes(handle, "down end home escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("branch-choice", 0usize)).is_none(),
            "Escape must close branch popover"
        );
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "Escape from branch popover must restore focus to terminal"
        );
    })
    .expect("escape restored terminal focus");

    // Re-open with shortcut, navigate to "alpha" (or "zeta") with End and press Enter to checkout.
    cx.simulate_keystrokes(handle, branch_shortcut);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).is_branch_popover_open(),
            "shortcut {branch_shortcut} must open branch popover"
        );
    })
    .expect("branch popover opened");
    wait_until(cx, "branch popover reopens", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(("branch-choice", 0usize)).is_some()
        })
        .unwrap_or(false)
    });

    cx.simulate_keystrokes(handle, "end enter");
    wait_until(cx, "branch switched to zeta and popover closed", |cx| {
        let head = run_git(&["rev-parse", "--abbrev-ref", "HEAD"]);
        let closed = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(("branch-choice", 0usize)).is_none()
            })
            .unwrap_or(false);
        head == "zeta" && closed
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "executing branch switch must restore focus to terminal"
        );
    })
    .expect("branch switch restored focus");
}

#[gpui_kit::test]
#[allow(
    clippy::disallowed_methods,
    reason = "test fixture initializes a temporary git repository"
)]
fn terminal_branch_popover_filter_input_keyboard_flow(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let run_git = |args: &[&str]| -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo_dir)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    run_git(&["init", "-b", "main"]);
    std::fs::write(repo_dir.join("README.md"), "hello\n").expect("write readme");
    run_git(&["add", "README.md"]);
    run_git(&["commit", "-m", "init"]);
    for i in 1..=9 {
        run_git(&["branch", &format!("topic-{i:02}")]);
    }

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let summary = core
        .start_block_terminal(Some(project.id))
        .expect("start block terminal");
    wait_until(cx, "core terminal_branches ready", |_| {
        core.terminal_branches(summary.id).is_ok()
    });
    cx.update_window(handle, |_, window, cx| {
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        tv.update(cx, |tv, cx| {
            tv.attach_shell_branch_for_test(
                summary.id,
                oxide_core::TerminalBranch {
                    name: Some("main".to_string()),
                    commit: None,
                    default_branch: Some("main".to_string()),
                    upstream: None,
                    upstream_gone: false,
                    ahead: 0,
                    behind: 0,
                    behind_default: 0,
                    dirty: false,
                    added: 0,
                    removed: 0,
                    operation: None,
                },
                cx,
            );
        });
        window.render_frame(cx);
    })
    .expect("attach shell branch");

    let branch_shortcut = if cfg!(target_os = "macos") {
        "cmd-alt-b"
    } else {
        "ctrl-alt-b"
    };
    cx.simulate_keystrokes(handle, branch_shortcut);
    wait_until(cx, "branch popover opens with >8 branches", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(("branch-choice", 0usize)).is_some()
        })
        .unwrap_or(false)
    });

    // Filter input is focused: typing filters choices, Enter checks out topic-07.
    cx.simulate_input(handle, "topic-07");
    cx.run_until_parked();
    press_key(cx, handle, "enter");

    wait_until(
        cx,
        "filtered branch switched to topic-07 and closed",
        |cx| {
            let head = run_git(&["rev-parse", "--abbrev-ref", "HEAD"]);
            let closed = cx
                .update_window(handle, |_, window, cx| {
                    window.render_frame(cx);
                    window.try_find(("branch-choice", 0usize)).is_none()
                })
                .unwrap_or(false);
            head == "topic-07" && closed
        },
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "filtered branch switch must restore focus to terminal"
        );
    })
    .expect("focus restored");
}

#[gpui_kit::test]
fn terminal_history_modal_restores_focus_in_workspace_shell(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("initial focus");

    let history_key = if cfg!(target_os = "macos") {
        "cmd-r"
    } else {
        "ctrl-r"
    };
    cx.simulate_keystrokes(handle, history_key);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            !tv.read(cx).has_input_focus(window, cx),
            "Ctrl+R modal must take focus from terminal"
        );
    })
    .expect("modal took focus");

    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "Escape from Ctrl+R modal must restore terminal focus"
        );
    })
    .expect("modal escape restored focus");
}
#[gpui_kit::test]
fn files_view_tree_traversal_and_scroll_into_view(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(repo_dir.join("alpha")).expect("create alpha dir");
    std::fs::write(repo_dir.join("alpha/a.rs"), "pub fn a() {}\n").expect("write a.rs");
    std::fs::write(repo_dir.join("alpha/b.rs"), "pub fn b() {}\n").expect("write b.rs");
    std::fs::create_dir_all(repo_dir.join("beta")).expect("create beta dir");
    for i in 0..25 {
        std::fs::write(repo_dir.join(format!("f{i:02}.txt")), "x\n").expect("write file");
    }

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 600., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let term = core
        .start_block_terminal(Some(project.id))
        .expect("start terminal");

    cx.update_window(handle, |_, _, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_with_folder(None, Some(term.cwd.clone()), cx);
            let tab_id = m.selected_tab().expect("tab").id;
            m.set_terminal_shell_id(tab_id, term.id, cx);
        });
    })
    .expect("open terminal");
    cx.run_until_parked();

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };

    // Focus Files view via keyboard only.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-e"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
        assert!(
            window.try_find("file-row-alpha").is_some(),
            "alpha row must be rendered before pressing down"
        );
    })
    .expect("focus files view");

    // Down selects first visible entry (`alpha`).
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("alpha")
        );
    })
    .expect("select alpha");

    // Right expands `alpha`; Right again moves to its first child `alpha/a.rs`.
    cx.simulate_keystrokes(handle, "right");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("file-row-alpha/a.rs").is_some());
    })
    .expect("expand alpha");

    cx.simulate_keystrokes(handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("alpha/a.rs")
        );
    })
    .expect("enter first child");

    // Down moves to `alpha/b.rs`; Left jumps to parent `alpha`; Left again collapses `alpha`.
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("alpha/b.rs")
        );
    })
    .expect("move to alpha/b.rs");

    cx.simulate_keystrokes(handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("alpha")
        );
    })
    .expect("jump to parent alpha");

    cx.simulate_keystrokes(handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("file-row-alpha/a.rs").is_none(),
            "Left on expanded folder must collapse it"
        );
    })
    .expect("collapse alpha");

    // End jumps to last visible row and scrolls it into view; Home jumps back to first.
    cx.simulate_keystrokes(handle, "end");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("f24.txt")
        );
        assert!(
            window.try_find("file-row-f24.txt").is_some(),
            "End must scroll last item into view"
        );
    })
    .expect("end key");

    cx.simulate_keystrokes(handle, "home");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("alpha")
        );
        assert!(
            window.try_find("file-row-alpha").is_some(),
            "Home must scroll first item into view"
        );
    })
    .expect("home key");

    // PageDown and PageUp move by a page.
    cx.simulate_keystrokes(handle, "pagedown");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let sel = shell
            .read(cx)
            .files_view()
            .read(cx)
            .selected_path()
            .expect("selected");
        assert_ne!(sel, "alpha", "PageDown must advance selection");
    })
    .expect("pagedown");

    cx.simulate_keystrokes(handle, "pageup");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("alpha")
        );
    })
    .expect("pageup");
}

#[gpui_kit::test]
fn files_view_preview_open_type_ahead_and_escape(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("alpha.rs"), "pub fn alpha() {}\n").expect("write alpha.rs");
    std::fs::write(repo_dir.join("notes.md"), "# Notes\n").expect("write notes.md");
    std::fs::write(repo_dir.join("readme.md"), "# Readme\n").expect("write readme.md");
    std::fs::write(repo_dir.join("zeta.rs"), "pub fn zeta() {}\n").expect("write zeta.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1400., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let term = core
        .start_block_terminal(Some(project.id))
        .expect("start terminal");
    let place = core.terminal_place(term.id).expect("terminal place");
    cx.update_window(handle, |_, _, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
            let tab_id = m.selected_tab().expect("tab").id;
            m.set_terminal_shell_id(tab_id, term.id, cx);
            m.update_terminal_place(tab_id, place, cx);
        });
    })
    .expect("open terminal");
    cx.run_until_parked();

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };

    // Focus Files view via keyboard only.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-e"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("focus files view");

    // Type-ahead "rea" jumps to `readme.md`.
    cx.simulate_keystrokes(handle, "r e a");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("readme.md")
        );
    })
    .expect("type-ahead readme.md");

    // Space previews `readme.md` (unpinned) while keeping keyboard focus in Files view.
    press_key(cx, handle, "space");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert_eq!(cv.read(cx).active_path(), Some("readme.md"));
        assert!(
            !cv.read(cx).active_tab_is_pinned(),
            "Space must open file unpinned"
        );
        assert_eq!(
            window.find("files-view").focused(),
            Some(true),
            "Space must keep keyboard focus in Files view"
        );
    })
    .expect("space preview");

    // Down moves to `zeta.rs`; Enter opens it pinned and transfers focus to Code half.
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("zeta.rs")
        );
    })
    .expect("select zeta.rs");

    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert_eq!(cv.read(cx).active_path(), Some("zeta.rs"));
        assert!(
            cv.read(cx).active_tab_is_pinned(),
            "Enter must open file pinned"
        );
        assert!(
            cv.read(cx).has_focus(window, cx),
            "Enter must transfer keyboard focus to Code half"
        );
    })
    .expect("enter open pinned");

    // Focus Files view again, then Escape returns focus directly to active Terminal.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-e"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("refocus files view");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "Escape from Files view must return focus to active Terminal"
        );
    })
    .expect("escape to terminal");
}

#[gpui_kit::test]
fn files_view_keyboard_actions_and_context_menu(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(repo_dir.join("src")).expect("create src dir");
    std::fs::write(repo_dir.join("src/lib.rs"), "pub fn lib() {}\n").expect("write lib.rs");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1400., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let term = core
        .start_block_terminal(Some(project.id))
        .expect("start terminal");
    let place = core.terminal_place(term.id).expect("terminal place");
    cx.update_window(handle, |_, _, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
            let tab_id = m.selected_tab().expect("tab").id;
            m.set_terminal_shell_id(tab_id, term.id, cx);
            m.update_terminal_place(tab_id, place, cx);
        });
    })
    .expect("open terminal");
    cx.run_until_parked();

    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    let mod_shift = format!("{mod_key}-shift");

    // Focus Files view and select `main.rs` (second row, after `src`).
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-e"));
    cx.simulate_keystrokes(handle, "down down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("main.rs")
        );
    })
    .expect("select main.rs");

    // Shift+F10 opens the context menu for `main.rs` with keyboard focus.
    cx.simulate_keystrokes(handle, "shift-f10");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("ctx-file-copy-main.rs").is_some(),
            "Shift+F10 must open context menu for selected row"
        );
        assert!(
            window.try_find("ctx-file-reveal-main.rs").is_some(),
            "Context menu must include Reveal action"
        );
    })
    .expect("shift-f10 opens context menu");

    // Escape closes the context menu and restores focus to Files view.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("ctx-file-copy-main.rs").is_none());
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("escape closes context menu");

    // Mod+C copies full path of `main.rs` to clipboard.
    cx.simulate_keystrokes(handle, &format!("{mod_key}-c"));
    cx.update_window(handle, |_, _, cx| {
        let clip = cx.read_from_clipboard().expect("clipboard");
        let text = clip.text().expect("clipboard text");
        assert!(
            text.ends_with("main.rs") && text.contains("repo"),
            "Mod+C must copy full path, got: {text}"
        );
    })
    .expect("copy path");

    // Mod+Shift+C copies relative path of `main.rs` to clipboard.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-c"));
    cx.update_window(handle, |_, _, cx| {
        let clip = cx.read_from_clipboard().expect("clipboard");
        assert_eq!(clip.text().as_deref(), Some("main.rs"));
    })
    .expect("copy relative path");

    // Shift+F10 -> navigate to "New File…" -> type name -> Escape cancels back to tree.
    cx.simulate_keystrokes(handle, "shift-f10");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("ctx-file-new-file-main.rs").is_some());
    })
    .expect("menu open");
    cx.simulate_keystrokes(handle, "down down enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("files-new-file-input").is_some(),
            "Selecting New File from Shift+F10 menu must open inline input"
        );
    })
    .expect("new file input open");

    cx.simulate_input(handle, "cancelled.txt");
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("files-new-file-input").is_none());
        assert!(!repo_dir.join("cancelled.txt").exists());
        assert_eq!(
            window.find("files-view").focused(),
            Some(true),
            "Escape from inline new-file input must return focus to Files view"
        );
    })
    .expect("escape cancels new file");

    // Alt+N creates a new file on Enter and opens it in Code workspace.
    cx.simulate_keystrokes(handle, "alt-n");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("files-new-file-input").is_some());
    })
    .expect("alt-n opens new file input");

    cx.simulate_input(handle, "created.txt");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(repo_dir.join("created.txt").exists());
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert_eq!(cv.read(cx).active_path(), Some("created.txt"));
    })
    .expect("enter creates file");

    // Refocus Files view, Alt+Shift+N creates a new folder on Enter and returns focus to tree.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-e"));
    cx.simulate_keystrokes(handle, "alt-shift-n");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("files-new-file-input").is_some());
    })
    .expect("alt-shift-n opens new folder input");

    cx.simulate_input(handle, "newdir");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(repo_dir.join("newdir").is_dir());
        assert_eq!(
            window.find("files-view").focused(),
            Some(true),
            "Creating a folder must return focus to Files view"
        );
    })
    .expect("enter creates folder");
}

/// Presses and releases the right button at the centre of the element `id`.
fn right_click(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    let id = id.into();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let position = window.find(id).bounds().center();
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            }),
            cx,
        );
        window.render_frame(cx);
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                button: MouseButton::Right,
                position,
                click_count: 1,
                modifiers: Default::default(),
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                button: MouseButton::Right,
                position,
                click_count: 1,
                modifiers: Default::default(),
            }),
            cx,
        );
    })
    .expect("right click");
    cx.run_until_parked();
}

/// Moves the pointer to the centre of the element `id`.
fn hover(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    let id = id.into();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let position = window.find(id).bounds().center();
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            }),
            cx,
        );
    })
    .expect("hover");
    cx.run_until_parked();
}

/// Whether the element `id` is painted with `color` across its whole width.
fn is_filled_with(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
    color: gpui_kit::Hsla,
) -> bool {
    let id = id.into();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let bounds = window.find(id).bounds().scale(window.scale_factor());
        let fill: gpui_kit::Background = color.into();
        window
            .painted_quads()
            .iter()
            .any(|quad| quad.background == fill && quad.bounds == bounds)
    })
    .expect("read painted quads")
}

#[gpui_kit::test]
fn files_view_marks_the_row_its_context_menu_is_open_for(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    for name in ["a.rs", "b.rs", "c.rs"] {
        std::fs::write(repo_dir.join(name), "\n").expect("write file");
    }

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1400., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    let term = core
        .start_block_terminal(Some(project.id))
        .expect("start terminal");
    cx.update_window(handle, |_, _, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_with_folder(None, Some(term.cwd.clone()), cx);
            let tab_id = m.selected_tab().expect("tab").id;
            m.set_terminal_shell_id(tab_id, term.id, cx);
        });
    })
    .expect("open terminal");
    cx.run_until_parked();
    let marked = cx.update(|cx| cx.theme().list_hover);

    hover(cx, handle, "file-row-a.rs");
    assert!(
        is_filled_with(cx, handle, "file-row-a.rs", marked),
        "hover marks the row"
    );

    // The menu takes the pointer, so the row's hover is gone while it is open.
    right_click(cx, handle, "file-row-a.rs");
    hover(cx, handle, "ctx-file-copy-a.rs");
    assert!(
        is_filled_with(cx, handle, "file-row-a.rs", marked),
        "the row the menu is open for must stay marked"
    );
    assert!(!is_filled_with(cx, handle, "file-row-c.rs", marked));
    cx.update_window(handle, |_, _, cx| {
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            None,
            "a right click must not change the selection"
        );
    })
    .expect("selection");

    // A press outside the menu closes it and clears the mark; the next menu marks its own row.
    right_click(cx, handle, "files-folder");
    assert!(!is_filled_with(cx, handle, "file-row-a.rs", marked));
    right_click(cx, handle, "file-row-c.rs");
    hover(cx, handle, "ctx-file-copy-c.rs");
    assert!(is_filled_with(cx, handle, "file-row-c.rs", marked));
    assert!(!is_filled_with(cx, handle, "file-row-a.rs", marked));

    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    hover(cx, handle, "files-folder");
    assert!(
        !is_filled_with(cx, handle, "file-row-c.rs", marked),
        "closing the menu must clear the mark"
    );

    // Shift+F10 opens the menu from the view, not the row: the selected row is marked.
    cx.update_window(handle, |_, window, cx| {
        let files = shell.read(cx).files_view().clone();
        files.update(cx, |files, cx| files.focus(window, cx));
        window.render_frame(cx);
    })
    .expect("focus files view");
    cx.simulate_keystrokes(handle, "down shift-f10");
    cx.run_until_parked();
    assert!(is_filled_with(cx, handle, "file-row-a.rs", marked));
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();

    // A file that appears above moves the row from under its menu, which is then no longer drawn.
    right_click(cx, handle, "file-row-b.rs");
    hover(cx, handle, "ctx-file-copy-b.rs");
    assert!(is_filled_with(cx, handle, "file-row-b.rs", marked));
    std::fs::write(repo_dir.join("0.rs"), "\n").expect("write file above");
    cx.update_window(handle, |_, _, cx| {
        let files = shell.read(cx).files_view().clone();
        files.update(cx, |files, cx| files.refresh(cx));
    })
    .expect("refresh");
    cx.run_until_parked();
    for _ in 0..2 {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("draw");
        cx.run_until_parked();
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("file-row-0.rs").is_some());
        assert!(window.try_find("popup-menu").is_none());
    })
    .expect("row moved");
    assert!(
        !is_filled_with(cx, handle, "file-row-b.rs", marked),
        "a row whose menu is gone must not stay marked"
    );
}

#[gpui_kit::test]
fn terminals_view_marks_the_row_its_context_menu_is_open_for(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    // Project 10 is a group of two Terminals; the selected Terminal 3 is outside it.
    cx.update_window(handle, |_, _, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.projects = vec![oxide_core::ProjectSummary {
                id: 10,
                name: "alpha".into(),
                path: temp.path().display().to_string(),
                hidden: false,
                missing: false,
                last_used: None,
            }];
            m.open_terminal(Some(10), cx);
            m.open_terminal(Some(10), cx);
            m.open_terminal(None, cx);
        });
    })
    .expect("open terminals");
    cx.run_until_parked();
    let marked = cx.update(|cx| OxideTheme::read(cx).palette.elevated);

    let rows: [(gpui_kit::ElementId, gpui_kit::ElementId); 2] = [
        (
            ("sidebar-terminal", 1u32).into(),
            ("ctx-term-rename", 1u32).into(),
        ),
        (
            ("sidebar-group", 10u32).into(),
            ("ctx-proj-new", 10u32).into(),
        ),
    ];
    for (row, item) in rows {
        right_click(cx, handle, row.clone());
        hover(cx, handle, item);
        assert!(
            is_filled_with(cx, handle, row.clone(), marked),
            "{row:?} must stay marked while its menu is open"
        );
        cx.simulate_keystrokes(handle, "escape");
        cx.run_until_parked();
        hover(cx, handle, "files-view");
        assert!(
            !is_filled_with(cx, handle, row.clone(), marked),
            "{row:?} must not stay marked after its menu closes"
        );
    }
}

#[gpui_kit::test]
fn global_quick_open_respects_terminal_priority_and_restores_focus(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("qo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("alpha.rs"), "fn alpha() {}\n").expect("write alpha.rs");
    std::fs::write(repo_dir.join("zeta.rs"), "fn zeta() {}\n").expect("write zeta.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1500., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
        });
        window.render_frame(cx);
    })
    .expect("init shell");
    cx.run_until_parked();

    // Terminal priority on Linux/Windows: Ctrl+P inside focused Terminal must NOT open Quick Open.
    if !cfg!(target_os = "macos") {
        cx.update_window(handle, |_, window, cx| {
            let tv = shell
                .read(cx)
                .active_terminal_view(cx)
                .expect("terminal view");
            tv.update(cx, |v, cx| v.focus_for_input(window, cx));
            window.render_frame(cx);
            assert!(tv.read(cx).has_input_focus(window, cx));
        })
        .expect("focus terminal");
        cx.simulate_keystrokes(handle, "secondary-p");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                !window.has_active_dialog(cx),
                "Terminal priority: Ctrl+P must not open Quick Open while Terminal has focus"
            );
        })
        .expect("check terminal priority");
    }

    // Move focus to Files view (outside Code half) and press Mod+P -> Quick Open opens.
    cx.simulate_keystrokes(handle, "shift-secondary-e");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("focus files");

    cx.simulate_keystrokes(handle, "secondary-p");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.has_active_dialog(cx),
            "Mod+P from Files view must open Quick Open"
        );
    })
    .expect("quick open opened");

    // Escape closes Quick Open and restores prior focus (Files view, not Terminal).
    cx.simulate_keystrokes(handle, "escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            !tv.read(cx).has_input_focus(window, cx),
            "Escape from Quick Open must restore focus to Files view, not Terminal"
        );
    })
    .expect("escape restored files focus");

    // Open Quick Open again, filter for zeta.rs, press Enter -> opens zeta.rs in Code half.
    cx.simulate_keystrokes(handle, "secondary-p");
    cx.run_until_parked();
    cx.simulate_input(handle, "zeta");
    cx.run_until_parked();
    press_key(cx, handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert_eq!(cv.read(cx).active_path(), Some("zeta.rs"));
    })
    .expect("quick open opened zeta.rs");
}

#[gpui_kit::test]
fn status_bar_popovers_and_install_banner_keyboard_flow(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("popover-kb-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
            view.focus(win, cx);
        });
        win.render_frame(cx);
    });
    window.run_until_parked();

    // Mod+Alt+L opens Language mode / LSP popover; Escape closes it and restores editor focus.
    window.simulate_keystrokes("alt-secondary-l");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(wb.read(cx).is_language_popover_open());
    });
    window.simulate_keystrokes("escape");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(!wb.read(cx).is_language_popover_open());
        let editor_focused = wb
            .read(cx)
            .active_editor_state()
            .expect("editor")
            .read(cx)
            .focus_handle(cx)
            .is_focused(win);
        assert!(
            editor_focused,
            "Escape from language popover must restore editor focus"
        );
    });

    // Re-open Language popover, Down into list, Enter selects a language and restores editor focus.
    window.simulate_keystrokes("alt-secondary-l");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(wb.read(cx).is_language_popover_open());
    });
    window.simulate_keystrokes("down");
    window.update(|win, cx| {
        win.render_frame(cx);
    });
    let enter = gpui_kit::Keystroke::parse("enter").expect("enter");
    window.update(|win, cx| {
        win.dispatch_event(
            gpui_kit::PlatformInput::KeyDown(gpui_kit::KeyDownEvent {
                keystroke: enter.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        win.dispatch_event(
            gpui_kit::PlatformInput::KeyUp(gpui_kit::KeyUpEvent { keystroke: enter }),
            cx,
        );
    });
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(!wb.read(cx).is_language_popover_open());
        let editor_focused = wb
            .read(cx)
            .active_editor_state()
            .expect("editor")
            .read(cx)
            .focus_handle(cx)
            .is_focused(win);
        assert!(
            editor_focused,
            "Enter on language item must restore editor focus"
        );
    });

    // Mod+Alt+E opens Indentation popover; Escape closes it and restores editor focus.
    window.simulate_keystrokes("alt-secondary-e");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(wb.read(cx).is_indentation_popover_open());
    });
    window.simulate_keystrokes("escape");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(!wb.read(cx).is_indentation_popover_open());
        let editor_focused = wb
            .read(cx)
            .active_editor_state()
            .expect("editor")
            .read(cx)
            .focus_handle(cx)
            .is_focused(win);
        assert!(
            editor_focused,
            "Escape from indentation popover must restore editor focus"
        );
    });

    // Language-support install banner: trust project, Tab from Install to Dismiss, Enter dismisses without stranding focus.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.trust_project(cx);
        });
        win.render_frame(cx);
    });
    window.run_until_parked();
    let has_banner = window.update(|win, cx| {
        win.render_frame(cx);
        win.try_find("lsp-install-notice-btn").is_some()
    });
    if has_banner {
        for _ in 0..20 {
            let focused = window.update(|win, cx| {
                win.render_frame(cx);
                win.find("lsp-install-notice-btn").focused() == Some(true)
            });
            if focused {
                break;
            }
            window.simulate_keystrokes("shift-tab");
        }
        window.update(|win, cx| {
            win.render_frame(cx);
            assert_eq!(win.find("lsp-install-notice-btn").focused(), Some(true));
        });
        window.simulate_keystrokes("tab");
        window.update(|win, cx| {
            win.render_frame(cx);
            assert_eq!(win.find("lsp-dismiss-notice-btn").focused(), Some(true));
        });
        let enter_dismiss = gpui_kit::Keystroke::parse("enter").expect("enter");
        window.update(|win, cx| {
            win.dispatch_event(
                gpui_kit::PlatformInput::KeyDown(gpui_kit::KeyDownEvent {
                    keystroke: enter_dismiss.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
            win.dispatch_event(
                gpui_kit::PlatformInput::KeyUp(gpui_kit::KeyUpEvent {
                    keystroke: enter_dismiss,
                }),
                cx,
            );
        });
        window.update(|win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("lsp-dismiss-notice-btn").is_none());
            let editor_focused = wb
                .read(cx)
                .active_editor_state()
                .expect("editor")
                .read(cx)
                .focus_handle(cx)
                .is_focused(win);
            assert!(
                editor_focused,
                "Dismissing language-support install banner must restore focus to editor"
            );
        });
    }
}

fn setup_issues_keyboard_window(
    cx: &mut TestAppContext,
    with_templates: bool,
) -> (
    tempfile::TempDir,
    gpui_kit::AnyWindowHandle,
    Entity<WorkspaceShell>,
    std::path::PathBuf,
) {
    use std::path::Path;

    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let gh_fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide-core/fixtures/gh");
    for launcher in ["gh", "gh.cmd"] {
        std::fs::copy(gh_fixtures.join(launcher), bin_dir.join(launcher))
            .expect("copy fake gh launcher");
    }

    let state_file = temp.path().join("gh_state.json");
    let log_file = temp.path().join("gh_calls.log");

    let mut initial_issues = Vec::new();
    for i in 1..=20u32 {
        let body = if i == 1 {
            (1..=35)
                .map(|p| {
                    format!("Paragraph {p}: detailed issue description line for scroll testing.")
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        } else {
            format!("Body for issue #{i}.")
        };
        initial_issues.push(serde_json::json!({
            "number": i,
            "title": if i == 1 { "Alpha first issue".to_string() } else { format!("Issue item #{i}") },
            "body": body,
            "state": "OPEN",
            "stateReason": "",
            "author": {"login": if i % 2 == 0 { "me" } else { "alice" }},
            "url": format!("https://github.com/fake/repo/issues/{i}"),
            "createdAt": "2026-01-01T00:00:00Z",
            "comments": if i == 1 {
                serde_json::json!([{
                    "id": "IC_1",
                    "author": {"login": "bob"},
                    "body": "Initial comment on issue 1",
                    "createdAt": "2026-01-02T00:00:00Z",
                    "reactionGroups": []
                }])
            } else {
                serde_json::json!([])
            },
            "assignees": if i == 2 {
                serde_json::json!([{"login": "me"}])
            } else {
                serde_json::json!([{"login": "alice"}])
            },
            "labels": [{"name": "bug", "color": "d73a4a"}],
        }));
    }
    initial_issues.push(serde_json::json!({
        "number": 21,
        "title": "Closed historical issue",
        "body": "Already fixed.",
        "state": "CLOSED",
        "stateReason": "COMPLETED",
        "author": {"login": "alice"},
        "url": "https://github.com/fake/repo/issues/21",
        "createdAt": "2025-12-01T00:00:00Z",
        "comments": [],
        "assignees": [],
        "labels": [],
    }));

    std::fs::write(
        &state_file,
        serde_json::to_string_pretty(&serde_json::json!({
            "issues": initial_issues,
            "next_number": 22,
            "with_templates": with_templates,
        }))
        .expect("serialize state"),
    )
    .expect("write state");

    let fake_gh_py = format!(
        r#"#!/usr/bin/env python3
import base64
import json
import os
import sys

STATE_FILE = {state_path:?}
LOG_FILE = {log_path:?}
args = sys.argv[1:]

with open(LOG_FILE, "a") as lf:
    lf.write(" ".join(args) + "\n")

with open(STATE_FILE, "r") as sf:
    state = json.load(sf)

def save_state():
    with open(STATE_FILE, "w") as sf:
        json.dump(state, sf)

if args[:2] == ["auth", "status"]:
    print("Logged in to github.com account me (keyring)")
    sys.exit(0)
if args[:2] == ["repo", "view"]:
    print(json.dumps({{
        "mergeCommitAllowed": True,
        "squashMergeAllowed": True,
        "rebaseMergeAllowed": True,
        "deleteBranchOnMerge": False,
        "defaultBranchRef": {{"name": "main"}},
    }}))
    sys.exit(0)
if args[:2] == ["api", "user"]:
    print("me")
    sys.exit(0)
if args[:2] == ["api", "graphql"]:
    # Return empty or candidate/reaction ok
    print(json.dumps({{"data": {{"repository": {{
        "assignableUsers": {{"nodes": [{{"login": "me"}}, {{"login": "alice"}}, {{"login": "bob"}}]}},
        "labels": {{"nodes": [{{"name": "bug", "color": "d73a4a"}}, {{"name": "ux", "color": "0e8a16"}}]}},
        "issue": None
    }}}}}}))
    sys.exit(0)
if len(args) >= 2 and args[0] == "api" and ".github/ISSUE_TEMPLATE" in args[1]:
    if not state.get("with_templates"):
        sys.stderr.write("gh: Not Found (HTTP 404)\n")
        sys.exit(1)
    if args[1].endswith(".github/ISSUE_TEMPLATE"):
        print("bug_report.yml")
        sys.exit(0)
    if args[1].endswith("bug_report.yml"):
        tpl = "name: Bug report\ndescription: File a bug\ntitle: \"[Bug]: \"\nbody:\n  - type: input\n    id: repro\n    attributes:\n      label: Reproduction\n    validations:\n      required: false\n"
        print(tpl)
        sys.exit(0)
if args[:2] == ["label", "list"]:
    print(json.dumps([{{"name": "bug", "color": "d73a4a"}}, {{"name": "ux", "color": "0e8a16"}}]))
    sys.exit(0)
if args[:2] == ["issue", "list"]:
    wanted_state = "open"
    assignee = None
    search = ""
    i = 2
    while i < len(args):
        if args[i] == "--state" and i + 1 < len(args):
            wanted_state = args[i + 1].lower()
            i += 2
        elif args[i] == "--author" and i + 1 < len(args):
            assignee = args[i + 1]
            i += 2
        elif args[i] == "--search" and i + 1 < len(args):
            search = args[i + 1].lower()
            i += 2
        else:
            i += 1
    out = []
    for item in state["issues"]:
        if wanted_state != "all" and item["state"].lower() != wanted_state:
            continue
        if assignee == "@me" and not any(a["login"] == "me" for a in item.get("assignees", [])):
            continue
        if search and search not in item["title"].lower() and search not in item["body"].lower():
            continue
        out.append(item)
    print(json.dumps(out))
    sys.exit(0)
if args[:2] == ["issue", "view"]:
    num = int(args[2])
    for item in state["issues"]:
        if item["number"] == num:
            print(json.dumps(item))
            sys.exit(0)
    sys.exit(1)
if args[:2] == ["issue", "create"]:
    title = ""
    body = ""
    i = 2
    while i < len(args):
        if args[i] == "--title" and i + 1 < len(args):
            title = args[i + 1]
            i += 2
        elif args[i] == "--body" and i + 1 < len(args):
            body = args[i + 1]
            i += 2
        else:
            i += 1
    num = state["next_number"]
    state["next_number"] += 1
    url = f"https://github.com/fake/repo/issues/{{num}}"
    state["issues"].insert(0, {{
        "number": num,
        "title": title,
        "body": body,
        "state": "OPEN",
        "stateReason": "",
        "author": {{"login": "me"}},
        "url": url,
        "createdAt": "2026-01-03T00:00:00Z",
        "comments": [],
        "assignees": [],
        "labels": [],
    }})
    save_state()
    print(url)
    sys.exit(0)
if args[:2] == ["issue", "comment"]:
    num = int(args[2])
    body = ""
    i = 3
    while i < len(args):
        if args[i] == "--body" and i + 1 < len(args):
            body = args[i + 1]
            i += 2
        else:
            i += 1
    for item in state["issues"]:
        if item["number"] == num:
            item["comments"].append({{
                "id": f"IC_{{len(item['comments']) + 1}}",
                "author": {{"login": "me"}},
                "body": body,
                "createdAt": "2026-01-03T00:00:00Z",
                "reactionGroups": [],
            }})
    save_state()
    sys.exit(0)
if args[:2] == ["issue", "close"]:
    num = int(args[2])
    for item in state["issues"]:
        if item["number"] == num:
            item["state"] = "CLOSED"
            item["stateReason"] = "COMPLETED"
    save_state()
    sys.exit(0)
if args[:2] == ["issue", "reopen"]:
    num = int(args[2])
    for item in state["issues"]:
        if item["number"] == num:
            item["state"] = "OPEN"
            item["stateReason"] = ""
    save_state()
    sys.exit(0)
sys.exit(0)
"#,
        state_path = state_file.to_string_lossy(),
        log_path = log_file.to_string_lossy(),
    );
    std::fs::write(bin_dir.join("gh.py"), fake_gh_py).expect("write fake gh.py");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    core.set_gh_search_path(Some(vec![bin_dir]));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 640., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.load_projects(cx);
            m.open_terminal(Some(project.id), cx);
        });
        window.render_frame(cx);
        let fh = shell.read(cx).focus_handle().clone();
        fh.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("setup project terminal");

    // Wait for initial prefetch / list load
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
    })
    .unwrap();

    (temp, handle, shell, log_file)
}

#[gpui_kit::test]
fn issues_surface_focus_on_open_and_list_keyboard_navigation(cx: &mut TestAppContext) {
    let (_temp, handle, shell, _log_file) = setup_issues_keyboard_window(cx, false);
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    // 1. Mod+Shift+I (OpenIssues) opens right dock and focuses IssuesSurface.
    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-u"));
    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-i"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_tools());
        assert!(win.try_find("issues-surface").is_some());
        assert_eq!(
            shell.read(cx).model().read(cx).active_tool(),
            RightTool::Issues
        );
        assert_eq!(win.find("issues-surface").focused(), Some(true));
        assert!(win.try_find("issue-row-1").is_some());
    })
    .unwrap();

    // 2. `/` focuses search input; typing filters; first Escape clears query; second Escape returns focus to list.
    cx.simulate_keystrokes(handle, "/");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let issues_view = shell.read(cx).issues_view().clone();
        assert!(
            issues_view.read(cx).is_search_focused(win, cx),
            "`/` must focus issues search input"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "a l p h a");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(450));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let issues_view = shell.read(cx).issues_view().clone();
        assert_eq!(issues_view.read(cx).search_query(cx), "alpha");
        assert!(win.try_find("issue-row-1").is_some());
        assert!(win.try_find("issue-row-2").is_none());
    })
    .unwrap();

    // First Escape clears search query while keeping search input focused.
    cx.simulate_keystrokes(handle, "escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let issues_view = shell.read(cx).issues_view().clone();
        assert_eq!(issues_view.read(cx).search_query(cx), "");
        assert!(
            issues_view.read(cx).is_search_focused(win, cx),
            "first Escape should clear query and stay in search input"
        );
    })
    .unwrap();

    // Second Escape returns focus to the list.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let issues_view = shell.read(cx).issues_view().clone();
        assert!(
            !issues_view.read(cx).is_search_focused(win, cx),
            "second Escape must return focus from search to list"
        );
        assert_eq!(win.find("issues-surface").focused(), Some(true));
    })
    .unwrap();

    // 3. Mod+F focuses search input, and Down from search moves focus into the first row.
    cx.simulate_keystrokes(handle, &format!("{mod_key}-f"));
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let issues_view = shell.read(cx).issues_view().clone();
        assert!(
            issues_view.read(cx).is_search_focused(win, cx),
            "Mod+F must focus issues search input"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let issues_view = shell.read(cx).issues_view().clone();
        assert!(!issues_view.read(cx).is_search_focused(win, cx));
        assert_eq!(
            issues_view.read(cx).highlighted_issue_number(),
            Some(1),
            "Down from search must highlight first issue"
        );
    })
    .unwrap();

    // 4. Down / j / k / Up / End / Home / PageDown / PageUp move selection & scroll into view.
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .highlighted_issue_number(),
            Some(2)
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "j");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .highlighted_issue_number(),
            Some(3)
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "k");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .highlighted_issue_number(),
            Some(2)
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "up");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .highlighted_issue_number(),
            Some(1)
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "end");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .highlighted_issue_number(),
            Some(20)
        );
        assert!(
            win.try_find("issue-row-20").is_some(),
            "End must scroll issue #20 into view"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "pageup");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let num = shell
            .read(cx)
            .issues_view()
            .read(cx)
            .highlighted_issue_number()
            .expect("highlighted issue");
        assert!(num < 20, "PageUp must move selection up from 20, got {num}");
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "home");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .highlighted_issue_number(),
            Some(1)
        );
        assert!(win.try_find("issue-row-1").is_some());
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "pagedown");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let num = shell
            .read(cx)
            .issues_view()
            .read(cx)
            .highlighted_issue_number()
            .expect("highlighted issue");
        assert!(
            num > 1,
            "PageDown must move selection down from 1, got {num}"
        );
    })
    .unwrap();

    // 5. Enter opens the highlighted issue detail.
    let expected_num = cx
        .update_window(handle, |_, _, cx| {
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .highlighted_issue_number()
                .expect("highlighted issue")
        })
        .unwrap();
    press_key(cx, handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell.read(cx).issues_view().read(cx).active_detail_number(),
            Some(expected_num),
            "Enter must open the highlighted issue detail"
        );
        assert!(win.try_find("issue-detail-loaded").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn issues_surface_filter_popover_and_new_issue_button_keyboard(cx: &mut TestAppContext) {
    let (_temp, handle, shell, _log_file) = setup_issues_keyboard_window(cx, false);
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-u"));
    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-i"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();

    // Tab from search input reaches issues-filter-trigger.
    cx.simulate_keystrokes(handle, "/");
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            win.find("issues-filter-trigger").focused(),
            Some(true),
            "Tab from search must focus filter trigger"
        );
    })
    .unwrap();

    // Enter opens filter popover; Down navigates to Closed; Enter selects Closed.
    press_key(cx, handle, "space");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            win.try_find("issues-filter-open-btn").is_some(),
            "Enter on filter trigger must open filter popover"
        );
    })
    .unwrap();

    // Down -> Open, Down -> Closed, Enter -> Closed filter active.
    cx.simulate_keystrokes(handle, "down down");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            win.find("issues-filter-closed-btn").focused(),
            Some(true),
            "second Down must focus Closed button (open={:?}, mine={:?})",
            win.find("issues-filter-open-btn").focused(),
            win.find("issues-filter-mine").focused()
        );
    })
    .unwrap();
    press_key(cx, handle, "space");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            shell.read(cx).issues_view().read(cx).is_closed_filter(),
            "Enter on Closed button must enable closed_filter"
        );
        assert!(
            win.try_find("issue-row-21").is_some(),
            "Closed filter must load closed issue #21"
        );
        assert!(win.try_find("issue-row-1").is_none());
    })
    .unwrap();

    // Escape closes filter popover if still open and returns focus to trigger.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(win.try_find("issues-filter-open-btn").is_none());
        assert_eq!(
            win.find("issues-filter-trigger").focused(),
            Some(true),
            "Escape from filter popover must restore focus to trigger"
        );
    })
    .unwrap();

    // Tab from filter trigger reaches New issue button; Enter opens Create mode.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            win.find("issues-new-btn-inner").focused(),
            Some(true),
            "Tab from filter trigger must focus New issue button"
        );
    })
    .unwrap();

    press_key(cx, handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            shell.read(cx).issues_view().read(cx).is_create_mode(),
            "Enter on New issue button must enter Create mode"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn issues_surface_detail_keyboard_scroll_actions_and_comment_composer(cx: &mut TestAppContext) {
    let (_temp, handle, shell, log_file) = setup_issues_keyboard_window(cx, false);
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-u"));
    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-i"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();

    // Highlight issue #1 and open it with Enter.
    cx.simulate_keystrokes(handle, "down enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell.read(cx).issues_view().read(cx).active_detail_number(),
            Some(1)
        );
        assert_eq!(
            win.find("issues-surface").focused(),
            Some(true),
            "opening detail must keep focus on issues-surface"
        );
    })
    .unwrap();

    // 1. Keyboard scrolling of the long description: Down, PageDown, Home.
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        win.click("issue-tab-description", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let description_y = cx
        .update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            assert_eq!(
                win.find("issues-surface").focused(),
                Some(true),
                "clicking a tab must keep focus on issues-surface"
            );
            win.find("issue-detail-description").bounds().top()
        })
        .unwrap();

    cx.simulate_keystrokes(handle, "down pagedown");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let top_after = win
            .try_find("issue-detail-description")
            .map(|el| el.bounds().top());
        assert!(
            top_after.is_none_or(|y| y < description_y),
            "Down/PageDown must scroll detail down (initial={description_y:?}, after={top_after:?})"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "home");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            win.find("issue-detail-description").bounds().top(),
            description_y,
            "Home must scroll detail back to top"
        );
    })
    .unwrap();

    // 2. Pressing `c` opens the Conversation tab and focuses the composer; Mod+Enter submits.
    cx.simulate_keystrokes(handle, "c");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .is_comment_focused(win, cx),
            "`c` must focus comment composer"
        );
        assert!(
            win.try_find("issue-comment-submit").is_some(),
            "`c` must bring the comment composer into view"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "H i");
    cx.simulate_keystrokes(handle, &format!("{mod_key}-enter"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    let log = std::fs::read_to_string(&log_file).unwrap_or_default();
    assert!(
        log.contains("issue comment 1 --body Hi"),
        "Mod+Enter must submit comment via gh, log was:\n{log}"
    );

    // End brings the composer back after scrolling away.
    cx.simulate_keystrokes(handle, "escape home end");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(win.try_find("issue-comment-submit").is_some());
    })
    .unwrap();

    // 3. Escape from comment composer returns focus to detail surface.
    cx.simulate_keystrokes(handle, "c");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .is_comment_focused(win, cx)
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            !shell
                .read(cx)
                .issues_view()
                .read(cx)
                .is_comment_focused(win, cx)
        );
        assert_eq!(
            win.find("issues-surface").focused(),
            Some(true),
            "Escape from comment composer must restore detail focus"
        );
    })
    .unwrap();

    // 4. Tab from comment composer reaches Submit and Close split button, and Enter closes the issue.
    cx.simulate_keystrokes(handle, "c");
    let mut reached_close = false;
    for _ in 0..8 {
        cx.simulate_keystrokes(handle, "tab");
        let focused = cx
            .update_window(handle, |_, win, cx| {
                win.render_frame(cx);
                win.find("issue-close-split-main").focused() == Some(true)
            })
            .unwrap();
        if focused {
            reached_close = true;
            break;
        }
    }
    assert!(
        reached_close,
        "Tab from comment composer must reach Close split button"
    );
    press_key(cx, handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            win.try_find("issue-reopen-btn").is_some(),
            "Enter on Close split button must close issue and show Reopen button"
        );
    })
    .unwrap();

    // Reopen issue via keyboard so issue #1 stays open in list.
    cx.simulate_keystrokes(handle, "c");
    let mut reached_reopen = false;
    for _ in 0..8 {
        cx.simulate_keystrokes(handle, "tab");
        let focused = cx
            .update_window(handle, |_, win, cx| {
                win.render_frame(cx);
                win.find("issue-reopen-btn").focused() == Some(true)
            })
            .unwrap();
        if focused {
            reached_reopen = true;
            break;
        }
    }
    assert!(reached_reopen, "Tab from composer must reach Reopen button");
    press_key(cx, handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(win.try_find("issue-close-split-main").is_some());
    })
    .unwrap();

    // 5. Escape from detail returns to list with issue #1 highlighted and focused.
    cx.simulate_keystrokes(handle, "escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let iv = shell.read(cx).issues_view().read(cx);
        assert_eq!(iv.active_detail_number(), None);
        assert_eq!(
            iv.highlighted_issue_number(),
            Some(1),
            "Escape from detail must preserve highlight on #1"
        );
        assert_eq!(
            win.find("issues-surface").focused(),
            Some(true),
            "Escape from detail must restore focus to list"
        );
    })
    .unwrap();

    // 6. Open #2 and return with Alt+Left -> preserves highlight on #2.
    cx.simulate_keystrokes(handle, "down enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell.read(cx).issues_view().read(cx).active_detail_number(),
            Some(2)
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "alt-left");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let iv = shell.read(cx).issues_view().read(cx);
        assert_eq!(iv.active_detail_number(), None);
        assert_eq!(
            iv.highlighted_issue_number(),
            Some(2),
            "Alt+Left from detail must preserve highlight on #2"
        );
        assert_eq!(win.find("issues-surface").focused(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn issues_surface_create_mode_without_templates_focus_tab_submit_and_escape(
    cx: &mut TestAppContext,
) {
    let (_temp, handle, shell, log_file) = setup_issues_keyboard_window(cx, false);
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-u"));
    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-i"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();

    // Open Create mode via keyboard: `/` -> `tab` -> `tab` -> `enter`.
    cx.simulate_keystrokes(handle, "/ tab tab enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let iv = shell.read(cx).issues_view().read(cx);
        assert!(iv.is_create_mode());
        assert!(
            iv.is_create_title_focused(win, cx),
            "Create mode without templates must auto-focus title input"
        );
    })
    .unwrap();

    // Escape cancels back to list with focus restored.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(!shell.read(cx).issues_view().read(cx).is_create_mode());
        assert_eq!(
            win.find("issues-surface").focused(),
            Some(true),
            "Escape from Create mode must restore focus to list"
        );
    })
    .unwrap();

    // Re-open Create mode, type title, Tab to Create issue button, then Mod+Enter to submit.
    cx.simulate_keystrokes(handle, "/ tab tab enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();

    cx.simulate_keystrokes(handle, "K e y b o a r d");
    let mut reached_submit = false;
    for _ in 0..24 {
        cx.simulate_keystrokes(handle, "tab");
        let focused = cx
            .update_window(handle, |_, win, cx| {
                win.render_frame(cx);
                win.find("issue-create-submit").focused() == Some(true)
            })
            .unwrap();
        if focused {
            reached_submit = true;
            break;
        }
    }
    assert!(
        reached_submit,
        "Tab in Create mode must reach issue-create-submit"
    );

    cx.simulate_keystrokes(handle, &format!("{mod_key}-enter"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    let log = std::fs::read_to_string(&log_file).unwrap_or_default();
    assert!(
        log.contains("issue create --title Keyboard"),
        "Mod+Enter in Create mode must submit issue, log was:\n{log}"
    );
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell.read(cx).issues_view().read(cx).active_detail_number(),
            Some(22),
            "Mod+Enter submit must open the newly created issue detail"
        );
        assert_eq!(win.find("issues-surface").focused(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn issues_surface_create_mode_with_templates_picker_and_form_keyboard(cx: &mut TestAppContext) {
    let (_temp, handle, shell, _log_file) = setup_issues_keyboard_window(cx, true);
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-u"));
    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-i"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();

    // Open Create mode via keyboard.
    cx.simulate_keystrokes(handle, "/ tab tab enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let iv = shell.read(cx).issues_view().read(cx);
        assert!(iv.is_create_mode());
        assert!(win.try_find("issue-tpl-0").is_some());
        assert_eq!(
            win.find("issue-tpl-0").focused(),
            Some(true),
            "Create mode with templates must auto-focus first template"
        );
    })
    .unwrap();

    // Down moves to Blank issue, Up moves back to first template, Enter selects it & focuses title.
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(win.find("issue-tpl-blank").focused(), Some(true));
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "up enter");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .is_create_title_focused(win, cx),
            "Selecting a template with Enter must focus title input"
        );
    })
    .unwrap();

    // Escape cancels back to list with focus restored.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(!shell.read(cx).issues_view().read(cx).is_create_mode());
        assert_eq!(win.find("issues-surface").focused(), Some(true));
    })
    .unwrap();
}

fn setup_pr_keyboard_harness(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    gpui_kit::AnyWindowHandle,
    Entity<WorkspaceShell>,
    std::path::PathBuf,
) {
    use std::path::Path;

    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let gh_fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide-core/fixtures/gh");
    for launcher in ["gh", "gh.cmd"] {
        std::fs::copy(gh_fixtures.join(launcher), bin_dir.join(launcher))
            .expect("copy fake gh launcher");
    }

    let log_file = temp.path().join("gh_calls.log");
    let fake_gh_py = r#"#!/usr/bin/env python3
import json
import os
import sys

here = os.path.dirname(os.path.abspath(__file__))
log_path = os.path.join(os.path.dirname(here), "gh_calls.log")
args = sys.argv[1:]
with open(log_path, "a", encoding="utf-8") as f:
    f.write(" ".join(args) + "\n")

long_body = "\n\n".join(
    f"Paragraph {i}: detailed pull request description line for keyboard scroll testing."
    for i in range(1, 40)
)

prs = [
    {
        "number": 100 + i,
        "title": f"PR #{100 + i}: Feature {i}" if i != 3 else "PR #103: Alpha target",
        "body": long_body if i == 1 else f"Body for PR #{100 + i}",
        "url": f"https://github.com/fake/repo/pull/{100 + i}",
        "state": "OPEN",
        "isDraft": False,
        "baseRefName": "main",
        "headRefName": f"feat/branch-{i}",
        "author": {"login": "alice" if i % 2 == 1 else "bob"},
        "createdAt": "2026-01-01T00:00:00Z",
        "additions": 10 + i,
        "deletions": 2,
        "changedFiles": 1,
        "mergeStateStatus": "CLEAN",
        "reviewDecision": None,
        "statusCheckRollup": [
            {"name": "ci/build", "status": "COMPLETED", "conclusion": "SUCCESS", "detailsUrl": "https://example.com/1"}
        ],
        "reviews": [],
        "reviewRequests": [],
        "assignees": [],
        "labels": [],
        "comments": [
            {
                "id": f"c-{100 + i}",
                "author": {"login": "bob"},
                "body": f"Initial comment on PR #{100 + i}",
                "createdAt": "2026-01-01T01:00:00Z",
            }
        ],
    }
    for i in range(1, 11)
]

if args[:2] == ["auth", "status"]:
    print("Logged in to github.com account alice (keyring)")
    sys.exit(0)
if args[:2] == ["repo", "view"]:
    print(json.dumps({
        "mergeCommitAllowed": True,
        "squashMergeAllowed": True,
        "rebaseMergeAllowed": True,
        "deleteBranchOnMerge": False,
        "defaultBranchRef": {"name": "main"},
        "viewerPermission": "ADMIN",
        "assignableUsers": [{"login": "alice"}, {"login": "bob"}],
        "labels": [{"name": "bug", "color": "d73a4a", "description": ""}],
    }))
    sys.exit(0)
if args[:2] == ["api", "user"]:
    print("alice")
    sys.exit(0)
if args[:2] == ["api", "graphql"]:
    jq = args[args.index("--jq") + 1] if "--jq" in args else ""
    if "pullRequest" in jq and "timelineItems" in " ".join(args):
        print(json.dumps({
            "id": "PR_node_101",
            "url": "https://github.com/fake/repo/pull/101",
            "bodyHTML": "",
            "reactionGroups": [],
            "timelineItems": {"pageInfo": {"hasNextPage": False, "endCursor": None}, "nodes": []},
        }))
    elif "viewerDefaultMergeMethod" in jq:
        print("MERGE")
    else:
        print("")
    sys.exit(0)
if args[:2] == ["pr", "list"]:
    out = prs
    if "--author" in args:
        idx = args.index("--author")
        if idx + 1 < len(args):
            author = args[idx + 1]
            if author in ("@me", "alice"):
                out = [p for p in out if p["author"]["login"] == "alice"]
    if "--search" in args:
        idx = args.index("--search")
        if idx + 1 < len(args):
            q = args[idx + 1].lower()
            if q == "review-requested:@me":
                out = [p for p in out if p["number"] == 102]
                q = ""
            out = [p for p in out if q in p["title"].lower()]
    if "--head" in args:
        head = args[args.index("--head") + 1]
        out = [p for p in out if p["headRefName"] == head]
    print(json.dumps(out))
    sys.exit(0)
if args[:2] == ["pr", "view"]:
    num = int(args[2])
    for item in prs:
        if item["number"] == num:
            print(json.dumps(item))
            sys.exit(0)
    sys.exit(1)
if args[:2] == ["pr", "comment"]:
    print("https://github.com/fake/repo/pull/101#issuecomment-1")
    sys.exit(0)
if args[:2] == ["pr", "create"]:
    print("https://github.com/fake/repo/pull/999")
    sys.exit(0)
if args[:2] == ["pr", "merge"]:
    sys.exit(0)
sys.exit(0)
"#;
    std::fs::write(bin_dir.join("gh.py"), fake_gh_py).expect("write fake gh.py");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    core.set_gh_search_path(Some(vec![bin_dir]));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 640., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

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
    (temp, handle, shell, log_file)
}

#[gpui_kit::test]
fn pr_surface_keyboard_open_search_and_list_navigation(cx: &mut TestAppContext) {
    let (_temp, handle, shell, _log_file) = setup_pr_keyboard_harness(cx);

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    // 1. Mod+Shift+G opens the right dock, selects PullRequests, and focuses prs-surface.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-g"));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_tools());
        assert_eq!(
            shell.read(cx).model().read(cx).active_tool(),
            RightTool::PullRequests
        );
        assert_eq!(window.find("prs-surface").focused(), Some(true));
        assert!(window.try_find("pr-row-101").is_some());
    })
    .unwrap();

    // 2. '/' focuses search input, typing filters, Escape clears search and returns focus to prs-surface.
    cx.simulate_keystrokes(handle, "/");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("prs-search").focused(),
            Some(true),
            "'/' must move focus into search input"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "Alpha");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-row-103").is_some());
        assert!(window.try_find("pr-row-101").is_none());
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-row-101").is_some(),
            "First Escape must clear search (list_focused={}, search_focused={:?}, has_103={})",
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            window.find("prs-search").focused(),
            window.try_find("pr-row-103").is_some(),
        );
        assert_eq!(
            window.find("prs-search").focused(),
            Some(true),
            "First Escape with non-empty query must keep focus in prs-search"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Second Escape with empty search must return focus to prs-surface"
        );
    })
    .unwrap();

    // 3. Mod+F focuses search, Down moves from search into the list (highlighting PR #101).
    cx.simulate_keystrokes(handle, &format!("{mod_key}-f"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("prs-search").focused(), Some(true));
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Down from search must focus the PR list"
        );
    })
    .unwrap();

    // 4. Down / j / k / Up / End / Home / PageDown / PageUp move selection, Enter opens highlighted PR.
    cx.simulate_keystrokes(handle, "j");
    cx.simulate_keystrokes(handle, "down");
    cx.simulate_keystrokes(handle, "k");
    // Now at index 1 -> PR #102. Enter opens PR #102 detail.
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-detail-loaded").is_some(),
            "Enter must open highlighted PR #102 detail"
        );
    })
    .unwrap();

    // Return to list via Escape, verify End/Home/PageDown/PageUp work.
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "end");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-row-110").is_some(),
            "End must scroll PR #110 into view"
        );
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-detail-loaded").is_some());
    })
    .unwrap();

    // Return to list (PR #110 preserved), Home returns to #101, PageDown/PageUp move by page.
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "home");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-row-101").is_some());
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "pagedown");
    cx.simulate_keystrokes(handle, "pageup");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-row-101").is_some());
    })
    .unwrap();

    // 5. Tab reaches the filter button and New pull request button.
    // From prs-surface, Tab visits prs-search, then prs-filter-trigger, then prs-new-btn-inner.
    for _ in 0..5 {
        let filter_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("prs-filter-trigger").focused() == Some(true)
            })
            .unwrap();
        if filter_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    // The menu opens with Space; Down walks All, Mine, To review; Space picks one, closes the
    // menu and gives the focus back to the button.
    for (option, downs, shown, hidden) in [
        ("prs-filter-mine", "down down", "pr-row-101", "pr-row-102"),
        (
            "prs-filter-review-requested",
            "down down down",
            "pr-row-102",
            "pr-row-101",
        ),
    ] {
        press_key(cx, handle, "space");
        cx.run_until_parked();
        cx.simulate_keystrokes(handle, downs);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find(option).focused(), Some(true), "{downs}");
        })
        .unwrap();
        press_key(cx, handle, "space");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(shown).is_some(), "{option} shows {shown}");
            assert!(window.try_find(hidden).is_none(), "{option} hides {hidden}");
            assert!(
                window.try_find(option).is_none(),
                "{option} closes the menu"
            );
            assert_eq!(window.find("prs-filter-trigger").focused(), Some(true));
        })
        .unwrap();
    }

    // Escape closes the menu and leaves the filter as it is. The list's own keys do nothing while
    // the menu is open, so they cannot take the focus out of it.
    for keys in ["escape", "j escape", "end escape", "/ escape"] {
        press_key(cx, handle, "space");
        cx.run_until_parked();
        cx.simulate_keystrokes(handle, keys);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("prs-filter-all").is_none(), "{keys}");
            assert_eq!(
                window.find("prs-filter-trigger").focused(),
                Some(true),
                "{keys}"
            );
            assert!(window.try_find("pr-row-101").is_none(), "{keys}");
        })
        .unwrap();
    }

    // Tab to New pull request button and press Enter to open Create mode.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("prs-new-btn-inner").focused(), Some(true));
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-create-back").is_some(),
            "Enter on New pull request button must open Create mode"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn pr_surface_keyboard_detail_tabs_scrolling_and_actions(cx: &mut TestAppContext) {
    let (_temp, handle, shell, _log_file) = setup_pr_keyboard_harness(cx);

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };

    // Open PR surface and open PR #101 detail via Enter.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-g"));
    cx.run_until_parked();
    press_key(cx, handle, "enter");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-detail-loaded").is_some());
        assert!(window.try_find("pr-overview-people").is_some());
    })
    .unwrap();

    // 1. Switch tabs via '2' (Description), '3' (Conversation), '1' (Overview).
    cx.simulate_keystrokes(handle, "2");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-desc-body").is_some(),
            "'2' must switch to Description tab"
        );
        assert!(window.try_find("pr-overview-people").is_none());
    })
    .unwrap();

    // Keyboard scrolling in Description tab: Down / PageDown / End / Home / Up.
    let top_y = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.find("pr-desc-body").bounds().top()
        })
        .unwrap();
    cx.simulate_keystrokes(handle, "pagedown");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let scrolled_y = window
            .try_find("pr-desc-body")
            .map(|el| el.bounds().top());
        assert!(
            scrolled_y.is_none_or(|y| y < top_y),
            "PageDown must scroll Description tab body down (top={top_y:?}, scrolled={scrolled_y:?})"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "home");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let home_y = window.find("pr-desc-body").bounds().top();
        assert_eq!(home_y, top_y, "Home must scroll Description back to top");
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "3");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-comment-submit").is_some(),
            "'3' must switch to Conversation tab"
        );
    })
    .unwrap();

    // 2. Focus detail tab bar via Tab and switch with Left / Right.
    for _ in 0..10 {
        let tabs_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-detail-tabs").focused() == Some(true)
            })
            .unwrap();
        if tabs_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("pr-detail-tabs").focused(), Some(true));
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-desc-body").is_some(),
            "Left on detail tab bar must switch from Conversation to Description"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-overview-people").is_some(),
            "Left on detail tab bar must switch from Description to Overview"
        );
    })
    .unwrap();

    // 3. Branch copy pill is keyboard-focusable and copies on Enter.
    for _ in 0..10 {
        let head_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-detail-head").focused() == Some(true)
            })
            .unwrap();
        if head_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "shift-tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("pr-detail-head").focused(), Some(true));
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()),
            Some("feat/branch-1".to_string()),
            "Enter on head branch pill must copy branch name"
        );
    })
    .unwrap();

    // 4. CI checks row is keyboard-focusable and expands on Enter.
    for _ in 0..25 {
        let ci_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-merge-row-ci").focused() == Some(true)
            })
            .unwrap();
        if ci_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("pr-merge-row-ci").focused(),
            Some(true),
            "base={:?}, tabs={:?}, close={:?}, merge_toggle={:?}, rev={:?}",
            window.find("pr-detail-base").focused(),
            window.find("pr-detail-tabs").focused(),
            window.find("pr-close-btn").focused(),
            window.find("pr-merge-split-toggle").focused(),
            window
                .try_find("pr-detail-reviewers-edit")
                .map(|e| e.focused()),
        );
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell.read(cx).prs_view().read(cx).checks_open(),
            "Enter on CI checks row must expand check jobs"
        );
    })
    .unwrap();

    // 5. Merge split-button chevron opens strategy popover, Down + Enter selects Squash.
    for _ in 0..25 {
        let toggle_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-merge-split-toggle").focused() == Some(true)
            })
            .unwrap();
        if toggle_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("pr-merge-split-toggle").focused(), Some(true));
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-method-opt-0").is_some(),
            "Enter on merge split toggle must open strategy popover"
        );
    })
    .unwrap();

    // 6. Alt+Left returns to list with PR #101 preserved and focused.
    cx.simulate_keystrokes(handle, "escape");
    cx.simulate_keystrokes(handle, "alt-left");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-row-101").is_some(),
            "Alt+Left must return to PR list"
        );
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Returning to list must focus prs-surface"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn pr_surface_keyboard_comment_composer_and_popovers(cx: &mut TestAppContext) {
    let (_temp, handle, shell, log_file) = setup_pr_keyboard_harness(cx);

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    // Open PR surface and open PR #101 detail (starts on Overview).
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-g"));
    cx.run_until_parked();
    press_key(cx, handle, "enter");
    cx.run_until_parked();

    // 1. Pressing 'c' switches to Conversation tab and focuses comment composer.
    cx.simulate_keystrokes(handle, "c");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-comment-submit").is_some(),
            "'c' must switch to Conversation tab"
        );
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .comment_input_focused(window, cx),
            "'c' must focus the comment composer textarea"
        );
    })
    .unwrap();

    // Type a comment, Shift+Tab to Preview button, toggle Preview and back to Write.
    cx.simulate_keystrokes(handle, "LGTM");
    for _ in 0..15 {
        let preview_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-comment-md-tab-preview").focused() == Some(true)
            })
            .unwrap();
        if preview_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "shift-tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("pr-comment-md-tab-preview").focused(),
            Some(true)
        );
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-comment-md-preview-box").is_some(),
            "Enter on Preview button must render markdown preview"
        );
    })
    .unwrap();

    // Switch back to Write, focus composer with 'c', and submit with Mod+Enter.
    cx.simulate_keystrokes(handle, "shift-tab");
    press_key(cx, handle, "enter");
    cx.simulate_keystrokes(handle, "c");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .comment_input_focused(window, cx),
            "'c' must re-focus comment composer"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, &format!("{mod_key}-enter"));
    cx.run_until_parked();
    let log = std::fs::read_to_string(&log_file).unwrap_or_default();
    assert!(
        log.contains("pr comment 101"),
        "Mod+Enter in comment composer must submit comment; log={log}"
    );

    // 2. Escape in comment composer returns focus to detail surface without leaving detail.
    cx.simulate_keystrokes(handle, "c");
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-detail-loaded").is_some(),
            "Escape from composer must stay in PR detail"
        );
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Escape from composer must return focus to detail surface"
        );
    })
    .unwrap();

    // 3. Description reactions popover is keyboard-reachable and operable.
    cx.simulate_keystrokes(handle, "2");
    cx.simulate_keystrokes(handle, "end");
    for _ in 0..15 {
        let react_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-desc-react-add").focused() == Some(true)
            })
            .unwrap();
        if react_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("pr-desc-react-add").focused(), Some(true));
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-desc-add-react-0").is_some(),
            "Enter on add-reaction button must open reactions popover"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "escape");

    // 4. Overview metadata labels popover is keyboard-reachable and operable.
    cx.simulate_keystrokes(handle, "1");
    for _ in 0..20 {
        let labels_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-detail-labels-edit").focused() == Some(true)
            })
            .unwrap();
        if labels_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("pr-detail-labels-edit").focused(), Some(true));
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-detail-labels-opt-0").is_some(),
            "Enter on labels edit button must open labels popover"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn pr_surface_keyboard_create_mode_traversal_submit_and_escape(cx: &mut TestAppContext) {
    let (temp, handle, shell, log_file) = setup_pr_keyboard_harness(cx);
    let repo_dir = temp.path().join("demo-repo");

    // Initialize a real git repo with main and a feature branch ahead by 1 commit
    // so pull_request_draft populates head/base branches and enables submit.
    let run_git = |args: &[&str]| {
        let out = oxide_platform::command::os_command("git")
            .current_dir(&repo_dir)
            .args(args)
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test"]);
    let bare_remote = temp.path().join("remote.git");
    let init_bare = oxide_platform::command::os_command("git")
        .args(["init", "--bare"])
        .arg(&bare_remote)
        .output()
        .expect("git init bare");
    assert!(init_bare.status.success());
    run_git(&["remote", "add", "origin", bare_remote.to_str().unwrap()]);
    std::fs::write(repo_dir.join("README.md"), "hello\n").expect("write readme");
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "init"]);
    run_git(&["push", "-u", "origin", "main"]);
    run_git(&["checkout", "-b", "feat/keyboard-pr"]);
    std::fs::write(repo_dir.join("feature.txt"), "feature\n").expect("write feature");
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "feat: keyboard PR"]);

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    // Open PR surface, tab to New pull request, and open Create mode.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-g"));
    cx.run_until_parked();
    for _ in 0..5 {
        let new_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("prs-new-btn-inner").focused() == Some(true)
            })
            .unwrap();
        if new_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    press_key(cx, handle, "enter");
    cx.run_until_parked();

    // 1. Create mode auto-focuses the first interactive field (head select or title).
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-create-back").is_some());
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .is_create_title_focused(window, cx),
            "Create mode must focus the title"
        );
    })
    .unwrap();

    // 2. Escape closes an open branch list before it leaves the form.
    cx.simulate_keystrokes(handle, "tab");
    press_key(cx, handle, "enter");
    press_key(cx, handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-create-back").is_some());
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .focus_handle()
                .contains_focused(window, cx),
            "Escape on an open list must stay in the form"
        );
    })
    .unwrap();
    // 3. Tab reaches both parts of the split button, whose menu chooses a draft.
    for id in ["pr-create-split-main", "pr-create-split-toggle"] {
        let mut focused = false;
        for _ in 0..30 {
            focused = cx
                .update_window(handle, |_, window, cx| {
                    window.render_frame(cx);
                    window.find(id).focused() == Some(true)
                })
                .unwrap();
            if focused {
                break;
            }
            cx.simulate_keystrokes(handle, "tab");
        }
        assert!(focused, "Tab must reach {id}");
    }
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("pr-create-kind-draft", cx);
    })
    .unwrap();

    // 4. Mod+Enter submits from Create mode.
    cx.simulate_keystrokes(handle, &format!("{mod_key}-enter"));
    cx.run_until_parked();
    let log = std::fs::read_to_string(&log_file).unwrap_or_default();
    assert!(
        log.lines()
            .any(|call| call.starts_with("pr create") && call.contains("--draft")),
        "Mod+Enter in Create mode must create the draft; log={log}"
    );

    // 5. Return to list via Escape, re-open Create mode, and press Escape -> returns to list with prs-surface focused.
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    for _ in 0..5 {
        let new_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("prs-new-btn-inner").focused() == Some(true)
            })
            .unwrap();
        if new_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-create-back").is_none(),
            "Escape in Create mode must return to list"
        );
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Escape from Create mode must restore focus to prs-surface"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_open_and_escape_restores_terminal_focus(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, _window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");

    let mod_comma = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };

    // 1. Mod+, opens Settings and focuses SettingsView.
    cx.simulate_keystrokes(handle, mod_comma);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_settings);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");

    // 2. Escape closes Settings and restores focus to active Terminal.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!shell.read(cx).model().read(cx).show_settings);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "Escape from Settings must restore focus to active Terminal"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn settings_rescan_reaches_the_model_and_the_new_terminal_picker(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let user_home = temp.path().join("user_home");
    std::fs::create_dir_all(&user_home).expect("create user_home");
    let core = Arc::new(Core::open_with_user_home(temp.path(), &user_home).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.run_until_parked();

    // A repository that appears after start-up is indexed only by a rescan.
    const NAME: &str = "rescanned-repo";
    std::fs::create_dir_all(user_home.join(NAME).join(".git")).expect("create repository");
    let indexed_before = cx
        .update_window(handle, |_, _window, cx| {
            shell
                .read(cx)
                .model()
                .read(cx)
                .projects
                .iter()
                .any(|p| p.name == NAME)
        })
        .expect("read model before rescan");
    assert!(
        !indexed_before,
        "the repository must not be indexed before the Settings rescan"
    );

    let mod_comma = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };
    cx.simulate_keystrokes(handle, mod_comma);
    // The rail opens on Appearance, so one step down selects Projects.
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("settings-rescan-projects", cx);
    })
    .expect("click Rescan now");
    cx.run_until_parked();

    let project_id = cx
        .update_window(handle, |_, _window, cx| {
            let model = shell.read(cx).model().clone();
            model
                .read(cx)
                .projects
                .iter()
                .find(|p| p.name == NAME)
                .map(|p| p.id)
        })
        .expect("read model after rescan")
        .expect("the Settings rescan must index the repository into the model");

    // Escape out of Settings, then open the picker: it is built from the model, so it lists the
    // Project without a restart.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(oxide_ui::shortcuts::NewTerminalPicker), cx);
    })
    .expect("open picker");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find(("picker-row-project", project_id))
                .is_some(),
            "Ctrl+N must list the Project the Settings rescan indexed"
        );
    })
    .expect("picker lists the rescanned project");
}

#[gpui_kit::test]
fn settings_section_rail_keyboard_navigation(cx: &mut TestAppContext) {
    use oxide_settings_ui::view::SettingsSectionId;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, _shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let mod_comma = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };

    cx.simulate_keystrokes(handle, mod_comma);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-view").focused(), Some(true));
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Appearance as usize
                ))
                .is_some()
        );
    })
    .expect("update window");

    // Up/Down/Home/End navigate the section rail.
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Projects as usize
                ))
                .is_some()
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Terminal as usize
                ))
                .is_some()
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "up");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Projects as usize
                ))
                .is_some()
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "end");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Updates as usize
                ))
                .is_some()
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "home");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Appearance as usize
                ))
                .is_some()
        );
    })
    .expect("update window");

    // Right enters section controls; Left returns to rail.
    cx.simulate_keystrokes(handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("theme-system").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");

    // Enter enters section controls; Shift+Tab returns to rail.
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("theme-system").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "shift-tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");

    // Tab enters section controls; Shift+Tab returns to rail.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("theme-system").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "shift-tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");
}

#[gpui_kit::test]
fn settings_custom_controls_keyboard_operation(cx: &mut TestAppContext) {
    use oxide_settings_ui::view::SettingsSectionId;
    use oxide_ui::theme::{Appearance, OxideTheme, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT};

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let mod_comma = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };

    cx.simulate_keystrokes(handle, mod_comma);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");

    // 1. Theme cards: Right/Left navigate, Enter/Space select.
    cx.simulate_keystrokes(handle, "right right enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("theme-oxide-dark").focused(), Some(true));
        assert_eq!(OxideTheme::read(cx).appearance.theme_name, THEME_OXIDE_DARK);
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "right space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("theme-oxide-light").focused(), Some(true));
        assert_eq!(
            OxideTheme::read(cx).appearance.theme_name,
            THEME_OXIDE_LIGHT
        );
    })
    .expect("update window");

    // 2. Pill switch: Tab from last theme card reaches show-all-system-fonts switch; Space toggles it.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("show-all-system-fonts").focused(),
            Some(true),
            "Tab from last theme card must focus show-all-system-fonts switch"
        );
    })
    .expect("update window");

    press_key(cx, handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // Escape from inside section controls? No, Left returns to rail; first verify Select dropdown.
        assert!(shell.read(cx).model().read(cx).show_settings);
    })
    .expect("update window");

    // 3. Select dropdown: Tab to first font Select, Enter opens dropdown, Escape closes dropdown without closing Settings.
    cx.simulate_keystrokes(handle, "tab enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_settings);
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell.read(cx).model().read(cx).show_settings,
            "Escape inside an open Select dropdown must not close Settings"
        );
    })
    .expect("update window");

    // 4. Button: Tab to Restore defaults button and press Enter to restore default Appearance.
    let mut reached_restore = false;
    for _ in 0..35 {
        cx.simulate_keystrokes(handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            if window.find("appearance-restore-defaults-btn").focused() == Some(true) {
                reached_restore = true;
            }
        })
        .expect("update window");
        if reached_restore {
            break;
        }
    }
    assert!(
        reached_restore,
        "Tab must reach appearance-restore-defaults-btn"
    );

    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(OxideTheme::read(cx).appearance, Appearance::default());
    })
    .expect("update window");

    // 5. Session section: Left returns to rail, navigate to Session, Right enters switch, Space/Enter toggle.
    cx.simulate_keystrokes(handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");

    for _ in 0..(SettingsSectionId::Session as usize) {
        cx.simulate_keystrokes(handle, "down");
    }
    cx.simulate_keystrokes(handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Session as usize
                ))
                .is_some()
        );
        assert_eq!(
            window.find("settings-restore-session-switch").focused(),
            Some(true)
        );
    })
    .expect("update window");

    press_key(cx, handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            !oxide_ui::preferences::restore_session(&storage),
            "Space must toggle restore-session switch off"
        );
    })
    .expect("update window");

    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            oxide_ui::preferences::restore_session(&storage),
            "Enter must toggle restore-session switch back on"
        );
    })
    .expect("update window");

    // 6. Escape closes Settings.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!shell.read(cx).model().read(cx).show_settings);
    })
    .expect("update window");
}

#[gpui_kit::test]
fn cursor_movement_is_named_checked_and_changed_from_the_keyboard(cx: &mut TestAppContext) {
    use oxide_settings_ui::view::SettingsSectionId;
    use oxide_ui::preferences::{CursorMovement, cursor_movement};
    use oxide_ui::storage::keys;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let (handle, _) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.simulate_keystrokes(
        handle,
        if cfg!(target_os = "macos") {
            "cmd-,"
        } else {
            "ctrl-,"
        },
    );
    for _ in 0..(SettingsSectionId::Terminal as usize) {
        cx.simulate_keystrokes(handle, "down");
    }
    cx.simulate_keystrokes(handle, "right");

    let choices = [
        "cursor-movement-instant",
        "cursor-movement-smooth",
        "cursor-movement-elastic",
        "cursor-movement-snappy",
    ];
    let expect = |cx: &mut TestAppContext, checked: usize, focused: Option<usize>| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for (ix, id) in choices.into_iter().enumerate() {
                let radio = window.find(id);
                assert_eq!(radio.role(), Some(gpui_kit::Role::RadioButton), "{id}");
                assert_eq!(radio.checked(), Some(ix == checked), "{id}");
                if focused == Some(ix) {
                    assert_eq!(radio.focused(), Some(true), "{id}");
                }
            }
            assert_eq!(cursor_movement(cx), CursorMovement::ALL[checked]);
        })
        .expect("update window");
    };
    expect(cx, 1, None);
    let top = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            choices.map(|id| window.find(id).bounds().top())
        })
        .expect("update window");
    assert!(
        top.is_sorted_by(|above, below| above < below),
        "Instant, Smooth, Elastic, Snappy from the top: {top:?}"
    );

    // Tab from the section's first control reaches the chosen radio; the arrows change it.
    let mut reached = false;
    for _ in 0..10 {
        press_key(cx, handle, "tab");
        reached = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("cursor-movement-smooth").focused() == Some(true)
            })
            .expect("update window");
        if reached {
            break;
        }
    }
    assert!(reached, "Tab reaches Cursor movement");
    press_key(cx, handle, "up");
    expect(cx, 0, Some(0));
    assert_eq!(
        storage.read_value(keys::CURSOR_MOVEMENT),
        Some(serde_json::json!("instant"))
    );
    for (chosen, stored) in [(1, "smooth"), (2, "elastic"), (3, "snappy")] {
        press_key(cx, handle, "down");
        expect(cx, chosen, Some(chosen));
        assert_eq!(
            storage.read_value(keys::CURSOR_MOVEMENT),
            Some(serde_json::json!(stored))
        );
    }
}

#[gpui_kit::test]
fn settings_shortcuts_keyboard_only_recording(cx: &mut TestAppContext) {
    use oxide_settings_ui::view::SettingsSectionId;
    use oxide_ui::shortcuts::{ShortcutActionId, ShortcutsGlobal};

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let mod_comma = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };
    let mod_shift_y = if cfg!(target_os = "macos") {
        "cmd-shift-y"
    } else {
        "ctrl-shift-y"
    };

    // Open Settings and navigate to Shortcuts section.
    cx.simulate_keystrokes(handle, mod_comma);
    for _ in 0..(SettingsSectionId::Shortcuts as usize) {
        cx.simulate_keystrokes(handle, "down");
    }
    cx.simulate_keystrokes(handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Shortcuts as usize
                ))
                .is_some()
        );
    })
    .expect("update window");

    // Tab from shortcut_search -> sc-bind-Navigation-0, then Down x2 -> sc-bind-Navigation-2 (FocusNextRegion).
    cx.simulate_keystrokes(handle, "tab down down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("sc-bind-Navigation-2").focused(),
            Some(true),
            "Tab + Down x2 must focus sc-bind-Navigation-2"
        );
    })
    .expect("update window");

    // 1. Enter starts recording; Escape cancels recording without closing Settings and restores row focus.
    press_key(cx, handle, "enter");
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell.read(cx).model().read(cx).show_settings,
            "Escape while recording must not close Settings"
        );
        assert_eq!(
            window.find("sc-bind-Navigation-2").focused(),
            Some(true),
            "Escape from recording must restore focus to the shortcut row"
        );
        assert_eq!(
            cx.global::<ShortcutsGlobal>()
                .binding(ShortcutActionId::FocusNextRegion),
            "F6"
        );
    })
    .expect("update window");

    // 2. Space starts recording; pressing a conflicting global shortcut (Mod+,) keeps recording
    //    without triggering OpenSettings, then an unbound combo (Mod+Shift+Y) saves and restores focus.
    press_key(cx, handle, "space");
    cx.simulate_keystrokes(handle, mod_comma);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell.read(cx).model().read(cx).show_settings,
            "Conflicting Mod+, while recording must not close Settings"
        );
        assert_eq!(
            cx.global::<ShortcutsGlobal>()
                .binding(ShortcutActionId::FocusNextRegion),
            "F6"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, mod_shift_y);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            cx.global::<ShortcutsGlobal>()
                .binding(ShortcutActionId::FocusNextRegion),
            "Mod+Shift+Y"
        );
        assert_eq!(
            window.find("sc-bind-Navigation-2").focused(),
            Some(true),
            "Saving a shortcut must restore focus to the shortcut row"
        );
    })
    .expect("update window");

    // 3. Tab reaches per-shortcut Reset button; Enter resets the shortcut to default.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("sc-reset-Navigation-2").focused(),
            Some(true),
            "Tab from customized shortcut must reach sc-reset-Navigation-2"
        );
    })
    .expect("update window");

    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            cx.global::<ShortcutsGlobal>()
                .binding(ShortcutActionId::FocusNextRegion),
            "F6"
        );
    })
    .expect("update window");

    // 4. Focus is already restored on sc-bind-Navigation-2; Enter starts recording and Backspace unbinds it.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("sc-bind-Navigation-2").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "enter backspace");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            cx.global::<ShortcutsGlobal>()
                .binding(ShortcutActionId::FocusNextRegion),
            ""
        );
        assert_eq!(window.find("sc-bind-Navigation-2").focused(), Some(true));
    })
    .expect("update window");

    // 5. Shift+Tab back to shortcuts-reset-all and press Enter to reset all overrides.
    cx.simulate_keystrokes(handle, "shift-tab shift-tab shift-tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("shortcuts-reset-all").focused(),
            Some(true),
            "Shift+Tab from first shortcut row must reach shortcuts-reset-all"
        );
    })
    .expect("update window");

    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(cx.global::<ShortcutsGlobal>().overrides.is_empty());
    })
    .expect("update window");
}

#[gpui_kit::test]
fn command_palette_opens_from_terminal_and_other_landmarks_and_escape_restores_prior_focus(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, _window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");

    let mod_shift_p = if cfg!(target_os = "macos") {
        "cmd-shift-p"
    } else {
        "ctrl-shift-p"
    };
    let mod_comma = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };
    let mod_shift_e = if cfg!(target_os = "macos") {
        "cmd-shift-e"
    } else {
        "ctrl-shift-e"
    };

    // 1. From focused Terminal: Mod+Shift+P opens Command Palette, Escape restores Terminal focus.
    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("command-palette").is_some(),
            "Mod+Shift+P must open Command Palette from focused Terminal"
        );
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            !tv.read(cx).has_input_focus(window, cx),
            "Command Palette input must take focus from Terminal"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_none());
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "Escape from Command Palette must restore focus to Terminal"
        );
    })
    .expect("update window");

    // 2. From Files view: Mod+Shift+P opens Command Palette, Escape restores Files view focus.
    cx.simulate_keystrokes(handle, mod_shift_e);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .files_view()
                .read(cx)
                .focus_handle()
                .is_focused(window)
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_some());
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_none());
        assert!(
            shell
                .read(cx)
                .files_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Escape from Command Palette must restore focus to Files view"
        );
    })
    .expect("update window");

    // 3. From Settings: Mod+Shift+P opens Command Palette, Escape restores Settings focus.
    cx.simulate_keystrokes(handle, mod_comma);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_some());
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_none());
        assert_eq!(
            window.find("settings-view").focused(),
            Some(true),
            "Escape from Command Palette must restore focus to Settings"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn command_palette_fuzzy_search_lists_all_categories_with_live_shortcut_overrides(
    cx: &mut TestAppContext,
) {
    use oxide_ui::shortcuts::{ShortcutActionId, ShortcutsGlobal, apply_keybindings_and_menus};

    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, _window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
            m.open_terminal_for_project(project.id, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        cv.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, window, cx);
        });
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.reveal_code_half(cx));

        // Override FocusNextRegion to F7 so we can verify live shortcut hints update.
        let mut overrides = cx.global::<ShortcutsGlobal>().overrides.clone();
        overrides.insert(ShortcutActionId::FocusNextRegion, "F7".to_string());
        cx.set_global(ShortcutsGlobal::from_overrides(overrides));
        apply_keybindings_and_menus(cx);
    })
    .expect("update window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        cv.update(cx, |view, cx| view.focus(window, cx));
        window.render_frame(cx);
        assert!(cv.read(cx).has_focus(window, cx));
    })
    .expect("update window");

    let mod_shift_p = if cfg!(target_os = "macos") {
        "cmd-shift-p"
    } else {
        "ctrl-shift-p"
    };

    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_some());
        assert!(
            window
                .try_find("command-palette-row-focus-next-region")
                .is_some()
        );
        assert!(
            window
                .try_find("command-palette-shortcut-focus-next-region-F7")
                .is_some(),
            "Command Palette must display live user override F7"
        );
    })
    .expect("update window");

    // Filter across each category: open Terminals, Files, Code, GitHub, Settings, Appearance.
    for (query, expected_id) in [
        ("switch terminal", "command-palette-row-switch-terminal-1"),
        ("quick open", "command-palette-row-quick-open"),
        ("language mode", "command-palette-row-code-language-popover"),
        ("new issue", "command-palette-row-new-issue"),
        (
            "settings shortcuts",
            "command-palette-row-settings-section-shortcuts",
        ),
        ("check for updates", "command-palette-row-check-for-updates"),
    ] {
        cx.update_window(handle, |_, window, cx| {
            // Clear and type query via keyboard simulation after clearing
            window.render_frame(cx);
        })
        .expect("update window");
        // Select all in input and type query
        let select_all = if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        };
        cx.simulate_keystrokes(handle, &format!("{select_all} {query}"));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find(expected_id).is_some(),
                "fuzzy query '{query}' must surface '{expected_id}'"
            );
        })
        .expect("update window");
    }
}

#[gpui_kit::test]
fn command_palette_keyboard_navigation_and_execution_transfers_focus(cx: &mut TestAppContext) {
    use oxide_settings_ui::view::SettingsSectionId;

    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, _window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        cv.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, window, cx);
        });
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.reveal_code_half(cx));
    })
    .expect("update window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        cv.update(cx, |view, cx| view.focus(window, cx));
        window.render_frame(cx);
        assert!(cv.read(cx).has_focus(window, cx));
    })
    .expect("update window");

    let mod_shift_p = if cfg!(target_os = "macos") {
        "cmd-shift-p"
    } else {
        "ctrl-shift-p"
    };

    // 1. Open palette and exercise Down, Up, PageDown, PageUp, End, Home.
    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_some());
    })
    .expect("update window");

    // End jumps to the bottom item (Check for Updates…) and scrolls it into view; Enter executes it!
    cx.simulate_keystrokes(handle, "down up pagedown pageup end enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_none());
        assert!(shell.read(cx).model().read(cx).show_settings);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Updates as usize
                ))
                .is_some(),
            "Executing Check for Updates from End must open Settings on Updates"
        );
    })
    .expect("update window");

    // 2. Open palette, filter to "settings shortcuts", Enter -> opens Settings on Shortcuts & focuses it.
    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.simulate_keystrokes(handle, "settings shortcuts enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_none());
        assert!(shell.read(cx).model().read(cx).show_settings);
        assert_eq!(window.find("settings-view").focused(), Some(true));
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Shortcuts as usize
                ))
                .is_some(),
            "Command Palette must jump straight to Settings Shortcuts section"
        );
    })
    .expect("update window");

    // Close Settings with Escape.
    cx.simulate_keystrokes(handle, "escape");

    // 3. Open palette, filter to "open issues", Enter -> opens Issues surface and focuses it.
    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.simulate_keystrokes(handle, "open issues enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Executing Open Issues must transfer focus to IssuesSurface"
        );
    })
    .expect("update window");

    // 4. Open palette, filter to "focus code half", Enter -> focuses CodeWorkbenchView.
    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.simulate_keystrokes(handle, "focus code half enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(
            cv.read(cx).has_focus(window, cx),
            "Executing Focus Code Half must transfer focus to CodeWorkbenchView"
        );
    })
    .expect("update window");

    // 5. Open palette, filter to "language mode", Enter -> opens Language popover in CodeWorkbenchView.
    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.simulate_keystrokes(handle, "language mode enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(
            cv.read(cx).is_language_popover_open(),
            "Executing Open Language Mode & LSP Popover must open the popover"
        );
        // Reset theme back to dark for cleanliness
        let mut next = OxideTheme::read(cx).appearance.clone();
        next.theme_name = THEME_OXIDE_DARK.to_string();
        oxide_ui::theme::apply_theme(next, cx);
    })
    .expect("update window");
}

#[gpui_kit::test]
fn titlebar_all_actions_and_ssh_upload_popover_keyboard_operable(cx: &mut TestAppContext) {
    use std::cell::Cell;

    use gpui_kit::{FocusHandle, InteractiveElement as _};
    use oxide_app_lib::platform_ui::{TitlebarProps, render_titlebar};
    use oxide_terminal_ui::session_view::SshUploadStatusSnapshot;

    struct Harness {
        root_focus: FocusHandle,
        ssh_open: bool,
        cancelled_tab: Rc<Cell<Option<u32>>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity_toggle = cx.entity().downgrade();
            let cancelled = Rc::clone(&self.cancelled_tab);
            div()
                .size_full()
                .track_focus(&self.root_focus)
                .child(render_titlebar(
                    TitlebarProps {
                        sidebar_visible: false,
                        settings_open: false,
                        dock_visible: true,
                        ssh_uploads: vec![SshUploadStatusSnapshot {
                            tab_id: 1,
                            file_name: "photo.png".to_string(),
                            file_index: 1,
                            file_count: 1,
                            bytes_sent: 512,
                            total_bytes: 1024,
                        }],
                        ssh_upload_popover_open: self.ssh_open,
                        error_text: Some("Sample error"),
                        update_available_version: Some("9.9.9"),
                        update_installing: false,
                        update_restart_ready: false,
                        update_tooltip: None,
                        menu_bar: None,
                        on_toggle_sidebar: Box::new(|_, _| {}),
                        on_toggle_settings: Box::new(|_, _| {}),
                        on_toggle_dock: Box::new(|_, _| {}),
                        on_toggle_ssh_upload_popover: Box::new(move |open, _, cx| {
                            let _updated = entity_toggle.update(cx, |this, cx| {
                                this.ssh_open = open;
                                cx.notify();
                            });
                        }),
                        on_cancel_ssh_upload: Box::new(move |tab_id, _, _| {
                            cancelled.set(Some(tab_id));
                        }),
                        on_click_update: Box::new(|_, _| {}),
                        on_dismiss_error: Box::new(|_, _| {}),
                        on_close_window: Box::new(|_, _| {}),
                    },
                    cx,
                ))
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let cancelled_tab = Rc::new(Cell::new(None));
    let cancelled_for_view = Rc::clone(&cancelled_tab);
    let (handle, view) = open_test_window(cx, 1280., 800., move |_, cx| {
        cx.new(|cx| Harness {
            root_focus: cx.focus_handle(),
            ssh_open: false,
            cancelled_tab: cancelled_for_view,
        })
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let root_focus = view.read(cx).root_focus.clone();
        root_focus.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("update window");

    let expected = [
        "titlebar-show-sidebar",
        "titlebar-error-dismiss",
        "titlebar-update",
        "titlebar-ssh-upload",
        "titlebar-open-settings",
        "titlebar-toggle-dock",
    ];
    let mut reached = std::collections::HashSet::new();
    for _ in 0..24 {
        cx.simulate_keystrokes(handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for id in expected {
                if window.find(id).focused() == Some(true) {
                    reached.insert(id);
                }
            }
        })
        .expect("update window");
        if reached.len() == expected.len() {
            break;
        }
    }
    assert_eq!(
        reached.len(),
        expected.len(),
        "Tab traversal must reach all 6 titlebar buttons; reached: {reached:?}"
    );

    // Move focus onto titlebar-ssh-upload via Shift+Tab / Tab without clicking.
    for _ in 0..12 {
        let mut on_ssh = false;
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            on_ssh = window.find("titlebar-ssh-upload").focused() == Some(true);
        })
        .expect("update window");
        if on_ssh {
            break;
        }
        cx.simulate_keystrokes(handle, "shift-tab");
    }
    cx.update_window(handle, |_, window, _cx| {
        assert_eq!(window.find("titlebar-ssh-upload").focused(), Some(true));
    })
    .expect("ssh upload button focused");

    // Open SSH upload popover with Space, move to Cancel with Down, activate with Enter.
    press_key(cx, handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).ssh_open, "Space must open SSH upload popover");
    })
    .expect("ssh popover opened");

    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("titlebar-ssh-upload-cancel", 1_u32)).focused(),
            Some(true),
            "Down inside SSH upload popover must focus the Cancel button"
        );
    })
    .expect("cancel button focused");

    press_key(cx, handle, "space");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            cancelled_tab.get(),
            Some(1),
            "Space on Cancel button inside SSH upload popover must cancel upload"
        );
    })
    .expect("cancel invoked");

    // Escape closes the popover and restores focus to titlebar-ssh-upload.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            !view.read(cx).ssh_open,
            "Escape must close SSH upload popover"
        );
        assert_eq!(
            window.find("titlebar-ssh-upload").focused(),
            Some(true),
            "Escape from SSH upload popover must restore focus to titlebar-ssh-upload"
        );
    })
    .expect("ssh popover closed");
}

#[gpui_kit::test]
fn command_palette_titlebar_error_dismiss_restores_focus(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
            m.open_error = Some("Sample error".to_string());
            cx.notify();
        });
        window.render_frame(cx);
        if let Some(tv) = shell.read(cx).active_terminal_view(cx) {
            tv.update(cx, |v, cx| v.focus_for_input(window, cx));
        }
        window.render_frame(cx);
    })
    .expect("update window");

    let mod_shift_p = if cfg!(target_os = "macos") {
        "cmd-shift-p"
    } else {
        "ctrl-shift-p"
    };
    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.simulate_keystrokes(handle, "dismiss error enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell.read(cx).model().read(cx).open_error.is_none(),
            "Command Palette Dismiss Error Banner must clear open_error"
        );
        assert!(
            window.focused(cx).is_some(),
            "Dismissing titlebar error via Command Palette must restore workspace focus"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn new_terminal_picker_enter_opens_single_terminal(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project_dir = temp.path().join("alpha");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let project = core
        .add_project(project_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.run_until_parked();

    // Start from 1 initial tab, open NewTerminalPicker (search input focused),
    // highlight the project with `down`, and press `enter`.
    let initial_tabs = cx
        .update_window(handle, |_, window, cx| {
            let count = shell.read(cx).model().read(cx).tabs.len();
            window.dispatch_action(Box::new(oxide_ui::shortcuts::NewTerminalPicker), cx);
            count
        })
        .expect("dispatch NewTerminalPicker");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_some());
        assert_eq!(window.find("picker-search").focused(), Some(true));
    })
    .expect("picker rendered");

    cx.simulate_keystrokes(handle, "a l p h a enter");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_none());
        let model = shell.read(cx).model().read(cx);
        assert_eq!(
            model.tabs.len(),
            initial_tabs + 1,
            "pressing Enter in NewTerminalPicker must open exactly one terminal"
        );
        assert_eq!(
            model.tabs.last().and_then(|t| t.project_id),
            Some(project.id),
            "opened terminal must belong to the selected project"
        );
    })
    .expect("single terminal opened");
}

#[gpui_kit::test]
fn sidebar_close_button_clicks_even_with_pointer_jitter(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.run_until_parked();

    let tab_id = cx
        .update_window(handle, |_, window, cx| {
            let tab_id = shell
                .read(cx)
                .model()
                .read(cx)
                .selected_tab_id
                .expect("initial tab");
            window.render_frame(cx);
            window.hover(("sidebar-terminal", tab_id), cx);
            window.render_frame(cx);
            let close_center = window
                .find(("sidebar-close-terminal", tab_id))
                .bounds()
                .center();
            let jittered = point(close_center.x + px(3.0), close_center.y + px(2.0));
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: close_center,
                    modifiers: Modifiers::none(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: jittered,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::none(),
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: jittered,
                    modifiers: Modifiers::none(),
                    click_count: 1,
                }),
                cx,
            );
            tab_id
        })
        .expect("hover row and click close button with jitter");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let model = shell.read(cx).model().read(cx);
        assert!(
            !model.tabs.iter().any(|t| t.id == tab_id),
            "clicking close button with slight pointer jitter must close the terminal instead of starting a row drag"
        );
    })
    .expect("terminal closed");
}

#[gpui_kit::test]
fn close_and_quit_confirmation_modals_support_keyboard_focus_and_guard_reentrancy(
    cx: &mut TestAppContext,
) {
    use gpui_kit::component::WindowExt as _;
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    // Helper to create an SSH tab with a simulated running program (no real OS child needed).
    let add_running_ssh_tab =
        |cx: &mut TestAppContext, project_id: Option<u32>, command: &str| -> u32 {
            cx.update_window(handle, |_, _, cx| {
                let model = shell.read(cx).model().clone();
                model.update(cx, |m, cx| {
                    let id = m.next_tab_id;
                    m.next_tab_id += 1;
                    m.tabs.push(oxide_terminal_ui::tab::TerminalTab {
                        id,
                        shell_id: Some(1000 + id),
                        project_id,
                        folder: None,
                        repository: None,
                        ssh: Some(oxide_core::TerminalSshHost {
                            connection_key: format!("host-{id}"),
                            alias: format!("host-{id}"),
                            endpoint: format!("user@host-{id}"),
                        }),
                        remote_session_id: None,
                        name: format!("SSH {id}"),
                        custom_name: false,
                        running: Some(RunningProgram {
                            command: command.to_string(),
                            agent: None,
                            session: None,
                        }),
                        status: None,
                    });
                    cx.notify();
                    id
                })
            })
            .expect("add ssh tab")
        };

    let tab_single = add_running_ssh_tab(cx, None, "cargo watch");

    // Focus a real rendered view before opening the close modal so we can verify focus trap & restoration.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let files_view = shell.read(cx).files_view().clone();
        files_view.update(cx, |fv, cx| fv.focus(window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("focus setup");

    // 1. Single-Terminal close opens Oxide-styled AlertDialog (never GPUI fallback prompt).
    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.request_close_terminal(tab_single, window, cx);
            // Duplicate close request while confirmation is pending must not stack another modal.
            m.request_close_terminal(tab_single, window, cx);
        });
    })
    .expect("request close single");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.has_active_dialog(cx),
            "expected Oxide-styled AlertDialog for closing running terminal"
        );
        let desc = window
            .try_find("close-terminals-prompt")
            .and_then(|el| el.label().map(str::to_string))
            .expect("close-terminals-prompt description");
        assert_eq!(
            desc,
            "Still running: cargo watch.\nClosing stops these processes."
        );
    })
    .expect("single close modal visible");

    // Tabbing inside the modal stays trapped and never returns focus to files-view.
    for _ in 0..4 {
        press_key(cx, handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_ne!(
                window.find("files-view").focused(),
                Some(true),
                "Tab must stay trapped inside close modal"
            );
        })
        .expect("tab trapped");
    }

    // Default focus is Cancel: pressing Enter immediately cancels and keeps terminal open.
    press_key(cx, handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert_eq!(
            window.find("files-view").focused(),
            Some(true),
            "cancelling close modal must restore prior focus"
        );
        assert!(
            shell
                .read(cx)
                .model()
                .read(cx)
                .tabs
                .iter()
                .any(|t| t.id == tab_single),
            "default Enter on Cancel must keep terminal open"
        );
    })
    .expect("cancel via default enter");

    // Re-open, Tab to destructive "Close" button, and Enter to confirm.
    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.request_close_terminal(tab_single, window, cx);
        });
    })
    .expect("reopen close single");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
    })
    .expect("reopened");

    press_key(cx, handle, "tab");
    press_key(cx, handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert!(
            !shell
                .read(cx)
                .model()
                .read(cx)
                .tabs
                .iter()
                .any(|t| t.id == tab_single),
            "confirming Close must close the terminal"
        );
    })
    .expect("confirmed close single");

    // 2. Multi-Terminal close (project group) lists all running programs and closes all on confirm.
    let project_id = 42u32;
    let tab_a = add_running_ssh_tab(cx, Some(project_id), "node server.js");
    let tab_b = add_running_ssh_tab(cx, Some(project_id), "pytest -f");

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.request_close_project_terminals(project_id, window, cx);
        });
    })
    .expect("request close project terminals");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        let desc = window
            .try_find("close-terminals-prompt")
            .and_then(|el| el.label().map(str::to_string))
            .expect("close-terminals-prompt description for project");
        assert!(desc.contains("node server.js"), "{desc}");
        assert!(desc.contains("pytest -f"), "{desc}");
    })
    .expect("multi close modal visible");

    press_key(cx, handle, "tab");
    press_key(cx, handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        let tabs = &shell.read(cx).model().read(cx).tabs;
        assert!(!tabs.iter().any(|t| t.id == tab_a));
        assert!(!tabs.iter().any(|t| t.id == tab_b));
    })
    .expect("confirmed multi close");

    // 3. Quit Oxide modal with both unsaved Code files and running Terminal programs.
    let _tab_quit = add_running_ssh_tab(cx, None, "vim main.rs");
    core.set_editor_dirty("unsaved-file-1".into(), true);

    cx.update_window(handle, |_, window, cx| {
        let files_view = shell.read(cx).files_view().clone();
        files_view.update(cx, |fv, cx| fv.focus(window, cx));
        window.render_frame(cx);
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.request_quit(window, cx);
            // Duplicate quit request while confirmation is open must be suppressed.
            m.request_quit(window, cx);
        });
    })
    .expect("request quit");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        let desc = window
            .try_find("quit-oxide-prompt")
            .and_then(|el| el.label().map(str::to_string))
            .expect("quit-oxide-prompt description");
        assert!(desc.contains("1 file has unsaved changes."), "{desc}");
        assert!(
            desc.contains("Still running in your terminals: vim main.rs."),
            "{desc}"
        );
    })
    .expect("quit modal visible");

    // Escape cancels quit modal, restores prior focus, and clears re-entrancy guard.
    press_key(cx, handle, "escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert_eq!(
            window.find("files-view").focused(),
            Some(true),
            "Escape on quit modal must restore prior focus"
        );
    })
    .expect("quit modal cancelled");

    // Subsequent quit request works again (guard was cleared).
    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.request_quit(window, cx);
        });
    })
    .expect("request quit again");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.has_active_dialog(cx),
            "quit modal must reopen after prior cancel cleared guard"
        );
    })
    .expect("quit modal reopened");

    press_key(cx, handle, "escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    // Verify rendering works cleanly in Oxide Light theme as well.
    cx.update(|cx| {
        let mut appearance = OxideTheme::read(cx).appearance.clone();
        appearance.theme_name = THEME_OXIDE_LIGHT.to_string();
        oxide_ui::theme::apply_theme(appearance, cx);
    });
    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.request_quit(window, cx);
        });
    })
    .expect("request quit in light theme");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert!(window.try_find("quit-oxide-prompt").is_some());
    })
    .expect("quit modal visible in light theme");
}

/// The workspace shell mounted the way [`oxide_app_lib::run`] mounts the main window: through
/// `gpui_kit::open_window`, whose root is `gpui-kit`'s `Root` holding the view the app built.
fn open_production_workspace(
    cx: &mut TestAppContext,
) -> (gpui_kit::AnyWindowHandle, Entity<WorkspaceShell>) {
    open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    })
}

fn open_installed_update_workspace(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    Arc<Core>,
    gpui_kit::AnyWindowHandle,
    Entity<WorkspaceShell>,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    core.set_installed_update_for_test();
    cx.update(|cx| {
        let state = core.update_state();
        let model = oxide_ui::updates::UpdatesGlobal::read(cx).model.clone();
        model.update(cx, |m, cx| m.set_state_for_test(state, cx));
    });
    let (handle, shell) = open_production_workspace(cx);
    (temp, core, handle, shell)
}

fn assert_update_restart_trigger(cx: &mut TestAppContext, trigger: &str) {
    let (_temp, core, handle, _) = open_installed_update_workspace(cx);
    if trigger == "command-palette" {
        let palette_key = if cfg!(target_os = "macos") {
            "cmd-shift-p"
        } else {
            "ctrl-shift-p"
        };
        cx.simulate_keystrokes(handle, palette_key);
        cx.simulate_input(handle, "restart to update");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        match trigger {
            "titlebar" => {
                assert!(window.try_find("titlebar-update").is_some());
                window.click("titlebar-update", cx);
            }
            "settings" => {
                window.click("titlebar-open-settings", cx);
                window.render_frame(cx);
                window.click("settings-tab-updates", cx);
                window.render_frame(cx);
                assert!(window.try_find("updates-restart-now").is_some());
                window.click("updates-restart-now", cx);
            }
            "command-palette" => {
                assert!(
                    window
                        .try_find("command-palette-row-apply-titlebar-update")
                        .is_some()
                );
                window.click("command-palette-row-apply-titlebar-update", cx);
            }
            _ => unreachable!(),
        }
    })
    .expect("trigger restart");
    cx.run_until_parked();
    assert!(
        core.update_restart_requested_for_test(),
        "{trigger} must preserve the pending update restart"
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("quit-oxide-prompt").is_none(),
            "an idle {trigger} restart must quit without a prompt"
        );
    })
    .expect("idle restart");
}

#[gpui_kit::test]
fn titlebar_update_restart_reaches_the_production_shell(cx: &mut TestAppContext) {
    assert_update_restart_trigger(cx, "titlebar");
}

#[gpui_kit::test]
fn settings_update_restart_reaches_the_production_shell(cx: &mut TestAppContext) {
    assert_update_restart_trigger(cx, "settings");
}

#[gpui_kit::test]
fn command_palette_update_restart_reaches_the_production_shell(cx: &mut TestAppContext) {
    assert_update_restart_trigger(cx, "command-palette");
}

/// Post-install restart uses the same production-shell hook and cancel/retry preserves the flag.
#[gpui_kit::test]
fn automatic_update_restart_asks_and_cancellation_stays_retriable(cx: &mut TestAppContext) {
    let (_temp, core, handle, _) = open_installed_update_workspace(cx);
    core.set_editor_dirty("unsaved-file-1".into(), true);
    cx.update(|cx| oxide_ui::updates::restart_with(&core, cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("quit-oxide-prompt").is_some());
        assert!(core.update_restart_requested_for_test());
    })
    .expect("restart prompt");

    press_key(cx, handle, "escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert!(window.try_find("quit-oxide-prompt").is_none());
    })
    .expect("cancel prompt");
    assert!(
        !core.update_restart_requested_for_test(),
        "cancel clears the pending restart request"
    );
    assert!(!core.update_exit_restarts_for_test());

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("titlebar-update", cx);
    })
    .expect("retry restart");
    cx.run_until_parked();
    assert!(
        core.update_restart_requested_for_test(),
        "retry restores the pending restart request"
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
    })
    .expect("retry prompt");
}
