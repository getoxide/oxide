//! The Issues and Pull requests lists at 1280×800 as compact rows with fixed columns
//! (ADR-0030, rule 6), against the fake `gh`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Bounds, Pixels, TestAppContext};

mod common;
use common::{Fixture, issue_json, issues_state, open_panel, pr_json, prs_state, settle};

fn many_issues(count: u32) -> Vec<serde_json::Value> {
    (1..=count)
        .map(|n| {
            let mut issue = issue_json(n, &format!("Issue number {n} about the parser"));
            issue["labels"] = serde_json::json!([{"name": "bug", "color": "d73a4a"}]);
            issue
        })
        .collect()
}

fn many_prs(count: u32) -> Vec<serde_json::Value> {
    (1..=count)
        .map(|n| {
            pr_json(
                n,
                &format!("Pull request number {n}"),
                &format!("feat/{n}"),
                "CLEAN",
            )
        })
        .collect()
}

/// How many rows named `{prefix}{n}` show whole inside the list `list_id`.
fn rows_in_view(
    f: &Fixture,
    cx: &mut TestAppContext,
    list_id: &'static str,
    prefix: &str,
    count: u32,
) -> usize {
    f.update(cx, |window, _| {
        let list: Bounds<Pixels> = window.find(list_id).bounds();
        (1..=count)
            .filter(|n| {
                window.try_find(format!("{prefix}{n}")).is_some_and(|row| {
                    let b = row.bounds();
                    b.top() >= list.top() && b.bottom() <= list.bottom()
                })
            })
            .count()
    })
}

#[gpui_kit::test]
fn at_least_ten_issues_fit_at_1280_by_800(cx: &mut TestAppContext) {
    let f = open_panel(cx, &issues_state(&many_issues(28)));
    let shown = rows_in_view(&f, cx, "issues-list-scroll", "issue-row-", 28);
    assert!(shown >= 10, "only {shown} issues fit");
}

#[gpui_kit::test]
fn at_least_eight_pull_requests_fit_at_1280_by_800(cx: &mut TestAppContext) {
    let f = open_panel(cx, &prs_state(&many_prs(20)));
    f.update(cx, |window, cx| window.click("dock-tab-prs", cx));
    cx.run_until_parked();
    let shown = rows_in_view(&f, cx, "prs-list-scroll", "pr-row-", 20);
    assert!(shown >= 8, "only {shown} pull requests fit");
}

fn with(mut pr: serde_json::Value, key: &str, value: serde_json::Value) -> serde_json::Value {
    pr[key] = value;
    pr
}

#[gpui_kit::test]
fn each_pull_request_writes_its_readiness_in_a_fixed_column(cx: &mut TestAppContext) {
    let failing = serde_json::json!([{
        "__typename": "CheckRun",
        "name": "build",
        "status": "COMPLETED",
        "conclusion": "FAILURE",
    }]);
    let prs = [
        pr_json(1, "Ready one", "feat/1", "CLEAN"),
        with(
            pr_json(2, "Failing CI", "feat/2", "UNSTABLE"),
            "statusCheckRollup",
            failing,
        ),
        pr_json(3, "Conflicting", "feat/3", "DIRTY"),
        with(
            pr_json(4, "Draft one", "feat/4", "DRAFT"),
            "isDraft",
            true.into(),
        ),
        with(
            pr_json(5, "Needs a review", "feat/5", "BLOCKED"),
            "reviewDecision",
            "REVIEW_REQUIRED".into(),
        ),
    ];
    let f = open_panel(cx, &prs_state(&prs));
    f.update(cx, |window, cx| window.click("dock-tab-prs", cx));
    cx.run_until_parked();
    let expected = [
        (1, "Ready"),
        (2, "CI failed"),
        (3, "Conflicts"),
        (4, "Draft"),
        (5, "Review required"),
    ];
    f.update(cx, |window, _| {
        let cells: Vec<_> = expected
            .iter()
            .map(|(n, word)| {
                let cell = window.find(format!("pr-row-{n}-readiness"));
                assert_eq!(cell.label(), Some(*word), "pull request #{n}");
                cell.bounds()
            })
            .collect();
        for cell in &cells[1..] {
            assert_eq!(cell.left(), cells[0].left(), "the column starts at one x");
            assert_eq!(
                cell.size.width, cells[0].size.width,
                "the column has one width"
            );
        }
    });
}

#[gpui_kit::test]
fn the_readiness_column_follows_live_updates(cx: &mut TestAppContext) {
    let f = open_panel(
        cx,
        &prs_state(&[pr_json(1, "Ready one", "feat/1", "CLEAN")]),
    );
    f.update(cx, |window, cx| window.click("dock-tab-prs", cx));
    cx.run_until_parked();
    let word = |f: &Fixture, cx: &mut TestAppContext| {
        f.update(cx, |window, _| {
            window
                .find("pr-row-1-readiness")
                .label()
                .map(str::to_string)
        })
    };
    assert_eq!(word(&f, cx).as_deref(), Some("Ready"));

    std::fs::write(
        f.bin.join("state.json"),
        prs_state(&[pr_json(1, "Ready one", "feat/1", "DIRTY")]).to_string(),
    )
    .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(61));
    cx.run_until_parked();
    assert_eq!(word(&f, cx).as_deref(), Some("Conflicts"));
}

/// Moves focus with `key` (Tab or Shift-Tab) until the element `id` has keyboard focus.
fn tab_to(f: &Fixture, cx: &mut TestAppContext, key: &str, id: &str) {
    for _ in 0..60 {
        let focused = f.update(cx, |window, _| {
            window.try_find(id.to_string()).and_then(|e| e.focused()) == Some(true)
        });
        if focused {
            return;
        }
        f.update(cx, |window, cx| window.press(key, cx));
        cx.run_until_parked();
    }
    panic!("{key} never reached {id}");
}

fn focused(f: &Fixture, cx: &mut TestAppContext, id: &str) -> bool {
    f.update(cx, |window, _| {
        window.try_find(id.to_string()).and_then(|e| e.focused()) == Some(true)
    })
}

/// Tab reaches the second row, Enter opens it and Esc comes back to it.
fn open_and_return_from_the_keyboard(
    f: &Fixture,
    cx: &mut TestAppContext,
    prefix: &str,
    loaded: &str,
) {
    // The Terminal composer keeps Tab for the shell, so the panel after it is reached
    // backwards from the titlebar.
    f.update(cx, |window, cx| window.press("tab", cx));
    tab_to(f, cx, "shift-tab", &format!("{prefix}1"));
    f.update(cx, |window, cx| window.press("tab", cx));
    cx.run_until_parked();
    assert!(
        focused(f, cx, &format!("{prefix}2")),
        "Tab moves to the next row"
    );

    f.update(cx, |window, cx| window.press("enter", cx));
    cx.run_until_parked();
    f.update(cx, |window, _| {
        assert!(
            window.try_find(loaded.to_string()).is_some(),
            "Enter opens the row"
        );
    });

    f.update(cx, |window, cx| window.press("escape", cx));
    cx.run_until_parked();
    assert!(
        focused(f, cx, &format!("{prefix}2")),
        "Esc returns to the list with the same row focused"
    );
}

#[gpui_kit::test]
fn pull_request_rows_open_and_return_from_the_keyboard(cx: &mut TestAppContext) {
    let f = open_panel(cx, &prs_state(&many_prs(3)));
    f.update(cx, |window, cx| window.click("dock-tab-prs", cx));
    cx.run_until_parked();
    open_and_return_from_the_keyboard(&f, cx, "pr-row-", "pr-detail-loaded");
}

#[gpui_kit::test]
fn issue_rows_open_and_return_from_the_keyboard(cx: &mut TestAppContext) {
    let f = open_panel(cx, &issues_state(&many_issues(3)));
    f.update(cx, |window, cx| window.click("dock-tab-issues", cx));
    cx.run_until_parked();
    open_and_return_from_the_keyboard(&f, cx, "issue-row-", "issue-detail-loaded");
}

/// Types `query` into the search field `search_id` and lets the search run.
fn search(f: &Fixture, cx: &mut TestAppContext, search_id: &str, query: &str) {
    f.update(cx, |window, cx| window.click(search_id.to_string(), cx));
    f.update(cx, |window, cx| window.input(query, cx));
    settle(cx);
}

fn count_labelled(f: &Fixture, cx: &mut TestAppContext, label: &str) -> usize {
    f.update(cx, |window, _| {
        window
            .elements()
            .iter()
            .filter(|e| e.label() == Some(label))
            .count()
    })
}

#[gpui_kit::test]
fn a_pull_request_search_with_no_results_offers_clear_search(cx: &mut TestAppContext) {
    let f = open_panel(cx, &prs_state(&many_prs(2)));
    f.update(cx, |window, cx| window.click("dock-tab-prs", cx));
    cx.run_until_parked();
    search(&f, cx, "prs-search", "nothing like this");
    f.update(cx, |window, _| {
        assert_eq!(window.find("prs-empty-clear").label(), Some("Clear search"));
        assert!(window.try_find("pr-row-1").is_none());
    });
    f.update(cx, |window, cx| window.click("prs-empty-clear", cx));
    settle(cx);
    f.update(cx, |window, _| {
        assert!(window.try_find("pr-row-1").is_some(), "the list comes back");
    });
}

#[gpui_kit::test]
fn an_issue_search_with_no_results_offers_clear_search(cx: &mut TestAppContext) {
    let f = open_panel(cx, &issues_state(&many_issues(2)));
    search(&f, cx, "issues-search", "nothing like this");
    f.update(cx, |window, _| {
        assert_eq!(
            window.find("issues-empty-clear").label(),
            Some("Clear search")
        );
    });
    f.update(cx, |window, cx| window.click("issues-empty-clear", cx));
    settle(cx);
    f.update(cx, |window, _| {
        assert!(
            window.try_find("issue-row-1").is_some(),
            "the list comes back"
        );
    });
}

#[gpui_kit::test]
fn an_empty_list_shows_a_single_new_button(cx: &mut TestAppContext) {
    let f = open_panel(cx, &issues_state(&[]));
    assert_eq!(count_labelled(&f, cx, "New issue"), 1);
    f.update(cx, |window, cx| window.click("dock-tab-prs", cx));
    cx.run_until_parked();
    assert_eq!(count_labelled(&f, cx, "New pull request"), 1);
}

/// The Mine toggle with `id` is off, then on after a click: on, it is checked and shows a
/// check mark, so it is wider, not only another colour.
fn assert_mine_toggles_by_more_than_colour(f: &Fixture, cx: &mut TestAppContext, id: &'static str) {
    let off = f.update(cx, |window, _| window.find(id));
    assert_eq!(off.checked(), Some(false), "Mine starts off");
    f.update(cx, |window, cx| window.click(id, cx));
    settle(cx);
    let on = f.update(cx, |window, _| window.find(id));
    assert_eq!(on.checked(), Some(true), "Mine is on");
    assert!(
        on.bounds().size.width > off.bounds().size.width,
        "on shows a check mark: {:?} vs {:?}",
        on.bounds(),
        off.bounds()
    );
}

#[gpui_kit::test]
fn the_pull_request_mine_filter_differs_by_more_than_colour(cx: &mut TestAppContext) {
    let f = open_panel(cx, &prs_state(&many_prs(2)));
    f.update(cx, |window, cx| window.click("dock-tab-prs", cx));
    cx.run_until_parked();
    assert_mine_toggles_by_more_than_colour(&f, cx, "prs-filter-mine");
}

#[gpui_kit::test]
fn the_issue_filter_is_a_state_choice_and_an_assigned_to_me_toggle(cx: &mut TestAppContext) {
    let f = open_panel(cx, &issues_state(&many_issues(2)));
    f.update(cx, |window, _| {
        assert_eq!(window.find("issues-filter-state").label(), Some("Open"));
    });
    assert_mine_toggles_by_more_than_colour(&f, cx, "issues-filter-mine");
    let last = f.calls_starting(&["issue", "list"]).pop().unwrap();
    assert!(
        last.windows(2).any(|w| w == ["--assignee", "@me"]),
        "Mine asks for the issues assigned to me: {last:?}"
    );
    f.update(cx, |window, _| {
        assert_eq!(
            window.find("issues-filter-state").label(),
            Some("Open"),
            "the state choice stays apart from Mine"
        );
    });
}

/// Every row shown in `list_id` ends before the scrollbar gutter begins.
fn assert_scrollbar_clear_of_rows(
    f: &Fixture,
    cx: &mut TestAppContext,
    list_id: &str,
    prefix: &str,
    count: u32,
) {
    f.update(cx, |window, _| {
        let gutter = window.find(format!("{list_id}-scrollbar")).bounds();
        let list = window.find(list_id.to_string()).bounds();
        assert!(
            gutter.size.width > gpui_kit::px(0.0),
            "the list has a scrollbar gutter"
        );
        assert!(
            gutter.right() <= list.right(),
            "the gutter sits inside the list"
        );
        let mut seen = 0;
        for n in 1..=count {
            if let Some(row) = window.try_find(format!("{prefix}{n}")) {
                seen += 1;
                assert!(
                    row.bounds().right() <= gutter.left(),
                    "{prefix}{n} {:?} runs under the scrollbar {gutter:?}",
                    row.bounds()
                );
            }
        }
        assert!(seen > 0, "rows are shown");
    });
}

#[gpui_kit::test]
fn no_scrollbar_covers_a_row(cx: &mut TestAppContext) {
    let mut issues = many_issues(30);
    issues[0]["labels"] = serde_json::json!([
        {"name": "a very long label name that runs to the edge", "color": "cfd3d7"},
        {"name": "another long label", "color": "0075ca"},
    ]);
    let f = open_panel(cx, &issues_state(&issues));
    assert_scrollbar_clear_of_rows(&f, cx, "issues-list-scroll", "issue-row-", 30);

    let f = open_panel(cx, &prs_state(&many_prs(30)));
    f.update(cx, |window, cx| window.click("dock-tab-prs", cx));
    cx.run_until_parked();
    assert_scrollbar_clear_of_rows(&f, cx, "prs-list-scroll", "pr-row-", 30);
}

#[gpui_kit::test]
fn the_right_panel_is_named_issues_and_pull_requests(cx: &mut TestAppContext) {
    let f = open_panel(cx, &issues_state(&[]));
    f.update(cx, |window, _| {
        assert_eq!(
            window.find("workspace-tools-dock").label(),
            Some("Issues and pull requests")
        );
        assert_eq!(window.find("dock-tab-issues").label(), Some("Issues"));
        assert_eq!(window.find("dock-tab-prs").label(), Some("Pull requests"));
    });
}
