//! The pull request detail at 1280×800: the object header, compact properties, the description
//! first and readiness sized by urgency (ADR-0030), against the fake `gh`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Bounds, Pixels, TestAppContext, px};

mod common;
use common::{Fixture, open_panel, open_panel_sized, open_pr, pr_json, prs_state};

const LONG_TITLE: &str = "Bump every dependency in the monorepo to its latest major version and fix \
                          the breaking changes in the parser, the formatter and the language server";

const BODY: &str = "This pull request moves the workspace to the new toolchain.\n\n\
                    It keeps the public API unchanged.";

/// A pull request with a reviewer, an assignee, a label and a description; `checks` is its
/// `statusCheckRollup`.
fn detailed_pr(number: u32, merge_state: &str, checks: serde_json::Value) -> serde_json::Value {
    let mut pr = pr_json(number, LONG_TITLE, "feat/deps", merge_state);
    pr["body"] = BODY.into();
    pr["statusCheckRollup"] = checks;
    pr["reviewRequests"] = serde_json::json!([{"__typename": "User", "login": "reviewer-a"}]);
    pr["assignees"] = serde_json::json!([{"login": "me"}]);
    pr["labels"] = serde_json::json!([{"name": "dependencies", "color": "0366d6"}]);
    pr
}

fn check(conclusion: &str) -> serde_json::Value {
    serde_json::json!([{
        "__typename": "CheckRun",
        "name": "build",
        "status": "COMPLETED",
        "conclusion": conclusion,
    }])
}

fn open_detail(cx: &mut TestAppContext, pr: serde_json::Value) -> Fixture {
    let f = open_panel(cx, &prs_state(&[pr]));
    open_pr(&f, cx, 5);
    f
}

fn bounds(f: &Fixture, cx: &mut TestAppContext, id: &'static str) -> Bounds<Pixels> {
    f.update(cx, |window, _| window.find(id).bounds())
}

#[gpui_kit::test]
fn the_title_is_the_page_heading_under_a_quiet_navigation_row(cx: &mut TestAppContext) {
    let f = open_detail(cx, detailed_pr(5, "CLEAN", check("SUCCESS")));
    let back = bounds(&f, cx, "pr-detail-back");
    let title = bounds(&f, cx, "pr-detail-title");
    assert!(
        title.top() >= back.bottom(),
        "the title {title:?} sits below the navigation row {back:?}"
    );
    assert!(
        title.size.height > back.size.height * 1.8,
        "the long title wraps instead of truncating: {title:?}"
    );
    f.update(cx, |window, _| {
        assert!(
            window.try_find("pr-detail-header-meta").is_some(),
            "a status and meta row follows the title"
        );
    });
}

#[gpui_kit::test]
fn reviewers_assignees_and_labels_are_compact_rows(cx: &mut TestAppContext) {
    let f = open_detail(cx, detailed_pr(5, "CLEAN", check("SUCCESS")));
    for id in [
        "pr-detail-prop-reviewers",
        "pr-detail-prop-assignees",
        "pr-detail-prop-labels",
    ] {
        let row = bounds(&f, cx, id);
        assert!(
            row.size.height >= px(24.0) && row.size.height <= px(32.0),
            "{id} is about 28 px: {row:?}"
        );
    }
}

#[gpui_kit::test]
fn a_ready_pull_request_shows_its_description_without_scrolling(cx: &mut TestAppContext) {
    let f = open_detail(cx, detailed_pr(5, "CLEAN", check("SUCCESS")));
    let description = bounds(&f, cx, "pr-detail-description");
    let footer = bounds(&f, cx, "pr-merge-footer");
    assert!(
        description.top() + px(40.0) < footer.top(),
        "the first lines of the description {description:?} are above the merge footer {footer:?}"
    );
}

#[gpui_kit::test]
fn a_ready_pull_request_shows_readiness_as_one_row(cx: &mut TestAppContext) {
    let f = open_detail(cx, detailed_pr(5, "CLEAN", check("SUCCESS")));
    let row = bounds(&f, cx, "pr-readiness");
    assert!(
        row.size.height <= px(40.0),
        "one row of about 36 px: {row:?}"
    );
    f.update(cx, |window, _| {
        assert!(window.try_find("pr-merge-row-ci").is_none());
        assert!(window.try_find("pr-merge-row-conflicts").is_none());
        assert!(window.try_find("pr-merge-row-review").is_none());
    });
    f.update(cx, |window, cx| window.click("pr-readiness", cx));
    f.update(cx, |window, _| {
        assert_eq!(
            window.find("pr-readiness").expanded(),
            Some(true),
            "the row says it is expanded"
        );
        for id in [
            "pr-merge-row-ci",
            "pr-merge-row-conflicts",
            "pr-merge-row-review",
        ] {
            assert!(window.try_find(id).is_some(), "expanding shows {id}");
        }
    });
}

#[gpui_kit::test]
fn a_blocked_pull_request_shows_only_what_blocks_with_what_to_do(cx: &mut TestAppContext) {
    let mut pr = detailed_pr(5, "CLEAN", check("FAILURE"));
    pr["reviewDecision"] = "APPROVED".into();
    let f = open_detail(cx, pr);
    f.update(cx, |window, _| {
        assert!(window.try_find("pr-merge-row-ci").is_some());
        assert!(
            window.try_find("pr-merge-row-ci-action").is_some(),
            "the failing requirement says what to do"
        );
        assert!(window.try_find("pr-merge-row-conflicts").is_none());
        assert!(window.try_find("pr-merge-row-review").is_none());
    });
}

#[gpui_kit::test]
fn merge_is_at_natural_width_on_the_trailing_side(cx: &mut TestAppContext) {
    let f = open_detail(cx, detailed_pr(5, "CLEAN", check("SUCCESS")));
    let footer = bounds(&f, cx, "pr-merge-footer");
    let main = bounds(&f, cx, "pr-merge-split-main");
    let toggle = bounds(&f, cx, "pr-merge-split-toggle");
    assert!(
        main.left() > footer.left() + footer.size.width / 4.0,
        "Merge {main:?} is not stretched across the footer {footer:?}"
    );
    assert!(
        footer.right() - toggle.right() <= px(20.0),
        "Merge sits on the trailing side: {toggle:?} in {footer:?}"
    );
}

#[gpui_kit::test]
fn the_scrollbar_has_its_own_gutter(cx: &mut TestAppContext) {
    let f = open_detail(cx, detailed_pr(5, "CLEAN", check("SUCCESS")));
    let panel = bounds(&f, cx, "pr-detail-loaded");
    for id in [
        "pr-detail-title",
        "pr-readiness",
        "pr-detail-prop-labels",
        "pr-detail-description",
    ] {
        let el = bounds(&f, cx, id);
        assert!(
            panel.right() - el.right() >= px(16.0),
            "{id} {el:?} keeps clear of the scrollbar at the edge of {panel:?}"
        );
    }
}

#[gpui_kit::test]
fn the_pull_request_detail_follows_the_shared_skeleton(cx: &mut TestAppContext) {
    // A window tall enough that the whole skeleton, comment box included, is laid out above
    // the merge footer before any scroll.
    let f = open_panel_sized(
        cx,
        &prs_state(&[detailed_pr(5, "CLEAN", check("SUCCESS"))]),
        1280.0,
        1000.0,
    );
    open_pr(&f, cx, 5);
    let order = [
        "pr-detail-back",
        "pr-detail-title",
        "pr-detail-header-meta",
        "pr-readiness",
        "pr-detail-prop-reviewers",
        "pr-detail-description",
        "pr-comment-submit",
        "pr-merge-footer",
    ];
    for pair in order.windows(2) {
        let above = bounds(&f, cx, pair[0]);
        let below = bounds(&f, cx, pair[1]);
        // The merge footer stays put while the content scrolls under it: in a 400 px panel the
        // comment box can reach below the footer's top until the detail is scrolled.
        let above_end = if pair[1] == "pr-merge-footer" {
            above.top()
        } else {
            above.bottom() - px(1.0)
        };
        assert!(
            below.top() >= above_end,
            "{} {below:?} comes after {} {above:?}",
            pair[1],
            pair[0]
        );
    }
}
