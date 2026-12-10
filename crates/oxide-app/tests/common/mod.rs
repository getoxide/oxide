//! The window shared by the GitHub integration tests: the Issues and pull requests panel open on a
//! Project whose `gh` is the fake, at 1280×800.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test support: each test binary uses part of it, and a failed unwrap is a test failure"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, TestAppContext, WindowBounds, WindowOptions, px, size,
};
use oxide_app_lib::init_app;
use oxide_app_lib::storage::UiStorage;
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_core::Core;

/// A window with the Issues and pull requests panel open on a Project whose `gh` is the fake.
pub struct Fixture {
    _temp: tempfile::TempDir,
    pub bin: PathBuf,
    pub handle: AnyWindowHandle,
    pub shell: gpui_kit::Entity<WorkspaceShell>,
}

impl Fixture {
    /// Every `gh` invocation so far, oldest first.
    pub fn gh_calls(&self) -> Vec<Vec<String>> {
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

    pub fn calls_starting(&self, prefix: &[&str]) -> Vec<Vec<String>> {
        self.gh_calls()
            .into_iter()
            .filter(|c| c.len() >= prefix.len() && c[..prefix.len()] == *prefix)
            .collect()
    }

    pub fn update<R>(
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

pub fn pr_json(number: u32, title: &str, head: &str, merge_state: &str) -> serde_json::Value {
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

pub fn open_panel(cx: &mut TestAppContext, state: &serde_json::Value) -> Fixture {
    open_panel_sized(cx, state, 1280.0, 800.0)
}

/// [`open_panel`] in a window of `width`×`height`.
pub fn open_panel_sized(
    cx: &mut TestAppContext,
    state: &serde_json::Value,
    width: f32,
    height: f32,
) -> Fixture {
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

    // A temp user home, so project discovery never reads the real one.
    let user_home = temp.path().join("home");
    std::fs::create_dir_all(&user_home).unwrap();
    let core = Arc::new(
        Core::open_with_user_home(temp.path().join("oxide"), &user_home).expect("open core"),
    );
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
                    size(px(width), px(height)),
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
        shell,
    }
}

pub fn prs_state(prs: &[serde_json::Value]) -> serde_json::Value {
    let by_head: serde_json::Map<String, serde_json::Value> = prs
        .iter()
        .map(|p| (p["headRefName"].as_str().unwrap().to_string(), p.clone()))
        .collect();
    serde_json::json!({"auth": "ok", "default_branch": "main", "prs": by_head, "issues": []})
}

/// Opens the pull request detail of `number` from the Pull requests tab.
pub fn open_pr(f: &Fixture, cx: &mut TestAppContext, number: u32) {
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

/// An open issue as `gh issue view` returns it.
pub fn issue_json(number: u32, title: &str) -> serde_json::Value {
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

pub fn issues_state(issues: &[serde_json::Value]) -> serde_json::Value {
    serde_json::json!({"auth": "ok", "default_branch": "main", "prs": {}, "issues": issues})
}

/// Opens the issue detail of `number` from the Issues tab.
pub fn open_issue(f: &Fixture, cx: &mut TestAppContext, number: u32) {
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

pub fn painted_text(window: &gpui_kit::Window) -> String {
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

/// Lets timers that run for a second (notifications, debounces) fire.
pub fn settle(cx: &mut TestAppContext) {
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
}
