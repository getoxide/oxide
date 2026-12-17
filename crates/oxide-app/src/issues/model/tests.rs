use oxide_core::{IssueDetail, IssueSummary, ReactionContent, TimelineComment, TimelineItem};

use super::detail::{IssueDetailSlot, IssueDetailTab, OpenIssue, SlotChange};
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

fn detail(number: u32, body: &str, comments: &[&str]) -> IssueDetail {
    IssueDetail {
        number,
        title: format!("Issue {number}"),
        body: body.to_string(),
        state: "OPEN".to_string(),
        state_reason: String::new(),
        author: "octocat".to_string(),
        url: format!("https://github.com/org/repo/issues/{number}"),
        created_at: "2026-01-01T00:00:00Z".to_string(),
        labels: vec![],
        assignees: vec![],
        viewer: "me".to_string(),
        node_id: format!("I_{number}"),
        participants: vec![],
        timeline: comments
            .iter()
            .map(|id| {
                TimelineItem::Comment(TimelineComment {
                    id: (*id).to_string(),
                    author: "octocat".to_string(),
                    body: "text".to_string(),
                    created_at: "2026-01-01T00:00:00Z".to_string(),
                    reactions: Some(vec![]),
                })
            })
            .collect(),
        timeline_truncated: false,
        reactions: vec![],
        signed_images: vec![],
        parent: None,
        sub_issues_total: 0,
        sub_issues_completed: 0,
        sub_issues: vec![],
        blocked_by_count: 0,
        blocked_by: vec![],
        blocking: vec![],
        status: None,
        statuses: vec![],
    }
}

#[test]
fn each_tab_of_an_issue_has_its_own_rows() {
    let mut open = OpenIssue::default();
    open.show_another();
    assert_eq!(
        open.show(detail(1, "", &["a", "b"]), 0),
        SlotChange::Reset(1)
    );
    assert_eq!(open.slots, [IssueDetailSlot::People]);

    assert_eq!(open.set_tab(IssueDetailTab::Conversation), Some(3));
    assert_eq!(
        open.slots,
        [
            IssueDetailSlot::Timeline(0),
            IssueDetailSlot::Timeline(1),
            IssueDetailSlot::Composer
        ]
    );
    assert_eq!(open.set_tab(IssueDetailTab::Conversation), None);

    assert_eq!(open.set_tab(IssueDetailTab::Description), Some(2));
    assert_eq!(
        open.slots,
        [
            IssueDetailSlot::DescriptionEmpty,
            IssueDetailSlot::DescriptionFooter
        ]
    );
    open.editing_body = true;
    assert_eq!(open.sync_slots(2), SlotChange::Splice(0..2, 1));
    assert_eq!(open.slots, [IssueDetailSlot::DescriptionEditor]);
}

#[test]
fn a_refreshed_issue_splices_only_its_changed_rows_and_another_issue_starts_over() {
    let mut open = OpenIssue::default();
    open.show_another();
    open.show(detail(1, "", &["a"]), 0);
    open.set_tab(IssueDetailTab::Conversation);

    assert_eq!(
        open.show(detail(1, "", &["a", "b"]), 2),
        SlotChange::Splice(1..1, 1)
    );
    assert_eq!(
        open.show(detail(1, "", &["a", "b"]), 3),
        SlotChange::Unchanged
    );
    // The view's rows fell out of step with the model's.
    assert_eq!(open.show(detail(1, "", &["a"]), 0), SlotChange::Reset(2));

    open.toggle_collapsed("a");
    open.sub_issues_open = false;
    let drawn = open.scroll_generation;
    open.show_another();
    assert_ne!(open.scroll_generation, drawn);
    assert_eq!(open.tab, IssueDetailTab::Details);
    assert!(open.collapsed_comments.is_empty());
    assert!(open.sub_issues_open);
}

#[test]
fn closing_an_issue_drops_it_and_the_answers_still_on_their_way() {
    let mut open = OpenIssue::default();
    open.show(detail(1, "body", &[]), 0);
    let request = open.next_request();
    open.loading = true;
    open.close();
    assert!(open.detail.is_none());
    assert!(open.slots.is_empty());
    assert!(!open.loading);
    assert!(!open.is_current(request));
}

#[test]
fn a_reaction_shows_before_github_answers() {
    let mut open = OpenIssue::default();
    open.show(detail(1, "", &["a"]), 0);
    assert!(open.toggle_reaction("I_1", ReactionContent::ThumbsUp, true));
    assert!(open.toggle_reaction("a", ReactionContent::Heart, true));
    let shown = open.detail.as_ref().expect("detail");
    assert_eq!(shown.reactions.len(), 1);
    let TimelineItem::Comment(comment) = &shown.timeline[0] else {
        panic!("a comment");
    };
    assert_eq!(comment.reactions.as_ref().map(Vec::len), Some(1));
    assert_eq!(open.comment_row("a"), None);
    open.set_tab(IssueDetailTab::Conversation);
    assert_eq!(open.comment_row("a"), Some(0));
}
