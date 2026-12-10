//! The issue detail at 1280×800 on the same skeleton as the pull request detail (ADR-0030):
//! navigation, title, status row with its close action, properties, description, conversation
//! and the comment box at the bottom, against the fake `gh`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Bounds, Pixels, TestAppContext};

mod common;
use common::{Fixture, issue_json, issues_state, open_issue, open_panel};

const LONG_TITLE: &str = "The parser drops every comment that follows a trailing comma in a \
                          nested list, and the formatter then removes the blank line after it";

fn detailed_issue(number: u32) -> serde_json::Value {
    let mut issue = issue_json(number, LONG_TITLE);
    issue["body"] = "Steps to reproduce are in the attached file.".into();
    issue["assignees"] = serde_json::json!([{"login": "me"}]);
    issue["labels"] = serde_json::json!([{"name": "bug", "color": "d73a4a"}]);
    issue
}

fn open_detail(cx: &mut TestAppContext, issue: serde_json::Value) -> Fixture {
    let f = open_panel(cx, &issues_state(&[issue]));
    open_issue(&f, cx, 1);
    f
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
            below.top() >= above.bottom() - gpui_kit::px(1.0),
            "{} {below:?} comes after {} {above:?}",
            pair[1],
            pair[0]
        );
    }
}

#[gpui_kit::test]
fn the_issue_detail_follows_the_shared_skeleton(cx: &mut TestAppContext) {
    let f = open_detail(cx, detailed_issue(1));
    assert_top_to_bottom(
        &f,
        cx,
        &[
            "issue-detail-back",
            "issue-detail-title",
            "issue-detail-header-meta",
            "issue-detail-prop-assignees",
            "issue-detail-description",
            "issue-detail-conversation",
            "issue-comment-submit",
        ],
    );
    let back = bounds(&f, cx, "issue-detail-back");
    let title = bounds(&f, cx, "issue-detail-title");
    assert!(
        title.size.height > back.size.height * 1.8,
        "the long title wraps instead of truncating: {title:?}"
    );
}

#[gpui_kit::test]
fn close_issue_sits_in_the_status_row(cx: &mut TestAppContext) {
    let f = open_detail(cx, detailed_issue(1));
    let meta = bounds(&f, cx, "issue-detail-header-meta");
    let close = bounds(&f, cx, "issue-close-split-main");
    assert!(
        close.top() >= meta.top() && close.bottom() <= meta.bottom(),
        "Close issue {close:?} is in the status row {meta:?}"
    );
}
