//! New issue and New pull request on the shared skeleton (ADR-0030): navigation, title,
//! meta row, properties, body and a footer whose create button is always visible; errors sit
//! under their field. Against the fake `gh`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "integration tests: a failed unwrap or panic is a test failure; the New pull request fixture starts its own repository"
)]

use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Bounds, Pixels, TestAppContext, px};

mod common;
use common::{Fixture, issues_state, open_panel, open_panel_sized, pr_json, prs_state};

/// Clicks a text field and types into it.
fn type_into(f: &Fixture, cx: &mut TestAppContext, id: &'static str, text: &str) {
    f.update(cx, |window, cx| window.click(id, cx));
    f.update(cx, |window, cx| window.input(text, cx));
    cx.run_until_parked();
}

fn bounds(f: &Fixture, cx: &mut TestAppContext, id: &'static str) -> Bounds<Pixels> {
    f.update(cx, |window, _| window.find(id).bounds())
}

/// Asserts each element starts below the one before it.
fn assert_top_to_bottom(f: &Fixture, cx: &mut TestAppContext, ids: &[&'static str]) {
    for pair in ids.windows(2) {
        let above = bounds(f, cx, pair[0]);
        let below = bounds(f, cx, pair[1]);
        assert!(
            below.top() >= above.bottom() - px(1.0),
            "{} {below:?} comes after {} {above:?}",
            pair[1],
            pair[0]
        );
    }
}

/// Opens New issue; without templates it goes straight to the form.
fn open_new_issue(f: &Fixture, cx: &mut TestAppContext) {
    f.update(cx, |window, cx| window.click("issues-new-btn", cx));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn new_issue_follows_the_shared_skeleton(cx: &mut TestAppContext) {
    let f = open_panel(cx, &issues_state(&[]));
    open_new_issue(&f, cx);
    assert_top_to_bottom(
        &f,
        cx,
        &[
            "issue-create-back",
            "issue-create-title",
            "issue-create-prop-assignees",
            "issue-create-body",
            "issue-create-footer",
        ],
    );
}

#[gpui_kit::test]
fn new_issue_create_is_visible_in_a_small_window(cx: &mut TestAppContext) {
    let f = open_panel_sized(cx, &issues_state(&[]), 1064.0, 560.0);
    open_new_issue(&f, cx);
    let submit = bounds(&f, cx, "issue-create-submit");
    let footer = bounds(&f, cx, "issue-create-footer");
    assert!(
        submit.bottom() <= px(560.0) && submit.top() >= footer.top(),
        "Create issue {submit:?} is in the footer {footer:?}, inside the window"
    );
}

#[gpui_kit::test]
fn a_missing_title_is_explained_under_the_field_until_it_is_fixed(cx: &mut TestAppContext) {
    let f = open_panel(cx, &issues_state(&[]));
    open_new_issue(&f, cx);
    f.update(cx, |window, cx| window.click("issue-create-submit", cx));
    cx.run_until_parked();
    assert_top_to_bottom(
        &f,
        cx,
        &[
            "issue-create-title-input",
            "issue-create-title-error",
            "issue-create-prop-assignees",
        ],
    );
    assert!(f.calls_starting(&["issue", "create"]).is_empty());

    type_into(&f, cx, "issue-create-title-input", "Parser drops comments");
    f.update(cx, |window, _| {
        assert!(
            window.try_find("issue-create-title-error").is_none(),
            "the error goes once the title is there"
        );
    });
}

#[gpui_kit::test]
fn a_form_error_does_not_survive_cancel(cx: &mut TestAppContext) {
    let f = open_panel(cx, &issues_state(&[]));
    open_new_issue(&f, cx);
    f.update(cx, |window, cx| window.click("issue-create-submit", cx));
    cx.run_until_parked();
    f.update(cx, |window, _| {
        assert!(window.try_find("issue-create-title-error").is_some())
    });
    f.update(cx, |window, cx| window.click("issue-create-cancel", cx));
    cx.run_until_parked();
    open_new_issue(&f, cx);
    f.update(cx, |window, _| {
        assert!(
            window.try_find("issue-create-title-error").is_none(),
            "a new form starts without errors"
        );
    });
}

const BUG_FORM: &str = "name: Bug report
description: Something does not work
body:
  - type: input
    id: version
    attributes:
      label: Version
    validations:
      required: true
";

fn templates_state() -> serde_json::Value {
    let mut state = issues_state(&[]);
    state["issue_templates"] = serde_json::json!({"bug.yml": BUG_FORM});
    state
}

/// Opens New issue and picks the first template.
fn open_bug_form(f: &Fixture, cx: &mut TestAppContext) {
    open_new_issue(f, cx);
    f.update(cx, |window, cx| window.click("issue-tpl-0", cx));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_missing_required_field_is_explained_under_it_until_it_is_filled(cx: &mut TestAppContext) {
    let f = open_panel(cx, &templates_state());
    open_bug_form(&f, cx);
    type_into(&f, cx, "issue-create-title-input", "Crash on start");
    f.update(cx, |window, cx| window.click("issue-create-submit", cx));
    cx.run_until_parked();
    assert_top_to_bottom(&f, cx, &["issue-form-input-0", "issue-form-error-0"]);
    assert!(f.calls_starting(&["issue", "create"]).is_empty());

    type_into(&f, cx, "issue-form-input-0", "1.2.0");
    f.update(cx, |window, _| {
        assert!(
            window.try_find("issue-form-error-0").is_none(),
            "the error goes once the field is filled"
        );
    });
}

#[gpui_kit::test]
fn going_back_to_the_templates_with_text_asks_before_discarding(cx: &mut TestAppContext) {
    let f = open_panel(cx, &templates_state());
    open_bug_form(&f, cx);
    type_into(&f, cx, "issue-create-title-input", "Crash on start");

    f.update(cx, |window, cx| window.click("issue-create-back", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| {
        assert!(window.has_active_dialog(cx), "Templates asks first");
    });
    f.update(cx, |window, cx| window.click("cancel", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| {
        assert!(!window.has_active_dialog(cx));
        assert!(
            window.try_find("issue-create-title-input").is_some(),
            "Keep editing stays on the form"
        );
    });

    f.update(cx, |window, cx| window.click("issue-create-back", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| window.click("ok", cx));
    cx.run_until_parked();
    f.update(cx, |window, _| {
        assert!(
            window.try_find("issue-tpl-0").is_some(),
            "Discard goes back to the templates"
        );
    });
}

#[gpui_kit::test]
fn going_back_to_the_templates_from_an_untouched_form_does_not_ask(cx: &mut TestAppContext) {
    let f = open_panel(cx, &templates_state());
    open_bug_form(&f, cx);
    f.update(cx, |window, cx| window.click("issue-create-back", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| {
        assert!(!window.has_active_dialog(cx));
        assert!(window.try_find("issue-tpl-0").is_some());
    });
}

/// Runs Git in the Project folder of `f` to build a fixture.
fn git(f: &Fixture, args: &[&str]) {
    let repo = f.bin.parent().unwrap().join("demo-repo");
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A Project whose checkout is on `feat/parser`, one commit beyond `main`, with the panel
/// at `width`×`height` on New pull request.
fn open_new_pr_sized(
    cx: &mut TestAppContext,
    state: &serde_json::Value,
    width: f32,
    height: f32,
) -> Fixture {
    let f = open_panel_sized(cx, state, width, height);
    git(&f, &["init", "-q", "-b", "main"]);
    git(
        &f,
        &["commit", "-q", "--allow-empty", "-m", "Initial commit"],
    );
    git(&f, &["checkout", "-q", "-b", "feat/parser"]);
    git(
        &f,
        &["commit", "-q", "--allow-empty", "-m", "Add the parser"],
    );
    f.update(cx, |window, cx| window.click("dock-tab-prs", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| window.click("prs-new-btn", cx));
    cx.run_until_parked();
    f
}

fn open_new_pr(cx: &mut TestAppContext, state: &serde_json::Value) -> Fixture {
    open_new_pr_sized(cx, state, 1280.0, 800.0)
}

#[gpui_kit::test]
fn new_pull_request_follows_the_shared_skeleton(cx: &mut TestAppContext) {
    let f = open_new_pr(cx, &prs_state(&[]));
    assert_top_to_bottom(
        &f,
        cx,
        &[
            "pr-create-back",
            "pr-create-title",
            "pr-create-branches",
            "pr-create-draft-toggle",
            "pr-create-body",
            "pr-create-footer",
        ],
    );
}

#[gpui_kit::test]
fn new_pull_request_create_is_visible_in_a_small_window(cx: &mut TestAppContext) {
    let f = open_new_pr_sized(cx, &prs_state(&[]), 1064.0, 560.0);
    let submit = bounds(&f, cx, "pr-create-submit");
    let footer = bounds(&f, cx, "pr-create-footer");
    assert!(
        submit.bottom() <= px(560.0) && submit.top() >= footer.top(),
        "Create pull request {submit:?} is in the footer {footer:?}, inside the window"
    );
}

#[gpui_kit::test]
fn new_pull_request_on_a_branch_with_an_open_one_says_so_and_links_to_it(cx: &mut TestAppContext) {
    let f = open_new_pr(
        cx,
        &prs_state(&[pr_json(5, "Add the parser", "feat/parser", "CLEAN")]),
    );
    f.update(cx, |window, _| {
        assert!(
            window.try_find("pr-create-existing").is_some(),
            "the form says feat/parser already has an open pull request"
        );
    });
    f.update(cx, |window, cx| window.click("pr-create-existing-open", cx));
    cx.run_until_parked();
    f.update(cx, |window, _| {
        assert!(
            window.try_find("pr-detail-loaded").is_some(),
            "the link opens that pull request"
        );
    });
}

#[gpui_kit::test]
fn new_pull_request_on_a_branch_without_one_says_nothing_about_it(cx: &mut TestAppContext) {
    let f = open_new_pr(
        cx,
        &prs_state(&[pr_json(5, "Add the lexer", "feat/lexer", "CLEAN")]),
    );
    f.update(cx, |window, _| {
        assert!(window.try_find("pr-create-existing").is_none());
    });
}

#[gpui_kit::test]
fn new_pull_request_explains_a_missing_title_under_the_field_and_forgets_it_on_cancel(
    cx: &mut TestAppContext,
) {
    let f = open_new_pr(cx, &prs_state(&[]));
    // Clearing the prefilled title leaves the field empty.
    f.update(cx, |window, cx| window.click("pr-create-title-input", cx));
    f.update(cx, |window, cx| window.press("secondary-a", cx));
    f.update(cx, |window, cx| window.press("backspace", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| window.click("pr-create-submit", cx));
    cx.run_until_parked();
    assert_top_to_bottom(
        &f,
        cx,
        &[
            "pr-create-title-input",
            "pr-create-title-error",
            "pr-create-branches",
        ],
    );
    assert!(f.calls_starting(&["pr", "create"]).is_empty());

    type_into(&f, cx, "pr-create-title-input", "Add the parser");
    f.update(cx, |window, _| {
        assert!(window.try_find("pr-create-title-error").is_none());
    });

    f.update(cx, |window, cx| window.press("secondary-a", cx));
    f.update(cx, |window, cx| window.press("backspace", cx));
    f.update(cx, |window, cx| window.click("pr-create-submit", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| window.click("pr-create-cancel", cx));
    cx.run_until_parked();
    f.update(cx, |window, cx| window.click("prs-new-btn", cx));
    cx.run_until_parked();
    f.update(cx, |window, _| {
        assert!(window.try_find("pr-create-title-error").is_none());
    });
}
