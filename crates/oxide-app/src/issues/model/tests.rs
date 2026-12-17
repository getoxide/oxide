use oxide_core::IssueSummary;

use super::list::IssueList;

fn summary(number: u32) -> IssueSummary {
    IssueSummary {
        number,
        title: format!("Issue {number}"),
        state: "OPEN".to_string(),
        state_reason: String::new(),
        author: "octocat".to_string(),
        url: format!("https://github.com/org/repo/issues/{number}"),
        comments_count: 0,
        created_at: "2026-01-01T00:00:00Z".to_string(),
        labels: vec![],
        assignees: vec![],
        parent: None,
        sub_issues_total: 0,
        sub_issues_completed: 0,
        blocked_by_count: 0,
        status: None,
    }
}

fn list_of(numbers: &[u32]) -> IssueList {
    let mut list = IssueList::default();
    list.show(numbers.iter().copied().map(summary).collect());
    list
}

#[test]
fn the_keyboard_highlight_starts_at_the_first_issue_and_stops_at_both_ends() {
    let mut list = list_of(&[3, 2, 1]);
    assert_eq!(list.move_highlight(1), Some(0));
    assert_eq!(list.move_highlight(6), Some(2));
    assert_eq!(list.highlighted_number, Some(1));
    assert_eq!(list.move_highlight(-6), Some(0));
    assert_eq!(list.highlight_at(9), Some(2));

    let mut empty = IssueList::default();
    assert_eq!(empty.move_highlight(1), None);
    assert_eq!(empty.highlight_at(0), None);
}

#[test]
fn the_highlight_follows_its_issue_when_the_list_changes() {
    let mut list = list_of(&[3, 2, 1]);
    list.highlight_at(1);
    list.show(vec![summary(4), summary(3), summary(2)]);
    assert_eq!(
        (list.highlighted_ix, list.highlighted_number),
        (Some(2), Some(2))
    );

    // Its issue is gone: the highlight keeps its row.
    list.show(vec![summary(5)]);
    assert_eq!(
        (list.highlighted_ix, list.highlighted_number),
        (Some(0), Some(5))
    );

    // The row goes first, then the issue it was on.
    assert!(list.clear_highlight());
    assert_eq!(list.highlighted_number, Some(5));
    assert!(list.clear_highlight());
    assert!(!list.clear_highlight());
    list.show(vec![summary(6)]);
    assert_eq!(list.highlighted_number, None);
}

#[test]
fn only_the_latest_request_is_current_and_a_new_list_is_a_new_generation() {
    let mut list = IssueList::default();
    let first = list.next_request();
    let second = list.next_request();
    assert!(!list.is_current(first));
    assert!(list.is_current(second));

    let before = list.generation;
    list.show(vec![summary(1)]);
    assert_ne!(list.generation, before);

    list.awaiting_prefetch = true;
    let drawn = list.generation;
    list.reset();
    assert!(list.issues.is_empty());
    assert!(!list.is_current(second));
    assert!(!list.awaiting_prefetch);
    assert_ne!(list.generation, drawn);
}

#[test]
fn a_cached_list_is_keyed_by_its_filters_and_trimmed_search() {
    let mut list = IssueList::default();
    list.closed_filter = true;
    assert_eq!(list.cache_key("  bug "), (true, false, "bug".to_string()));
    assert!(list.is_filtered(""));
    list.closed_filter = false;
    assert!(!list.is_filtered("  "));
    assert!(list.is_filtered("bug"));
}
