//! The Issues and pull requests panel at its minimum width: titles, search fields and the merge
//! button stay whole.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Bounds, Pixels, TestAppContext, TextRun, Window, px};
use oxide_app_lib::workspace::panel_layout::TOOLS_MIN;

mod common;
use common::{Fixture, issue_json, issues_state, open_panel, open_pr, pr_json, prs_state};

/// The width `text` takes in the window's UI font at the 14 px of the search fields.
fn text_width(window: &Window, text: &'static str) -> Pixels {
    let style = window.text_style();
    let run = TextRun {
        len: text.len(),
        font: style.font(),
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text.into(), px(14.0), &[run], None)
        .width
}

fn at_min_width(f: &Fixture, cx: &mut TestAppContext) {
    let shell = f.shell.clone();
    f.update(cx, |_, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.set_tools_width(Some(TOOLS_MIN), cx));
    });
    cx.run_until_parked();
}

fn bounds(f: &Fixture, cx: &mut TestAppContext, id: &'static str) -> Bounds<Pixels> {
    f.update(cx, |window, _| window.find(id).bounds())
}

fn assert_inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>, what: &str) {
    assert!(
        inner.left() >= outer.left() && inner.right() <= outer.right(),
        "{what} {inner:?} is cut by {outer:?}"
    );
}

/// Asserts the search field's text area (the input inside the search box) shows the whole
/// placeholder.
fn assert_placeholder_fits(
    f: &Fixture,
    cx: &mut TestAppContext,
    box_id: &'static str,
    placeholder: &'static str,
) {
    f.update(cx, |window, _| {
        let area = window.within(box_id).find("input-state").bounds();
        let needed = text_width(window, placeholder);
        assert!(
            area.size.width >= needed,
            "{placeholder:?} needs {needed:?}, the search field gives {area:?}"
        );
    });
}

#[gpui_kit::test]
fn the_pull_request_list_header_keeps_its_search_whole(cx: &mut TestAppContext) {
    let pr = pr_json(5, "Bump the parser", "feat/deps", "CLEAN");
    let f = open_panel(cx, &prs_state(&[pr]));
    at_min_width(&f, cx);
    f.update(cx, |window, cx| window.click("dock-tab-prs", cx));
    cx.run_until_parked();

    let panel = bounds(&f, cx, "workspace-tools-dock");
    assert_eq!(panel.size.width, px(TOOLS_MIN));
    assert_placeholder_fits(&f, cx, "prs-search", "Search");
    for id in ["prs-filter-mine", "prs-new-btn"] {
        assert_inside(bounds(&f, cx, id), panel, id);
    }
}

#[gpui_kit::test]
fn the_issue_list_header_keeps_its_search_whole(cx: &mut TestAppContext) {
    let f = open_panel(cx, &issues_state(&[issue_json(1, "Crash on start")]));
    at_min_width(&f, cx);

    let panel = bounds(&f, cx, "workspace-tools-dock");
    assert_placeholder_fits(&f, cx, "issues-search", "Search");
    for id in [
        "issues-filter-state",
        "issues-filter-mine",
        "issues-new-btn",
    ] {
        assert_inside(bounds(&f, cx, id), panel, id);
    }
}

#[gpui_kit::test]
fn the_pull_request_title_and_merge_button_stay_whole(cx: &mut TestAppContext) {
    let pr = pr_json(
        5,
        "Bump every dependency in the monorepo to its latest major version",
        "feat/deps",
        "CLEAN",
    );
    let f = open_panel(cx, &prs_state(&[pr]));
    at_min_width(&f, cx);
    open_pr(&f, cx, 5);

    let panel = bounds(&f, cx, "workspace-tools-dock");
    let title = bounds(&f, cx, "pr-detail-title");
    assert_inside(title, panel, "the title");
    assert!(
        title.size.height > px(30.0),
        "the long title wraps instead of truncating: {title:?}"
    );
    let footer = bounds(&f, cx, "pr-merge-footer");
    let merge = bounds(&f, cx, "pr-merge-split-main");
    let toggle = bounds(&f, cx, "pr-merge-split-toggle");
    assert_inside(merge, footer, "Merge");
    assert_inside(toggle, footer, "the merge options");
    assert!(
        merge.size.width >= px(150.0),
        "Merge keeps its natural width for its label: {merge:?}"
    );
}
