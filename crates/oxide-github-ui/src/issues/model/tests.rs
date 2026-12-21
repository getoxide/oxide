use oxide_core::{
    FormAnswer, IssueDetail, IssueSummary, PullRequestCandidates, PullRequestLabel,
    ReactionContent, TimelineComment, TimelineItem, parse_issue_templates,
};

use super::compose::{Compose, IssueField, NewIssue};
use super::detail::{IssueDetailSlot, IssueDetailTab, OpenIssue, SlotChange};
use super::list::IssueList;
use super::{Back, ContextSwitch, IssuesMode, IssuesModel, UnsentText};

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

/// A model showing `number` in Terminal 1's dock of Project 1.
fn showing(number: u32) -> IssuesModel {
    let mut model = IssuesModel::default();
    model.switch_context(Some(1), Some(1));
    model.open(number);
    model.begin_detail(number);
    model
}

#[test]
fn moving_back_walks_the_opened_issues_and_ends_on_the_list() {
    let mut model = showing(3);
    model.open(7);
    model.begin_detail(7);
    model.open(7);
    assert_eq!(model.back(), Back::Issue(3));
    model.begin_detail(3);
    model.list.show(vec![summary(4), summary(3)]);
    assert_eq!(model.back(), Back::List);
    assert_eq!(model.mode, IssuesMode::List);
    assert_eq!(model.list.highlighted_number, Some(3));
}

#[test]
fn a_dock_reopens_what_its_terminal_had_open_in_the_project() {
    let mut model = showing(3);
    assert_eq!(
        model.switch_context(Some(1), Some(1)),
        ContextSwitch::Unchanged
    );
    assert_eq!(
        model.switch_context(Some(2), Some(1)),
        ContextSwitch::SameProject { reopen: None }
    );
    assert_eq!(
        model.switch_context(Some(1), Some(2)),
        ContextSwitch::OtherProject { reopen: None }
    );
    assert_eq!(model.mode, IssuesMode::List);
    assert_eq!(
        model.switch_context(Some(1), Some(1)),
        ContextSwitch::OtherProject { reopen: Some(3) }
    );

    // Back on the list, there is nothing to reopen.
    model.reset_to_list();
    model.switch_context(Some(1), Some(2));
    assert_eq!(
        model.switch_context(Some(1), Some(1)),
        ContextSwitch::OtherProject { reopen: None }
    );
}

#[test]
fn unsaved_title_and_body_edits_wait_for_their_terminal() {
    let mut model = showing(3);
    model.open.editing_title = true;
    model.park_edits("New title".to_string(), "typed body".to_string());
    model.switch_context(Some(2), Some(1));
    assert!(model.restore_edits().is_none());

    model.switch_context(Some(1), Some(1));
    model.begin_detail(3);
    let edits = model.restore_edits().expect("parked edits");
    assert_eq!(
        (edits.title.as_deref(), edits.body),
        (Some("New title"), None)
    );
    assert!(model.open.editing_title);
    assert!(model.restore_edits().is_none());
}

#[test]
fn unsent_comment_text_stays_with_its_issue() {
    let mut model = showing(3);
    let typed = |comment: &str, editing: &str| (comment.to_string(), editing.to_string());
    assert_eq!(
        model.swap_unsent(|| typed("", "")),
        Some(UnsentText::default())
    );
    assert_eq!(model.swap_unsent(|| typed("half", "")), None);

    model.open.editing_comment = Some("c1".to_string());
    model.begin_detail(4);
    assert_eq!(
        model.swap_unsent(|| typed("half a reply", "reworded")),
        Some(UnsentText::default())
    );
    assert_eq!(model.open.editing_comment, None);

    model.begin_detail(3);
    let back = model.swap_unsent(|| typed("", "")).expect("restored");
    assert_eq!(back.comment, "half a reply");
    assert_eq!(
        back.editing,
        Some(("c1".to_string(), "reworded".to_string()))
    );
    assert_eq!(model.open.editing_comment.as_deref(), Some("c1"));
}

fn labelled(names: &[&str]) -> PullRequestCandidates {
    PullRequestCandidates {
        users: vec![],
        labels: names
            .iter()
            .map(|name| PullRequestLabel {
                name: name.to_string(),
                color: "d73a4a".to_string(),
            })
            .collect(),
        repository: "acme/app".to_string(),
        viewer: "me".to_string(),
    }
}

fn bug_form() -> oxide_core::IssueTemplateSet {
    parse_issue_templates(&[oxide_core::IssueTemplateFile {
        name: "bug.yml".to_string(),
        content: "name: Bug\ndescription: d\ntitle: \"[Bug] \"\nlabels: [bug, gone]\nbody:\n  - type: input\n    id: version\n    attributes:\n      label: Version\n    validations:\n      required: true\n"
            .to_string(),
    }])
}

#[test]
fn a_new_issue_needs_a_title_and_says_so_until_it_has_one() {
    let mut compose = Compose::default();
    compose.choose(None, None);
    assert!(
        !compose.is_flagged(&IssueField::Title, ""),
        "not before trying"
    );
    assert_eq!(compose.new_issue("  ", "body"), Err(IssueField::Title));
    assert!(compose.is_flagged(&IssueField::Title, ""));
    assert!(!compose.is_flagged(&IssueField::Title, "T"));

    compose.assignees.push("octocat".to_string());
    assert_eq!(
        compose.new_issue(" Title ", " body "),
        Ok(NewIssue {
            title: "Title".to_string(),
            body: "body".to_string(),
            labels: vec![],
            assignees: vec!["octocat".to_string()],
        })
    );
}

#[test]
fn a_form_template_fills_the_issue_and_names_the_first_missing_answer() {
    let mut compose = Compose::default();
    let set = bug_form();
    compose.templates_loaded(set.clone());
    assert!(compose.shows_chooser());

    compose.choose(Some(set.templates[0].clone()), Some(&labelled(&["bug"])));
    assert!(!compose.shows_chooser());
    assert_eq!(compose.labels, ["bug"], "only labels the repository has");
    let version = IssueField::Answer("version".to_string());
    assert_eq!(compose.new_issue("Title", "ignored"), Err(version.clone()));
    assert!(compose.is_flagged(&version, "Title"));

    compose
        .answers
        .insert("version".to_string(), FormAnswer::Text("1.0".to_string()));
    assert!(!compose.is_flagged(&version, "Title"));
    let issue = compose.new_issue("Title", "ignored").expect("valid");
    assert!(issue.body.contains("1.0"), "{}", issue.body);
}

#[test]
fn a_template_counts_as_changed_only_once_the_user_edits_it() {
    let mut compose = Compose::default();
    let set = bug_form();
    compose.templates_loaded(set.clone());
    assert!(!compose.changed("", ""), "nothing was started");

    compose.choose(Some(set.templates[0].clone()), Some(&labelled(&["bug"])));
    assert!(!compose.changed("[Bug] ", ""));
    assert!(compose.changed("[Bug] Crash", ""));
    compose
        .answers
        .insert("version".to_string(), FormAnswer::Text("1.0".to_string()));
    assert!(compose.changed("[Bug]", ""));
}

#[test]
fn looking_at_the_templates_again_keeps_the_form_until_another_is_chosen() {
    let mut compose = Compose::default();
    let set = bug_form();
    compose.templates_loaded(set.clone());
    assert!(!compose.keep_template(), "there is no form to go back to");

    compose.choose(Some(set.templates[0].clone()), None);
    compose.labels.push("ui".to_string());
    compose.change_template();
    assert!(compose.shows_chooser());
    assert!(compose.keep_template());
    assert!(!compose.shows_chooser());
    assert_eq!(compose.labels, ["bug", "gone", "ui"]);

    compose.change_template();
    compose.choose(None, None);
    assert!(!compose.shows_chooser());
    assert!(compose.labels.is_empty());
}

#[test]
fn a_repository_without_templates_opens_the_blank_form() {
    let mut compose = Compose::default();
    compose.templates_loaded(parse_issue_templates(&[]));
    assert_eq!(compose.chosen_template, Some(None));
    assert!(!compose.has_choice());
    compose.restart();
    assert_eq!(
        compose.chosen_template,
        Some(None),
        "known before asking again"
    );
}

#[test]
fn templates_that_cannot_be_read_leave_the_blank_form_until_they_can() {
    let mut compose = Compose::default();
    compose.templates_failed("offline".to_string());
    assert_eq!(compose.chosen_template, Some(None));
    assert_eq!(compose.templates_error.as_deref(), Some("offline"));

    compose.templates_recovered(bug_form(), "Typed", "");
    assert_eq!(compose.templates_error, None);
    assert!(!compose.shows_chooser(), "what was typed stays");
    assert!(compose.has_choice());

    let mut untouched = Compose::default();
    untouched.templates_failed("offline".to_string());
    untouched.templates_recovered(bug_form(), "", "");
    assert!(untouched.shows_chooser());
}

#[test]
fn a_form_set_aside_keeps_its_choices_until_the_form_opens_again() {
    let mut compose = Compose::default();
    compose.templates_loaded(bug_form());
    assert!(compose.set_aside().is_none(), "no form was started");

    compose.choose(None, None);
    compose.labels.push("bug".to_string());
    compose.change_template();
    let aside = compose.set_aside().expect("a started form");
    assert_eq!(aside.labels, ["bug"]);
    assert!(!aside.shows_chooser());
    assert!(compose.labels.is_empty());
    assert!(
        compose.templates.is_some(),
        "the last templates show at once"
    );
}
