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
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, IntoElement, MouseButton, ParentElement as _, Render,
    Styled as _, TestAppContext, Window, WindowBounds, WindowOptions, div, px, size,
};
use oxide_app_lib::editor::workbench::CodeWorkbenchView;
use oxide_app_lib::shared::menu::context_menu_item;
use oxide_app_lib::shortcuts::{ShortcutActionId, ShortcutsGlobal};
use oxide_app_lib::storage::UiStorage;
use oxide_app_lib::terminal::status::TerminalStatus;
use oxide_app_lib::theme::{OxideTheme, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT, THEME_SYSTEM};
use oxide_app_lib::workspace::model::RightTool;
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_app_lib::{init_app, schedule_startup_check};
use oxide_core::{Core, LockExt as _};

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
            shell.read(cx).model().read(cx).active_tool,
            RightTool::PullRequests
        );

        // Collapse and restore sidebar.
        window.click("titlebar-toggle-sidebar", cx);
        window.render_frame(cx);
        assert!(window.try_find("workspace-sidebar").is_none());
        window.click("titlebar-toggle-sidebar", cx);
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
        window.click("appearance-restore-defaults-btn", cx);
        assert_eq!(OxideTheme::read(cx).appearance.theme_name, THEME_SYSTEM);
        assert!(
            !cx.global::<ShortcutsGlobal>()
                .binding(ShortcutActionId::SaveFile)
                .is_empty()
        );

        window.click("settings-tab-code", cx);
        // Session restore lives in the Terminal section.
        window.click("settings-tab-terminal", cx);
        let restore_before = window.find("settings-restore-session-switch").checked();
        window.click("settings-restore-session-switch", cx);
        window.render_frame(cx);
        assert_ne!(
            window.find("settings-restore-session-switch").checked(),
            restore_before
        );
        window.click("settings-restore-session-switch", cx);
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
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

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

    cx.update_window(handle, |_, window, cx| {
        assert!(wb.read(cx).is_active_dirty());

        wb.update(cx, |view, cx| {
            view.save_active(window, cx);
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
fn opening_lsp_file_in_untrusted_project_prompts_once_and_respects_restricted_mode(
    cx: &mut TestAppContext,
) {
    use gpui_kit::component::WindowExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("untrusted-rs");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");
    std::fs::write(repo_dir.join("lib.rs"), "pub fn lib() {}\n").expect("write lib.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    assert_eq!(
        core.project_trust_state(project.id).unwrap(),
        oxide_core::ProjectTrustState::Undecided
    );

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path.clone());
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.has_active_dialog(cx),
            "opening an LSP-supported file in an undecided project must open the trust dialog"
        );
        // Simulate choosing Restricted Mode and closing the dialog.
        wb.update(cx, |view, cx| {
            view.restrict_project(cx);
        });
        window.close_dialog(cx);
    })
    .unwrap();
    cx.run_until_parked();

    assert_eq!(
        core.project_trust_state(project.id).unwrap(),
        oxide_core::ProjectTrustState::Restricted
    );

    // Opening another LSP-supported file in Restricted Mode must not re-open the dialog.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("lib.rs".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            !window.has_active_dialog(cx),
            "Restricted Mode must not re-prompt on subsequent file opens"
        );
    })
    .unwrap();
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
        "headRefOid": "1111111",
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
        "headRefOid": "2222222",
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
            let scroll_pos = header.bounds().center();
            window.dispatch_event(
                gpui_kit::PlatformInput::Scroll(ScrollEvent {
                    position: scroll_pos,
                    delta: ScrollDelta::Pixels(point(px(0.), px(-40.))),
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            let scrolled_y = window
                .try_find("issue-detail-header-meta")
                .expect("issue 1 header meta after scroll")
                .bounds()
                .top();
            assert!(
                scrolled_y < top_y,
                "expected issue 1 detail to scroll down (top {top_y:?} -> {scrolled_y:?})"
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
fn opening_rs_and_tsx_files_in_trusted_project_does_not_crash(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("trusted-rs");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");
    std::fs::write(
        repo_dir.join("app.tsx"),
        "export const A = () => <div />;\n",
    )
    .expect("write app.tsx");
    std::fs::write(repo_dir.join("tool.py"), "print('hi')\n").expect("write tool.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");
    // Point the managed servers at a missing command, so the language server path runs without
    // spawning a real rust-analyzer or typescript-language-server found on this machine's PATH.
    std::fs::write(
        temp.path().join("language-servers.json"),
        r#"{
            "rust": {"command": "oxide-test-missing-ls", "args": [], "interpreter": null},
            "typescript": {"command": "oxide-test-missing-ls", "args": [], "interpreter": null},
            "python": {"command": "oxide-test-missing-ls", "args": [], "interpreter": null}
        }"#,
    )
    .expect("write language-servers.json");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    for path in ["main.rs", "app.tsx", "tool.py"] {
        cx.update_window(handle, |_, window, cx| {
            wb.update(cx, |view, cx| {
                view.open_file(path.to_string(), true, window, cx);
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
            assert!(
                !editor_state.read(cx).value().to_string().is_empty(),
                "{path} loaded"
            );
        })
        .unwrap();
    }
    // The deferred LSP update ran: every server left Connecting for NotInstalled (stub command).
    cx.update_window(handle, |_, _, cx| {
        for language in ["rust", "typescript", "python"] {
            assert_eq!(
                wb.read(cx).language_server_status(language),
                oxide_app_lib::editor::lsp::LanguageServerStatus::NotInstalled,
                "{language} server state"
            );
        }
    })
    .unwrap();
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
fn code_workbench_soft_tab_backspace_aligned_tab_and_partial_outdent(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("indent.rs"), "").expect("write file");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("indent.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    // Focus the editor.
    window.update(|win, cx| {
        win.render_frame(cx);
        editor_state.update(cx, |state, cx| state.focus(win, cx));
    });
    window.run_until_parked();

    // 1. Tab on empty line inserts 4 spaces; Backspace deletes all 4 at once.
    cx.simulate_keystrokes(handle, "tab");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "    ");
        assert_eq!(s.cursor(), 4);
    });
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "");
        assert_eq!(s.cursor(), 0);
    });

    // 2. At column 6 of leading spaces, Backspace deletes 2 spaces -> col 4, then 4 -> col 0.
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("      foo", win, cx);
            s.set_selected_range(6..6, cx);
        });
    });
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "    foo");
        assert_eq!(s.cursor(), 4);
    });
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "foo");
        assert_eq!(s.cursor(), 0);
    });
    // Single undo step per soft-tab Backspace.
    window.simulate_keystrokes(&format!("{mod_key}-z"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "    foo");
        assert_eq!(s.cursor(), 4);
    });

    // 3. Standard Backspace preserved: after non-whitespace, non-empty selection, empty auto-close pair, insert_spaces=false.
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("a  ", win, cx);
            s.set_selected_range(3..3, cx);
        });
    });
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "a ");
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("    ", win, cx);
            s.set_selected_range(1..3, cx);
        });
    });
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "  ");
    });

    // Empty auto-closed pair `()` -> Backspace deletes both `(` and `)`.
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("", win, cx);
        });
    });
    window.simulate_keystrokes("(");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "()");
        assert_eq!(s.cursor(), 1);
    });
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "");
    });

    // 4. Aligned Tab at col 2 -> col 4; Shift+Tab on 2 leading spaces -> col 0.
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("  foo", win, cx);
            s.set_selected_range(2..2, cx);
        });
    });
    cx.simulate_keystrokes(handle, "tab");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "    foo");
        assert_eq!(s.cursor(), 4);
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("  foo", win, cx);
            s.set_selected_range(2..2, cx);
        });
    });
    window.simulate_keystrokes("shift-tab");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "foo");
        assert_eq!(s.cursor(), 0);
    });

    // 5. With insert_spaces = false, Backspace deletes 1 space at a time.
    window.update(|_, cx| {
        wb.update(cx, |view, cx| {
            view.apply_indentation_settings(false, 4, cx);
        });
    });
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("    ", win, cx);
            s.set_selected_range(4..4, cx);
        });
    });
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "   ");
        assert_eq!(s.cursor(), 3);
    });
}

#[gpui_kit::test]
fn code_workbench_multiline_indent_outdent_undo_atomicity(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("multi.rs"), "  one\n    two\nthree").expect("write file");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("multi.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    window.update(|win, cx| {
        win.render_frame(cx);
        editor_state.update(cx, |s, cx| {
            s.focus(win, cx);
            // Select across line 0 ('ne') and line 1 ('    t').
            s.set_selected_range(3..11, cx);
        });
    });
    window.run_until_parked();

    // Multi-line Tab indents both lines in one undo step, and Mod+Z restores text + selection.
    cx.simulate_keystrokes(handle, "tab");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "      one\n        two\nthree");
    });
    window.simulate_keystrokes(&format!("{mod_key}-z"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "  one\n    two\nthree");
        assert_eq!(s.selected_range(), 3..11);
    });

    // Multi-line Shift+Tab outdents both full (4) and partial (2) lines in one undo step,
    // and Mod+Z restores prior state + selection.
    window.simulate_keystrokes("shift-tab");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "one\ntwo\nthree");
        assert_eq!(s.selected_range(), 1..5);
    });
    window.simulate_keystrokes(&format!("{mod_key}-z"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "  one\n    two\nthree");
        assert_eq!(s.selected_range(), 3..11);
    });
}

#[gpui_kit::test]
fn code_workbench_status_bar_indentation_popover_encoding_and_line_ending(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::indentation::LineEnding;
    use oxide_app_lib::editor::settings::CodeEditorSettings;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("lf.txt"), "a\nb\n").expect("write lf");
    std::fs::write(repo_dir.join("crlf.txt"), "a\r\nb\r\n").expect("write crlf");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("lf.txt".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(win.try_find("code-indentation-btn").is_some());
        assert!(win.try_find("code-encoding-label").is_some());
        assert!(win.try_find("code-line-ending-label").is_some());
    });
    window.read_entity(&wb, |view, _| {
        assert_eq!(view.active_line_ending(), Some(LineEnding::Lf));
        assert!(view.settings().insert_spaces);
        assert_eq!(view.settings().tab_size, 4);
    });

    // Switch to CRLF file and verify detected line ending.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("crlf.txt".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.read_entity(&wb, |view, _| {
        assert_eq!(view.active_line_ending(), Some(LineEnding::Crlf));
    });

    // Open indentation popover, switch to Tabs and tab size 2.
    window.update(|win, cx| {
        win.render_frame(cx);
        win.click("code-indentation-btn", cx);
        win.render_frame(cx);
        win.click("indent-mode-tabs", cx);
        win.render_frame(cx);
        win.click("indent-size-2", cx);
        win.render_frame(cx);
    });
    window.run_until_parked();

    window.read_entity(&wb, |view, _| {
        assert!(!view.settings().insert_spaces);
        assert_eq!(view.settings().tab_size, 2);
    });
    let persisted = CodeEditorSettings::load(&storage);
    assert!(!persisted.insert_spaces);
    assert_eq!(persisted.tab_size, 2);

    // Verify open tab's EditorState was updated immediately (Tab inserts a hard tab).
    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("", win, cx);
            s.focus(win, cx);
        });
    });
    cx.simulate_keystrokes(handle, "tab");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "\t");
    });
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
fn code_workbench_comments_and_line_manipulation_undo_atomicity(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("edit.rs"),
        "fn main() {\n    let a = 1;\n    let b = 2;\n}\n",
    )
    .expect("write file");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("edit.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    window.update(|win, cx| {
        win.render_frame(cx);
        editor_state.update(cx, |s, cx| {
            s.focus(win, cx);
            // Select across lines 1 and 2 ("    let a = 1;\n    let b = 2;").
            s.set_selected_range(16..35, cx);
        });
    });
    window.run_until_parked();

    // 1. Mod+/ toggles line comment on multi-line selection, single Mod+Z undoes.
    window.simulate_keystrokes(&format!("{mod_key}-/"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    // let a = 1;\n    // let b = 2;\n}\n"
        );
    });
    window.simulate_keystrokes(&format!("{mod_key}-z"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    let a = 1;\n    let b = 2;\n}\n"
        );
    });

    // 2. Shift+Alt+A toggles block comment around selection, single Mod+Z undoes.
    window.update(|_, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(16..25, cx); // "let a = 1"
        });
    });
    window.simulate_keystrokes("shift-alt-a");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    /*let a = 1*/;\n    let b = 2;\n}\n"
        );
    });
    window.simulate_keystrokes(&format!("{mod_key}-z"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    let a = 1;\n    let b = 2;\n}\n"
        );
    });

    // 3. Alt+Down / Alt+Up move lines; Shift+Alt+Down duplicates; Mod+Shift+K deletes; Mod+Enter inserts below.
    window.update(|_, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(20..20, cx); // inside "    let a = 1;"
        });
    });
    window.simulate_keystrokes("alt-down");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    let b = 2;\n    let a = 1;\n}\n"
        );
    });
    window.simulate_keystrokes("alt-up");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    let a = 1;\n    let b = 2;\n}\n"
        );
    });

    window.simulate_keystrokes("shift-alt-down");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    let a = 1;\n    let a = 1;\n    let b = 2;\n}\n"
        );
    });
    window.simulate_keystrokes(&format!("{mod_key}-shift-k"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    let a = 1;\n    let b = 2;\n}\n"
        );
    });

    // Mod+Enter from middle of line 0 ("fn main() {") inserts indented line below.
    window.update(|_, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(3..3, cx);
        });
    });
    window.simulate_keystrokes(&format!("{mod_key}-enter"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    \n    let a = 1;\n    let b = 2;\n}\n"
        );
        assert_eq!(s.cursor(), 16);
    });
    window.simulate_keystrokes(&format!("{mod_key}-z"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    let a = 1;\n    let b = 2;\n}\n"
        );
    });
}

#[gpui_kit::test]
fn code_workbench_multicursor_find_replace_and_folding(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("multi.rs"),
        "fn demo() {\n    let foo = 1;\n    let x = foo + foo;\n}\n",
    )
    .expect("write file");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("multi.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    window.update(|win, cx| {
        win.render_frame(cx);
        editor_state.update(cx, |s, cx| {
            s.focus(win, cx);
            // Place cursor inside the first "foo".
            s.set_selected_range(21..21, cx);
        });
    });
    window.run_until_parked();

    // 1. Mod+D selects "foo", second and third Mod+D add the next two "foo"s, typing replaces all three!
    window.simulate_keystrokes(&format!("{mod_key}-d"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.selected_text().to_string(), "foo");
    });
    window.simulate_keystrokes(&format!("{mod_key}-d"));
    window.run_until_parked();
    window.simulate_keystrokes(&format!("{mod_key}-d"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.selections().len(), 3);
    });
    window.simulate_keystrokes("bar");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn demo() {\n    let bar = 1;\n    let x = bar + bar;\n}\n"
        );
    });

    // 2. Mod+Shift+L selects all occurrences of "bar" and replaces them.
    window.update(|_, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(21..21, cx);
        });
    });
    window.simulate_keystrokes(&format!("{mod_key}-shift-l"));
    window.run_until_parked();
    window.simulate_keystrokes("baz");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn demo() {\n    let baz = 1;\n    let x = baz + baz;\n}\n"
        );
    });

    // 3. Mod+F opens Find pre-populated with active selection; Mod+Alt+F / Ctrl+H opens Find & Replace.
    window.update(|_, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(20..23, cx); // "baz"
        });
    });
    window.simulate_keystrokes(&format!("{mod_key}-f"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert!(s.search_session().open);
        assert!(!s.search_session().replace_mode);
        assert_eq!(s.search_session().query, "baz");
    });
    let replace_shortcut = if cfg!(target_os = "macos") {
        "cmd-alt-f"
    } else {
        "ctrl-h"
    };
    window.simulate_keystrokes(replace_shortcut);
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert!(s.search_session().open);
        assert!(s.search_session().replace_mode);
    });

    // 4. Folding: FoldAll collapses the function, jump_to unfolds automatically, Fold/Unfold work.
    window.update(|win, cx| {
        win.render_frame(cx);
        editor_state.update(cx, |s, cx| {
            s.focus(win, cx);
            assert!(
                !s.fold_candidates().is_empty(),
                "rust fn should have fold candidate"
            );
        });
    });
    window.simulate_keystrokes(&format!("{mod_key}-shift-alt-["));
    window.run_until_parked();
    // Line 1 is inside the folded function; jump_to must unfold it automatically.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.jump_to("multi.rs", 1, 4, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|_, cx| {
        editor_state.update(cx, |s, cx| {
            // Since jump_to already unfolded line 1, calling unfold_at now returns false.
            assert!(!s.unfold_at(gpui_kit::component::input::Position::new(1, 0), cx));
        });
    });

    let fold_key = if cfg!(target_os = "macos") {
        "cmd-alt-["
    } else {
        "ctrl-shift-["
    };
    let unfold_key = if cfg!(target_os = "macos") {
        "cmd-alt-]"
    } else {
        "ctrl-shift-]"
    };
    window.simulate_keystrokes(fold_key);
    window.run_until_parked();
    window.simulate_keystrokes(unfold_key);
    window.run_until_parked();
    window.update(|_, cx| {
        editor_state.update(cx, |s, cx| {
            assert!(!s.unfold_at(gpui_kit::component::input::Position::new(1, 0), cx));
        });
    });
}

#[gpui_kit::test]
fn terminal_priority_and_shortcut_rebind_for_code_editing_actions(cx: &mut TestAppContext) {
    use oxide_app_lib::shortcuts::{SHORTCUT_SPECS, ShortcutCategory, ShortcutScope};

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

fn find_python_executable() -> std::path::PathBuf {
    let names: &[&str] = if cfg!(windows) {
        &["python3.exe", "python.exe"]
    } else {
        &["python3", "python"]
    };
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    panic!("python3 or python must be on PATH for LSP integration tests");
}

fn write_sync_fixture_lsp(home_dir: &std::path::Path, marker_path: Option<&std::path::Path>) {
    let script_path = home_dir.join("fixture_lsp.py");
    let marker_line = match marker_path {
        Some(p) => format!(
            "open({:?}, 'w').write('spawned')\n",
            p.to_string_lossy().to_string()
        ),
        None => String::new(),
    };
    let script = format!(
        r#"import json
import sys

{marker_line}
docs = {{}}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "completionProvider": {{
                        "triggerCharacters": ["."],
                        "resolveProvider": True
                    }},
                    "signatureHelpProvider": {{
                        "triggerCharacters": ["(", ","]
                    }},
                    "hoverProvider": True,
                    "definitionProvider": True,
                    "codeActionProvider": True,
                    "documentSymbolProvider": True,
                    "renameProvider": {{"prepareProvider": True}},
                    "documentFormattingProvider": True
                }}
            }}
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        docs[uri] = request["params"]["contentChanges"][0]["text"]
    elif method == "textDocument/completion":
        uri = request["params"]["textDocument"]["uri"]
        pos = request["params"]["position"]
        text = docs.get(uri, "")
        lines = text.splitlines()
        line_text = lines[pos["line"]] if pos["line"] < len(lines) else ""
        prefix = line_text[:pos["character"]]
        items = []
        if prefix.endswith("pr"):
            items = [
                {{"label": "print_greeting", "kind": 3, "detail": "fn(name)", "data": {{"id": 1}}}},
                {{"label": "process_data", "kind": 3, "detail": "fn(items)", "data": {{"id": 2}}}}
            ]
        elif prefix.endswith("obj."):
            items = [
                {{"label": "method_alpha", "kind": 2, "detail": "() -> str", "data": {{"id": 3}}}}
            ]
        elif prefix.endswith("snip"):
            items = [
                {{
                    "label": "println!(...)",
                    "filterText": "snip",
                    "kind": 15,
                    "insertText": "println!($1)$0",
                    "insertTextFormat": 2,
                    "detail": "snippet",
                    "data": {{"id": 5}}
                }}
            ]
        elif prefix.endswith("fn_"):
            items = [
                {{
                    "label": "fn_template",
                    "kind": 15,
                    "insertText": "fn ${{1:name}}(${{2:arg}})$0",
                    "insertTextFormat": 2,
                    "detail": "snippet",
                    "data": {{"id": 6}}
                }}
            ]
        elif prefix == "" or prefix.endswith(" "):
            items = [
                {{"label": "manual_item", "kind": 6, "detail": "manual", "data": {{"id": 4}}}}
            ]
        send({{"jsonrpc": "2.0", "id": request["id"], "result": items}})
    elif method == "completionItem/resolve":
        item = dict(request["params"])
        item["documentation"] = {{"kind": "markdown", "value": f"Resolved documentation for {{item['label']}}"}}
        send({{"jsonrpc": "2.0", "id": request["id"], "result": item}})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"#
    );
    std::fs::write(&script_path, script).expect("write fixture_lsp.py");
    let python = find_python_executable();
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::json!({
            "python": {
                "command": python,
                "args": [script_path],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");
}

fn wait_until(
    cx: &mut TestAppContext,
    label: &str,
    mut pred: impl FnMut(&mut TestAppContext) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(15));
        cx.run_until_parked();
        if pred(cx) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    panic!("timed out waiting for condition: {label}");
}

#[gpui_kit::test]
fn code_workbench_lsp_sync_did_change_before_identifier_and_trigger_completion(
    cx: &mut TestAppContext,
) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    write_sync_fixture_lsp(temp.path(), None);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("lsp-sync-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "").expect("write main.py");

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
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready (sync test)", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).language_server_status("python") == LanguageServerStatus::Ready
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        let editor_state = wb
            .read(cx)
            .active_editor_state()
            .expect("active editor state")
            .clone();
        editor_state.update(cx, |state, cx| {
            assert_eq!(state.lsp().completion_menu.max_width, px(480.));
            state.focus(window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    // Type identifier characters "pr" without punctuation; didChange must flush before completion.
    cx.simulate_keystrokes(handle, "p r");
    wait_until(cx, "completion menu open after typing pr", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap();
            editor.read(cx).completion_menu_state().open
        })
        .unwrap()
    });

    cx.update_window(handle, |_, _, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        let menu = editor.completion_menu_state();
        assert!(menu.open);
        assert_eq!(menu.items[0].label, "print_greeting");
        assert!(
            menu.items[0].documentation.is_some(),
            "completionItem/resolve should populate documentation"
        );
    })
    .unwrap();

    // Dismiss with Escape, then type space: whitespace must NOT auto-trigger completion.
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "space");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert!(
            !editor.completion_menu_state().open,
            "whitespace must not trigger completion"
        );
    })
    .unwrap();

    // Type "obj." (server-advertised trigger character '.') and verify completion opens.
    cx.simulate_keystrokes(handle, "o b j .");
    wait_until(
        cx,
        "completion menu contains method_alpha after obj.",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let editor = wb.read(cx).active_editor_state().unwrap();
                editor
                    .read(cx)
                    .completion_menu_state()
                    .items
                    .iter()
                    .any(|item| item.label == "method_alpha")
            })
            .unwrap()
        },
    );
}

#[gpui_kit::test]
fn code_workbench_completion_confirm_tab_enter_and_escape(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    write_sync_fixture_lsp(temp.path(), None);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("lsp-confirm-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "").expect("write main.py");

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
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready (confirm test)", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).language_server_status("python") == LanguageServerStatus::Ready
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| s.focus(window, cx));
        window.render_frame(cx);
    })
    .unwrap();

    // Confirm with Tab.
    cx.simulate_keystrokes(handle, "p r");
    wait_until(cx, "completion menu open for Tab confirm", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .unwrap()
                .read(cx)
                .completion_menu_state()
                .open
        })
        .unwrap()
    });
    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert!(!editor.completion_menu_state().open);
        assert_eq!(editor.value().to_string(), "print_greeting");
    })
    .unwrap();

    // Dismiss with Escape.
    cx.simulate_keystrokes(handle, "enter p r");
    wait_until(cx, "completion menu open for Escape dismiss", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .unwrap()
                .read(cx)
                .completion_menu_state()
                .open
        })
        .unwrap()
    });
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert!(!editor.completion_menu_state().open);
        assert_eq!(editor.value().to_string(), "print_greeting\npr");
    })
    .unwrap();

    // Confirm with Enter via Ctrl+Space.
    cx.simulate_keystrokes(handle, "ctrl-space");
    wait_until(cx, "completion menu open for Ctrl+Space", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .unwrap()
                .read(cx)
                .completion_menu_state()
                .open
        })
        .unwrap()
    });
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert!(!editor.completion_menu_state().open);
        assert_eq!(editor.value().to_string(), "print_greeting\nprint_greeting");
    })
    .unwrap();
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

#[gpui_kit::test]
fn untrusted_project_with_configured_lsp_never_spawns_server(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let marker = temp.path().join("lsp_spawned.marker");
    write_sync_fixture_lsp(temp.path(), Some(&marker));
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("untrusted-lsp-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "pr").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    // Leave project Undecided, then also test Restricted.
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            wb.read(cx).language_server_status("python"),
            LanguageServerStatus::Stopped
        );
    })
    .unwrap();
    assert!(
        !marker.exists(),
        "Undecided project must never spawn language server"
    );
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
fn code_workbench_auto_closing_rust_lifetimes_skip_over_backspace_and_enter_split(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "").expect("write rs");
    std::fs::write(repo_dir.join("app.ts"), "").expect("write ts");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    let window = &mut window;

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| win.render_frame(cx));

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });

    // Basic brackets, quotes, and block comment in Rust.
    for (typed, expected) in [
        ("(", "()"),
        ("[", "[]"),
        ("{", "{}"),
        ("\"", "\"\""),
        ("/ *", "/**/"),
    ] {
        window.update(|win, cx| {
            editor_state.update(cx, |s, cx| {
                s.replace_all("", win, cx);
                s.focus(win, cx);
            });
        });
        window.simulate_keystrokes(typed);
        window.run_until_parked();
        window.read_entity(&editor_state, |s, _| {
            assert_eq!(s.value(), expected, "auto-close failed for {typed}");
        });
    }

    // Rust lifetimes `&'a` and `<'static>` must NOT insert a stray closing `'`,
    // while char literal `let c = '` pairs `''`.
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("fn f(x: &", win, cx);
            s.set_selected_range(9..9, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("' a");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "fn f(x: &'a");
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("struct S<", win, cx);
            s.set_selected_range(9..9, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("' s t a t i c >");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "struct S<'static>");
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("let c = ", win, cx);
            s.set_selected_range(8..8, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("'");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "let c = ''");
    });

    // Skip-over when typing closer before same closer, and empty-pair Backspace.
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("", win, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("( )");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "()");
        assert_eq!(s.cursor(), 2);
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("", win, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("( backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "");
    });

    // Enter inside `{|}`, `(|)`, `[|]` splits onto three lines with proper indentation.
    for (open, expected) in [
        ("{", "{\n    \n}"),
        ("(", "(\n    \n)"),
        ("[", "[\n    \n]"),
    ] {
        window.update(|win, cx| {
            editor_state.update(cx, |s, cx| {
                s.replace_all("", win, cx);
                s.focus(win, cx);
            });
        });
        window.simulate_keystrokes(&format!("{open} enter"));
        window.run_until_parked();
        window.read_entity(&editor_state, |s, _| {
            assert_eq!(s.value(), expected, "enter split failed for {open}");
        });
    }

    // Skips auto-closing inside strings and comments.
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("let s = \"hello \"", win, cx);
            s.set_selected_range(15..15, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("(");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "let s = \"hello (\"");
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("// comment ", win, cx);
            s.set_selected_range(11..11, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("(");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "// comment (");
    });

    // TypeScript backtick pairing.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("app.ts".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| win.render_frame(cx));
    let ts_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("ts editor").clone()
    });
    window.update(|win, cx| {
        ts_state.update(cx, |s, cx| s.focus(win, cx));
    });
    window.simulate_keystrokes("`");
    window.run_until_parked();
    window.read_entity(&ts_state, |s, _| {
        assert_eq!(s.value(), "``");
    });
}

#[gpui_kit::test]
fn code_workbench_surround_selection_and_single_undo(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "hello").expect("write rs");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    let window = &mut window;

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| win.render_frame(cx));

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });

    for (typed, expected) in [
        ("(", "(hello)"),
        ("[", "[hello]"),
        ("{", "{hello}"),
        ("\"", "\"hello\""),
        ("'", "'hello'"),
        ("`", "`hello`"),
    ] {
        window.update(|win, cx| {
            editor_state.update(cx, |s, cx| {
                s.replace_all("hello", win, cx);
                s.set_selected_range(0..5, cx);
                s.focus(win, cx);
            });
        });
        window.simulate_keystrokes(typed);
        window.run_until_parked();
        window.read_entity(&editor_state, |s, _| {
            assert_eq!(s.value(), expected);
            assert_eq!(s.selected_range(), 1..6, "inner text should stay selected");
        });

        let undo_stroke = if cfg!(target_os = "macos") {
            "cmd-z"
        } else {
            "ctrl-z"
        };
        window.simulate_keystrokes(undo_stroke);
        window.run_until_parked();
        window.read_entity(&editor_state, |s, _| {
            assert_eq!(s.value(), "hello", "one Mod+Z must undo surround");
            assert_eq!(s.selected_range(), 0..5);
        });
    }
}

#[gpui_kit::test]
fn code_workbench_auto_indent_and_electric_outdent(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "").expect("write rs");
    std::fs::write(repo_dir.join("app.py"), "").expect("write py");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    let window = &mut window;

    // Rust: Enter after `{` and `=>` auto-indents, typing `}` on indented blank line outdents.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| win.render_frame(cx));

    let rs_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("rs editor").clone()
    });
    window.update(|win, cx| {
        rs_state.update(cx, |s, cx| {
            s.replace_all("fn main() {\n    if true {", win, cx);
            s.set_selected_range(25..25, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("enter }");
    window.run_until_parked();
    window.read_entity(&rs_state, |s, _| {
        assert_eq!(s.value(), "fn main() {\n    if true {\n    }");
    });

    // Rust `=>` auto-indent.
    window.update(|win, cx| {
        rs_state.update(cx, |s, cx| {
            s.replace_all("match x {\n    Some(v) =>", win, cx);
            s.set_selected_range(24..24, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    window.read_entity(&rs_state, |s, _| {
        assert_eq!(s.value(), "match x {\n    Some(v) =>\n        ");
    });

    // Python `:` auto-indent.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("app.py".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| win.render_frame(cx));
    let py_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("py editor").clone()
    });
    window.update(|win, cx| {
        py_state.update(cx, |s, cx| {
            s.replace_all("def hello():", win, cx);
            s.set_selected_range(12..12, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    window.read_entity(&py_state, |s, _| {
        assert_eq!(s.value(), "def hello():\n    ");
    });
}

#[gpui_kit::test]
fn code_workbench_format_on_paste_aligns_or_pastes_verbatim(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {\n    \n}").expect("write rs");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    let (wb, mut window) =
        open_code_workbench_window(&core, storage.clone(), project.id, &repo_dir, cx);
    let window = &mut window;

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| win.render_frame(cx));

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });
    window.update(|win, cx| {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
            "        if true {\n            work();\n        }".to_string(),
        ));
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(16..16, cx);
            s.focus(win, cx);
        });
    });
    let paste_stroke = if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    };
    window.simulate_keystrokes(paste_stroke);
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    if true {\n        work();\n    }\n}"
        );
    });

    // Disable format_on_paste and reload settings -> pastes verbatim.
    let updated = oxide_app_lib::editor::settings::CodeEditorSettings {
        format_on_paste: false,
        ..oxide_app_lib::editor::settings::CodeEditorSettings::load(&storage)
    };
    updated.save(&storage);
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.reload_settings(win, cx);
        });
        editor_state.update(cx, |s, cx| {
            s.replace_all("fn main() {\n    \n}", win, cx);
            s.set_selected_range(16..16, cx);
            s.focus(win, cx);
        });
        win.render_frame(cx);
    });
    window.simulate_keystrokes(paste_stroke);
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n            if true {\n            work();\n        }\n}"
        );
    });
}

#[gpui_kit::test]
fn code_workbench_auto_closing_and_indent_settings_live_update_in_restricted_mode(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "").expect("write rs");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    let (wb, mut window) =
        open_code_workbench_window(&core, storage.clone(), project.id, &repo_dir, cx);
    let window = &mut window;

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| win.render_frame(cx));

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });

    // Disable auto_closing_brackets while keeping auto_closing_quotes enabled.
    oxide_app_lib::editor::settings::CodeEditorSettings {
        auto_closing_brackets: false,
        auto_closing_quotes: true,
        auto_indent: oxide_app_lib::editor::settings::AutoIndentOption::None,
        ..Default::default()
    }
    .save(&storage);

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.reload_settings(win, cx);
        });
        editor_state.update(cx, |s, cx| {
            s.replace_all("", win, cx);
            s.focus(win, cx);
        });
        win.render_frame(cx);
    });

    // Brackets do not auto-close, quotes still auto-close, Enter does not smart-indent.
    window.simulate_keystrokes("(");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "(");
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("", win, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("\"");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "\"\"");
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("fn main() {", win, cx);
            s.set_selected_range(11..11, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "fn main() {\n");
    });
}

#[gpui_kit::test]
fn code_workbench_snippet_expansion_tabstop_navigation_and_single_undo(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    write_sync_fixture_lsp(temp.path(), None);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("lsp-snippet-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "").expect("write main.py");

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
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready (snippet test)", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).language_server_status("python") == LanguageServerStatus::Ready
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| s.focus(window, cx));
        window.render_frame(cx);
    })
    .unwrap();

    // 1. Trigger snippet "fn_" -> "fn ${1:name}(${2:arg})$0"
    cx.simulate_keystrokes(handle, "f n _");
    wait_until(cx, "completion menu open for fn_", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .unwrap()
                .read(cx)
                .completion_menu_state()
                .open
        })
        .unwrap()
    });

    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "fn name(arg)");
        assert_eq!(editor.selected_range(), 3..7);
    })
    .unwrap();

    // Replace tabstop 1 ("name" -> "greet"), Tab to tabstop 2 ("arg"), Shift+Tab back, Tab to 2, edit, Tab to $0.
    cx.simulate_keystrokes(handle, "g r e e t");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "fn greet(arg)");
        assert_eq!(editor.selected_range(), 9..12);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "shift-tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.selected_range(), 3..8);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "m s g");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "fn greet(msg)");
        assert_eq!(editor.selected_range(), 13..13);
    })
    .unwrap();

    // Session ended at $0: next Tab inserts normal indentation spaces.
    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "fn greet(msg)    ");
    })
    .unwrap();

    // 2. Test Escape ending snippet session + single undo on snippet expansion.
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| {
            s.set_value("", window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "s n i p");
    wait_until(cx, "completion menu open for snip", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .unwrap()
                .read(cx)
                .completion_menu_state()
                .open
        })
        .unwrap()
    });
    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "println!()");
        assert_eq!(editor.selected_range(), 9..9);
    })
    .unwrap();

    // Escape exits snippet session, so Tab inserts spaces instead of jumping to $0.
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "println!(    )");
    })
    .unwrap();

    // 3. Single Mod+Z undo reverses the entire snippet expansion.
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| {
            s.set_value("", window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "s n i p");
    wait_until(cx, "completion menu open for single-undo snippet", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .unwrap()
                .read(cx)
                .completion_menu_state()
                .open
        })
        .unwrap()
    });
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "println!()");
    })
    .unwrap();

    let undo_key = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    cx.simulate_keystrokes(handle, undo_key);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "snip");
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_local_fallback_completions_non_lsp_and_restricted_mode(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let marker = temp.path().join("restricted_lsp_spawned.marker");
    write_sync_fixture_lsp(temp.path(), Some(&marker));
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("fallback-completions-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("main.go"),
        "package main\nfunc helper_alpha() {}\n",
    )
    .expect("write main.go");
    std::fs::write(
        repo_dir.join("restricted.py"),
        "def local_runner():\n    pass\n",
    )
    .expect("write restricted.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restrict project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    // 1. Non-LSP language (.go): buffer words + keywords while typing and via Ctrl+Space.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.go".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| {
            s.focus(window, cx);
            let end = s.value().len();
            s.set_selected_range(end..end, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "h e l p");
    wait_until(
        cx,
        "fallback completion menu open for Go buffer word",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
                let menu = editor.completion_menu_state();
                menu.open && menu.items.iter().any(|i| i.label == "helper_alpha")
            })
            .unwrap()
        },
    );

    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(
            editor.value().as_ref(),
            "package main\nfunc helper_alpha() {}\nhelper_alpha"
        );
    })
    .unwrap();

    // Single undo reverts the confirmed fallback completion cleanly.
    let undo_key = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    cx.simulate_keystrokes(handle, undo_key);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(
            editor.value().as_ref(),
            "package main\nfunc helper_alpha() {}\nhelp"
        );
    })
    .unwrap();

    // Ctrl+Space on Go file offers Go keywords.
    cx.simulate_keystrokes(handle, "enter f u");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "ctrl-space");
    wait_until(
        cx,
        "Ctrl+Space fallback completion menu open for Go keyword",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
                let menu = editor.completion_menu_state();
                menu.open && menu.items.iter().any(|i| i.label == "func")
            })
            .unwrap()
        },
    );

    // 2. Restricted Mode (.py with configured fixture LSP): fallback works, LSP never spawned.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("restricted.py".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| {
            s.focus(window, cx);
            let end = s.value().len();
            s.set_selected_range(end..end, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "l o c");
    wait_until(
        cx,
        "fallback completion menu open in Restricted Mode",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
                let menu = editor.completion_menu_state();
                menu.open && menu.items.iter().any(|i| i.label == "local_runner")
            })
            .unwrap()
        },
    );
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(
            editor.value().as_ref(),
            "def local_runner():\n    pass\nlocal_runner"
        );
    })
    .unwrap();

    assert!(
        !marker.exists(),
        "Restricted Mode must never spawn any language server process"
    );
}

fn write_code_action_fixture_lsp(home_dir: &std::path::Path, outside_uri: &str) {
    let script_path = home_dir.join("code_action_lsp.py");
    let script = format!(
        r#"import json
import sys

OUTSIDE_URI = {outside_uri:?}
docs = {{}}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

def publish_diags(uri, text):
    diags = []
    if "broken" in text:
        diags.append({{
            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
            "severity": 1,
            "code": "E001",
            "source": "fixture",
            "message": "broken identifier",
        }})
    send({{
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": {{"uri": uri, "diagnostics": diags}},
    }})

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "codeActionProvider": {{"resolveProvider": True}},
                }}
            }},
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
        publish_diags(td["uri"], td["text"])
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        text = request["params"]["contentChanges"][0]["text"]
        docs[uri] = text
        publish_diags(uri, text)
    elif method == "textDocument/codeAction":
        params = request["params"]
        uri = params["textDocument"]["uri"]
        diags = params.get("context", {{}}).get("diagnostics", [])
        has_e001 = any(d.get("code") == "E001" for d in diags)
        helper_uri = uri.rsplit("/", 1)[0] + "/helper.py"
        actions = []
        if has_e001:
            actions.append({{
                "title": "Fix broken (direct)",
                "kind": "quickfix",
                "edit": {{
                    "changes": {{
                        uri: [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                            "newText": "fixed",
                        }}]
                    }}
                }},
            }})
            actions.append({{
                "title": "Fix broken (resolved)",
                "kind": "quickfix",
                "data": {{"uri": uri, "kind": "resolve-fix"}},
            }})
        actions.append({{
            "title": "Multi-file refactor",
            "kind": "refactor",
            "edit": {{
                "documentChanges": [
                    {{
                        "textDocument": {{"uri": uri, "version": None}},
                        "edits": [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                            "newText": "clean",
                        }}],
                    }},
                    {{
                        "textDocument": {{"uri": helper_uri, "version": None}},
                        "edits": [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 3}}}},
                            "newText": "def",
                        }}],
                    }},
                ]
            }},
        }})
        actions.append({{
            "title": "Escape project",
            "kind": "quickfix",
            "edit": {{
                "changes": {{
                    uri: [{{
                        "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                        "newText": "tampered",
                    }}],
                    OUTSIDE_URI: [{{
                        "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                        "newText": "pwned",
                    }}],
                }}
            }},
        }})
        send({{"jsonrpc": "2.0", "id": request["id"], "result": actions}})
    elif method == "codeAction/resolve":
        action = request["params"]
        uri = action.get("data", {{}}).get("uri", "")
        action["edit"] = {{
            "changes": {{
                uri: [{{
                    "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                    "newText": "resolved_fix",
                }}]
            }}
        }}
        send({{"jsonrpc": "2.0", "id": request["id"], "result": action}})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"#,
    );
    std::fs::write(&script_path, script).expect("write code_action_lsp.py");
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "python": {
                "command": "python",
                "args": [script_path],
            }
        }))
        .expect("serialize language-servers.json"),
    )
    .expect("write language-servers.json");
}

fn mod_dot_keystroke() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-."
    } else {
        "ctrl-."
    }
}

#[gpui_kit::test]
fn code_workbench_quick_fix_single_file_resolve_multifile_and_security(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let outside_dir = temp.path().join("outside");
    std::fs::create_dir_all(&outside_dir).expect("create outside dir");
    let outside_file = outside_dir.join("secret.txt");
    std::fs::write(&outside_file, "secret\n").expect("write outside file");
    let outside_uri = url::Url::from_file_path(&outside_file)
        .expect("outside url")
        .to_string();

    write_code_action_fixture_lsp(temp.path(), &outside_uri);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("code-action-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "broken = 1\n").expect("write main.py");
    std::fs::write(repo_dir.join("helper.py"), "old helper()\n").expect("write helper.py");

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
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready and diagnostics published", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let ready = wb.read(cx).language_server_status("python") == LanguageServerStatus::Ready;
            let has_diag = wb
                .read(cx)
                .active_editor_state()
                .and_then(|e| e.read(cx).diagnostics().map(|d| !d.is_empty()))
                .unwrap_or(false);
            ready && has_diag
        })
        .unwrap()
    });

    // 1. Focus editor and press Mod+. to open Code Actions menu (passing overlapping diagnostics).
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| {
            s.set_selected_range(0..0, cx);
            s.focus(window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, mod_dot_keystroke());
    wait_until(cx, "code action menu opens", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap().clone();
            editor.read(cx).code_action_menu_state().open
        })
        .unwrap()
    });

    // Perform single-file direct Quick Fix and verify single undo step.
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        let item = editor
            .read(cx)
            .code_action_menu_state()
            .items
            .iter()
            .find(|i| i.action.title == "Fix broken (direct)")
            .expect("direct quick fix present")
            .clone();
        editor.update(cx, |s, cx| {
            s.perform_code_action(&item, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "direct quick fix applied", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap().clone();
            editor.read(cx).value() == "fixed = 1\n"
        })
        .unwrap()
    });

    // Undo in a single stroke.
    let undo_key = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    cx.simulate_keystrokes(handle, undo_key);
    wait_until(cx, "single undo reverts quick fix", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap().clone();
            editor.read(cx).value() == "broken = 1\n"
        })
        .unwrap()
    });

    // 2. Test codeAction/resolve when edit is deferred.
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        let item = editor
            .read(cx)
            .code_action_menu_state()
            .items
            .iter()
            .find(|i| i.action.title == "Fix broken (resolved)")
            .expect("resolved quick fix present")
            .clone();
        assert!(item.action.edit.is_none());
        editor.update(cx, |s, cx| {
            s.perform_code_action(&item, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "resolved quick fix applied", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap().clone();
            editor.read(cx).value() == "resolved_fix = 1\n"
        })
        .unwrap()
    });

    // Undo back to "broken = 1\n".
    cx.simulate_keystrokes(handle, undo_key);
    cx.run_until_parked();

    // 3. Test out-of-Project WorkspaceEdit rejection (must be atomic: neither outside nor main.py modified).
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        let item = editor
            .read(cx)
            .code_action_menu_state()
            .items
            .iter()
            .find(|i| i.action.title == "Escape project")
            .expect("escape project action present")
            .clone();
        editor.update(cx, |s, cx| {
            s.perform_code_action(&item, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "out-of-project edit rejected with error notice", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).error_notice().is_some()
        })
        .unwrap()
    });
    assert_eq!(
        std::fs::read_to_string(&outside_file).expect("read outside"),
        "secret\n"
    );
    cx.update_window(handle, |_, _, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        assert_eq!(editor.read(cx).value().to_string(), "broken = 1\n");
    })
    .unwrap();

    // 4. Test multi-file WorkspaceEdit (updates open main.py in memory + unopened helper.py on disk).
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        let item = editor
            .read(cx)
            .code_action_menu_state()
            .items
            .iter()
            .find(|i| i.action.title == "Multi-file refactor")
            .expect("multi-file action present")
            .clone();
        editor.update(cx, |s, cx| {
            s.perform_code_action(&item, window, cx);
        });
    })
    .unwrap();

    wait_until(
        cx,
        "multi-file edit updates open tab and unopened disk file",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let editor = wb.read(cx).active_editor_state().unwrap().clone();
                editor.read(cx).value() == "clean = 1\n" && wb.read(cx).is_active_dirty()
            })
            .unwrap()
        },
    );
    assert_eq!(
        std::fs::read_to_string(repo_dir.join("helper.py")).expect("read helper.py"),
        "def helper()\n"
    );

    // 5. Verify symlink escaping Project root is also rejected by resolve_project_uri.
    if !cfg!(windows) {
        use std::str::FromStr;
        let escape_link = repo_dir.join("escape_link.txt");
        let status = oxide_platform::command::os_command("ln")
            .arg("-s")
            .arg(&outside_file)
            .arg(&escape_link)
            .status()
            .expect("ln -s");
        assert!(status.success(), "ln -s must succeed");
        let link_url = url::Url::from_file_path(&escape_link).expect("link url");
        let link_uri = lsp_types::Uri::from_str(link_url.as_str()).expect("lsp uri");
        let err = oxide_app_lib::editor::workspace_edit::resolve_project_uri(
            repo_dir.to_str().expect("utf8 root"),
            &link_uri,
        )
        .expect_err("symlink escaping project must be rejected");
        assert!(
            err.contains("outside Project root"),
            "unexpected err: {err}"
        );
    }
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
fn code_workbench_bracket_matching_jump_rainbow_colorization_and_word_occurrences(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let code =
        "fn demo(val: i32) {\n    let s = \"(\";\n    let x = val;\n    let val_copy = x;\n}\n";
    std::fs::write(repo_dir.join("visuals.rs"), code).expect("write file");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restrict project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage.clone(), cx));

    let (wb, window) = cx.add_window_view(|_, cx| {
        CodeWorkbenchView::new(
            project.id,
            repo_dir.to_string_lossy().to_string(),
            Rc::new(|_, _| {}),
            cx,
        )
    });
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("visuals.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("editor state").clone()
    });

    // 1. Bracket pair colorization is active by default.
    let color_ranges = window.read_entity(&wb, |view, cx| view.active_bracket_color_ranges(cx));
    assert_eq!(
        color_ranges.len(),
        4,
        "two balanced pairs = 4 bracket ranges"
    );

    // 2. Cursor at `(` of `fn demo(val: i32)` highlights both `(` and `)`.
    let open_paren = code.find('(').unwrap();
    let close_paren = code.find(')').unwrap();
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(open_paren..open_paren, cx);
            s.focus(win, cx);
        });
        win.render_frame(cx);
    });
    window.run_until_parked();

    let match_ranges = window.read_entity(&wb, |view, cx| view.active_bracket_match_ranges(cx));
    assert_eq!(
        match_ranges,
        vec![open_paren..open_paren + 1, close_paren..close_paren + 1]
    );

    // 3. Mod+Shift+\ jumps to the matching `)` and back to `(`.
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    window.simulate_keystrokes(&format!("{mod_key}-shift-\\"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.cursor(), close_paren);
    });

    window.simulate_keystrokes(&format!("{mod_key}-shift-\\"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.cursor(), open_paren);
    });

    // 4. Cursor on `(` inside string literal does not highlight brackets.
    let string_paren = code.find("\"(").unwrap() + 1;
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(string_paren..string_paren, cx);
        });
        win.render_frame(cx);
    });
    window.run_until_parked();
    let string_match = window.read_entity(&wb, |view, cx| view.active_bracket_match_ranges(cx));
    assert!(string_match.is_empty());

    // 5. Cursor on `val` highlights both whole-word `val` occurrences (not `val_copy`).
    let val_pos = code.find("val: i32").unwrap() + 1;
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(val_pos..val_pos, cx);
        });
        win.render_frame(cx);
    });
    window.run_until_parked();
    let word_ranges = window.read_entity(&wb, |view, cx| view.active_word_occurrence_ranges(cx));
    assert_eq!(word_ranges.len(), 2);
    for r in &word_ranges {
        assert_eq!(&code[r.clone()], "val");
    }

    // Moving cursor to `=` clears word occurrences.
    let eq_pos = code.find("= val").unwrap();
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(eq_pos..eq_pos, cx);
        });
        win.render_frame(cx);
    });
    window.run_until_parked();
    let cleared_words = window.read_entity(&wb, |view, cx| view.active_word_occurrence_ranges(cx));
    assert!(cleared_words.is_empty());

    // 6. Toggling bracket_pair_colorization clears and restores bracket colors, and theme switching works.
    oxide_app_lib::editor::settings::CodeEditorSettings {
        bracket_pair_colorization: false,
        ..Default::default()
    }
    .save(&storage);
    window.update(|win, cx| {
        wb.update(cx, |view, cx| view.reload_settings(win, cx));
        win.render_frame(cx);
    });
    window.run_until_parked();
    assert!(
        window
            .read_entity(&wb, |view, cx| view.active_bracket_color_ranges(cx))
            .is_empty()
    );

    oxide_app_lib::editor::settings::CodeEditorSettings {
        bracket_pair_colorization: true,
        ..Default::default()
    }
    .save(&storage);
    window.update(|win, cx| {
        wb.update(cx, |view, cx| view.reload_settings(win, cx));
        let light = oxide_app_lib::theme::Appearance {
            theme_name: THEME_OXIDE_LIGHT.to_string(),
            ..Default::default()
        };
        oxide_app_lib::theme::apply_theme(light, cx);
        win.render_frame(cx);
    });
    window.run_until_parked();
    assert_eq!(
        window
            .read_entity(&wb, |view, cx| view.active_bracket_color_ranges(cx))
            .len(),
        4
    );
}

#[gpui_kit::test]
fn code_workbench_live_settings_reconciliation_and_backward_compat(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {\n    let a = 1;\n}\n")
        .expect("write file");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restrict project");

    // Legacy JSON with removed Monaco-only keys loads cleanly.
    let legacy_json = r#"{
        "tabSize": 4,
        "insertSpaces": true,
        "wordWrap": "off",
        "lineNumbers": "on",
        "minimap": true,
        "stickyScroll": true,
        "renderWhitespace": "selection",
        "bracketPairColorization": true,
        "fontLigatures": true,
        "autoIndent": "full",
        "formatOnPaste": true,
        "smoothScrolling": true,
        "scrollBeyondLastLine": false,
        "cursorStyle": "block",
        "cursorBlinking": "solid",
        "lineHeight": 0.0
    }"#;
    let parsed: oxide_app_lib::editor::settings::CodeEditorSettings =
        serde_json::from_str(legacy_json).expect("legacy settings JSON must deserialize");
    assert!(parsed.indent_guides);

    let storage = UiStorage::in_memory();
    parsed.save(&storage);
    cx.update(|cx| init_app(&core, storage.clone(), cx));

    let (wb, window) = cx.add_window_view(|_, cx| {
        CodeWorkbenchView::new(
            project.id,
            repo_dir.to_string_lossy().to_string(),
            Rc::new(|_, _| {}),
            cx,
        )
    });
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    // Update render_whitespace, indent_guides, scroll_beyond_last_line, line_height and reload live.
    oxide_app_lib::editor::settings::CodeEditorSettings {
        render_whitespace: oxide_app_lib::editor::settings::RenderWhitespaceOption::All,
        indent_guides: false,
        scroll_beyond_last_line: true,
        line_height: 1.6,
        ..Default::default()
    }
    .save(&storage);

    window.update(|win, cx| {
        wb.update(cx, |view, cx| view.reload_settings(win, cx));
        win.render_frame(cx);
    });
    window.run_until_parked();

    window.read_entity(&wb, |view, _| {
        let s = view.settings();
        assert_eq!(
            s.render_whitespace,
            oxide_app_lib::editor::settings::RenderWhitespaceOption::All
        );
        assert!(!s.indent_guides);
        assert!(s.scroll_beyond_last_line);
        assert_eq!(s.line_height, 1.6);
    });
}

fn write_nav_fixture_lsp(home_dir: &std::path::Path, repo_dir: &std::path::Path) {
    let script_path = home_dir.join("nav_fixture_lsp.py");
    let canonical_repo = std::fs::canonicalize(repo_dir).unwrap_or_else(|_| repo_dir.to_path_buf());
    let lib_uri = url::Url::from_file_path(canonical_repo.join("lib.py"))
        .expect("lib.py uri")
        .to_string();
    let main_uri = url::Url::from_file_path(canonical_repo.join("main.py"))
        .expect("main.py uri")
        .to_string();
    let outside_uri = "file:///etc/passwd";
    let script = format!(
        r#"import json
import sys

docs = {{}}
LIB_URI = {lib_uri:?}
MAIN_URI = {main_uri:?}
OUTSIDE_URI = {outside_uri:?}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "hoverProvider": True,
                    "definitionProvider": True
                }}
            }}
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        docs[uri] = request["params"]["contentChanges"][0]["text"]
    elif method == "textDocument/definition":
        uri = request["params"]["textDocument"]["uri"]
        pos = request["params"]["position"]
        line = pos["line"]
        if uri == MAIN_URI and line == 1:
            result = [{{
                "uri": LIB_URI,
                "range": {{"start": {{"line": 2, "character": 8}}, "end": {{"line": 2, "character": 14}}}}
            }}]
        elif uri == MAIN_URI and line == 2:
            result = [{{
                "uri": OUTSIDE_URI,
                "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 1}}}}
            }}]
        elif uri == MAIN_URI and line == 3:
            result = [{{
                "uri": MAIN_URI,
                "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 4}}}}
            }}]
        else:
            result = []
        send({{"jsonrpc": "2.0", "id": request["id"], "result": result}})
    elif method == "textDocument/hover":
        uri = request["params"]["textDocument"]["uri"]
        pos = request["params"]["position"]
        text = docs.get(uri, "")
        lines = text.splitlines()
        line_text = lines[pos["line"]] if pos["line"] < len(lines) else ""
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "contents": {{"kind": "markdown", "value": f"Hover: {{line_text.strip()}}"}}
            }}
        }})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"#
    );
    std::fs::write(&script_path, script).expect("write nav_fixture_lsp.py");
    let python = find_python_executable();
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::json!({
            "python": {
                "command": python,
                "args": [script_path],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");
}

#[gpui_kit::test]
fn code_workbench_cross_file_go_to_definition_unfolds_and_rejects_outside_root(
    cx: &mut TestAppContext,
) {
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("goto-def-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    write_nav_fixture_lsp(temp.path(), &repo_dir);

    std::fs::write(
        repo_dir.join("main.py"),
        "from lib import helper\nhelper()\noutside()\nhelper()\n",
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

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    // Open lib.py first and fold `def wrapper():` at line 0 so line 2 is hidden.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("lib.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "lib.py loaded", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_editor_state()
                .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("lib.py editor").clone();
            editor.update(cx, |s, cx| {
                s.set_folded(0, true, cx);
            });
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready & main.py loaded", |cx| {
        wb.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view.active_path() == Some("main.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // Place cursor on `outside()` at line 2, col 1 and press F12 -> must be rejected.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("main.py editor").clone();
            editor.update(cx, |s, cx| {
                s.set_cursor_position(EditorPosition::new(2, 1), window, cx);
            });
        });
        window.render_frame(cx);
    })
    .unwrap();

    let mut win_cx = gpui_kit::VisualTestContext::from_window(handle, cx);
    win_cx.simulate_keystrokes("f12");
    win_cx.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(100));
    win_cx.run_until_parked();

    win_cx.read_entity(&wb, |view, _| {
        assert_eq!(
            view.active_path(),
            Some("main.py"),
            "file:// URI outside Project root must not open"
        );
    });

    // Now place cursor on `helper()` at line 1, col 1 and press F12 -> jumps to lib.py (2, 8) and unfolds!
    win_cx
        .update_window(handle, |_, window, cx| {
            wb.update(cx, |view, cx| {
                let editor = view.active_editor_state().expect("main.py editor").clone();
                editor.update(cx, |s, cx| {
                    s.set_cursor_position(EditorPosition::new(1, 1), window, cx);
                });
            });
            window.render_frame(cx);
        })
        .unwrap();

    win_cx.simulate_keystrokes("f12");
    wait_until(cx, "cross-file go to definition switches to lib.py", |cx| {
        wb.read_with(cx, |view, _| view.active_path() == Some("lib.py"))
    });

    cx.update_window(handle, |_, _, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("lib.py editor").clone();
            editor.update(cx, |s, cx| {
                assert_eq!(s.cursor_position(), EditorPosition::new(2, 8));
                assert!(
                    !s.unfold_at(EditorPosition::new(2, 8), cx),
                    "target line in lib.py must already be unfolded after Go to Definition"
                );
            });
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_navigation_history_back_and_forward_across_files(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("nav-history-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    write_nav_fixture_lsp(temp.path(), &repo_dir);

    std::fs::write(
        repo_dir.join("main.py"),
        "def local_fn():\n    helper()\n    return 1\nlocal_fn()\n",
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

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready & main.py loaded", |cx| {
        wb.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view.active_path() == Some("main.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // 1. Same-file Go to Definition from main.py (3, 2) -> (0, 0).
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("main.py editor").clone();
            editor.update(cx, |s, cx| {
                s.set_cursor_position(EditorPosition::new(3, 2), window, cx);
            });
        });
        window.render_frame(cx);
    })
    .unwrap();

    let mut win_cx = gpui_kit::VisualTestContext::from_window(handle, cx);
    win_cx.simulate_keystrokes("f12");
    wait_until(cx, "same-file go to definition moves to (0, 0)", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_path() == Some("main.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| s.read(cx).cursor_position() == EditorPosition::new(0, 0))
        })
    });

    // 2. Cross-file Go to Definition from main.py (1, 4) -> lib.py (2, 8).
    win_cx
        .update_window(handle, |_, window, cx| {
            wb.update(cx, |view, cx| {
                let editor = view.active_editor_state().expect("main.py editor").clone();
                editor.update(cx, |s, cx| {
                    s.set_cursor_position(EditorPosition::new(1, 4), window, cx);
                });
            });
            window.render_frame(cx);
        })
        .unwrap();

    win_cx.simulate_keystrokes("f12");
    wait_until(cx, "cross-file go to definition moves to lib.py", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_path() == Some("lib.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| s.read(cx).cursor_position() == EditorPosition::new(2, 8))
        })
    });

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

    // 3. Go Back -> main.py (1, 4).
    win_cx.simulate_keystrokes(back_key);
    win_cx.run_until_parked();
    win_cx.read_entity(&wb, |view, cx| {
        assert_eq!(view.active_path(), Some("main.py"));
        let pos = view
            .active_editor_state()
            .expect("main.py editor")
            .read(cx)
            .cursor_position();
        assert_eq!(pos, EditorPosition::new(1, 4));
    });

    // 4. Go Back again -> main.py (3, 2).
    win_cx.simulate_keystrokes(back_key);
    win_cx.run_until_parked();
    win_cx.read_entity(&wb, |view, cx| {
        assert_eq!(view.active_path(), Some("main.py"));
        let pos = view
            .active_editor_state()
            .expect("main.py editor")
            .read(cx)
            .cursor_position();
        assert_eq!(pos, EditorPosition::new(3, 2));
    });

    // 5. Go Forward -> main.py (1, 4).
    win_cx.simulate_keystrokes(forward_key);
    win_cx.run_until_parked();
    win_cx.read_entity(&wb, |view, cx| {
        assert_eq!(view.active_path(), Some("main.py"));
        let pos = view
            .active_editor_state()
            .expect("main.py editor")
            .read(cx)
            .cursor_position();
        assert_eq!(pos, EditorPosition::new(1, 4));
    });

    // 6. Go Forward again -> lib.py (2, 8).
    win_cx.simulate_keystrokes(forward_key);
    win_cx.run_until_parked();
    win_cx.read_entity(&wb, |view, cx| {
        assert_eq!(view.active_path(), Some("lib.py"));
        let pos = view
            .active_editor_state()
            .expect("lib.py editor")
            .read(cx)
            .cursor_position();
        assert_eq!(pos, EditorPosition::new(2, 8));
    });

    // 7. Problems jump_to records origin in navigation history.
    win_cx
        .update_window(handle, |_, window, cx| {
            wb.update(cx, |view, cx| {
                view.jump_to("main.py", 0, 4, window, cx);
            });
        })
        .unwrap();
    win_cx.run_until_parked();
    win_cx.simulate_keystrokes(back_key);
    win_cx.run_until_parked();
    win_cx.read_entity(&wb, |view, cx| {
        assert_eq!(view.active_path(), Some("lib.py"));
        let pos = view
            .active_editor_state()
            .expect("lib.py editor")
            .read(cx)
            .cursor_position();
        assert_eq!(pos, EditorPosition::new(2, 8));
    });
}

#[gpui_kit::test]
fn code_workbench_keyboard_show_hover_flushes_did_change(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("hover-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    write_nav_fixture_lsp(temp.path(), &repo_dir);

    std::fs::write(repo_dir.join("main.py"), "initial_symbol\n").expect("write main.py");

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
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready & main.py loaded", |cx| {
        wb.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view.active_path() == Some("main.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // Mutate buffer without saving and immediately trigger keyboard Show Hover (Mod+Alt+I).
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("main.py editor").clone();
            editor.update(cx, |s, cx| {
                s.replace_all("unsaved_symbol_name\n", window, cx);
                s.set_cursor_position(EditorPosition::new(0, 3), window, cx);
            });
        });
        window.render_frame(cx);
    })
    .unwrap();

    let mut win_cx = gpui_kit::VisualTestContext::from_window(handle, cx);
    win_cx.simulate_keystrokes("alt-secondary-i");

    wait_until(cx, "hover popover opens with flushed buffer text", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_editor_state().is_some_and(|s| {
                s.read(cx).hover_popover().is_some_and(|pop| {
                    format!("{:?}", pop.hover.contents).contains("unsaved_symbol_name")
                })
            })
        })
    });
}

#[gpui_kit::test]
fn goto_def_hover_and_nav_history_respect_terminal_priority_in_workspace_shell(
    cx: &mut TestAppContext,
) {
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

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

fn write_intelligence_fixture_lsp(home_dir: &std::path::Path, advertise_capabilities: bool) {
    let script_path = home_dir.join("intel_fixture_lsp.py");
    let caps_json = if advertise_capabilities {
        r#"{
            "textDocumentSync": 1,
            "signatureHelpProvider": {
                "triggerCharacters": ["(", ","],
                "retriggerCharacters": [","]
            },
            "semanticTokensProvider": {
                "legend": {
                    "tokenTypes": ["function", "parameter", "variable"],
                    "tokenModifiers": ["declaration"]
                },
                "range": True,
                "full": {"delta": False}
            },
            "colorProvider": True
        }"#
    } else {
        r#"{
            "textDocumentSync": 1
        }"#
    };

    let script = format!(
        r#"import json
import sys

docs = {{}}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{"capabilities": {caps_json}}}
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        docs[uri] = request["params"]["contentChanges"][0]["text"]
    elif method == "textDocument/signatureHelp":
        uri = request["params"]["textDocument"]["uri"]
        pos = request["params"]["position"]
        text = docs.get(uri, "")
        lines = text.splitlines()
        line_text = lines[pos["line"]] if pos["line"] < len(lines) else ""
        before = line_text[:pos["character"]]
        active_param = before.count(",")
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "signatures": [
                    {{
                        "label": "greet(name: str, count: int)",
                        "documentation": "Greets a user.",
                        "parameters": [
                            {{"label": "name: str", "documentation": "User name"}},
                            {{"label": "count: int", "documentation": "Repeat count"}}
                        ]
                    }},
                    {{
                        "label": "greet(name: str)",
                        "documentation": "Single-arg overload.",
                        "parameters": [
                            {{"label": "name: str"}}
                        ]
                    }}
                ],
                "activeSignature": 0,
                "activeParameter": min(active_param, 1)
            }}
        }})
    elif method == "textDocument/semanticTokens/range":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "data": [0, 4, 5, 0, 0]
            }}
        }})
    elif method == "textDocument/documentColor":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": [
                {{
                    "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 4}}}},
                    "color": {{"red": 1.0, "green": 0.0, "blue": 0.0, "alpha": 1.0}}
                }}
            ]
        }})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"#
    );
    std::fs::write(&script_path, script).expect("write intel_fixture_lsp.py");
    let python = find_python_executable();
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::json!({
            "python": {
                "command": python,
                "args": [script_path],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");
}

#[gpui_kit::test]
fn code_workbench_signature_help_trigger_parameter_highlight_and_dismissal(
    cx: &mut TestAppContext,
) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    write_intelligence_fixture_lsp(temp.path(), true);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("sig-help-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "greet").expect("write main.py");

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
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready (sig help)", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).language_server_status("python") == LanguageServerStatus::Ready
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |state, cx| {
            state.set_cursor_position(gpui_kit::component::input::Position::new(0, 5), window, cx);
            state.focus(window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    // Typing '(' triggers signatureHelp with active parameter 0.
    cx.simulate_keystrokes(handle, "(");
    wait_until(cx, "signature help popover open on '('", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).signature_help().is_some()
        })
        .unwrap()
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let sig = wb.read(cx).signature_help().expect("sig help");
        assert_eq!(sig.help.signatures.len(), 2);
        assert_eq!(sig.help.active_parameter, Some(0));
    })
    .unwrap();

    // Typing ',' advances active parameter to 1.
    cx.simulate_keystrokes(handle, "a ,");
    wait_until(
        cx,
        "signature help activeParameter updates to 1 on ','",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                wb.read(cx)
                    .signature_help()
                    .and_then(|s| s.help.active_parameter)
                    == Some(1)
            })
            .unwrap()
        },
    );

    // Escape dismisses signature help.
    cx.simulate_keystrokes(handle, "escape");
    wait_until(cx, "signature help dismissed on Escape", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).signature_help().is_none()
        })
        .unwrap()
    });

    // Mod+Shift+Space manually re-triggers signature help.
    cx.simulate_keystrokes(handle, "shift-secondary-space");
    wait_until(cx, "signature help re-opens on Mod+Shift+Space", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).signature_help().is_some()
        })
        .unwrap()
    });

    // Typing ')' dismisses signature help.
    cx.simulate_keystrokes(handle, ")");
    wait_until(cx, "signature help dismissed on ')'", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).signature_help().is_none()
        })
        .unwrap()
    });
}

#[gpui_kit::test]
fn code_workbench_semantic_tokens_and_document_colors_with_theme_switch(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;
    use oxide_app_lib::theme::{Appearance, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT, apply_theme};

    let temp = tempfile::tempdir().expect("tempdir");
    write_intelligence_fixture_lsp(temp.path(), true);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("sem-color-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "def greet():\n    pass\n").expect("write main.py");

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
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready (sem+color)", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).language_server_status("python") == LanguageServerStatus::Ready
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap();
        let state = editor.read(cx);
        assert!(
            state.lsp().semantic_tokens_provider.is_some(),
            "semantic_tokens_provider must be wired when server advertises legend"
        );
        assert!(
            state.lsp().document_color_provider.is_some(),
            "document_color_provider must be wired when server advertises colorProvider"
        );
    })
    .unwrap();

    // Advance past gpui-base's 100ms debounce so semantic tokens and document colors resolve.
    for _ in 0..10 {
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(25));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    // Switch between Oxide Dark and Oxide Light themes and render without error.
    cx.update_window(handle, |_, window, cx| {
        apply_theme(
            Appearance {
                theme_name: THEME_OXIDE_LIGHT.to_string(),
                ..Default::default()
            },
            cx,
        );
        window.render_frame(cx);
        apply_theme(
            Appearance {
                theme_name: THEME_OXIDE_DARK.to_string(),
                ..Default::default()
            },
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_unsupported_lsp_capabilities_degrade_silently(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    write_intelligence_fixture_lsp(temp.path(), false);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("unsupported-caps-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "foo").expect("write main.py");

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
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready (unsupported caps)", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).language_server_status("python") == LanguageServerStatus::Ready
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |state, cx| {
            assert!(state.lsp().semantic_tokens_provider.is_none());
            assert!(state.lsp().document_color_provider.is_none());
            state.set_cursor_position(gpui_kit::component::input::Position::new(0, 3), window, cx);
            state.focus(window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "( x )");
    cx.simulate_keystrokes(handle, "shift-secondary-space");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(wb.read(cx).signature_help().is_none());
    })
    .unwrap();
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

fn write_diagnostics_fixture_lsp(home: &std::path::Path) {
    let script_path = home.join("diag_fixture_lsp.py");
    let script = r#"import json
import sys

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {
                "capabilities": {
                    "textDocumentSync": 1,
                    "completionProvider": {}
                }
            },
        })
    elif method in ("textDocument/didOpen", "textDocument/didChange"):
        params = request["params"]
        uri = params["textDocument"]["uri"]
        text = params.get("textDocument", {}).get("text", "")
        if method.endswith("didChange"):
            text = params["contentChanges"][0]["text"]
        diags = []
        if uri.endswith("main.py") and "broken_err" in text:
            diags = [
                {
                    "range": {"start": {"line": 6, "character": 0}, "end": {"line": 6, "character": 6}},
                    "severity": 2,
                    "source": "ruff",
                    "code": "W002",
                    "message": "unused warning",
                },
                {
                    "range": {"start": {"line": 2, "character": 4}, "end": {"line": 2, "character": 14}},
                    "severity": 1,
                    "source": "pyright",
                    "code": "E001",
                    "message": "type error",
                },
            ]
        elif uri.endswith("other.py"):
            diags = [
                {
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 3}},
                    "severity": 1,
                    "source": "pyright",
                    "code": "E002",
                    "message": "other error",
                }
            ]
        send({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": diags},
        })
    elif "id" in request:
        send({"jsonrpc": "2.0", "id": request["id"], "result": None})
"#;
    std::fs::write(&script_path, script).expect("write diag_fixture_lsp.py");
    let config = serde_json::json!({
        "python": {
            "command": "python",
            "args": [script_path.to_string_lossy()],
            "interpreter": null
        }
    });
    std::fs::write(
        home.join("language-servers.json"),
        serde_json::to_string_pretty(&config).expect("serialize lsp config"),
    )
    .expect("write language-servers.json");
}

#[gpui_kit::test]
fn lsp_diagnostics_populate_markers_hover_f8_unfold_and_problems_filters(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Position as EditorPosition;
    use lsp_types::DiagnosticSeverity as LspSeverity;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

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
fn treesitter_syntax_diagnostics_fallback_appears_clears_on_fix_and_suppresses_on_ready_lsp(
    cx: &mut TestAppContext,
) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    write_diagnostics_fixture_lsp(temp.path());
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("ts-fallback-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("bad.json"), "{\"a\": }").expect("write bad.json");
    std::fs::write(repo_dir.join("main.py"), "def broken(\n").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restrict project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    // 1. Malformed JSON (no LSP) surfaces tree-sitter diagnostics after debounce.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("bad.json".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "tree-sitter diagnostic appears on bad.json", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let view = wb.read(cx);
            let diags = view.active_diagnostics();
            !diags.is_empty()
                && diags[0].source.as_deref() == Some("tree-sitter")
                && !view.active_gutter_ranges(cx).is_empty()
                && !view.active_overview_ruler_ranges(cx).is_empty()
        })
        .unwrap()
    });

    // Fixing bad.json clears the syntax diagnostic.
    cx.update_window(handle, |_, window, cx| {
        let ed = wb.read(cx).active_editor_state().unwrap().clone();
        ed.update(cx, |s, cx| {
            s.replace_all("{\"a\": 1}", window, cx);
        });
    })
    .unwrap();

    wait_until(
        cx,
        "tree-sitter diagnostic clears when JSON is valid",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                wb.read(cx).active_diagnostics().is_empty()
            })
            .unwrap()
        },
    );

    // 2. Restricted Mode Python file surfaces tree-sitter diagnostics, then clears once LSP is Ready.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(
        cx,
        "tree-sitter diagnostic appears on main.py in Restricted Mode",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let diags = wb.read(cx).active_diagnostics();
                !diags.is_empty() && diags[0].source.as_deref() == Some("tree-sitter")
            })
            .unwrap()
        },
    );

    // Trust project -> fixture Python LSP starts -> Ready suppresses tree-sitter diagnostics.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.trust_project(cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    wait_until(cx, "Ready LSP suppresses tree-sitter fallback", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let view = wb.read(cx);
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view
                    .active_diagnostics()
                    .iter()
                    .all(|d| d.source.as_deref() != Some("tree-sitter"))
        })
        .unwrap()
    });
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

fn write_rename_format_fixture_lsp(
    home_dir: &std::path::Path,
    outside_uri: &str,
    formatting_supported: bool,
    log_path: &std::path::Path,
) {
    let script_path = home_dir.join("rename_format_lsp.py");
    let script = format!(
        r##"import json
import os
import sys
import urllib.parse
import urllib.request

OUTSIDE_URI = {outside_uri:?}
FORMATTING_SUPPORTED = {formatting_supported}
LOG_PATH = {log_path:?}
docs = {{}}

def log(entry):
    with open(LOG_PATH, "a", encoding="utf-8") as f:
        f.write(json.dumps(entry) + "\n")

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

def uri_to_path(uri):
    parsed = urllib.parse.urlparse(uri)
    return urllib.request.url2pathname(parsed.path)

def find_occurrences(text, needle):
    edits = []
    for line_idx, line in enumerate(text.splitlines()):
        start = 0
        while True:
            col = line.find(needle, start)
            if col == -1:
                break
            edits.append((line_idx, col, col + len(needle)))
            start = col + len(needle)
    return edits

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "renameProvider": {{"prepareProvider": True}},
                    "documentFormattingProvider": FORMATTING_SUPPORTED,
                }}
            }},
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        text = request["params"]["contentChanges"][0]["text"]
        docs[uri] = text
        log({{"method": method, "uri": uri, "text": text}})
    elif method == "textDocument/prepareRename":
        params = request["params"]
        uri = params["textDocument"]["uri"]
        pos = params["position"]
        text = docs.get(uri, "")
        log({{"method": method, "uri": uri, "text": text, "position": pos}})
        lines = text.splitlines()
        line = lines[pos["line"]] if pos["line"] < len(lines) else ""
        if "cant_rename" in line:
            send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
        else:
            col = line.find("old_sym")
            if col != -1:
                send({{
                    "jsonrpc": "2.0",
                    "id": request["id"],
                    "result": {{
                        "range": {{
                            "start": {{"line": pos["line"], "character": col}},
                            "end": {{"line": pos["line"], "character": col + len("old_sym")}},
                        }},
                        "placeholder": "old_sym",
                    }},
                }})
            else:
                send({{
                    "jsonrpc": "2.0",
                    "id": request["id"],
                    "result": {{"defaultBehavior": True}},
                }})
    elif method == "textDocument/rename":
        params = request["params"]
        uri = params["textDocument"]["uri"]
        new_name = params["newName"]
        text = docs.get(uri, "")
        log({{"method": method, "uri": uri, "newName": new_name, "text": text}})
        if "OUTSIDE_TEST" in text:
            send({{
                "jsonrpc": "2.0",
                "id": request["id"],
                "result": {{
                    "changes": {{
                        uri: [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 0}}}},
                            "newText": "# touched\n",
                        }}],
                        OUTSIDE_URI: [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 0}}}},
                            "newText": "pwned\n",
                        }}],
                    }}
                }},
            }})
        else:
            changes = {{}}
            main_edits = [
                {{
                    "range": {{"start": {{"line": l, "character": s}}, "end": {{"line": l, "character": e}}}},
                    "newText": new_name,
                }}
                for (l, s, e) in find_occurrences(text, "old_sym")
            ]
            if main_edits:
                changes[uri] = main_edits
            helper_uri = uri.rsplit("/", 1)[0] + "/helper.py"
            helper_path = uri_to_path(helper_uri)
            if os.path.exists(helper_path):
                with open(helper_path, "r", encoding="utf-8") as hf:
                    helper_text = hf.read()
                helper_edits = [
                    {{
                        "range": {{"start": {{"line": l, "character": s}}, "end": {{"line": l, "character": e}}}},
                        "newText": new_name,
                    }}
                    for (l, s, e) in find_occurrences(helper_text, "old_sym")
                ]
                if helper_edits:
                    changes[helper_uri] = helper_edits
            send({{"jsonrpc": "2.0", "id": request["id"], "result": {{"changes": changes}}}})
    elif method == "textDocument/formatting":
        params = request["params"]
        uri = params["textDocument"]["uri"]
        options = params.get("options", {{}})
        text = docs.get(uri, "")
        log({{"method": method, "uri": uri, "options": options, "text": text}})
        edits = []
        for l_idx, line in enumerate(text.splitlines()):
            if "x=1" in line:
                col = line.find("x=1")
                edits.append({{
                    "range": {{"start": {{"line": l_idx, "character": col}}, "end": {{"line": l_idx, "character": col + 3}}}},
                    "newText": "x = 1",
                }})
            if "y=2" in line:
                col = line.find("y=2")
                edits.append({{
                    "range": {{"start": {{"line": l_idx, "character": col}}, "end": {{"line": l_idx, "character": col + 3}}}},
                    "newText": "y = 2",
                }})
        send({{"jsonrpc": "2.0", "id": request["id"], "result": edits}})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"##,
        outside_uri = outside_uri,
        formatting_supported = if formatting_supported {
            "True"
        } else {
            "False"
        },
        log_path = log_path.to_str().expect("utf8 log path"),
    );
    std::fs::write(&script_path, script).expect("write rename_format_lsp.py");
    let config = serde_json::json!({
        "python": {
            "command": "python",
            "args": [script_path.to_string_lossy()]
        }
    });
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::to_string_pretty(&config).expect("serialize lsp config"),
    )
    .expect("write language-servers.json");
}

#[gpui_kit::test]
fn code_workbench_rename_symbol_multi_file_and_single_undo(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    let outside = temp.path().join("outside");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&repo).expect("create repo");
    std::fs::create_dir_all(&outside).expect("create outside");

    let outside_file = outside.join("secret.txt");
    std::fs::write(&outside_file, "secret\n").expect("write outside");
    let outside_uri = url::Url::from_file_path(&outside_file)
        .expect("outside uri")
        .to_string();
    let log_path = home.join("lsp_log.jsonl");
    write_rename_format_fixture_lsp(&home, &outside_uri, true, &log_path);

    let main_py = repo.join("main.py");
    let helper_py = repo.join("helper.py");
    std::fs::write(&main_py, "old_sym = 1\nval = old_sym + 2\n").expect("write main.py");
    std::fs::write(&helper_py, "from main import old_sym\n").expect("write helper.py");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, win, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python lsp ready for rename", |cx| {
        wb.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // Make an unsaved edit before invoking F2 so didChange flush is exercised.
    cx.update_window(handle, |_, win, cx| {
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |s, cx| {
            s.focus(win, cx);
            s.set_cursor_position(EditorPosition::new(1, 17), win, cx);
            s.insert(" + 3", win, cx);
            s.set_cursor_position(EditorPosition::new(0, 2), win, cx);
        });
        win.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "f2");
    wait_until(cx, "rename prompt opens pre-filled", |cx| {
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            wb.read_with(cx, |view, cx| {
                view.is_rename_prompt_open()
                    && view.rename_prompt_value(cx).as_deref() == Some("old_sym")
            })
        })
        .unwrap()
    });

    // Escape cancels without mutating.
    cx.simulate_keystrokes(handle, "escape");
    wait_until(cx, "escape closes rename prompt", |cx| {
        !wb.read_with(cx, |v, _| v.is_rename_prompt_open())
    });

    // Re-open with F2, type new_sym, and confirm with Enter.
    cx.simulate_keystrokes(handle, "f2");
    wait_until(cx, "rename prompt reopens", |cx| {
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            wb.read_with(cx, |v, _| v.is_rename_prompt_open())
        })
        .unwrap()
    });
    cx.simulate_keystrokes(handle, "n e w _ s y m enter");

    wait_until(cx, "multi-file rename applied", |cx| {
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            let editor_val = wb
                .read(cx)
                .active_editor_state()
                .expect("editor")
                .read(cx)
                .value()
                .to_string();
            let helper_disk = std::fs::read_to_string(&helper_py).unwrap_or_default();
            editor_val == "new_sym = 1\nval = new_sym + 2 + 3\n"
                && helper_disk == "from main import new_sym\n"
        })
        .unwrap()
    });

    // Single Mod+Z reverses the entire rename in the open tab.
    let undo_key = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    cx.simulate_keystrokes(handle, undo_key);
    wait_until(cx, "single undo reverts rename in open tab", |cx| {
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            let editor_val = wb
                .read(cx)
                .active_editor_state()
                .expect("editor")
                .read(cx)
                .value()
                .to_string();
            editor_val == "old_sym = 1\nval = old_sym + 2 + 3\n"
        })
        .unwrap()
    });

    // Verify prepareRename returning null surfaces clear feedback without opening prompt.
    cx.update_window(handle, |_, win, cx| {
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |s, cx| {
            s.replace_all("cant_rename = 1\n", win, cx);
            s.set_cursor_position(EditorPosition::new(0, 2), win, cx);
        });
        win.render_frame(cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "f2");
    wait_until(cx, "prepareRename null surfaces feedback", |cx| {
        wb.read_with(cx, |v, _| {
            !v.is_rename_prompt_open()
                && v.error_notice()
                    .is_some_and(|m| m.contains("Cannot rename"))
        })
    });
}

#[gpui_kit::test]
fn code_workbench_rename_rejects_outside_project_root(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    let outside = temp.path().join("outside");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&repo).expect("create repo");
    std::fs::create_dir_all(&outside).expect("create outside");

    let outside_file = outside.join("secret.txt");
    std::fs::write(&outside_file, "secret\n").expect("write outside");
    let outside_uri = url::Url::from_file_path(&outside_file)
        .expect("outside uri")
        .to_string();
    let log_path = home.join("lsp_log.jsonl");
    write_rename_format_fixture_lsp(&home, &outside_uri, true, &log_path);

    let main_py = repo.join("main.py");
    let initial = "OUTSIDE_TEST = 1\n";
    std::fs::write(&main_py, initial).expect("write main.py");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, win, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python lsp ready", |cx| {
        wb.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    cx.update_window(handle, |_, win, cx| {
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |s, cx| {
            s.focus(win, cx);
            s.set_cursor_position(EditorPosition::new(0, 2), win, cx);
        });
        win.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "f2");
    wait_until(cx, "rename prompt opens", |cx| {
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            wb.read_with(cx, |v, _| v.is_rename_prompt_open())
        })
        .unwrap()
    });
    cx.simulate_keystrokes(handle, "r e n a m e d enter");

    wait_until(cx, "outside-root rename rejected", |cx| {
        wb.read_with(cx, |v, _| {
            v.error_notice()
                .is_some_and(|m| m.contains("outside Project root"))
        })
    });

    assert_eq!(
        std::fs::read_to_string(&outside_file).expect("read outside"),
        "secret\n"
    );
    wb.read_with(cx, |view, cx| {
        let val = view
            .active_editor_state()
            .expect("editor")
            .read(cx)
            .value()
            .to_string();
        assert_eq!(val, initial);
    });
}

#[gpui_kit::test]
fn code_workbench_format_document_and_format_on_save(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;
    use oxide_app_lib::editor::settings::CodeEditorSettings;

    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&repo).expect("create repo");

    let log_path = home.join("lsp_log.jsonl");
    write_rename_format_fixture_lsp(&home, "file:///nonexistent", true, &log_path);

    let main_py = repo.join("main.py");
    std::fs::write(&main_py, "x=0\n").expect("write main.py");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    let storage_init = storage.clone();
    cx.update(|cx| init_app(&core, storage_init, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, win, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python lsp ready for format", |cx| {
        wb.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // 1. Shift+Alt+F formats document in a single undo transaction.
    cx.update_window(handle, |_, win, cx| {
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |s, cx| {
            s.focus(win, cx);
            s.replace_all("x=1\ny=2\n", win, cx);
        });
        win.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "alt-shift-f");
    wait_until(cx, "Shift+Alt+F formats buffer", |cx| {
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .expect("editor")
                .read(cx)
                .value()
                == "x = 1\ny = 2\n"
        })
        .unwrap()
    });

    // Verify formatting options & didChange flush in log.
    let log_text = std::fs::read_to_string(&log_path).expect("read log");
    let last_fmt = log_text
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .rfind(|v| v.get("method").and_then(|m| m.as_str()) == Some("textDocument/formatting"))
        .expect("formatting request logged");
    assert_eq!(last_fmt["options"]["tabSize"], 4);
    assert_eq!(last_fmt["options"]["insertSpaces"], true);
    assert_eq!(last_fmt["text"], "x=1\ny=2\n");

    // Single Mod+Z reverts formatting.
    let undo_key = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    cx.simulate_keystrokes(handle, undo_key);
    wait_until(cx, "Mod+Z reverts formatting", |cx| {
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .expect("editor")
                .read(cx)
                .value()
                == "x=1\ny=2\n"
        })
        .unwrap()
    });

    // 2. Save with format_on_save = false (default) writes unformatted text.
    let fmt_count_before = std::fs::read_to_string(&log_path)
        .expect("read log")
        .lines()
        .filter(|l| l.contains("textDocument/formatting"))
        .count();

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| view.save_active(win, cx));
    })
    .unwrap();
    wait_until(cx, "save finishes with format_on_save disabled", |cx| {
        !wb.read_with(cx, |v, _| v.is_active_dirty())
    });
    assert_eq!(
        std::fs::read_to_string(&main_py).expect("read main.py"),
        "x=1\ny=2\n"
    );
    let fmt_count_after_disabled = std::fs::read_to_string(&log_path)
        .expect("read log")
        .lines()
        .filter(|l| l.contains("textDocument/formatting"))
        .count();
    assert_eq!(fmt_count_before, fmt_count_after_disabled);

    // 3. Enable format_on_save and reload settings, edit, save -> formats before writing to disk.
    let updated_settings = CodeEditorSettings {
        format_on_save: true,
        ..Default::default()
    };
    updated_settings.save(&storage);
    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.reload_settings(win, cx);
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| {
                s.replace_all("x=1\ny=2\n# edited\n", win, cx);
            });
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.save_active(win, cx);
        });
    })
    .unwrap();

    wait_until(cx, "format_on_save formats and writes to disk", |cx| {
        !wb.read_with(cx, |v, _| v.is_active_dirty())
            && std::fs::read_to_string(&main_py).unwrap_or_default() == "x = 1\ny = 2\n# edited\n"
    });
}

#[gpui_kit::test]
fn code_workbench_format_on_save_unsupported_server_falls_back_cleanly(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;
    use oxide_app_lib::editor::settings::CodeEditorSettings;

    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&repo).expect("create repo");

    let log_path = home.join("lsp_log.jsonl");
    write_rename_format_fixture_lsp(&home, "file:///nonexistent", false, &log_path);

    let main_py = repo.join("main.py");
    std::fs::write(&main_py, "x=0\n").expect("write main.py");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    let settings = CodeEditorSettings {
        format_on_save: true,
        ..Default::default()
    };
    settings.save(&storage);

    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, win, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python lsp ready", |cx| {
        wb.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| {
                s.replace_all("x=1\n", win, cx);
            });
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.save_active(win, cx);
        });
    })
    .unwrap();

    wait_until(cx, "save succeeds without formatting error", |cx| {
        !wb.read_with(cx, |v, _| v.is_active_dirty())
    });
    assert_eq!(
        std::fs::read_to_string(&main_py).expect("read main.py"),
        "x=1\n"
    );
    wb.read_with(cx, |view, _| {
        assert_eq!(view.error_notice(), None);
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
fn code_workbench_goto_line_and_quick_open_colon_line(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::input::Position as EditorPosition;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("goto-line-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let mut content = String::new();
    for i in 1..=25 {
        if i == 12 {
            content.push_str("fn foldable() {\n");
        } else if i == 18 {
            content.push_str("}\n");
        } else {
            content.push_str(&format!("    let line_{i} = {i};\n"));
        }
    }
    std::fs::write(repo_dir.join("main.rs"), &content).expect("write main.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");
    let storage = UiStorage::in_memory();
    let (wb, mut window) = open_code_workbench_window(&core, storage, project.id, &repo_dir, cx);

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });

    wait_until(&mut window, "main.rs loaded for goto line", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_editor_state()
                .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // Fold lines 12..18 (0-based 11..17) and place origin cursor at (1, 2).
    window.update(|win, cx| {
        win.render_frame(cx);
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| {
                let folded = s.set_folded(11, true, cx);
                assert!(folded, "expected fold at line 12");
                s.set_cursor_position(EditorPosition::new(1, 2), win, cx);
                s.focus(win, cx);
            });
        });
        win.render_frame(cx);
    });

    // 1. Ctrl+G -> Go to Line modal -> enter 15:4.
    window.simulate_keystrokes("ctrl-g");
    window.run_until_parked();
    window.update(|win, cx| {
        assert!(
            win.has_active_dialog(cx),
            "Ctrl+G should open Go to Line dialog"
        );
    });

    window.simulate_keystrokes("1 5 : 4 enter");
    window.run_until_parked();

    window.update(|_, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| {
                assert_eq!(s.cursor_position(), EditorPosition::new(14, 3));
                assert!(
                    !s.unfold_at(EditorPosition::new(14, 0), cx),
                    "Go to Line must have already unfolded the region hiding line 15"
                );
            });
        });
    });

    let back_key = if cfg!(target_os = "macos") {
        "ctrl--"
    } else {
        "alt-left"
    };
    window.simulate_keystrokes(back_key);
    window.run_until_parked();
    window.read_entity(&wb, |view, cx| {
        let editor = view.active_editor_state().expect("editor").read(cx);
        assert_eq!(editor.cursor_position(), EditorPosition::new(1, 2));
    });

    // 2. Quick Open (:8:2) jumps directly to line 8, col 2 (0-based 7, 1) and records nav history.
    window.simulate_keystrokes("secondary-p");
    window.run_until_parked();
    window.simulate_keystrokes(": 8 : 2 enter");
    window.run_until_parked();

    window.read_entity(&wb, |view, cx| {
        let editor = view.active_editor_state().expect("editor").read(cx);
        assert_eq!(editor.cursor_position(), EditorPosition::new(7, 1));
    });

    window.simulate_keystrokes(back_key);
    window.run_until_parked();
    window.read_entity(&wb, |view, cx| {
        let editor = view.active_editor_state().expect("editor").read(cx);
        assert_eq!(editor.cursor_position(), EditorPosition::new(1, 2));
    });
}

fn write_symbol_fixture_lsp(home_dir: &std::path::Path, repo_dir: &std::path::Path) {
    let script_path = home_dir.join("symbol_fixture_lsp.py");
    let main_uri = url::Url::from_file_path(repo_dir.join("src/nested/main.py"))
        .expect("main.py uri")
        .to_string();
    let flat_uri = url::Url::from_file_path(repo_dir.join("flat.py"))
        .expect("flat.py uri")
        .to_string();
    let script = format!(
        r#"import json
import sys

docs = {{}}
MAIN_URI = {main_uri:?}
FLAT_URI = {flat_uri:?}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "documentSymbolProvider": True
                }}
            }}
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        docs[uri] = request["params"]["contentChanges"][0]["text"]
    elif method == "textDocument/documentSymbol":
        uri = request["params"]["textDocument"]["uri"]
        text = docs.get(uri, "")
        if uri == FLAT_URI:
            result = [{{
                "name": "flat_alpha",
                "kind": 12,
                "location": {{
                    "uri": FLAT_URI,
                    "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 1, "character": 15}}}}
                }}
            }}]
        else:
            children = [{{
                "name": "helper",
                "kind": 6,
                "range": {{"start": {{"line": 1, "character": 4}}, "end": {{"line": 3, "character": 17}}}},
                "selectionRange": {{"start": {{"line": 1, "character": 8}}, "end": {{"line": 1, "character": 14}}}}
            }}]
            if "def dynamic_sym" in text:
                children.append({{
                    "name": "dynamic_sym",
                    "kind": 6,
                    "range": {{"start": {{"line": 4, "character": 4}}, "end": {{"line": 5, "character": 12}}}},
                    "selectionRange": {{"start": {{"line": 4, "character": 8}}, "end": {{"line": 4, "character": 19}}}}
                }})
            result = [{{
                "name": "Service",
                "kind": 5,
                "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 6, "character": 0}}}},
                "selectionRange": {{"start": {{"line": 0, "character": 6}}, "end": {{"line": 0, "character": 13}}}},
                "children": children
            }}]
        send({{"jsonrpc": "2.0", "id": request["id"], "result": result}})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"#
    );
    std::fs::write(&script_path, script).expect("write symbol_fixture_lsp.py");
    let python = find_python_executable();
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::json!({
            "python": {
                "command": python,
                "args": [script_path],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");
}

#[gpui_kit::test]
fn code_workbench_goto_symbol_and_breadcrumbs_with_fixture_lsp(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("symbol-repo");
    std::fs::create_dir_all(repo_dir.join("src/nested")).expect("create nested dir");
    write_symbol_fixture_lsp(temp.path(), &repo_dir);

    std::fs::write(
        repo_dir.join("src/nested/main.py"),
        "class Service:\n    def helper(self):\n        x = 1\n        return x\n",
    )
    .expect("write main.py");
    std::fs::write(
        repo_dir.join("flat.py"),
        "def flat_alpha():\n    return 1\n",
    )
    .expect("write flat.py");
    std::fs::write(repo_dir.join("notes.txt"), "plain text\n").expect("write notes.txt");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");
    let storage = UiStorage::in_memory();
    let (wb, mut window) = open_code_workbench_window(&core, storage, project.id, &repo_dir, cx);

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("src/nested/main.py".to_string(), true, win, cx);
        });
    });

    wait_until(
        &mut window,
        "python symbol server ready and breadcrumbs populated",
        |cx| {
            wb.read_with(cx, |view, cx| {
                view.language_server_status("python") == LanguageServerStatus::Ready
                    && view
                        .active_breadcrumb_parts(cx)
                        .is_some_and(|(segs, syms)| {
                            segs == vec!["src", "nested", "main.py"] && !syms.is_empty()
                        })
            })
        },
    );

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| {
                s.set_cursor_position(EditorPosition::new(2, 8), win, cx);
                s.focus(win, cx);
            });
        });
        win.render_frame(cx);
    });

    window.update(|win, cx| {
        win.render_frame(cx);
    });

    window.read_entity(&wb, |view, cx| {
        let (segs, syms) = view.active_breadcrumb_parts(cx).expect("breadcrumb parts");
        assert_eq!(segs, vec!["src", "nested", "main.py"]);
        let sym_names: Vec<&str> = syms.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(sym_names, vec!["Service", "helper"]);
    });

    // Move cursor to (0, 0), edit buffer without waiting for debounce, then invoke Mod+Shift+O.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| {
                s.replace_all(
                    "class Service:\n    def helper(self):\n        x = 1\n        return x\n    def dynamic_sym(self):\n        pass\n",
                    win,
                    cx,
                );
                s.set_cursor_position(EditorPosition::new(0, 0), win, cx);
                s.focus(win, cx);
            });
        });
        win.render_frame(cx);
    });

    window.simulate_keystrokes("shift-secondary-o");
    for _ in 0..40 {
        window
            .background_executor
            .advance_clock(std::time::Duration::from_millis(15));
        window.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    window.run_until_parked();
    window.update(|win, cx| {
        assert!(
            win.has_active_dialog(cx),
            "Mod+Shift+O should open Go to Symbol dialog"
        );
    });

    // Filter to "dynamic" and confirm -> jumps to (4, 8) and records nav history.
    window.simulate_keystrokes("d y n a m i c enter");
    window.run_until_parked();
    window.update(|win, cx| {
        assert!(
            !win.has_active_dialog(cx),
            "Enter in Go to Symbol should confirm and close dialog"
        );
    });
    window.read_entity(&wb, |view, cx| {
        let editor = view.active_editor_state().expect("editor").read(cx);
        assert_eq!(
            editor.cursor_position(),
            EditorPosition::new(4, 8),
            "editor text={:?}, breadcrumbs={:?}",
            editor.value(),
            view.active_breadcrumb_parts(cx)
        );
    });

    // Go Back returns to (0, 0).
    let back_key = if cfg!(target_os = "macos") {
        "ctrl--"
    } else {
        "alt-left"
    };
    window.simulate_keystrokes(back_key);
    window.run_until_parked();
    window.read_entity(&wb, |view, cx| {
        let editor = view.active_editor_state().expect("editor").read(cx);
        assert_eq!(editor.cursor_position(), EditorPosition::new(0, 0));
    });

    // Open flat.py (SymbolInformation[]) and verify Mod+Shift+O jumps to flat_alpha.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("flat.py".to_string(), true, win, cx);
        });
    });
    wait_until(&mut window, "flat.py loaded", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_path() == Some("flat.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| {
                s.set_cursor_position(EditorPosition::new(1, 4), win, cx);
                s.focus(win, cx);
            });
        });
        win.render_frame(cx);
    });
    window.simulate_keystrokes("shift-secondary-o");
    for _ in 0..40 {
        window
            .background_executor
            .advance_clock(std::time::Duration::from_millis(15));
        window.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    window.run_until_parked();
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    window.read_entity(&wb, |view, cx| {
        let editor = view.active_editor_state().expect("editor").read(cx);
        assert_eq!(editor.cursor_position(), EditorPosition::new(0, 0));
    });

    // Non-LSP file (notes.txt) opens dialog cleanly without crashing.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("notes.txt".to_string(), true, win, cx);
        });
    });
    wait_until(&mut window, "notes.txt loaded", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_path() == Some("notes.txt")
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.active_editor_state()
                .expect("editor")
                .update(cx, |s, cx| s.focus(win, cx));
        });
        win.render_frame(cx);
    });
    window.simulate_keystrokes("shift-secondary-o");
    window.run_until_parked();
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(win.has_active_dialog(cx));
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
fn code_workbench_apply_workspace_edit_rolls_back_on_write_failure(cx: &mut TestAppContext) {
    use std::str::FromStr;

    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&repo).expect("create repo");

    let main_py = repo.join("main.py");
    let a_py = repo.join("a.py");
    let b_py = repo.join("b.py");
    std::fs::write(&main_py, "main_old = 1\n").expect("write main.py");
    std::fs::write(&a_py, "a_old = 1\n").expect("write a.py");
    std::fs::write(&b_py, "b_old = 1\n").expect("write b.py");

    // Make b.py read-only so writing it fails after a.py succeeds.
    let orig_perms = std::fs::metadata(&b_py)
        .expect("metadata b.py")
        .permissions();
    let mut perms = orig_perms.clone();
    perms.set_readonly(true);
    std::fs::set_permissions(&b_py, perms).expect("set b.py readonly");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 900., 600., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, win, cx);
        });
    })
    .unwrap();

    wait_until(cx, "main.py loaded", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_editor_state()
                .is_some_and(|s| s.read(cx).value() == "main_old = 1\n")
        })
    });

    let uri_for = |p: &std::path::Path| {
        let u = url::Url::from_file_path(p).expect("file url");
        lsp_types::Uri::from_str(u.as_str()).expect("lsp uri")
    };
    let doc_edit = |p: &std::path::Path, new_text: &str| lsp_types::TextDocumentEdit {
        text_document: lsp_types::OptionalVersionedTextDocumentIdentifier {
            uri: uri_for(p),
            version: None,
        },
        edits: vec![lsp_types::OneOf::Left(lsp_types::TextEdit {
            range: lsp_types::Range::new(
                lsp_types::Position::new(0, 0),
                lsp_types::Position::new(0, 4),
            ),
            new_text: new_text.to_string(),
        })],
    };
    let ws_edit = lsp_types::WorkspaceEdit {
        document_changes: Some(lsp_types::DocumentChanges::Edits(vec![
            doc_edit(&a_py, "a_new"),
            doc_edit(&b_py, "b_new"),
            doc_edit(&main_py, "main_new"),
        ])),
        ..Default::default()
    };

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.apply_workspace_edit(&ws_edit, win, cx).detach();
        });
    })
    .unwrap();

    wait_until(cx, "workspace edit error surfaced", |cx| {
        wb.read_with(cx, |view, _| view.error_notice().is_some())
    });

    // Open tab must NOT be mutated, and a.py must be rolled back to its original content.
    wb.read_with(cx, |view, cx| {
        let editor = view.active_editor_state().expect("active editor");
        assert_eq!(editor.read(cx).value().to_string(), "main_old = 1\n");
        assert!(!view.is_active_dirty());
        assert!(view.error_notice().is_some());
    });
    assert_eq!(
        std::fs::read_to_string(&a_py).expect("read a.py"),
        "a_old = 1\n",
        "a.py must be rolled back when b.py write fails"
    );

    // Restore b.py permissions for tempdir cleanup.
    let _res = std::fs::set_permissions(&b_py, orig_perms);
}

#[gpui_kit::test]
fn fast_exiting_rustup_proxy_reports_not_installed_and_renders_popover(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let script_path = temp.path().join("fake_rustup_proxy.py");
    std::fs::write(
        &script_path,
        "import sys\nsys.stderr.write(\"error: Unknown binary 'rust-analyzer' in official toolchain '1.100.1'.\\n\")\nsys.stderr.flush()\nsys.exit(1)\n",
    )
    .expect("write fake_rustup_proxy.py");
    let config = serde_json::json!({
        "rust": {
            "command": find_python_executable(),
            "args": [script_path.to_string_lossy().to_string()]
        }
    });
    std::fs::write(
        temp.path().join("language-servers.json"),
        config.to_string(),
    )
    .expect("write language-servers.json");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("rustup-proxy-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    window.update(|window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, window, cx);
        });
    });

    wait_until(cx, "rust server classified as NotInstalled", |cx| {
        wb.read_with(cx, |view, _| {
            view.language_server_status("rust") == LanguageServerStatus::NotInstalled
        })
    });

    wb.read_with(cx, |view, _| {
        let state = view.language_server_state("rust");
        assert_eq!(state.status, LanguageServerStatus::NotInstalled);
        assert_eq!(
            state.message.as_deref(),
            Some("Rust language server is not installed.")
        );
    });

    window.update(|window, cx| {
        window.click("code-language-btn", cx);
        window.render_frame(cx);
    });
    cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
    });
}

#[gpui_kit::test]
fn code_workbench_filters_unfiltered_lsp_and_merges_buffer_constants(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let script_path = temp.path().join("unfiltered_lsp.py");
    let script = r#"import json, sys

def read_msg():
    headers = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if line in (b"\r\n", b"\n"):
            break
        k, v = line.decode("utf-8").split(":", 1)
        headers[k.strip().lower()] = v.strip()
    length = int(headers.get("content-length", "0"))
    if length <= 0:
        return None
    return json.loads(sys.stdin.buffer.read(length).decode("utf-8"))

def send(msg):
    body = json.dumps(msg).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode("utf-8") + body)
    sys.stdout.buffer.flush()

while True:
    req = read_msg()
    if req is None:
        break
    method = req.get("method")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req["id"],
            "result": {
                "capabilities": {
                    "textDocumentSync": 1,
                    "completionProvider": {"triggerCharacters": [".", ":"], "resolveProvider": False}
                }
            }
        })
    elif method == "textDocument/completion":
        items = [
            {"label": "pub(crate)", "kind": 14},
            {"label": "pub(super)", "kind": 14},
            {"label": "pub", "kind": 14},
            {"label": "enum", "kind": 14},
            {"label": "mod", "kind": 14},
            {"label": "static", "kind": 14},
            {"label": "struct", "kind": 14},
            {"label": "trait", "kind": 14},
            {"label": "union", "kind": 14},
            {"label": "use", "kind": 14},
        ]
        send({"jsonrpc": "2.0", "id": req["id"], "result": items})
    elif "id" in req:
        send({"jsonrpc": "2.0", "id": req["id"], "result": None})
"#;
    std::fs::write(&script_path, script).expect("write unfiltered_lsp.py");
    let python = find_python_executable();
    std::fs::write(
        temp.path().join("language-servers.json"),
        serde_json::json!({
            "rust": {
                "command": python,
                "args": [script_path],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("unfiltered-lsp-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("main.rs"),
        "pub const MAX_FILE_BYTES: u64 = 1_048_576;\n",
    )
    .expect("write main.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    window.update(|window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, window, cx);
        });
    });

    wait_until(cx, "rust fixture server ready", |_cx| {
        window.update(|window, cx| {
            window.render_frame(cx);
            wb.read(cx).language_server_status("rust") == LanguageServerStatus::Ready
        })
    });

    window.update(|window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| {
            s.focus(window, cx);
            let end = s.value().len();
            s.set_selected_range(end..end, cx);
        });
        window.render_frame(cx);
    });

    window.simulate_keystrokes("u s");
    wait_until(cx, "filtered completion menu open for us", |_cx| {
        window.update(|window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .unwrap()
                .read(cx)
                .completion_menu_state()
                .open
        })
    });

    window.update(|_, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        let menu = editor.completion_menu_state();
        let labels: Vec<&str> = menu.items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels.first().copied(), Some("use"));
        for noise in [
            "pub(super)",
            "struct",
            "trait",
            "union",
            "enum",
            "mod",
            "static",
        ] {
            assert!(!labels.contains(&noise), "unexpected noise item: {noise}");
        }
    });

    // Clear line and type MAX_FIL to verify buffer-local constant is suggested and replaces cleanly.
    window.simulate_keystrokes("escape backspace backspace");
    cx.run_until_parked();
    window.simulate_keystrokes("M A X _ F I L");
    wait_until(cx, "completion menu open for MAX_FIL", |_cx| {
        window.update(|window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
            let menu = editor.completion_menu_state();
            menu.open && menu.items.iter().any(|i| i.label == "MAX_FILE_BYTES")
        })
    });

    window.update(|_, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(
            editor.completion_menu_state().items[0].label,
            "MAX_FILE_BYTES"
        );
    });

    window.simulate_keystrokes("tab");
    cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(
            editor.value().as_ref(),
            "pub const MAX_FILE_BYTES: u64 = 1_048_576;\nMAX_FILE_BYTES"
        );
    });
}

#[gpui_kit::test]
fn code_workbench_html_completions_and_auto_close_tags(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("html-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("index.html"), "").expect("write index.html");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    window.update(|window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("index.html".to_string(), true, window, cx);
        });
    });
    cx.run_until_parked();

    window.update(|window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| s.focus(window, cx));
        window.render_frame(cx);
    });

    window.simulate_keystrokes("< d");
    wait_until(cx, "HTML tag completion open for <d", |_cx| {
        window.update(|window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
            let menu = editor.completion_menu_state();
            menu.open && menu.items.iter().any(|i| i.label == "div")
        })
    });

    window.update(|_, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        let labels: Vec<&str> = editor
            .completion_menu_state()
            .items
            .iter()
            .map(|i| i.label.as_str())
            .collect();
        assert!(!labels.contains(&"href"));
        assert!(!labels.contains(&"disabled"));
    });

    window.simulate_keystrokes("enter");
    cx.run_until_parked();
    window.simulate_keystrokes(">");
    cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "<div></div>");
        assert_eq!(editor.selected_range(), 5..5);
    });

    window.simulate_keystrokes("enter");
    cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "<div>\n    \n</div>");
        assert_eq!(editor.selected_range(), 10..10);
    });

    // Closing-tag completion suggests the innermost unclosed tag.
    window.update(|window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| {
            s.set_value("<section>hi", window, cx);
            let end = s.value().len();
            s.set_selected_range(end..end, cx);
            s.focus(window, cx);
        });
        window.render_frame(cx);
    });
    window.simulate_keystrokes("< /");
    wait_until(cx, "HTML closing tag completion open for </", |_cx| {
        window.update(|window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
            let menu = editor.completion_menu_state();
            menu.open && menu.items.first().is_some_and(|i| i.label == "section>")
        })
    });
}

#[gpui_kit::test]
fn code_workbench_language_install_controls_visible_in_narrow_split(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        temp.path().join("language-servers.json"),
        serde_json::json!({
            "rust": {
                "command": "/nonexistent/oxide-test-rust-analyzer",
                "args": [],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("narrow-install-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let root = repo_dir.to_string_lossy().into_owned();
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 380., 600., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(project.id, root, Rc::new(|_, _| {}), cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);

    window.update(|window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, window, cx);
        });
    });

    wait_until(
        cx,
        "rust server classified as NotInstalled in narrow split",
        |cx| {
            wb.read_with(cx, |view, _| {
                view.language_server_status("rust") == LanguageServerStatus::NotInstalled
            })
        },
    );

    window.update(|window, cx| {
        window.render_frame(cx);
        let notice_btn = window
            .try_find("lsp-install-notice-btn")
            .expect("lsp-install-notice-btn rendered")
            .bounds();
        assert!(notice_btn.size.width > px(0.));
        assert!(notice_btn.right() <= px(380.));

        let lang_btn = window
            .try_find("code-language-btn")
            .expect("code-language-btn rendered")
            .bounds();
        assert!(lang_btn.size.width > px(0.));
        assert!(lang_btn.right() <= px(380.));

        window.click("code-language-btn", cx);
        window.render_frame(cx);
    });
    cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        let pop_btn = window
            .try_find("lsp-pop-install")
            .expect("lsp-pop-install rendered")
            .bounds();
        assert!(pop_btn.size.width > px(0.));
        assert!(pop_btn.right() <= px(380.));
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
                    location: None,
                    settings_open: false,
                    dock_visible: true,
                    error_text: None,
                    update_available_version: Some("9.9.9"),
                    update_progress: None,
                    update_restart_ready: false,
                    update_failed: false,
                    update_tooltip: None,
                    menu_bar: None,
                    on_toggle_sidebar: Box::new(|_, _| {}),
                    on_toggle_settings: Box::new(|_, _| {}),
                    on_toggle_dock: Box::new(|_, _| {}),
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
fn settings_work_from_the_keyboard_and_esc_returns_to_the_terminal(cx: &mut TestAppContext) {
    use oxide_app_lib::shortcuts::OpenSettings;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(OpenSettings), cx);
    })
    .expect("open settings");
    cx.run_until_parked();

    let is_focused = |window: &mut Window, id: &'static str| {
        window
            .try_find(id)
            .and_then(|element| element.focused())
            .unwrap_or(false)
    };
    // Presses Tab until `id` has focus, collecting every id of `watch` that had it on the way.
    let tab_to = |window: &mut Window,
                  cx: &mut gpui_kit::App,
                  id: &'static str,
                  watch: &[&'static str],
                  reached: &mut Vec<&'static str>| {
        for _ in 0..60 {
            window.press("tab", cx);
            window.render_frame(cx);
            for candidate in watch {
                if is_focused(window, candidate) && !reached.contains(candidate) {
                    reached.push(candidate);
                }
            }
            if is_focused(window, id) {
                return;
            }
        }
        panic!("Tab never reached {id}; reached {reached:?}");
    };

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-settings-centre").is_some());

        // Every section, theme card and switch of Appearance is a Tab stop.
        let appearance = [
            "settings-tab-appearance",
            "settings-tab-terminal",
            "settings-tab-code",
            "settings-tab-updates",
            "settings-tab-shortcuts",
            "settings-tab-github",
            "theme-system",
            "theme-oxide-dark",
            "theme-oxide-light",
            "show-all-system-fonts",
        ];
        let mut reached = Vec::new();
        tab_to(
            window,
            cx,
            "show-all-system-fonts",
            &appearance,
            &mut reached,
        );
        for id in appearance {
            assert!(
                reached.contains(&id),
                "Tab skipped {id}; reached {reached:?}"
            );
        }

        // Space picks the focused theme card.
        tab_to(window, cx, "theme-oxide-light", &[], &mut Vec::new());
        window.press("space", cx);
        assert_eq!(
            OxideTheme::read(cx).appearance.theme_name,
            THEME_OXIDE_LIGHT
        );

        // Buttons are standard ones: a Tab stop that Space presses.
        tab_to(
            window,
            cx,
            "appearance-restore-defaults-btn",
            &[],
            &mut Vec::new(),
        );
        window.press("space", cx);
        assert_eq!(OxideTheme::read(cx).appearance.theme_name, THEME_SYSTEM);

        // Space on a focused section opens it; its switches are Tab stops too.
        tab_to(window, cx, "settings-tab-terminal", &[], &mut Vec::new());
        window.press("space", cx);
        window.render_frame(cx);
        let mut reached = Vec::new();
        tab_to(
            window,
            cx,
            "settings-restore-session-switch",
            &["terminal-load-user-config"],
            &mut reached,
        );
        assert!(reached.contains(&"terminal-load-user-config"));
        let before = window.find("settings-restore-session-switch").checked();
        window.press("space", cx);
        window.render_frame(cx);
        assert_ne!(
            window.find("settings-restore-session-switch").checked(),
            before,
            "Space toggles the focused switch"
        );

        // Esc closes Settings and gives the Terminal its focus back.
        window.press("escape", cx);
    })
    .expect("keyboard through settings");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-settings-centre").is_none());
        let terminal = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            terminal.read(cx).has_input_focus(window, cx),
            "Esc must return focus to the Terminal"
        );
    })
    .expect("after esc");
}

#[gpui_kit::test]
fn settings_page_heading_leads_and_content_uses_a_wide_window(cx: &mut TestAppContext) {
    use oxide_app_lib::shortcuts::OpenSettings;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, _) = open_test_window(cx, 1920., 1080., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(OpenSettings), cx);
    })
    .expect("open settings");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let page = window.find("settings-view").bounds();
        let nav = window.find("settings-nav").bounds();
        let heading = window.find("settings-section-title").bounds();
        let scroll_area = window.find("settings-scroll-area").bounds();
        // The header row spans the content width, its close button at the trailing edge.
        let trailing = window.find("settings-close").bounds();

        // The section title is the page heading: first on the page, no "Settings" band above it,
        // and larger than every row label.
        assert!(
            heading.top() - page.top() <= px(40.),
            "the section title must open the page, found {heading:?} in {page:?}"
        );
        assert!(heading.size.height >= px(18.), "heading {heading:?}");
        let labels = window.find_all("settings-row-label");
        assert!(!labels.is_empty());
        for label in labels {
            assert!(
                heading.size.height > label.bounds().size.height,
                "the heading must be larger than the row label {:?}",
                label.bounds()
            );
        }

        // Content starts next to the navigation and leaves no wide empty band on either side.
        assert!(
            heading.left() - nav.right() <= px(48.),
            "{nav:?} {heading:?}"
        );
        assert!(nav.left() - page.left() <= px(200.), "{page:?} {nav:?}");
        assert!(
            page.right() - trailing.right() <= px(200.),
            "{page:?} {trailing:?}"
        );

        // The scrollbar runs at the edge of the scroll area, clear of the content.
        assert!(
            scroll_area.right() - trailing.right() >= px(12.),
            "{scroll_area:?} {trailing:?}"
        );
    })
    .expect("settings layout");
}

#[gpui_kit::test]
fn settings_scale_with_the_largest_interface_font(cx: &mut TestAppContext) {
    use oxide_app_lib::shortcuts::OpenSettings;
    use oxide_app_lib::theme::apply_theme;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, _) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(OpenSettings), cx);
    })
    .expect("open settings");
    cx.run_until_parked();

    let measure = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let selects: Vec<f32> = window
                .find_all("settings-select")
                .iter()
                .map(|select| f32::from(select.bounds().size.width))
                .collect();
            let label = f32::from(
                window.find_all("settings-row-label")[0]
                    .bounds()
                    .size
                    .height,
            );
            (selects, label)
        })
        .expect("measure settings")
    };
    let (default_selects, default_label) = measure(cx);
    assert!(!default_selects.is_empty());

    // The largest size the Interface font select offers.
    cx.update(|cx| {
        let mut appearance = OxideTheme::read(cx).appearance.clone();
        appearance.typography.ui.size = 22;
        apply_theme(appearance, cx);
    });
    cx.run_until_parked();
    let (large_selects, large_label) = measure(cx);

    // 22 px is 1.7 times the 13 px default: selects widen with their text so it is not clipped,
    // and labels grow with it.
    assert_eq!(default_selects.len(), large_selects.len());
    for (default, large) in default_selects.iter().zip(&large_selects) {
        assert!(
            large / default >= 1.6,
            "a select stayed {default} -> {large} px wide"
        );
    }
    assert!(
        large_label / default_label >= 1.5,
        "row labels must scale: {default_label} -> {large_label} px"
    );
}

#[gpui_kit::test]
fn menu_update_check_opens_visible_update_status(cx: &mut TestAppContext) {
    use oxide_app_lib::settings::view::SettingsSectionId;
    use oxide_app_lib::shortcuts::CheckForUpdates;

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
        if cfg!(target_os = "macos") {
            assert_eq!(
                names,
                [
                    "Oxide", "File", "Edit", "Code", "Terminal", "View", "Window", "Help"
                ]
            );
        } else {
            assert_eq!(names, ["Oxide", "File", "Edit", "Code", "Terminal", "View"]);
        }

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

    // Ctrl+N belongs to the shell on Linux and Windows, so New terminal is Ctrl+Shift+N there.
    let new_terminal_keys = if cfg!(target_os = "macos") {
        "cmd-n"
    } else {
        "ctrl-shift-n"
    };
    cx.simulate_keystrokes(handle, new_terminal_keys);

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

    cx.simulate_keystrokes(handle, new_terminal_keys);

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

/// Picking a place in the New Terminal picker with Enter leaves the keyboard in the new
/// Terminal: what the user types lands in its command line and Enter never opens Settings.
#[gpui_kit::test]
fn new_terminal_picker_pick_focuses_the_new_terminal(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    // Dialogs play their exit transition, as on screen.
    cx.update(|cx| cx.set_reduce_motion(false));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    let new_terminal_keys = if cfg!(target_os = "macos") {
        "cmd-n"
    } else {
        "ctrl-shift-n"
    };

    for round in 0..5 {
        let from_button = round % 2 == 1;
        let before = cx.update(|cx| shell.read(cx).model().read(cx).selected_tab_id);
        if from_button {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.click("sidebar-new-terminal-btn", cx);
            })
            .expect("update window");
        } else {
            cx.simulate_keystrokes(handle, new_terminal_keys);
        }
        // Let the picker finish its entrance, as a user reads it before picking.
        draw_frames(cx, handle);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("new-terminal-picker").is_some(),
                "round {round}: the picker must open"
            );
        })
        .expect("update window");

        // Home is the highlighted row when there is no Project. The window keeps drawing
        // through the picker's exit transition, as it does on screen.
        cx.simulate_keystrokes(handle, "enter");
        draw_frames(cx, handle);

        cx.simulate_input(handle, "echo T1");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let shell = shell.read(cx);
            let model = shell.model().read(cx);
            assert_ne!(
                model.selected_tab_id, before,
                "round {round}: picking Home must open a new Terminal"
            );
            let tv = shell.active_terminal_view(cx).expect("new terminal view");
            assert!(
                tv.read(cx).has_input_focus(window, cx),
                "round {round} (from {}): the new Terminal must hold the keyboard",
                if from_button { "button" } else { "shortcut" }
            );
            assert_eq!(tv.read(cx).command_line(cx), "echo T1", "round {round}");
        })
        .expect("update window");

        cx.simulate_keystrokes(handle, "enter");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                !shell.read(cx).model().read(cx).show_settings,
                "round {round}: Enter must not open Settings"
            );
            assert!(window.try_find("workspace-settings-centre").is_none());
        })
        .expect("update window");
    }
}

/// Draws the window frame by frame for half a second, as the screen does, so overlays play
/// their entrance and exit transitions and focus-lost listeners run between frames.
fn draw_frames(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle) {
    for _ in 0..30 {
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("update window");
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
    }
}

/// Esc on Quick Open gives the keyboard back to the editor that had it.
#[gpui_kit::test]
fn quick_open_escape_returns_focus_to_the_editor(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let user_home = temp.path().join("user-home");
    std::fs::create_dir_all(&user_home).expect("user home");
    let core = Arc::new(
        Core::open_with_user_home(temp.path().join("oxide"), user_home).expect("open core"),
    );
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("a.rs"), "// a\n").expect("write file");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    cx.update(|cx| cx.set_reduce_motion(false));
    let (handle, shell) = open_test_window(cx, 1600., 900., |win, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(win, cx))
    });
    cx.update(|cx| {
        shell.update(cx, |s, cx| {
            s.model()
                .update(cx, |m, cx| m.open_terminal(Some(project.id), cx));
        });
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "a.rs".to_string(), true, win, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();
    let code = cx.update(|cx| {
        shell
            .read(cx)
            .code_view_for_project(project.id)
            .expect("code workbench")
            .clone()
    });
    cx.update_window(handle, |_, win, cx| {
        code.update(cx, |code, cx| code.focus_active_editor(win, cx));
    })
    .expect("update window");
    draw_frames(cx, handle);
    let editor_focused = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, win, cx| {
            code.read(cx).active_editor_state().is_some_and(|editor| {
                gpui_kit::Focusable::focus_handle(editor.read(cx), cx).is_focused(win)
            })
        })
        .expect("update window")
    };
    assert!(editor_focused(cx), "the editor starts with the keyboard");

    cx.update_window(handle, |_, win, cx| {
        win.dispatch_action(Box::new(oxide_app_lib::shortcuts::QuickOpen), cx);
    })
    .expect("update window");
    draw_frames(cx, handle);
    let inside_code_half = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(handle, |_, win, _| {
            let code_half = win.find(("code-workbench", project.id as usize)).bounds();
            let surface = win.find(id).bounds();
            surface.left() >= code_half.left()
                && surface.right() <= code_half.right()
                && surface.top() >= code_half.top()
                && surface.bottom() <= code_half.bottom()
        })
        .expect("update window")
    };
    assert!(
        inside_code_half(cx, "code-quick-open"),
        "Quick Open opens over the Code half"
    );
    assert!(
        !editor_focused(cx),
        "Quick Open takes the keyboard while open"
    );

    cx.simulate_keystrokes(handle, "escape");
    draw_frames(cx, handle);
    cx.update_window(handle, |_, win, _| {
        assert!(
            win.try_find("code-quick-open").is_none(),
            "Esc must close Quick Open"
        );
    })
    .expect("update window");
    assert!(
        editor_focused(cx),
        "Esc on Quick Open must give the keyboard back to the editor"
    );

    // Find opens over the Code half too.
    cx.update_window(handle, |_, win, cx| {
        win.dispatch_action(Box::new(oxide_app_lib::shortcuts::FindInFile), cx);
    })
    .expect("update window");
    draw_frames(cx, handle);
    // The find bar (gpui-kit's search panel) is known by its Next match button.
    cx.update_window(handle, |_, win, _| {
        let code_half = win.find(("code-workbench", project.id as usize)).bounds();
        let next = win.find_all("next");
        assert!(!next.is_empty(), "Find must open");
        for button in next {
            let b = button.bounds();
            assert!(
                b.left() >= code_half.left() && b.right() <= code_half.right(),
                "Find opens over the Code half: {b:?} in {code_half:?}"
            );
        }
    })
    .expect("update window");
}

/// Esc on the New Terminal picker, after it has finished opening, gives the keyboard back to the
/// Terminal, also while the picker plays its exit transition.
#[gpui_kit::test]
fn new_terminal_picker_escape_after_its_entrance_restores_terminal_focus(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    cx.update(|cx| cx.set_reduce_motion(false));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    let new_terminal_keys = if cfg!(target_os = "macos") {
        "cmd-n"
    } else {
        "ctrl-shift-n"
    };
    draw_frames(cx, handle);
    for round in 0..3 {
        cx.simulate_keystrokes(handle, new_terminal_keys);
        draw_frames(cx, handle);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("new-terminal-picker").is_some(),
                "round {round}"
            );
        })
        .expect("update window");
        cx.simulate_keystrokes(handle, "escape");
        draw_frames(cx, handle);
        cx.update_window(handle, |_, window, cx| {
            assert!(
                window.try_find("new-terminal-picker").is_none(),
                "round {round}"
            );
            let tv = shell
                .read(cx)
                .active_terminal_view(cx)
                .expect("terminal view");
            assert!(
                tv.read(cx).has_input_focus(window, cx),
                "round {round}: Esc must give the keyboard back to the Terminal"
            );
        })
        .expect("update window");
    }
}

/// Esc on the command history picker gives the keyboard back to the command line that opened it.
#[gpui_kit::test]
fn history_picker_escape_returns_focus_to_the_command_line(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    cx.update(|cx| cx.set_reduce_motion(false));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    draw_frames(cx, handle);
    let history_keys = if cfg!(target_os = "macos") {
        "cmd-r"
    } else {
        "ctrl-r"
    };
    let composer_focused = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            let tv = shell.read(cx).active_terminal_view(cx).expect("terminal");
            tv.read(cx).has_input_focus(window, cx)
        })
        .expect("update window")
    };
    assert!(
        composer_focused(cx),
        "the command line starts with the keyboard"
    );

    cx.simulate_keystrokes(handle, history_keys);
    draw_frames(cx, handle);
    assert!(
        !composer_focused(cx),
        "the history picker takes the keyboard while open"
    );

    cx.simulate_keystrokes(handle, "escape");
    draw_frames(cx, handle);
    assert!(
        composer_focused(cx),
        "Esc on the history picker must give the keyboard back to the command line"
    );
}

/// Esc on the language popover closes it and leaves the keyboard in the Code half, on the
/// editor or on the language button that opened it, not somewhere else in the window.
#[gpui_kit::test]
fn language_popover_escape_returns_focus_to_its_opener(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let user_home = temp.path().join("user-home");
    std::fs::create_dir_all(&user_home).expect("user home");
    let core = Arc::new(
        Core::open_with_user_home(temp.path().join("oxide"), user_home).expect("open core"),
    );
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("a.rs"), "// a\n").expect("write file");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    cx.update(|cx| cx.set_reduce_motion(false));
    let (handle, shell) = open_test_window(cx, 1600., 900., |win, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(win, cx))
    });
    cx.update(|cx| {
        shell.update(cx, |s, cx| {
            s.model()
                .update(cx, |m, cx| m.open_terminal(Some(project.id), cx));
        });
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "a.rs".to_string(), true, win, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();
    let code = cx.update(|cx| {
        shell
            .read(cx)
            .code_view_for_project(project.id)
            .expect("code workbench")
            .clone()
    });
    cx.update_window(handle, |_, win, cx| {
        code.update(cx, |code, cx| code.focus_active_editor(win, cx));
    })
    .expect("update window");
    draw_frames(cx, handle);

    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        win.click("code-language-btn", cx);
    })
    .expect("update window");
    draw_frames(cx, handle);
    cx.update_window(handle, |_, win, _| {
        assert!(
            win.try_find("lsp-pop-restrict").is_some(),
            "the language popover must open"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");
    draw_frames(cx, handle);
    cx.update_window(handle, |_, win, cx| {
        assert!(
            win.try_find("lsp-pop-restrict").is_none(),
            "Esc must close the language popover"
        );
        let on_button = win
            .try_find("code-language-btn")
            .and_then(|button| button.focused())
            .unwrap_or(false);
        assert!(
            on_button || code.read(cx).has_focus(win, cx),
            "Esc on the language popover must give the keyboard back to its opener"
        );
    })
    .expect("update window");
}

/// Esc on a context menu closes it and gives the keyboard back to the row that opened it.
#[gpui_kit::test]
fn context_menu_escape_returns_focus_to_its_row(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    cx.update(|cx| cx.set_reduce_motion(false));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    draw_frames(cx, handle);
    let tab_id = cx
        .update(|cx| shell.read(cx).model().read(cx).selected_tab_id)
        .expect("a Terminal");
    let terminal_focused = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            let tv = shell.read(cx).active_terminal_view(cx).expect("terminal");
            tv.read(cx).has_input_focus(window, cx)
        })
        .expect("update window")
    };
    assert!(
        terminal_focused(cx),
        "the Terminal starts with the keyboard"
    );

    cx.update_window(handle, |_, window, cx| {
        window.right_click(("sidebar-terminal", tab_id as usize), cx);
    })
    .expect("update window");
    draw_frames(cx, handle);
    cx.update_window(handle, |_, window, _| {
        assert!(
            window.try_find_by_label("Rename…").is_some(),
            "the row's context menu must open"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");
    draw_frames(cx, handle);
    cx.update_window(handle, |_, window, _| {
        assert!(
            window.try_find_by_label("Rename…").is_none(),
            "Esc must close the context menu"
        );
        assert_eq!(
            window
                .try_find(("sidebar-terminal", tab_id as usize))
                .and_then(|row| row.focused()),
            Some(true),
            "Esc on a context menu must give the keyboard back to the row that opened it"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn shortcut_recording_records_keys_and_refuses_taken_ones_on_the_row(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let user_home = temp.path().join("user-home");
    std::fs::create_dir_all(&user_home).expect("user home");
    let core = Arc::new(
        Core::open_with_user_home(temp.path().join("oxide"), user_home).expect("open core"),
    );
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, _shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    let (mod_key, new_terminal_keys) = if cfg!(target_os = "macos") {
        ("cmd", "cmd-n")
    } else {
        ("ctrl", "ctrl-shift-n")
    };
    let binding = |cx: &mut TestAppContext, id: ShortcutActionId| {
        cx.update(|cx| cx.global::<ShortcutsGlobal>().binding(id).to_string())
    };
    let new_terminal_default = binding(cx, ShortcutActionId::NewTerminalPicker);

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("titlebar-open-settings", cx);
    })
    .expect("update window");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("settings-tab-shortcuts", cx);
        window.render_frame(cx);
        window.click("sc-bind-NewTerminalPicker", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("sc-recording").is_some(),
            "recording starts"
        );
    })
    .expect("update window");

    // While recording, the New terminal keys are recorded and do not open the picker.
    cx.simulate_keystrokes(handle, new_terminal_keys);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_none());
        assert!(window.try_find("sc-recording").is_none(), "recording ends");
    })
    .expect("update window");
    assert_eq!(
        binding(cx, ShortcutActionId::NewTerminalPicker),
        new_terminal_default
    );

    // A free combination is recorded on the row being edited.
    cx.update_window(handle, |_, window, cx| {
        window.click("sc-bind-NewTerminal", cx);
    })
    .expect("update window");
    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-y"));
    assert_eq!(binding(cx, ShortcutActionId::NewTerminal), "Mod+Shift+Y");

    // A key another action uses is refused next to the edited row and changes nothing.
    cx.update_window(handle, |_, window, cx| {
        window.click("sc-bind-NewTerminal", cx);
    })
    .expect("update window");
    cx.simulate_keystrokes(handle, new_terminal_keys);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_none());
        assert!(window.try_find("sc-error-NewTerminal").is_some());
        assert!(window.try_find("sc-error-NewTerminalPicker").is_none());
    })
    .expect("update window");
    assert_eq!(binding(cx, ShortcutActionId::NewTerminal), "Mod+Shift+Y");

    // Ctrl+C stays with the Terminal.
    cx.simulate_keystrokes(handle, "ctrl-c");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("sc-error-NewTerminal").is_some());
    })
    .expect("update window");
    assert_eq!(binding(cx, ShortcutActionId::NewTerminal), "Mod+Shift+Y");
}

#[gpui_kit::test]
fn shortcuts_switch_and_close_code_tabs_and_move_between_halves(cx: &mut TestAppContext) {
    use oxide_app_lib::shortcuts::{SHORTCUT_SPECS, ShortcutCategory};

    // Listed in Settings › Shortcuts.
    for (id, category) in [
        (ShortcutActionId::NextTab, ShortcutCategory::Code),
        (ShortcutActionId::PreviousTab, ShortcutCategory::Code),
        (ShortcutActionId::CloseTab, ShortcutCategory::Code),
        (
            ShortcutActionId::SwitchHalf,
            ShortcutCategory::SurfacesAndPanels,
        ),
    ] {
        let spec = SHORTCUT_SPECS
            .iter()
            .find(|spec| spec.id == id)
            .expect("shortcut listed");
        assert_eq!(spec.category, category);
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let user_home = temp.path().join("user-home");
    std::fs::create_dir_all(&user_home).expect("user home");
    let core = Arc::new(
        Core::open_with_user_home(temp.path().join("oxide"), user_home).expect("open core"),
    );
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    for name in ["a.rs", "b.rs", "c.rs"] {
        std::fs::write(repo_dir.join(name), format!("// {name}\n")).expect("write file");
    }
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1600., 900., |win, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(win, cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;

    shell.update(window, |s, cx| {
        s.model()
            .update(cx, |m, cx| m.open_terminal(Some(project.id), cx));
    });
    window.run_until_parked();
    window.update(|win, cx| {
        shell.update(cx, |s, cx| {
            for name in ["a.rs", "b.rs", "c.rs"] {
                s.open_file_in_project(project.id, name.to_string(), true, win, cx);
            }
        });
    });
    window.run_until_parked();

    let code = window.read_entity(&shell, |s, _| {
        s.code_view_for_project(project.id)
            .expect("code workbench")
            .clone()
    });
    let active = |window: &mut gpui_kit::VisualTestContext| {
        window.read_entity(&code, |c, _| c.active_path().map(str::to_string))
    };
    let code_focused = |window: &mut gpui_kit::VisualTestContext| {
        window.update(|win, cx| code.read(cx).has_focus(win, cx))
    };
    let terminal_focused = |window: &mut gpui_kit::VisualTestContext| {
        window.update(|win, cx| {
            let tv = shell.read(cx).active_terminal_view(cx).expect("terminal");
            tv.read(cx).has_input_focus(win, cx)
        })
    };
    assert_eq!(active(window).as_deref(), Some("c.rs"));

    // From the Terminal, the switch shortcut moves to the Code half and back.
    window.update(|win, cx| {
        let tv = shell.read(cx).active_terminal_view(cx).expect("terminal");
        tv.update(cx, |tv, cx| tv.focus_for_input(win, cx));
    });
    window.run_until_parked();
    assert!(terminal_focused(window));
    window.simulate_keystrokes("ctrl-`");
    window.run_until_parked();
    assert!(code_focused(window), "switch moves focus to the Code half");

    // Next and previous tab wrap around; close tab closes the active one.
    window.simulate_keystrokes("ctrl-tab");
    assert_eq!(active(window).as_deref(), Some("a.rs"));
    window.simulate_keystrokes("ctrl-shift-tab");
    assert_eq!(active(window).as_deref(), Some("c.rs"));
    window.simulate_keystrokes("ctrl-shift-tab");
    assert_eq!(active(window).as_deref(), Some("b.rs"));
    assert!(code_focused(window), "the newly active tab has focus");
    let close_tab = if cfg!(target_os = "macos") {
        "cmd-w"
    } else {
        "ctrl-w"
    };
    window.simulate_keystrokes(close_tab);
    window.run_until_parked();
    window.read_entity(&code, |c, _| {
        assert_ne!(c.active_path(), Some("b.rs"));
    });
    assert!(code_focused(window), "focus stays in the Code half");

    window.simulate_keystrokes("ctrl-`");
    window.run_until_parked();
    assert!(
        terminal_focused(window),
        "switch moves focus back to the Terminal"
    );
}

#[gpui_kit::test]
fn smooth_wheel_scrolling_animates_across_frames_and_settles(cx: &mut TestAppContext) {
    use gpui_kit::{
        InteractiveElement as _, PlatformInput, ScrollDelta, ScrollEvent, ScrollHandle,
        StatefulInteractiveElement as _, TestSupportExt as _, point,
    };
    use std::time::Duration;

    struct SmoothListView {
        scroll_handle: ScrollHandle,
    }

    impl Render for SmoothListView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("smooth-scroll-area")
                .test_support()
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll_handle)
                .child(div().w_full().h(px(3000.)))
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    let scroll_handle = ScrollHandle::new();
    let view_handle = scroll_handle.clone();
    let (handle, _) = open_test_window(cx, 400., 300., move |_, cx| {
        cx.new(|_| SmoothListView {
            scroll_handle: view_handle,
        })
    });

    let (line_height, full_target) = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let center = window
                .try_find("smooth-scroll-area")
                .expect("smooth-scroll-area")
                .bounds()
                .center();
            let line_height = window.line_height();

            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: center,
                    delta: ScrollDelta::Lines(point(0.0, -6.0)),
                    ..Default::default()
                }),
                cx,
            );
            // Discrete line wheel event is buffered by SmoothWheelPlugin, not applied immediately.
            assert_eq!(scroll_handle.offset().y, px(0.));
            (line_height, line_height * -6.0)
        })
        .expect("update window");

    cx.executor().advance_clock(Duration::from_millis(16));
    cx.update_window(handle, |_, window, cx| {
        assert!(window.simulate_next_frame(cx) > 0);
        window.render_frame(cx);

        let first_step = scroll_handle.offset().y;
        assert!(
            first_step < px(0.) && first_step > full_target,
            "expected partial smooth step on first frame, got {first_step:?} (target {full_target:?}, line_height {line_height:?})"
        );
    })
    .expect("update window");

    for _ in 0..40 {
        cx.executor().advance_clock(Duration::from_millis(16));
        let ran = cx
            .update_window(handle, |_, window, cx| {
                let count = window.simulate_next_frame(cx);
                if count > 0 {
                    window.render_frame(cx);
                }
                count
            })
            .expect("update window");
        if ran == 0 {
            break;
        }
    }

    cx.update_window(handle, |_, window, cx| {
        let settled = scroll_handle.offset().y;
        assert!(
            (settled - full_target).abs() < px(1.0),
            "expected settled offset near {full_target:?}, got {settled:?}"
        );
        assert_eq!(window.simulate_next_frame(cx), 0);
    })
    .expect("update window");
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
                m.toggle_sidebar(true, cx);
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
fn code_editor_trackpad_scroll_locks_vertical_and_dampens_horizontal(cx: &mut TestAppContext) {
    use gpui_kit::{PlatformInput, ScrollDelta, ScrollEvent, TouchPhase, point};
    use std::time::Duration;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("scroll-filter-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let long_line =
        "let very_long_identifier_name_for_horizontal_overflow = 1234567890; ".repeat(6);
    let content = (0..120)
        .map(|i| format!("// line {i}: {long_line}\n"))
        .collect::<String>();
    std::fs::write(repo_dir.join("wide.rs"), content).expect("write wide.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let root = repo_dir.to_string_lossy().into_owned();
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 500., 400., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(project.id, root, Rc::new(|_, _| {}), cx))
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("wide.rs".to_string(), true, window, cx);
        });
        window.render_frame(cx);
    })
    .expect("update window");
    wait_until(cx, "wide.rs loaded", |cx| {
        wb.read_with(cx, |v, cx| {
            v.active_editor_state()
                .is_some_and(|e| !e.read(cx).value().is_empty())
        })
    });

    let pos = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find(("code-workbench", project.id))
                .expect("code-workbench")
                .bounds()
                .center()
        })
        .expect("update window");

    for (phase, dx, dy) in [
        (TouchPhase::Started, -2.0, -12.0),
        (TouchPhase::Moved, -5.0, -18.0),
        (TouchPhase::Moved, -4.0, -16.0),
        (TouchPhase::Ended, -1.0, -4.0),
        (TouchPhase::Moved, -3.5, -10.0),
    ] {
        cx.update_window(handle, |_, window, cx| {
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: pos,
                    delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
                    touch_phase: phase,
                    ..Default::default()
                }),
                cx,
            );
        })
        .expect("update window");
        cx.executor().advance_clock(Duration::from_millis(8));
    }
    cx.run_until_parked();

    let offset_after_vertical = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .expect("active editor")
                .read(cx)
                .scroll_offset()
        })
        .expect("update window");
    assert!(
        offset_after_vertical.y < px(0.),
        "expected vertical scroll to move down, got {offset_after_vertical:?}"
    );
    assert_eq!(
        offset_after_vertical.x,
        px(0.),
        "expected no horizontal drift during vertical scroll, got {offset_after_vertical:?}"
    );

    // After gesture gap, a deliberate horizontal swipe should scroll horizontally (damped).
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.update_window(handle, |_, window, cx| {
        let pos = window
            .try_find(("code-workbench", project.id))
            .expect("code-workbench")
            .bounds()
            .center();
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: pos,
                delta: ScrollDelta::Pixels(point(px(-20.0), px(0.0))),
                touch_phase: TouchPhase::Started,
                ..Default::default()
            }),
            cx,
        );
    })
    .expect("update window");
    cx.run_until_parked();

    let offset_after_horizontal = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .expect("active editor")
                .read(cx)
                .scroll_offset()
        })
        .expect("update window");
    assert!(
        offset_after_horizontal.x < px(0.) && offset_after_horizontal.x > px(-20.0),
        "expected damped horizontal scroll in (-20, 0), got {offset_after_horizontal:?}"
    );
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
fn titlebar_toolbar_buttons_are_24_px(cx: &mut TestAppContext) {
    use oxide_app_lib::platform_ui::{TitlebarProps, render_titlebar};

    struct TitlebarHost;

    impl Render for TitlebarHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().w_full().child(render_titlebar(
                TitlebarProps {
                    sidebar_visible: false,
                    location: None,
                    settings_open: false,
                    dock_visible: false,
                    error_text: None,
                    update_available_version: Some("9.9.9"),
                    update_progress: None,
                    update_restart_ready: false,
                    update_failed: false,
                    update_tooltip: None,
                    menu_bar: None,
                    on_toggle_sidebar: Box::new(|_, _| {}),
                    on_toggle_settings: Box::new(|_, _| {}),
                    on_toggle_dock: Box::new(|_, _| {}),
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
    let (handle, _) = open_test_window(cx, 1280., 800., |_, cx| cx.new(|_| TitlebarHost));

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for id in [
            "titlebar-toggle-sidebar",
            "titlebar-update",
            "titlebar-open-settings",
            "titlebar-toggle-dock",
        ] {
            let bounds = window.find(id).bounds();
            assert_eq!(
                bounds.size.height,
                px(24.),
                "{id} is a 24 px toolbar button"
            );
        }
        for id in [
            "titlebar-toggle-sidebar",
            "titlebar-open-settings",
            "titlebar-toggle-dock",
        ] {
            assert_eq!(
                window.find(id).bounds().size.width,
                px(24.),
                "{id} is square"
            );
        }
    })
    .expect("update window");
}

/// Puts the oxide-core fake `gh` with `state` (its `state.json`) alone on Core's search path,
/// adds a Project and opens a workspace with a Terminal in it.
fn github_surface_fixture(
    cx: &mut TestAppContext,
    state: Option<serde_json::Value>,
) -> (
    tempfile::TempDir,
    gpui_kit::AnyWindowHandle,
    Entity<WorkspaceShell>,
    u32,
) {
    use std::path::Path;
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    if let Some(state) = state {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide-core/fixtures/gh");
        for name in ["gh", "gh.py", "gh.cmd"] {
            std::fs::copy(fixture.join(name), bin_dir.join(name)).expect("copy fake gh");
        }
        std::fs::write(bin_dir.join("state.json"), state.to_string()).expect("write gh state");
    }
    let core = Arc::new(Core::open(temp.path().join("home")).expect("open core"));
    core.set_gh_search_path(Some(vec![bin_dir]));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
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
    (temp, handle, shell, project.id)
}

fn shows(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle, id: &'static str) -> bool {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
    .unwrap()
}

#[gpui_kit::test]
fn signed_out_gh_offers_to_type_the_sign_in_command_in_a_terminal(cx: &mut TestAppContext) {
    let (_temp, handle, shell, project_id) =
        github_surface_fixture(cx, Some(serde_json::json!({"auth": "logged_out"})));
    cx.update_window(handle, |_, window, cx| {
        window.click("titlebar-toggle-dock", cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_until(cx, "issues offer to sign in", |cx| {
        shows(cx, handle, "issues-gh-fix")
    });
    cx.update_window(handle, |_, window, cx| {
        window.click("dock-tab-prs", cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_until(cx, "pull requests offer to sign in", |cx| {
        shows(cx, handle, "prs-gh-fix")
    });

    let tabs_before = cx.update(|cx| shell.read(cx).model().read(cx).tabs.len());
    cx.update_window(handle, |_, window, cx| {
        window.click("prs-gh-fix", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let model = shell.read(cx).model().read(cx);
        assert_eq!(model.tabs.len(), tabs_before + 1, "a new Terminal opens");
        assert_eq!(
            model.selected_tab().and_then(|t| t.project_id),
            Some(project_id)
        );
        let terminal = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        // Typed, not run: a run command leaves the command line empty.
        assert_eq!(terminal.read(cx).command_line(cx), "gh auth login");
        assert!(terminal.read(cx).has_input_focus(window, cx));
    })
    .unwrap();
}

#[gpui_kit::test]
fn missing_gh_says_so_and_offers_the_install_step(cx: &mut TestAppContext) {
    let (_temp, handle, _shell, _project_id) = github_surface_fixture(cx, None);
    cx.update_window(handle, |_, window, cx| {
        window.click("titlebar-toggle-dock", cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_until(cx, "issues offer to install gh", |cx| {
        shows(cx, handle, "issues-gh-fix")
    });
    assert!(shows(cx, handle, "issues-gh-recheck"));
}

fn one_issue_state() -> serde_json::Value {
    serde_json::json!({
        "auth": "ok",
        "viewer": "me",
        "issues": [{
            "number": 1,
            "title": "Synthetic issue",
            "body": "Synthetic body",
            "state": "OPEN",
            "stateReason": "",
            "author": {"login": "me"},
            "url": "https://github.com/fake/repo/issues/1",
            "createdAt": "2026-01-01T00:00:00Z",
            "comments": [],
            "assignees": [],
            "labels": []
        }]
    })
}

fn write_gh_state(temp: &tempfile::TempDir, state: &serde_json::Value) {
    std::fs::write(temp.path().join("bin/state.json"), state.to_string()).expect("write gh state");
}

#[gpui_kit::test]
fn a_transient_github_error_offers_reload_and_goes_once_github_answers(cx: &mut TestAppContext) {
    let mut state = one_issue_state();
    state["fail"] = serde_json::json!({
        "issue list": "error connecting to api.github.com\ncheck your internet connection or https://githubstatus.com"
    });
    let (temp, handle, _shell, _project_id) = github_surface_fixture(cx, Some(state));
    cx.update_window(handle, |_, window, cx| {
        window.click("titlebar-toggle-dock", cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_until(cx, "the list error offers Reload", |cx| {
        shows(cx, handle, "issues-error-reload")
    });
    assert!(!shows(cx, handle, "issue-row-1"));

    write_gh_state(&temp, &one_issue_state());
    cx.update_window(handle, |_, window, cx| {
        window.click("issues-error-reload", cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_until(cx, "the list loads after Reload", |cx| {
        shows(cx, handle, "issue-row-1")
    });
    assert!(!shows(cx, handle, "issues-error"));
}

#[gpui_kit::test]
fn a_failed_github_action_says_so_next_to_it_and_goes_once_it_works(cx: &mut TestAppContext) {
    let mut state = one_issue_state();
    state["fail"] = serde_json::json!({
        "issue close": "GraphQL: Resource not accessible by integration (closeIssue)"
    });
    let (temp, handle, _shell, _project_id) = github_surface_fixture(cx, Some(state));
    cx.update_window(handle, |_, window, cx| {
        window.click("titlebar-toggle-dock", cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_until(cx, "the issue is listed", |cx| {
        shows(cx, handle, "issue-row-1")
    });
    cx.update_window(handle, |_, window, cx| {
        window.click("issue-row-1", cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_until(cx, "the close action shows", |cx| {
        shows(cx, handle, "issue-close-split-main")
    });

    let click_close = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.click("issue-close-split-main", cx);
            window.render_frame(cx);
        })
        .unwrap();
    };
    click_close(cx);
    wait_until(cx, "the close error shows", |cx| {
        shows(cx, handle, "issues-error")
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let error = window.find("issues-error").bounds();
        let action = window.find("issue-close-split-main").bounds();
        let gap = if error.bottom() <= action.top() {
            action.top() - error.bottom()
        } else {
            error.top() - action.bottom()
        };
        assert!(
            gap >= px(0.0) && gap <= px(16.0),
            "the error sits next to the action: {error:?} vs {action:?}"
        );
        // A non-transient failure has nothing to reload.
        assert!(window.try_find("issues-error-reload").is_none());
        window.click("issues-error-dismiss", cx);
        window.render_frame(cx);
        assert!(window.try_find("issues-error").is_none(), "dismissed");
    })
    .unwrap();

    click_close(cx);
    wait_until(cx, "the close error shows again", |cx| {
        shows(cx, handle, "issues-error")
    });
    write_gh_state(&temp, &one_issue_state());
    click_close(cx);
    wait_until(cx, "the error goes once closing works", |cx| {
        !shows(cx, handle, "issues-error")
    });
}

#[gpui_kit::test]
fn one_titlebar_control_hides_and_shows_the_sidebar(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, _shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-sidebar").is_some());
        window.click("titlebar-toggle-sidebar", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("workspace-sidebar").is_none(),
            "the titlebar control hides the sidebar"
        );
        window.click("titlebar-toggle-sidebar", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("workspace-sidebar").is_some(),
            "the same control shows it again"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn the_titlebar_and_the_window_title_name_the_selected_terminal_and_its_project(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("acme-web");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            let tab_id = m.selected_tab_id.expect("active terminal tab");
            m.rename_terminal(tab_id, "Deploy", cx);
            tab_id
        })
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("titlebar-terminal").label(), Some("Deploy"));
        assert_eq!(window.find("titlebar-project").label(), Some("acme-web"));
    });
    assert_eq!(window.window_title().as_deref(), Some("Deploy — acme-web"));

    // Renaming the Terminal renames the window at once.
    shell.update(window, |s, cx| {
        s.model()
            .update(cx, |m, cx| m.rename_terminal(tab_id, "Release", cx));
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("titlebar-terminal").label(), Some("Release"));
    });
    assert_eq!(window.window_title().as_deref(), Some("Release — acme-web"));

    // With no Terminal open, the window is just Oxide.
    shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            let ids: Vec<u32> = m.tabs.iter().map(|t| t.id).collect();
            for id in ids {
                m.close_terminal(id, cx);
            }
        });
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("titlebar-terminal").is_none());
    });
    assert_eq!(window.window_title().as_deref(), Some("Oxide"));
}

#[gpui_kit::test]
fn the_terminal_half_header_names_the_terminal_and_its_folder_on_the_code_tab_row_line(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("acme-web");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write file");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |win, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(win, cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;

    shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            let tab_id = m.selected_tab_id.expect("active terminal tab");
            m.rename_terminal(tab_id, "Deploy", cx);
        })
    });
    window.run_until_parked();
    window.update(|win, cx| {
        win.render_frame(cx);
        assert_eq!(win.find("terminal-header-name").label(), Some("Deploy"));
        // The folder reads as the user's home-relative path (on Windows the temp folder sits
        // under the home folder, so it starts with `~`).
        let folder = oxide_app_lib::terminal::sidebar_entries::readable_path(&project.path);
        assert_eq!(
            win.find("terminal-header-folder").label(),
            Some(folder.as_str())
        );
    });

    window.update(|win, cx| {
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| {
        win.render_frame(cx);
        let header = win.find("terminal-header").bounds();
        let tabs = win.find("code-tab-row").bounds();
        assert_eq!(header.top(), tabs.top(), "both halves start on one line");
        assert_eq!(
            header.size.height, tabs.size.height,
            "the Terminal header is as tall as the Code tab row"
        );
        assert!(
            header.right() <= tabs.left(),
            "the header sits in the Terminal half"
        );
    });
}

#[gpui_kit::test]
fn small_window_shows_the_sidebar_or_the_right_panel_whichever_opened_last(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, _shell) = open_test_window(cx, 1064., 560., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-sidebar").is_some());

        window.click("titlebar-toggle-dock", cx);
        window.render_frame(cx);
        assert!(window.try_find("workspace-tools-dock").is_some());
        assert!(
            window.try_find("workspace-sidebar").is_none(),
            "opening the right panel below 1200 px hides the sidebar"
        );
        let centre = window.find("workspace-centre").bounds();
        assert!(
            centre.size.width > px(480.),
            "the Terminal half keeps more than 480 px, got {:?}",
            centre.size.width
        );

        window.click("titlebar-toggle-sidebar", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("workspace-sidebar").is_some(),
            "the sidebar toggle shows the sidebar it hid"
        );
        assert!(window.try_find("workspace-tools-dock").is_none());

        window.click("titlebar-toggle-dock", cx);
        window.render_frame(cx);
        assert!(window.try_find("workspace-tools-dock").is_some());
        assert!(window.try_find("workspace-sidebar").is_none());

        window.click("titlebar-toggle-dock", cx);
        window.render_frame(cx);
        assert!(window.try_find("workspace-tools-dock").is_none());
        assert!(window.try_find("workspace-sidebar").is_some());
    })
    .expect("update window");
}

#[gpui_kit::test]
fn the_terminals_view_takes_the_height_its_rows_need(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    // A user home of its own, so the Projects discovered are only this test's.
    let user_home = temp.path().join("home");
    std::fs::create_dir_all(&user_home).expect("create user home");
    let core = Arc::new(Core::open_with_user_home(temp.path(), user_home).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            let existing: Vec<u32> = m.tabs.iter().map(|t| t.id).collect();
            // Projectless Terminals: the tallest rows, each with its folder under its name.
            for _ in 0..8 {
                m.open_terminal(None, cx);
            }
            m.tabs.retain(|t| !existing.contains(&t.id));
        });
        window.render_frame(cx);
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let model = shell.read(cx).model().clone();
        let ids: Vec<u32> = model.read(cx).tabs.iter().map(|t| t.id).collect();
        assert_eq!(ids.len(), 8);
        let list = window.find("sidebar-terminals").bounds();
        for id in ids {
            let row = window.find(("sidebar-terminal", id)).bounds();
            assert!(
                row.bottom() <= list.bottom(),
                "Terminal row {id} ends at {:?}, below the list's visible bottom {:?}",
                row.bottom(),
                list.bottom()
            );
        }
        // The Files view lists entries only for a running shell, which this test has not: the
        // room it keeps is what 6 entries need under its folder header.
        let files = window.find("sidebar-files").bounds();
        assert!(
            files.size.height >= px(40. + 6. * 26.),
            "the Files view keeps room for 6 entries, got {:?}",
            files.size.height
        );

        // Many more Terminals stop at 60% of the sidebar and scroll there.
        model.update(cx, |m, cx| {
            for _ in 0..12 {
                m.open_terminal(None, cx);
            }
        });
        window.render_frame(cx);
        let sidebar = window.find("workspace-sidebar").bounds();
        let list = window.find("sidebar-terminals").bounds();
        assert!(
            list.size.height <= sidebar.size.height * 0.6 + px(1.),
            "the Terminals view stops at 60% of the sidebar, got {:?} of {:?}",
            list.size.height,
            sidebar.size.height
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn with_no_terminal_the_centre_offers_home_and_the_projects(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("synthetic-app");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    // A user home of its own, so the Projects discovered are only this test's.
    let user_home = temp.path().join("home");
    std::fs::create_dir_all(&user_home).expect("create user home");
    let core = Arc::new(Core::open_with_user_home(temp.path(), user_home).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.load_projects(cx);
            m.tabs.clear();
            m.selected_tab_id = None;
            cx.notify();
        });
        window.render_frame(cx);
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("centre-empty").is_some());
        assert!(window.try_find("centre-open-home").is_some());
        assert!(
            window
                .try_find(("centre-open-project", project.id))
                .is_some()
        );

        // One empty message in the window: the sidebar and the Files view stay quiet.
        assert!(
            window.try_find("files-empty").is_none(),
            "the Files view repeats no empty message"
        );
        let terminals = window.find("sidebar-terminals").bounds();
        assert!(
            terminals.size.height <= px(96.),
            "the Terminals view shows only New terminal, got {:?}",
            terminals.size.height
        );

        window.click(("centre-open-project", project.id), cx);
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let model = shell.read(cx).model().clone();
        let tabs = &model.read(cx).tabs;
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].project_id, Some(project.id));
        assert!(window.try_find("centre-empty").is_none());
    })
    .expect("update window");

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.tabs.clear();
            m.selected_tab_id = None;
            cx.notify();
        });
        window.render_frame(cx);
        window.click("centre-open-home", cx);
        window.render_frame(cx);
        let tabs = &model.read(cx).tabs;
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].project_id, None);
    })
    .expect("update window");
}

/// ADR-0032: every Project is a group with a disclosure chevron, even with one Terminal, and the
/// projectless Terminals sit under a heading of their own.
#[gpui_kit::test]
fn a_project_with_one_terminal_is_a_foldable_group_and_projectless_terminals_have_a_heading(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let pid = project.id;

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.run_until_parked();

    let model = cx.update(|cx| shell.read(cx).model().clone());
    let home_tab = cx.update(|cx| model.read(cx).tabs[0].id);
    model.update(cx, |m, cx| m.open_terminal_for_project(pid, cx));
    cx.run_until_parked();
    let project_tab = cx.update(|cx| model.read(cx).selected_tab_id.expect("selected"));

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("sidebar-projectless-heading").is_some());
        assert!(window.try_find(("sidebar-terminal", home_tab)).is_some());

        let header = window
            .try_find(("sidebar-group", pid))
            .expect("a Project with one Terminal has a group header");
        assert_eq!(header.expanded(), Some(true));
        assert!(window.try_find(("sidebar-group-chevron", pid)).is_some());
        assert!(window.try_find(("sidebar-terminal", project_tab)).is_some());

        window.click(("sidebar-group", pid), cx);
        window.render_frame(cx);
        assert_eq!(
            window.find(("sidebar-group", pid)).expanded(),
            Some(false),
            "a folded group says so"
        );
        assert!(window.try_find(("sidebar-group-chevron", pid)).is_some());
        assert!(window.try_find(("sidebar-terminal", project_tab)).is_none());
    })
    .unwrap();
}

/// A Terminal created with New terminal, or selected, is scrolled fully into the Terminals view.
#[gpui_kit::test]
fn a_new_or_selected_terminal_is_scrolled_into_the_sidebar(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 560., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.run_until_parked();
    let model = cx.update(|cx| shell.read(cx).model().clone());

    fn fully_visible(window: &mut Window, tab_id: u32) -> bool {
        let list = window.find("sidebar-terminals-list").bounds();
        let row = window.find(("sidebar-terminal", tab_id)).bounds();
        row.top() >= list.top() && row.bottom() <= list.bottom()
    }

    let first_tab = cx.update(|cx| model.read(cx).tabs[0].id);
    for _ in 0..14 {
        model.update(cx, |m, cx| m.open_terminal(None, cx));
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("sidebar-new-terminal-btn", cx);
        window.click("picker-row-home", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let newest = cx.update(|cx| model.read(cx).selected_tab_id.expect("selected"));

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(
            !fully_visible(window, first_tab),
            "the list must overflow for this test to mean anything"
        );
        assert!(fully_visible(window, newest), "the new Terminal is in view");
    })
    .unwrap();

    model.update(cx, |m, cx| m.select_terminal(first_tab, cx));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(
            fully_visible(window, first_tab),
            "the selected Terminal is in view"
        );
    })
    .unwrap();
}

// ---- Updates (#789): a quiet titlebar button, one vocabulary, failures with Retry ----

/// A synthetic update feed on localhost: the manifest offers 999.0.0 and its package always fails
/// to download, or (with `feed_ok` false) the manifest itself answers 503.
fn synthetic_update_feed(feed_ok: bool) -> String {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind feed");
    let base = format!("http://{}", listener.local_addr().expect("feed address"));
    let package = format!("{base}/package");
    let platforms: serde_json::Map<String, serde_json::Value> = [
        "darwin-aarch64",
        "darwin-x86_64",
        "windows-aarch64",
        "windows-x86_64",
        "linux-aarch64",
        "linux-x86_64",
    ]
    .into_iter()
    .map(|key| {
        (
            key.to_string(),
            serde_json::json!({"url": package, "signature": "unused"}),
        )
    })
    .collect();
    let manifest = serde_json::json!({"version": "999.0.0", "platforms": platforms}).to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 4096];
            let read = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..read]);
            let response = if feed_ok && request.starts_with("GET /latest.json") {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{manifest}",
                    manifest.len()
                )
            } else if request.starts_with("GET /latest.json") {
                "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string()
            } else {
                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
            };
            let _written = stream.write_all(response.as_bytes());
        }
    });
    format!("{base}/latest.json")
}

#[derive(Default)]
struct RecordedLinks(std::sync::Mutex<Vec<String>>);

impl oxide_core::System for RecordedLinks {
    fn open_url(&self, url: &str) {
        self.0.lock_recover().push(url.to_string());
    }
}

struct UpdateFixture {
    _temp: tempfile::TempDir,
    handle: gpui_kit::AnyWindowHandle,
    shell: Entity<WorkspaceShell>,
    links: Arc<RecordedLinks>,
}

/// A window whose updates come from the synthetic feed on `channel`, after one check.
fn update_fixture(
    cx: &mut TestAppContext,
    channel: oxide_core::InstallChannel,
    feed_ok: bool,
) -> UpdateFixture {
    use oxide_app_lib::updates;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let links = Arc::new(RecordedLinks::default());
    core.set_system(links.clone());
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    core.configure_updates(channel, "0.0.1");
    let feed = synthetic_update_feed(feed_ok);
    cx.update(|cx| {
        updates::use_feed(feed, cx);
        updates::check_now(cx);
    });
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    wait_until(cx, "the check finishes", |cx| {
        cx.update(|cx| {
            let state = updates::UpdatesGlobal::read(cx)
                .model
                .read(cx)
                .state()
                .clone();
            !state.checking && state.last_check.is_some()
        })
    });
    UpdateFixture {
        _temp: temp,
        handle,
        shell,
        links,
    }
}

fn label_of(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    id: &'static str,
) -> Option<String> {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window
            .try_find(id)
            .and_then(|element| element.label().map(str::to_string))
    })
    .unwrap()
}

fn update_error(cx: &mut TestAppContext) -> Option<String> {
    cx.update(|cx| {
        oxide_app_lib::updates::UpdatesGlobal::read(cx)
            .model
            .read(cx)
            .state()
            .error
            .clone()
    })
}

#[gpui_kit::test]
fn a_failed_update_says_why_offers_retry_and_retry_shows_progress(cx: &mut TestAppContext) {
    let f = update_fixture(cx, oxide_core::InstallChannel::InApp, true);
    let handle = f.handle;
    assert_eq!(
        label_of(cx, handle, "titlebar-update").as_deref(),
        Some("Update 999.0.0")
    );

    cx.update_window(handle, |_, window, cx| window.click("titlebar-update", cx))
        .unwrap();
    // Downloading: the titlebar reads the word the Updates section uses.
    assert_eq!(
        label_of(cx, handle, "titlebar-update").as_deref(),
        Some("Downloading…")
    );
    wait_until(cx, "the install fails", |cx| update_error(cx).is_some());

    assert_eq!(
        label_of(cx, handle, "titlebar-update").as_deref(),
        Some("Update failed"),
        "after a failure the titlebar says so"
    );
    // The failed button leads to the reason and Retry.
    cx.update_window(handle, |_, window, cx| window.click("titlebar-update", cx))
        .unwrap();
    cx.run_until_parked();
    let reason = label_of(cx, handle, "updates-install-error").expect("the failure is shown");
    assert!(reason.contains("HTTP 500"), "names the reason: {reason}");
    assert_eq!(
        label_of(cx, handle, "updates-install-now").as_deref(),
        Some("Retry")
    );

    cx.update_window(handle, |_, window, cx| {
        window.click("updates-install-now", cx)
    })
    .unwrap();
    // Retry shows progress at once, in both places, with the same word.
    assert_eq!(
        label_of(cx, handle, "updates-install-now").as_deref(),
        Some("Downloading…")
    );
    assert_eq!(
        label_of(cx, handle, "titlebar-update").as_deref(),
        Some("Downloading…")
    );
    wait_until(cx, "the retry fails too", |cx| update_error(cx).is_some());
    assert_eq!(
        label_of(cx, handle, "updates-install-now").as_deref(),
        Some("Retry")
    );
    drop(f);
}

#[gpui_kit::test]
fn the_updates_section_links_to_the_release_notes(cx: &mut TestAppContext) {
    use oxide_app_lib::shortcuts::CheckForUpdates;

    let f = update_fixture(cx, oxide_core::InstallChannel::InApp, true);
    let handle = f.handle;
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(CheckForUpdates), cx);
    })
    .unwrap();
    wait_until(cx, "the release notes link shows", |cx| {
        shows(cx, handle, "updates-release-notes")
    });
    cx.update_window(handle, |_, window, cx| {
        window.click("updates-release-notes", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        f.links.0.lock_recover().as_slice(),
        ["https://github.com/getoxide/oxide/releases/tag/v999.0.0"]
    );
}

#[gpui_kit::test]
fn a_failed_check_says_why_and_retry_shows_progress(cx: &mut TestAppContext) {
    let f = update_fixture(cx, oxide_core::InstallChannel::InApp, false);
    let handle = f.handle;
    // The check failed in the fixture; opening the Updates section must not check again.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("titlebar-open-settings", cx);
        window.render_frame(cx);
        window.click("settings-tab-updates", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let status = label_of(cx, handle, "updates-status").expect("the status line");
    assert!(
        status.contains("could not reach the update server"),
        "names the reason: {status}"
    );
    assert_eq!(
        label_of(cx, handle, "updates-check-now").as_deref(),
        Some("Retry")
    );
    cx.update_window(handle, |_, window, cx| {
        window.click("updates-check-now", cx)
    })
    .unwrap();
    assert_eq!(
        label_of(cx, handle, "updates-check-now").as_deref(),
        Some("Checking…"),
        "Retry shows progress"
    );
    wait_until(cx, "the retried check finishes", |cx| {
        label_of(cx, handle, "updates-check-now").as_deref() == Some("Retry")
    });
    drop(f);
}

#[gpui_kit::test]
fn a_package_install_explains_the_command_and_types_it_in_a_terminal(cx: &mut TestAppContext) {
    let f = update_fixture(cx, oxide_core::InstallChannel::Apt, true);
    let handle = f.handle;
    let shell = f.shell;
    assert_eq!(
        label_of(cx, handle, "titlebar-update").as_deref(),
        Some("Update 999.0.0")
    );
    cx.update_window(handle, |_, window, cx| window.click("titlebar-update", cx))
        .unwrap();
    cx.run_until_parked();
    let sentence = label_of(cx, handle, "updates-package-note").expect("the command is explained");
    assert!(sentence.contains("APT"), "{sentence}");
    assert_eq!(
        sentence.matches(". ").count(),
        0,
        "one sentence: {sentence}"
    );

    let tabs_before = cx.update(|cx| shell.read(cx).model().read(cx).tabs.len());
    cx.update_window(handle, |_, window, cx| {
        window.click("updates-type-command", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let model = shell.read(cx).model().read(cx);
        assert_eq!(model.tabs.len(), tabs_before + 1, "a new Terminal opens");
        assert!(!model.show_settings, "Settings close so the Terminal shows");
        let terminal = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        // Typed, not run.
        assert_eq!(
            terminal.read(cx).command_line(cx),
            "sudo apt update && sudo apt upgrade"
        );
        assert!(terminal.read(cx).has_input_focus(window, cx));
    })
    .unwrap();
}

const TWELVE_TABS: [&str; 12] = [
    "alpha_module.rs",
    "bravo_module.rs",
    "charlie_module.rs",
    "delta_module.rs",
    "echo_module.rs",
    "foxtrot_module.rs",
    "golf_module.rs",
    "hotel_module.rs",
    "india_module.rs",
    "juliet_module.rs",
    "kilo_module.rs",
    "lima_module.rs",
];

/// Opens a Code workbench on a synthetic Project with the twelve files of `TWELVE_TABS` open.
fn open_twelve_tabs(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    Entity<CodeWorkbenchView>,
    gpui_kit::VisualTestContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("tab-overflow");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    for name in TWELVE_TABS {
        std::fs::write(repo_dir.join(name), "fn main() {}\n").expect("write file");
    }
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    // Restricted mode: no trust prompt over the tabs.
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            for name in TWELVE_TABS {
                view.open_file(name.to_string(), true, win, cx);
            }
        });
    });
    settle_frames(&mut window);
    (temp, wb, window)
}

/// The tab strip measures itself after layout and re-renders when it changed, which takes a
/// few frames to settle.
fn settle_frames(window: &mut gpui_kit::VisualTestContext) {
    for _ in 0..4 {
        window.run_until_parked();
        window.update(|win, cx| win.render_frame(cx));
    }
}

fn assert_tab_fully_visible(window: &mut gpui_kit::VisualTestContext, idx: usize) {
    window.update(|win, _| {
        let strip = win.find("code-tab-strip").bounds();
        let tab = win.find(("code-tab", idx)).bounds();
        assert!(
            tab.left() >= strip.left() && tab.right() <= strip.right(),
            "tab {idx} at {:?}..{:?} is inside the strip {:?}..{:?}",
            tab.left(),
            tab.right(),
            strip.left(),
            strip.right()
        );
    });
}

#[gpui_kit::test]
fn with_twelve_open_files_the_active_tab_stays_visible_and_the_row_shows_more_tabs(
    cx: &mut TestAppContext,
) {
    let (_temp, wb, mut window) = open_twelve_tabs(cx);
    let window = &mut window;

    // The last opened file is active: the strip has scrolled to it.
    assert_tab_fully_visible(window, 11);
    window.update(|win, _| {
        let more = win.find("code-tab-overflow");
        let label = more.label().expect("the overflow button is named");
        assert!(
            label.ends_with("more tabs"),
            "the overflow button says how many tabs are out of view, got {label:?}"
        );
    });

    // Activating the first file brings it back into view.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file(TWELVE_TABS[0].to_string(), true, win, cx);
        });
    });
    settle_frames(window);
    assert_tab_fully_visible(window, 0);
}

#[gpui_kit::test]
fn a_few_open_files_show_no_overflow_button(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("few-tabs");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write file");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx)
        });
    });
    settle_frames(&mut window);
    window.update(|win, _| assert!(win.try_find("code-tab-overflow").is_none()));
}

#[gpui_kit::test]
fn every_tab_has_a_named_close_button_of_at_least_24_px(cx: &mut TestAppContext) {
    let (_temp, _wb, mut window) = open_twelve_tabs(cx);
    window.update(|win, _| {
        // An inactive tab, in view: its close button is there without hovering.
        let close = win.find_by_label("Close tab \"lima_module.rs\"");
        assert!(
            close.visible(),
            "the close button of the active tab is shown"
        );
        let inactive = win.find_by_label("Close tab \"kilo_module.rs\"");
        assert!(inactive.visible(), "an inactive tab shows its close button");
        for button in [close, inactive] {
            let size = button.bounds().size;
            assert!(
                size.width >= px(24.) && size.height >= px(24.),
                "the close button is at least 24x24, got {size:?}"
            );
        }
    });
}

fn make_tab_dirty(
    window: &mut gpui_kit::VisualTestContext,
    wb: &Entity<CodeWorkbenchView>,
    name: &str,
) {
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file(name.to_string(), true, win, cx)
        });
        let editor_state = wb.read(cx).active_editor_state().expect("editor").clone();
        editor_state.update(cx, |state, cx| {
            state.replace_all("fn changed() {}\n", win, cx);
        });
    });
    window.run_until_parked();
}

#[gpui_kit::test]
fn close_all_tabs_reports_the_unsaved_tabs_it_kept_open(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;

    let (_temp, wb, mut window) = open_twelve_tabs(cx);
    let window = &mut window;
    make_tab_dirty(window, &wb, "bravo_module.rs");
    make_tab_dirty(window, &wb, "lima_module.rs");
    settle_frames(window);

    window.update(|win, cx| win.right_click(("code-tab", 11usize), cx));
    settle_frames(window);
    window.update(|win, cx| {
        let item = win.find_by_label("Close all");
        let id = item.path().last().cloned().expect("menu item id");
        win.click(id, cx);
    });
    settle_frames(window);

    window.read_entity(&wb, |view, _| {
        assert_eq!(view.dirty_count(), 2, "the unsaved tabs stay open");
    });
    window.update(|win, cx| {
        assert_eq!(win.notifications(cx).len(), 1, "one report");
        assert_eq!(
            win.find("code-tabs-kept-open").label(),
            Some("bravo_module.rs, lima_module.rs"),
            "the report names the tabs that stayed open"
        );
    });
}

#[gpui_kit::test]
fn closing_an_unsaved_tab_asks_by_file_name_with_save_dont_save_and_cancel(
    cx: &mut TestAppContext,
) {
    let (temp, wb, mut window) = open_twelve_tabs(cx);
    let window = &mut window;
    make_tab_dirty(window, &wb, "lima_module.rs");
    settle_frames(window);

    window.update(|win, cx| {
        let close = win.find_by_label("Close tab \"lima_module.rs\"");
        let id = close.path().last().cloned().expect("close button id");
        win.click(id, cx);
    });
    settle_frames(window);

    window.update(|win, _| {
        assert!(
            win.try_find_by_label("Close \"lima_module.rs\"?").is_some(),
            "the dialog is titled with the file name"
        );
        for (id, label) in [
            ("tab-close-save", "Save"),
            ("tab-close-discard", "Don't save"),
            ("tab-close-cancel", "Cancel"),
        ] {
            assert_eq!(
                win.find(id).label(),
                Some(label),
                "the dialog offers {label}"
            );
        }
    });

    window.update(|win, cx| {
        win.click("tab-close-discard", cx);
    });
    settle_frames(window);
    window.read_entity(&wb, |view, _| {
        assert_eq!(view.dirty_count(), 0, "Don't save closes the tab");
        assert_ne!(view.active_path(), Some("lima_module.rs"));
    });
    let on_disk = std::fs::read_to_string(temp.path().join("tab-overflow/lima_module.rs"))
        .expect("read file");
    assert_eq!(
        on_disk, "fn main() {}\n",
        "Don't save leaves the file as it was"
    );
}

/// #790: the New Terminal picker opens with the selected Terminal's Project in a Current Project
/// section above Home, preselected, so New terminal then Enter opens another Terminal there.
#[gpui_kit::test]
fn new_terminal_picker_preselects_the_current_project_in_its_own_section(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let add = |name: &str| {
        let dir = temp.path().join(name);
        std::fs::create_dir_all(&dir).expect("create project dir");
        core.add_project(dir.to_str().expect("utf8 path"))
            .expect("add project")
            .id
    };
    let alpha = add("alpha");
    let beta = add("beta");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.run_until_parked();
    let model = cx.update(|cx| shell.read(cx).model().clone());
    model.update(cx, |m, cx| m.open_terminal_for_project(beta, cx));
    cx.run_until_parked();
    let tabs_before = cx.update(|cx| model.read(cx).tabs.len());

    let new_terminal_keys = if cfg!(target_os = "macos") {
        "cmd-n"
    } else {
        "ctrl-shift-n"
    };
    cx.simulate_keystrokes(handle, new_terminal_keys);
    draw_frames(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let section = window
            .try_find("picker-section-current")
            .expect("a Current Project section")
            .bounds();
        let current = window.find(("picker-row-project", beta)).bounds();
        let home = window.find("picker-row-home").bounds();
        let other = window.find(("picker-row-project", alpha)).bounds();
        assert!(section.top() < current.top(), "the section heads its row");
        assert!(
            current.top() < home.top(),
            "the current Project comes first"
        );
        assert!(
            home.top() < other.top(),
            "then Home, then the other Projects"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "enter");
    draw_frames(cx, handle);
    cx.update(|cx| {
        let model = model.read(cx);
        assert_eq!(model.tabs.len(), tabs_before + 1, "Enter opens a Terminal");
        let selected = model.selected_tab_id.expect("selected");
        let tab = model.tabs.iter().find(|t| t.id == selected).expect("tab");
        assert_eq!(tab.project_id, Some(beta), "in the current Project");
    });
}

/// #790: a New Terminal picker form shows its error under the field it concerns, saying what to
/// do, and the error goes once the user fixes the field.
#[gpui_kit::test]
fn new_terminal_picker_form_errors_sit_under_their_field_and_go_when_fixed(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, _shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.run_until_parked();
    let new_terminal_keys = if cfg!(target_os = "macos") {
        "cmd-n"
    } else {
        "ctrl-shift-n"
    };
    cx.simulate_keystrokes(handle, new_terminal_keys);
    draw_frames(cx, handle);

    for (filter, field, error) in [
        (
            "new project",
            "picker-new-project-name",
            "picker-new-project-name-error",
        ),
        ("git url", "picker-clone-url", "picker-clone-url-error"),
    ] {
        // Filter down to the action and open its form from the keyboard.
        cx.simulate_input(handle, filter);
        cx.simulate_keystrokes(handle, "enter");
        draw_frames(cx, handle);
        // Enter with the field empty.
        cx.simulate_keystrokes(handle, "enter");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let field = window.find(field).bounds();
            let error = window
                .try_find(error)
                .unwrap_or_else(|| panic!("{error} must show"))
                .bounds();
            assert!(
                error.top() >= field.bottom(),
                "{error:?} sits under the field"
            );
        })
        .expect("update window");

        cx.simulate_input(handle, "x");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find(error).is_none(),
                "{error} goes once the field is filled"
            );
        })
        .expect("update window");
        // Back to the list for the next form, with the filter cleared.
        cx.simulate_keystrokes(handle, "escape");
        cx.run_until_parked();
        for _ in 0..filter.len() {
            cx.simulate_keystrokes(handle, "backspace");
        }
        cx.run_until_parked();
    }
}
