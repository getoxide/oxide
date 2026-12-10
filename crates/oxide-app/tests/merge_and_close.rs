//! Merging and closing issues and pull requests from their detail, against the fake `gh`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, TestAppContext, WindowBounds, WindowOptions, px, size,
};
use oxide_app_lib::init_app;
use oxide_app_lib::storage::UiStorage;
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_core::Core;

/// A window with the Issues and pull requests panel open on a Project whose `gh` is the fake.
struct Fixture {
    _temp: tempfile::TempDir,
    bin: PathBuf,
    handle: AnyWindowHandle,
}

impl Fixture {
    /// Every `gh` invocation so far, oldest first.
    fn gh_calls(&self) -> Vec<Vec<String>> {
        let mut files: Vec<_> = std::fs::read_dir(self.bin.join("calls"))
            .map(|dir| dir.map(|e| e.unwrap().path()).collect())
            .unwrap_or_default();
        files.sort();
        files
            .iter()
            .map(|file| {
                let v: serde_json::Value =
                    serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
                v["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|a| a.as_str().unwrap().to_string())
                    .collect()
            })
            .collect()
    }

    fn calls_starting(&self, prefix: &[&str]) -> Vec<Vec<String>> {
        self.gh_calls()
            .into_iter()
            .filter(|c| c.len() >= prefix.len() && c[..prefix.len()] == *prefix)
            .collect()
    }

    fn update<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App) -> R,
    ) -> R {
        cx.update_window(self.handle, |_, window, cx| {
            window.render_frame(cx);
            let out = f(window, cx);
            window.render_frame(cx);
            out
        })
        .unwrap()
    }
}

fn pr_json(number: u32, title: &str, head: &str, merge_state: &str) -> serde_json::Value {
    serde_json::json!({
        "number": number,
        "title": title,
        "body": "Body.",
        "url": format!("https://github.com/fake/repo/pull/{number}"),
        "state": "OPEN",
        "isDraft": false,
        "baseRefName": "main",
        "headRefName": head,
        "headRefOid": "1111111",
        "author": {"login": "me"},
        "createdAt": "2026-01-01T00:00:00Z",
        "additions": 1,
        "deletions": 1,
        "changedFiles": 1,
        "mergeStateStatus": merge_state,
        "reviewDecision": null,
        "statusCheckRollup": [],
        "reviews": [],
        "reviewRequests": [],
        "assignees": [],
        "labels": [],
        "comments": [],
    })
}

fn issue_json(number: u32, title: &str) -> serde_json::Value {
    serde_json::json!({
        "number": number,
        "title": title,
        "body": "Body.",
        "state": "OPEN",
        "stateReason": "",
        "author": {"login": "me"},
        "url": format!("https://github.com/fake/repo/issues/{number}"),
        "createdAt": "2026-01-01T00:00:00Z",
        "comments": [],
        "assignees": [],
        "labels": [],
    })
}

fn issues_state(issues: &[serde_json::Value]) -> serde_json::Value {
    serde_json::json!({"auth": "ok", "default_branch": "main", "prs": {}, "issues": issues})
}

/// Opens the issue detail of `number` from the Issues tab.
fn open_issue(f: &Fixture, cx: &mut TestAppContext, number: u32) {
    f.update(cx, |window, cx| {
        window.click(format!("issue-row-{number}"), cx)
    });
    cx.run_until_parked();
    f.update(cx, |window, _| {
        assert!(
            window.try_find("issue-detail-loaded").is_some(),
            "detail loads"
        );
    });
}

fn open_panel(cx: &mut TestAppContext, state: &serde_json::Value) -> Fixture {
    use std::future::Future as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let bin = temp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide-core/fixtures/gh");
    for name in ["gh", "gh.py", "gh.cmd"] {
        std::fs::copy(fixtures.join(name), bin.join(name)).unwrap();
    }
    std::fs::write(bin.join("state.json"), state.to_string()).unwrap();

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    core.set_gh_search_path(Some(vec![bin.clone()]));
    let project = core
        .add_project(repo_dir.to_str().unwrap())
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));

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
        std::task::Poll::Ready(res) => res.expect("open window"),
        std::task::Poll::Pending => panic!("open_window task did not finish"),
    };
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
    Fixture {
        _temp: temp,
        bin,
        handle,
    }
}

fn prs_state(prs: &[serde_json::Value]) -> serde_json::Value {
    let by_head: serde_json::Map<String, serde_json::Value> = prs
        .iter()
        .map(|p| (p["headRefName"].as_str().unwrap().to_string(), p.clone()))
        .collect();
    serde_json::json!({"auth": "ok", "default_branch": "main", "prs": by_head, "issues": []})
}

/// Opens the pull request detail of `number` from the Pull requests tab.
fn open_pr(f: &Fixture, cx: &mut TestAppContext, number: u32) {
    f.update(cx, |window, cx| window.click("dock-tab-prs", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| {
        window.click(format!("pr-row-{number}"), cx)
    });
    cx.run_until_parked();
    f.update(cx, |window, _| {
        assert!(
            window.try_find("pr-detail-loaded").is_some(),
            "detail loads"
        );
    });
}

fn painted_text(window: &gpui_kit::Window) -> String {
    window
        .elements()
        .iter()
        .flat_map(|e| {
            [
                e.label().map(str::to_string),
                e.description().map(str::to_string),
            ]
        })
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
}

/// Moves focus with `key` (Tab or Shift-Tab) until the element `id` has keyboard focus.
fn tab_to(f: &Fixture, cx: &mut TestAppContext, key: &str, id: &'static str) {
    for _ in 0..60 {
        let focused = f.update(cx, |window, _| {
            window.try_find(id).and_then(|e| e.focused()) == Some(true)
        });
        if focused {
            return;
        }
        f.update(cx, |window, cx| window.press(key, cx));
        cx.run_until_parked();
    }
    panic!("{key} never reached {id}");
}

#[gpui_kit::test]
fn merge_button_and_method_menu_work_from_the_keyboard(cx: &mut TestAppContext) {
    let f = open_panel(
        cx,
        &prs_state(&[pr_json(5, "Add the parser", "feat/parser", "CLEAN")]),
    );
    open_pr(&f, cx, 5);
    let before = f.update(cx, |window, _| {
        window
            .find("pr-merge-split-main")
            .label()
            .unwrap()
            .to_string()
    });

    // The Terminal composer keeps Tab for the shell, so the panel after it is reached
    // backwards from the titlebar.
    f.update(cx, |window, cx| window.press("tab", cx));
    tab_to(&f, cx, "shift-tab", "pr-merge-split-main");
    f.update(cx, |window, cx| window.press("tab", cx));
    cx.run_until_parked();
    f.update(cx, |window, _| {
        assert_eq!(
            window.find("pr-merge-split-toggle").focused(),
            Some(true),
            "Tab moves from the merge button to its method menu"
        );
    });

    f.update(cx, |window, cx| window.press("enter", cx));
    cx.run_until_parked();
    f.update(cx, |window, _| {
        assert!(
            window.try_find("pr-method-opt-0").is_some(),
            "Enter opens the method menu"
        );
    });
    // The first method is the current one; ↓ moves past it to the next, Enter picks that.
    for key in ["down", "down", "enter"] {
        f.update(cx, |window, cx| window.press(key, cx));
        cx.run_until_parked();
    }
    let after = f.update(cx, |window, _| {
        assert!(
            window.try_find("pr-method-opt-0").is_none(),
            "choosing closes the menu"
        );
        window
            .find("pr-merge-split-main")
            .label()
            .unwrap()
            .to_string()
    });
    assert_ne!(after, before, "↓ and Enter choose another merge method");

    f.update(cx, |window, cx| window.press("shift-tab", cx));
    cx.run_until_parked();
    f.update(cx, |window, _| {
        assert_eq!(window.find("pr-merge-split-main").focused(), Some(true));
    });
    f.update(cx, |window, cx| window.press("space", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| {
        assert!(
            window.has_active_dialog(cx),
            "Space on Merge opens the confirmation"
        );
    });
    assert!(f.calls_starting(&["pr", "merge"]).is_empty());
}

#[gpui_kit::test]
fn a_disabled_merge_explains_why_on_hover_and_next_to_it(cx: &mut TestAppContext) {
    let f = open_panel(
        cx,
        &prs_state(&[pr_json(5, "Add the parser", "feat/parser", "DIRTY")]),
    );
    open_pr(&f, cx, 5);
    f.update(cx, |window, _| {
        let main = window.find("pr-merge-split-main");
        let reason = "This branch has conflicts with main. Resolve them to merge.";
        assert_eq!(
            main.description(),
            Some(reason),
            "the hover tooltip says why"
        );
        let note = window.find("pr-merge-disabled-reason");
        assert!(note.visible(), "the reason is written next to the button");
        assert!(
            note.bounds().top() >= main.bounds().bottom() - px(1.),
            "the reason sits under the merge button"
        );
    });
    f.update(cx, |window, cx| window.click("pr-merge-split-main", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| {
        assert!(!window.has_active_dialog(cx), "Merge is disabled")
    });
}

/// Lets entrance and exit animations finish.
fn settle(cx: &mut TestAppContext) {
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
}

fn notification_count(f: &Fixture, cx: &mut TestAppContext) -> usize {
    f.update(cx, |window, cx| window.notifications(cx).len())
}

#[gpui_kit::test]
fn closing_a_pull_request_runs_at_once_and_offers_reopen(cx: &mut TestAppContext) {
    let f = open_panel(
        cx,
        &prs_state(&[pr_json(5, "Add the parser", "feat/parser", "CLEAN")]),
    );
    open_pr(&f, cx, 5);
    f.update(cx, |window, _| {
        assert!(
            window.try_find("pr-close-btn").is_none(),
            "Close is not by Merge"
        );
    });

    // Close lives in the "⋯" menu and runs without a confirmation.
    f.update(cx, |window, cx| window.click("pr-detail-more", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| window.click("pr-detail-close", cx));
    cx.run_until_parked();
    assert_eq!(f.calls_starting(&["pr", "close", "5"]).len(), 1);
    assert_eq!(
        notification_count(&f, cx),
        1,
        "closing shows a notification"
    );

    // The closed detail stays open and offers Reopen.
    f.update(cx, |window, cx| window.click("pr-reopen-btn", cx));
    cx.run_until_parked();
    assert_eq!(f.calls_starting(&["pr", "reopen", "5"]).len(), 1);
    f.update(cx, |window, _| {
        assert!(
            window.try_find("pr-merge-split-main").is_some(),
            "reopened: Merge is back"
        );
    });
    settle(cx);
    assert_eq!(
        notification_count(&f, cx),
        0,
        "reopening clears the stale notification"
    );

    // The notification's Reopen undoes a close too.
    f.update(cx, |window, cx| window.click("pr-detail-more", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| window.click("pr-detail-close", cx));
    cx.run_until_parked();
    assert_eq!(f.calls_starting(&["pr", "close", "5"]).len(), 2);
    settle(cx);
    f.update(cx, |window, cx| {
        window.click("pr-closed-notification-reopen", cx)
    });
    cx.run_until_parked();
    assert_eq!(f.calls_starting(&["pr", "reopen", "5"]).len(), 2);
}

#[gpui_kit::test]
fn merge_asks_for_confirmation_and_merges_only_after_merge_is_pressed(cx: &mut TestAppContext) {
    let f = open_panel(
        cx,
        &prs_state(&[pr_json(5, "Add the parser", "feat/parser", "CLEAN")]),
    );
    open_pr(&f, cx, 5);

    f.update(cx, |window, cx| window.click("pr-merge-split-main", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| {
        assert!(window.has_active_dialog(cx), "Merge opens a confirmation");
        let text = painted_text(window);
        assert!(
            text.contains("#5"),
            "the dialog names the pull request: {text}"
        );
        assert!(
            text.contains("main"),
            "the dialog names the target branch: {text}"
        );
    });
    assert!(
        f.calls_starting(&["pr", "merge"]).is_empty(),
        "nothing merges before Merge"
    );

    f.update(cx, |window, cx| window.click("cancel", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| assert!(!window.has_active_dialog(cx)));
    assert!(
        f.calls_starting(&["pr", "merge"]).is_empty(),
        "Cancel does not merge"
    );

    f.update(cx, |window, cx| window.click("pr-merge-split-main", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| window.click("ok", cx));
    cx.run_until_parked();
    let merges = f.calls_starting(&["pr", "merge", "5"]);
    assert_eq!(merges.len(), 1, "Merge merges once: {merges:?}");
}

#[gpui_kit::test]
fn closing_an_issue_runs_at_once_and_offers_reopen(cx: &mut TestAppContext) {
    let f = open_panel(cx, &issues_state(&[issue_json(1, "Parser drops comments")]));
    open_issue(&f, cx, 1);
    f.update(cx, |window, _| {
        assert_eq!(
            window.find("issue-close-split-main").label(),
            Some("Close issue")
        );
    });

    f.update(cx, |window, cx| window.click("issue-close-split-main", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| {
        assert!(!window.has_active_dialog(cx), "no confirmation")
    });
    assert_eq!(
        f.calls_starting(&["issue", "close", "1"]),
        [["issue", "close", "1", "--reason", "completed"]]
    );
    assert_eq!(
        notification_count(&f, cx),
        1,
        "closing shows a notification"
    );
    f.update(cx, |window, _| {
        assert!(
            window.try_find("issue-reopen-btn").is_some(),
            "the closed detail offers Reopen"
        );
    });

    settle(cx);
    f.update(cx, |window, cx| {
        window.click("issue-closed-notification-reopen", cx)
    });
    cx.run_until_parked();
    assert_eq!(f.calls_starting(&["issue", "reopen", "1"]).len(), 1);
    f.update(cx, |window, _| {
        assert!(
            window.try_find("issue-close-split-main").is_some(),
            "reopened"
        );
    });
}

#[gpui_kit::test]
fn a_close_reason_applies_only_to_the_issue_it_was_chosen_for(cx: &mut TestAppContext) {
    let f = open_panel(
        cx,
        &issues_state(&[
            issue_json(1, "Parser drops comments"),
            issue_json(2, "Lexer is slow"),
        ]),
    );
    open_issue(&f, cx, 1);
    f.update(cx, |window, cx| {
        window.click("issue-close-split-toggle", cx)
    });
    cx.run_until_parked();
    f.update(cx, |window, cx| window.click("issue-close-not-planned", cx));
    cx.run_until_parked();
    assert_eq!(
        f.calls_starting(&["issue", "close", "1"]),
        [["issue", "close", "1", "--reason", "not planned"]]
    );

    f.update(cx, |window, cx| window.click("issue-detail-back", cx));
    cx.run_until_parked();
    open_issue(&f, cx, 2);
    f.update(cx, |window, _| {
        assert_eq!(
            window.find("issue-close-split-main").label(),
            Some("Close issue"),
            "the next issue's close button is back to completed"
        );
    });
    f.update(cx, |window, cx| window.click("issue-close-split-main", cx));
    cx.run_until_parked();
    assert_eq!(
        f.calls_starting(&["issue", "close", "2"]),
        [["issue", "close", "2", "--reason", "completed"]]
    );
}
