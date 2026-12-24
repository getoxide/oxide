//! The new issue and new pull request forms, used the way a person does: through their Surface,
//! against the fake `gh` and a real Git repository.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, Pixels, Render, TestAppContext, Window,
    WindowBounds, WindowOptions, px, size,
};
use oxide_core::{Core, LockExt as _, System};
use oxide_github_ui::issues::surface::IssuesSurface;
use oxide_github_ui::pull_requests::surface::PullRequestsSurface;
use oxide_ui::storage::UiStorage;
use serde_json::{Value, json};

const MOD: &str = if cfg!(target_os = "macos") {
    "cmd"
} else {
    "ctrl"
};

const BUG_FORM: &str = "name: Bug report
description: Something is broken
title: \"[Bug] \"
labels: [bug]
body:
  - type: markdown
    attributes:
      value: Thanks for the report.
  - type: input
    id: version
    attributes:
      label: Version
    validations:
      required: true
  - type: dropdown
    id: system
    attributes:
      label: System
      options: [macOS, Linux, Windows]
    validations:
      required: true
  - type: checkboxes
    id: checks
    attributes:
      label: Before you send
      options:
        - label: I searched
          required: true
";

const FEATURE: &str = "---
name: Feature
about: An idea
---
Describe the idea.
";

const CONTACT: &str = "blank_issues_enabled: true
contact_links:
  - name: Chat
    url: https://github.com/fake/repo/discussions
    about: Ask a question
";

#[derive(Default)]
struct RecordingSystem {
    opened: Mutex<Vec<String>>,
}

impl System for RecordingSystem {
    fn open_url(&self, url: &str) {
        self.opened.lock_recover().push(url.to_string());
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    project: u32,
    gh_dir: PathBuf,
    system: Arc<RecordingSystem>,
}

fn git(dir: &Path, args: &[&str]) {
    let out = oxide_core_git(dir, args);
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[allow(
    clippy::disallowed_methods,
    reason = "the fixture sets up its own repository, outside the app"
)]
fn oxide_core_git(dir: &Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new("git")
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git")
}

impl Fixture {
    /// A repository on `feature`, one commit beyond `main`, with this state on GitHub.
    fn new(cx: &mut TestAppContext, github: Value) -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path();
        git(root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
        git(root, &["init", "-q", "-b", "main", "work"]);
        let work = root.join("work");
        git(&work, &["remote", "add", "origin", "../remote.git"]);
        git(&work, &["commit", "-qm", "Seed", "--allow-empty"]);
        git(&work, &["push", "-q", "-u", "origin", "main"]);
        git(&work, &["checkout", "-q", "-b", "feature"]);
        git(&work, &["commit", "-qm", "Add the thing", "--allow-empty"]);

        let gh_dir = root.join("bin");
        std::fs::create_dir_all(&gh_dir).expect("bin dir");
        let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide-core/fixtures/gh");
        for name in ["gh", "gh.py", "gh.cmd"] {
            std::fs::copy(scripts.join(name), gh_dir.join(name)).expect("copy the fake gh");
        }

        let core = Arc::new(Core::open(root.join("home")).expect("open core"));
        core.set_gh_search_path(Some(vec![gh_dir.clone()]));
        let system = Arc::new(RecordingSystem::default());
        core.set_system(system.clone());
        let project = core
            .add_project(work.to_str().expect("utf8 path"))
            .expect("add project")
            .id;
        cx.update(|cx| {
            oxide_ui::init(&core, UiStorage::in_memory(), |_| false, cx);
            oxide_github_ui::init(cx);
        });
        let fixture = Self {
            _temp: temp,
            project,
            gh_dir,
            system,
        };
        let mut state = json!({
            "auth": "ok",
            "next_number": 7,
            "prs": {},
            "branches": ["main", "release"],
            "repo": {
                "assignableUsers": [{"login": "me"}, {"login": "octocat"}],
                "labels": [{"name": "bug", "color": "d73a4a"}, {"name": "ux", "color": "0e8a16"}],
            },
        });
        merge(&mut state, github);
        fixture.write(&state);
        fixture
    }

    /// Runs Git in the Project's repository, as the user would in its Terminal.
    fn git(&self, args: &[&str]) {
        git(&self._temp.path().join("work"), args);
    }

    fn write(&self, state: &Value) {
        std::fs::write(self.gh_dir.join("state.json"), state.to_string()).expect("write state");
    }

    fn github(&self) -> Value {
        let text = std::fs::read_to_string(self.gh_dir.join("state.json")).expect("read state");
        serde_json::from_str(&text).expect("state")
    }

    fn change(&self, github: Value) {
        let mut state = self.github();
        merge(&mut state, github);
        self.write(&state);
    }

    fn issues(&self) -> Vec<Value> {
        self.github()["issues"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }
}

fn merge(state: &mut Value, more: Value) {
    let (Some(state), Value::Object(more)) = (state.as_object_mut(), more) else {
        panic!("the state is an object");
    };
    state.extend(more);
}

/// A Surface alone in a window.
struct Ui<V: 'static> {
    window: AnyWindowHandle,
    surface: Entity<V>,
}

impl<V: Render + 'static> Ui<V> {
    fn open(
        cx: &mut TestAppContext,
        (width, height): (f32, f32),
        build: impl FnOnce(&mut Window, &mut gpui_kit::Context<V>) -> V + 'static,
    ) -> Self {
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
                |window, cx| cx.new(|cx| build(window, cx)),
            )
        });
        cx.run_until_parked();
        let mut task = std::pin::pin!(task);
        let (window, surface) = match task
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        {
            std::task::Poll::Ready(opened) => opened.expect("open test window"),
            std::task::Poll::Pending => panic!("open_window task did not finish"),
        };
        Self { window, surface }
    }

    /// Runs `act`, lets everything it started finish and draws the result.
    fn act(&self, cx: &mut TestAppContext, act: impl FnOnce(&mut Window, &mut gpui_kit::App)) {
        cx.update_window(self.window, |_, window, cx| act(window, cx))
            .expect("window");
        self.settle(cx);
    }

    fn settle(&self, cx: &mut TestAppContext) {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
                .expect("window");
        }
        cx.run_until_parked();
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        for key in keys.split(' ') {
            let key = key.replace("mod", MOD);
            self.act(cx, |window, cx| window.press(&key, cx));
        }
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        self.act(cx, |window, cx| window.input(text, cx));
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.act(cx, |window, cx| window.click(id, cx));
    }

    /// Two fingers moving right on a trackpad.
    fn swipe_back(&self, cx: &mut TestAppContext) {
        use gpui_kit::{PlatformInput, ScrollDelta, ScrollEvent, TouchPhase, point};
        for (touch_phase, dx) in [
            (TouchPhase::Started, 24.),
            (TouchPhase::Moved, 90.),
            (TouchPhase::Ended, 0.),
        ] {
            let position = point(px(DOCK.0 / 2.), px(DOCK.1 / 2.));
            self.act(cx, |window, cx| {
                window.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position,
                        delta: ScrollDelta::Pixels(point(px(dx), px(0.))),
                        touch_phase,
                        ..Default::default()
                    }),
                    cx,
                );
            });
        }
    }

    fn shows(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        cx.update_window(self.window, |_, window, _| window.try_find(id).is_some())
            .expect("window")
    }

    fn focused(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        cx.update_window(self.window, |_, window, _| {
            window.try_find(id).and_then(|found| found.focused()) == Some(true)
        })
        .expect("window")
    }

    fn tab_to(&self, cx: &mut TestAppContext, id: &'static str) {
        for _ in 0..60 {
            if self.focused(cx, id) {
                return;
            }
            self.press(cx, "tab");
        }
        panic!("Tab never reaches {id}");
    }

    fn bounds(&self, cx: &mut TestAppContext, id: &'static str) -> Bounds<Pixels> {
        cx.update_window(self.window, |_, window, _| window.find(id).bounds())
            .expect("window")
    }
}

const DOCK: (f32, f32) = (480., 720.);

fn issues(fixture: &Fixture, cx: &mut TestAppContext, size: (f32, f32)) -> Ui<IssuesSurface> {
    let ui = Ui::open(cx, size, IssuesSurface::new);
    let project = fixture.project;
    ui.surface.update(cx, |s, cx| {
        s.set_github_context(
            Some(1),
            &oxide_github_ui::GithubContext::Project(project),
            cx,
        )
    });
    ui.settle(cx);
    new_issue(&ui, cx);
    ui
}

fn new_issue(ui: &Ui<IssuesSurface>, cx: &mut TestAppContext) {
    let surface = ui.surface.clone();
    ui.act(cx, |window, cx| {
        surface.update(cx, |s, cx| s.start_create(window, cx));
    });
}

fn issue_title_focused(ui: &Ui<IssuesSurface>, cx: &mut TestAppContext) -> bool {
    let surface = ui.surface.clone();
    cx.update_window(ui.window, |_, window, cx| {
        surface.read(cx).is_create_title_focused(window, cx)
    })
    .expect("window")
}

fn issue_title(ui: &Ui<IssuesSurface>, cx: &mut TestAppContext) -> String {
    ui.surface.read_with(cx, |s, cx| s.create_title(cx))
}

fn pull_requests(
    fixture: &Fixture,
    cx: &mut TestAppContext,
    size: (f32, f32),
) -> Ui<PullRequestsSurface> {
    let ui = Ui::open(cx, size, PullRequestsSurface::new);
    let project = fixture.project;
    ui.surface.update(cx, |s, cx| {
        s.set_github_context(
            Some(1),
            &oxide_github_ui::GithubContext::Project(project),
            cx,
        )
    });
    ui.settle(cx);
    new_pull_request(&ui, cx);
    ui
}

fn new_pull_request(ui: &Ui<PullRequestsSurface>, cx: &mut TestAppContext) {
    let surface = ui.surface.clone();
    ui.act(cx, |window, cx| {
        surface.update(cx, |s, cx| s.start_create(window, cx));
    });
}

fn pull_request_title(ui: &Ui<PullRequestsSurface>, cx: &mut TestAppContext) -> String {
    ui.surface.read_with(cx, |s, cx| s.create_title(cx))
}

fn templates() -> Value {
    json!({"issue_templates": {
        "bug.yml": BUG_FORM,
        "feature.md": FEATURE,
        "config.yml": CONTACT,
    }})
}

#[gpui_kit::test]
fn a_blank_issue_survives_leaving_and_is_created_from_the_keyboard(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, json!({}));
    let ui = issues(&fixture, cx, DOCK);
    assert!(issue_title_focused(&ui, cx), "nothing to choose from");
    ui.type_text(cx, "Typed");

    ui.press(cx, "escape");
    assert!(ui.focused(cx, "issues-surface"));
    assert!(!ui.shows(cx, "issue-create-submit"));
    new_issue(&ui, cx);
    assert_eq!(issue_title(&ui, cx), "Typed");
    assert!(issue_title_focused(&ui, cx));

    ui.click(cx, "issue-create-back");
    new_issue(&ui, cx);
    ui.surface.update(cx, |s, cx| s.reset_to_list(cx));
    ui.settle(cx);
    new_issue(&ui, cx);
    assert_eq!(issue_title(&ui, cx), "Typed");

    ui.press(cx, "mod-enter");
    let created = fixture.issues();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0]["title"], "Typed");
    assert_eq!(
        ui.surface.read_with(cx, |s, _| s.active_detail_number()),
        Some(7)
    );
    assert!(ui.focused(cx, "issues-surface"));

    new_issue(&ui, cx);
    assert_eq!(issue_title(&ui, cx), "", "a sent form is done with");
}

#[gpui_kit::test]
fn a_back_swipe_keeps_both_forms(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, json!({}));
    let ui = issues(&fixture, cx, DOCK);
    ui.type_text(cx, "Typed");
    ui.swipe_back(cx);
    assert!(!ui.shows(cx, "issue-create-submit"));
    new_issue(&ui, cx);
    assert_eq!(issue_title(&ui, cx), "Typed");

    let ui = pull_requests(&fixture, cx, DOCK);
    ui.type_text(cx, " and more");
    ui.swipe_back(cx);
    assert!(!ui.shows(cx, "pr-create-base"));
    new_pull_request(&ui, cx);
    assert_eq!(pull_request_title(&ui, cx), "Add the thing and more");
}

#[gpui_kit::test]
fn a_missing_title_is_said_under_it_until_there_is_one(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, json!({}));
    let ui = issues(&fixture, cx, DOCK);
    assert!(!ui.shows(cx, "issue-create-title-error"));

    ui.click(cx, "issue-create-submit");
    assert!(ui.shows(cx, "issue-create-title-error"));
    assert!(issue_title_focused(&ui, cx));
    assert!(fixture.issues().is_empty());

    ui.type_text(cx, "A title");
    assert!(!ui.shows(cx, "issue-create-title-error"));
}

#[gpui_kit::test]
fn the_chooser_reaches_every_row_by_keyboard(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, templates());
    let ui = issues(&fixture, cx, DOCK);
    assert!(ui.focused(cx, "issue-tpl-0"));
    ui.press(cx, "down");
    assert!(ui.focused(cx, "issue-tpl-1"));
    ui.press(cx, "down");
    assert!(ui.focused(cx, "issue-tpl-blank"));
    ui.press(cx, "tab");
    assert!(ui.focused(cx, "issue-contact-0"));
    ui.press(cx, "enter");
    assert_eq!(
        *fixture.system.opened.lock_recover(),
        ["https://github.com/fake/repo/discussions"]
    );
}

#[gpui_kit::test]
fn the_questions_of_a_template_are_required_one_by_one(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, templates());
    let ui = issues(&fixture, cx, (480., 420.));
    ui.press(cx, "enter");
    assert_eq!(issue_title(&ui, cx), "[Bug] ");
    ui.type_text(cx, "It breaks");

    ui.press(cx, "mod-enter");
    assert!(ui.shows(cx, "issue-form-error-1"));
    ui.type_text(cx, "1.2.3");
    assert!(
        !ui.shows(cx, "issue-form-error-1"),
        "the version was focused"
    );

    ui.press(cx, "mod-enter");
    assert!(ui.shows(cx, "issue-form-error-2"));
    ui.press(cx, "enter down enter");
    assert!(
        !ui.shows(cx, "issue-form-error-2"),
        "the system was focused"
    );

    ui.press(cx, "mod-enter");
    assert!(ui.shows(cx, "issue-form-error-3"));
    let message = ui.bounds(cx, "issue-form-error-3");
    let footer = ui.bounds(cx, "issue-create-footer");
    assert!(message.bottom() <= footer.top(), "the message is in view");
    ui.press(cx, "space");
    assert!(
        !ui.shows(cx, "issue-form-error-3"),
        "the first box was focused"
    );
    assert!(fixture.issues().is_empty());

    ui.press(cx, "mod-enter");
    let created = fixture.issues();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0]["title"], "[Bug] It breaks");
    assert_eq!(created[0]["labels"][0]["name"], "bug");
    let body = created[0]["body"].as_str().expect("body");
    assert!(
        body.contains("1.2.3") && body.contains("- [x] I searched"),
        "{body}"
    );
    let systems = ["macOS", "Linux", "Windows"];
    assert_eq!(
        systems.iter().filter(|name| body.contains(*name)).count(),
        1,
        "a single choice has one answer: {body}"
    );
}

#[gpui_kit::test]
fn changing_the_template_asks_before_replacing_what_was_typed(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, templates());
    let ui = issues(&fixture, cx, DOCK);
    ui.press(cx, "enter");
    ui.type_text(cx, "Mine");

    ui.click(cx, "issue-create-change-template");
    assert!(ui.focused(cx, "issue-tpl-0"));
    ui.press(cx, "escape");
    assert_eq!(issue_title(&ui, cx), "[Bug] Mine", "Escape keeps the form");
    assert!(issue_title_focused(&ui, cx));

    ui.click(cx, "issue-create-change-template");
    ui.click(cx, "issue-tpl-1");
    ui.press(cx, "escape");
    assert_eq!(
        issue_title(&ui, cx),
        "[Bug] Mine",
        "the dialog was dismissed"
    );
    ui.click(cx, "issue-tpl-1");
    ui.press(cx, "tab enter");
    assert_eq!(issue_title(&ui, cx), "", "the other template has no title");

    ui.click(cx, "issue-create-change-template");
    ui.click(cx, "issue-tpl-0");
    assert_eq!(issue_title(&ui, cx), "[Bug] ", "nothing was typed to lose");
}

#[gpui_kit::test]
fn templates_that_cannot_be_read_can_be_asked_again(cx: &mut TestAppContext) {
    let fixture = Fixture::new(
        cx,
        json!({"templates_error": "error connecting to github.com"}),
    );
    let ui = issues(&fixture, cx, DOCK);
    assert!(issue_title_focused(&ui, cx));
    assert!(ui.shows(cx, "issue-create-templates-notice"));

    fixture.change(json!({"templates_error": null}));
    fixture.change(templates());
    ui.click(cx, "issue-create-templates-retry");
    assert!(ui.focused(cx, "issue-tpl-0"));
}

#[gpui_kit::test]
fn a_refused_issue_keeps_its_text_and_undo(cx: &mut TestAppContext) {
    let fixture = Fixture::new(
        cx,
        json!({"issue_create_error": "GraphQL: was submitted too quickly"}),
    );
    let ui = issues(&fixture, cx, (480., 420.));
    ui.type_text(cx, "First");
    ui.press(cx, "mod-enter");
    assert!(ui.shows(cx, "issue-create-error"));
    assert_eq!(issue_title(&ui, cx), "First");

    ui.press(cx, "mod-z");
    assert_ne!(issue_title(&ui, cx), "First", "undo still works");
    ui.press(cx, "escape");
    new_issue(&ui, cx);
    ui.type_text(cx, "Again");

    fixture.change(json!({"issue_create_error": null}));
    ui.press(cx, "mod-enter");
    assert_eq!(fixture.issues().len(), 1);
}

#[gpui_kit::test]
fn discard_asks_only_when_something_would_be_lost(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, json!({}));
    let ui = issues(&fixture, cx, DOCK);
    ui.click(cx, "issue-create-discard");
    assert!(!ui.shows(cx, "issue-create-submit"));
    assert!(ui.focused(cx, "issues-surface"));

    new_issue(&ui, cx);
    ui.type_text(cx, "Precious");
    ui.click(cx, "issue-create-discard");
    ui.press(cx, "escape");
    assert_eq!(issue_title(&ui, cx), "Precious");
    ui.click(cx, "issue-create-discard");
    ui.press(cx, "tab enter");
    assert!(!ui.shows(cx, "issue-create-submit"));
    assert!(ui.focused(cx, "issues-surface"));

    new_issue(&ui, cx);
    assert_eq!(issue_title(&ui, cx), "");
}

#[gpui_kit::test]
fn an_open_picker_closes_before_the_form(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, json!({}));
    let ui = issues(&fixture, cx, DOCK);
    ui.type_text(cx, "With people");
    ui.tab_to(cx, "issue-create-assignees-edit");
    ui.press(cx, "enter");
    assert!(ui.shows(cx, "issue-create-assignees-opt-0"));
    ui.press(cx, "escape");
    assert!(!ui.shows(cx, "issue-create-assignees-opt-0"));
    assert!(ui.shows(cx, "issue-create-submit"), "the form stays");
    ui.press(cx, "escape");
    assert!(!ui.shows(cx, "issue-create-submit"));

    new_issue(&ui, cx);
    ui.tab_to(cx, "issue-create-assign-self");
    ui.press(cx, "enter mod-enter");
    assert_eq!(fixture.issues()[0]["assignees"][0]["login"], "me");
}

#[gpui_kit::test]
fn the_create_button_shows_in_a_short_or_narrow_dock(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, templates());
    for (width, height) in [(480., 420.), (280., 420.)] {
        let ui = issues(&fixture, cx, (width, height));
        ui.press(cx, "enter");
        ui.type_text(cx, &"A long title that has to be read in full. ".repeat(4));
        for id in ["issue-create-discard", "issue-create-submit"] {
            let bounds = ui.bounds(cx, id);
            assert!(
                bounds.bottom() <= px(height),
                "{id} at {width}x{height}: {bounds:?}"
            );
            assert!(
                bounds.right() <= px(width),
                "{id} at {width}x{height}: {bounds:?}"
            );
        }
        let title = ui.bounds(cx, "issue-create-title");
        assert!(title.size.height > px(60.), "the title wraps: {title:?}");
        assert!(title.right() <= px(width));
    }
}

#[gpui_kit::test]
fn a_pull_request_is_created_with_its_people_and_draft_choice(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, json!({}));
    let ui = pull_requests(&fixture, cx, DOCK);
    assert_eq!(pull_request_title(&ui, cx), "Add the thing");
    assert!(ui.shows(cx, "pr-create-commits"));
    assert!(ui.shows(cx, "pr-create-push"), "the branch is only here");

    ui.tab_to(cx, "pr-create-reviewers-edit");
    ui.press(cx, "enter");
    ui.click(cx, "pr-create-reviewers-opt-0");
    ui.press(cx, "escape");
    ui.tab_to(cx, "pr-create-labels-edit");
    ui.press(cx, "enter");
    ui.click(cx, "pr-create-labels-opt-1");
    ui.press(cx, "escape");
    ui.tab_to(cx, "pr-create-split-toggle");
    ui.press(cx, "enter");
    ui.click(cx, "pr-create-kind-draft");
    assert!(!ui.shows(cx, "pr-create-kind-draft"), "the menu closes");

    ui.press(cx, "mod-enter");
    let created = &fixture.github()["prs"]["feature"];
    assert_eq!(created["title"], "Add the thing");
    assert_eq!(created["isDraft"], true);
    assert_eq!(created["reviewRequests"][0]["login"], "octocat");
    assert_eq!(created["labels"][0]["name"], "ux");
    assert_eq!(ui.surface.read_with(cx, |s, _| s.open_number()), Some(7));
}

#[gpui_kit::test]
fn an_open_branch_list_closes_before_the_form(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, json!({}));
    let ui = pull_requests(&fixture, cx, DOCK);
    ui.click(cx, "pr-create-base");
    ui.press(cx, "escape");
    assert!(ui.shows(cx, "pr-create-base"), "the form stays");
    ui.click(cx, "pr-create-split-toggle");
    assert!(
        ui.shows(cx, "pr-create-kind-draft"),
        "nothing else was open"
    );
    ui.press(cx, "escape");
    assert!(!ui.shows(cx, "pr-create-kind-draft"));
    assert!(ui.shows(cx, "pr-create-base"), "the form stays");
    ui.press(cx, "escape");
    assert!(!ui.shows(cx, "pr-create-base"));
}

#[gpui_kit::test]
fn a_refused_reviewer_does_not_create_a_second_pull_request(cx: &mut TestAppContext) {
    let fixture = Fixture::new(
        cx,
        json!({"pr_edit_refused": {"--add-reviewer": "octocat is not a collaborator"}}),
    );
    let ui = pull_requests(&fixture, cx, DOCK);
    ui.tab_to(cx, "pr-create-reviewers-edit");
    ui.press(cx, "enter");
    ui.click(cx, "pr-create-reviewers-opt-0");
    ui.press(cx, "escape mod-enter");

    assert_eq!(ui.surface.read_with(cx, |s, _| s.open_number()), Some(7));
    assert!(ui.shows(cx, "pr-detail-error"), "says what was not set");
    assert_eq!(fixture.github()["next_number"], 8);
}

#[gpui_kit::test]
fn a_branch_already_proposed_leads_to_its_pull_request(cx: &mut TestAppContext) {
    let fixture = Fixture::new(
        cx,
        json!({"prs": {"feature": {
            "number": 3, "title": "Proposed", "body": "", "state": "OPEN", "isDraft": false,
            "url": "https://github.com/fake/repo/pull/3",
            "baseRefName": "main", "headRefName": "feature",
        }}}),
    );
    let ui = pull_requests(&fixture, cx, DOCK);
    ui.press(cx, "mod-enter");
    assert_eq!(
        fixture.github()["next_number"],
        7,
        "the shortcut is off too"
    );

    ui.click(cx, "pr-create-open-existing");
    assert_eq!(ui.surface.read_with(cx, |s, _| s.open_number()), Some(3));
}

#[gpui_kit::test]
fn branches_that_cannot_be_read_can_be_asked_again(cx: &mut TestAppContext) {
    let fixture = Fixture::new(
        cx,
        json!({"branches_error": "error connecting to github.com"}),
    );
    let ui = pull_requests(&fixture, cx, DOCK);
    ui.type_text(cx, "Typed meanwhile");
    ui.press(cx, "mod-enter");
    assert_eq!(fixture.github()["next_number"], 7);

    fixture.change(json!({"branches_error": null}));
    ui.click(cx, "pr-create-retry");
    assert!(!ui.shows(cx, "pr-create-retry"));
    assert_eq!(pull_request_title(&ui, cx), "Typed meanwhile");
    ui.press(cx, "mod-enter");
    assert_eq!(
        fixture.github()["prs"]["feature"]["title"],
        "Typed meanwhile"
    );
}

#[gpui_kit::test]
fn another_base_is_tried_after_the_branches_could_not_be_read(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, json!({}));
    let ui = pull_requests(&fixture, cx, DOCK);
    ui.type_text(cx, " and more");
    ui.press(cx, "escape");
    fixture.change(json!({"branches_error": "error connecting to github.com"}));
    new_pull_request(&ui, cx);
    assert!(ui.shows(cx, "pr-create-retry"));

    fixture.change(json!({"branches_error": null}));
    ui.click(cx, "pr-create-base");
    ui.press(cx, "down enter");
    assert!(!ui.shows(cx, "pr-create-retry"), "the old error is gone");
    ui.press(cx, "mod-enter");
    assert_eq!(fixture.github()["prs"]["feature"]["baseRefName"], "release");
}

#[gpui_kit::test]
fn an_untouched_pull_request_form_follows_the_branch_checked_out(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, json!({}));
    let ui = pull_requests(&fixture, cx, DOCK);
    assert_eq!(pull_request_title(&ui, cx), "Add the thing");
    ui.press(cx, "escape");

    fixture.git(&["checkout", "-q", "-b", "later", "main"]);
    fixture.git(&["commit", "-qm", "Another thing", "--allow-empty"]);
    new_pull_request(&ui, cx);
    assert_eq!(pull_request_title(&ui, cx), "Another thing");
}

#[gpui_kit::test]
fn a_form_kept_for_a_branch_that_is_gone_moves_to_the_one_checked_out(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, json!({}));
    let ui = pull_requests(&fixture, cx, DOCK);
    ui.type_text(cx, " and more");
    ui.press(cx, "escape");

    fixture.git(&["checkout", "-q", "-b", "later", "main"]);
    fixture.git(&["commit", "-qm", "Another thing", "--allow-empty"]);
    fixture.git(&["branch", "-qD", "feature"]);
    new_pull_request(&ui, cx);
    assert!(!ui.shows(cx, "pr-create-retry"));
    assert_eq!(pull_request_title(&ui, cx), "Add the thing and more");
    ui.press(cx, "mod-enter");
    assert_eq!(
        fixture.github()["prs"]["later"]["title"],
        "Add the thing and more"
    );
}

#[gpui_kit::test]
fn a_form_opened_on_the_main_branch_works_once_there_is_another(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, json!({}));
    fixture.git(&["checkout", "-q", "main"]);
    fixture.git(&["branch", "-qD", "feature"]);
    let ui = pull_requests(&fixture, cx, DOCK);
    ui.type_text(cx, " and more");
    ui.press(cx, "escape");

    fixture.git(&["checkout", "-q", "-b", "later"]);
    fixture.git(&["commit", "-qm", "Another thing", "--allow-empty"]);
    new_pull_request(&ui, cx);
    assert!(!ui.shows(cx, "pr-create-retry"));
    ui.press(cx, "mod-enter");
    assert!(fixture.github()["prs"]["later"].is_object());
}

#[gpui_kit::test]
fn discard_confirmed_after_another_pull_request_opened_drops_only_the_form(
    cx: &mut TestAppContext,
) {
    let fixture = Fixture::new(cx, json!({}));
    let ui = pull_requests(&fixture, cx, DOCK);
    ui.type_text(cx, " and more");
    ui.click(cx, "pr-create-discard");
    let surface = ui.surface.clone();
    ui.act(cx, |_, cx| surface.update(cx, |s, cx| s.open_detail(5, cx)));
    ui.press(cx, "tab enter");
    assert!(
        ui.shows(cx, "pr-detail-back"),
        "the pull request stays open"
    );
    new_pull_request(&ui, cx);
    assert_eq!(pull_request_title(&ui, cx), "Add the thing");
}

#[gpui_kit::test]
fn a_pull_request_form_comes_back_with_its_choices(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, json!({}));
    let ui = pull_requests(&fixture, cx, DOCK);
    ui.type_text(cx, " and more");
    ui.tab_to(cx, "pr-create-assign-self");
    ui.press(cx, "enter");
    ui.press(cx, "escape");
    assert!(ui.focused(cx, "prs-surface"));

    new_pull_request(&ui, cx);
    assert_eq!(pull_request_title(&ui, cx), "Add the thing and more");
    ui.press(cx, "tab mod-enter");
    let created = &fixture.github()["prs"]["feature"];
    assert_eq!(created["assignees"][0]["login"], "me");
}
