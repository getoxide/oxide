use std::time::{Duration, Instant};

use gpui_kit::Task;
use oxide_core::{
    CheckState, MergeMethod, MergeState, PullRequest, PullRequestDetail, PullRequestDraft,
    PullRequestListStatus, PullRequestPhase, ReactionContent,
};

use super::*;

fn pr(number: u32) -> PullRequest {
    PullRequest {
        number,
        title: format!("PR {number}"),
        url: format!("https://github.com/org/repo/pull/{number}"),
        draft: false,
        base: "main".to_string(),
        head: format!("feat/{number}"),
        cross_repository: false,
        author: "author".to_string(),
        created_at: "2026-01-01T00:00:00Z".to_string(),
        status: None,
    }
}

fn pr_with_conflicts(number: u32, merge_state: MergeState) -> PullRequest {
    PullRequest {
        status: Some(PullRequestListStatus {
            checks: Vec::new(),
            merge_state,
            review_decision: None,
            viewer_is_admin: false,
        }),
        ..pr(number)
    }
}

fn merge_state(model: &PullRequestsModel, number: u32) -> Option<MergeState> {
    model
        .prs
        .iter()
        .find(|pr| pr.number == number)
        .and_then(|pr| pr.status.as_ref())
        .map(|status| status.merge_state)
}

fn detail(number: u32, body: &str) -> PullRequestDetail {
    PullRequestDetail {
        pull_request: pr(number),
        phase: PullRequestPhase::Open,
        body: body.to_string(),
        head_sha: format!("sha-{number}"),
        checks: Vec::new(),
        merge_state: MergeState::Clean,
        review_decision: None,
        reviewers: Vec::new(),
        assignees: Vec::new(),
        labels: Vec::new(),
        additions: 10,
        deletions: 2,
        viewer: "viewer".to_string(),
        merge_methods: vec![MergeMethod::Squash, MergeMethod::Merge],
        default_merge_method: Some(MergeMethod::Squash),
        delete_branch_on_merge: true,
        viewer_can_merge: true,
        viewer_is_admin: false,
        changed_files: 1,
        node_id: format!("node-{number}"),
        participants: Vec::new(),
        timeline: Vec::new(),
        timeline_truncated: false,
        reactions: Vec::new(),
        signed_images: Vec::new(),
    }
}

/// A model of project 1 showing `number`, loaded.
fn showing(number: u32) -> PullRequestsModel {
    let mut model = PullRequestsModel {
        target: Some(GithubTarget::Project(1)),
        ..PullRequestsModel::default()
    };
    let fetch = model.begin_detail_fetch(number);
    model.show_while_fetching(number, None);
    assert!(model.is_current_fetch(fetch.request_id, &GithubTarget::Project(1), number));
    model.finish_detail_fetch(number, Ok((detail(number, "body"), None)));
    model
}

#[test]
fn fetching_another_pull_request_starts_on_overview_with_its_own_choices() {
    let mut model = showing(1);
    model.detail_tab = PrDetailTab::Conversation;
    model.auto_merge = true;
    model.collapsed_comments.insert("c1".to_string());

    assert!(!model.begin_detail_fetch(1).switching);
    assert_eq!(model.detail_tab, PrDetailTab::Conversation);
    assert!(model.auto_merge);

    assert!(model.begin_detail_fetch(2).switching);
    model.show_while_fetching(2, None);
    assert_eq!(model.mode, PrMode::Detail(2));
    assert_eq!(model.detail_tab, PrDetailTab::Overview);
    assert!(!model.auto_merge);
    assert!(model.collapsed_comments.is_empty());
    assert!(model.detail.is_none());
    assert!(model.detail_loading);
}

#[test]
fn a_cached_pull_request_shows_at_once_with_its_merge_choices_while_it_refreshes() {
    let mut model = PullRequestsModel {
        target: Some(GithubTarget::Project(1)),
        ..PullRequestsModel::default()
    };

    model.begin_detail_fetch(3);
    model.show_while_fetching(3, Some(detail(3, "cached")));

    assert!(!model.detail_loading);
    assert!(model.detail_refreshing);
    assert_eq!(model.selected_merge_method, Some(MergeMethod::Squash));
    assert!(model.delete_branch_on_merge);
}

#[test]
fn a_late_result_for_an_earlier_request_is_not_current() {
    let mut model = PullRequestsModel {
        target: Some(GithubTarget::Project(1)),
        ..PullRequestsModel::default()
    };
    let first = model.begin_detail_fetch(1);
    let second = model.begin_detail_fetch(2);

    assert!(!model.is_current_fetch(first.request_id, &GithubTarget::Project(1), 1));
    assert!(model.is_current_fetch(second.request_id, &GithubTarget::Project(1), 2));
    assert!(!model.is_current_fetch(second.request_id, &GithubTarget::Project(2), 2));
}

#[test]
fn a_failed_refresh_keeps_the_shown_pull_request_without_an_error() {
    let mut model = showing(1);
    model.finish_detail_fetch(1, Err("offline".to_string()));
    assert_eq!(model.error, None);

    model.begin_detail_fetch(2);
    model.show_while_fetching(2, None);
    model.finish_detail_fetch(2, Err("offline".to_string()));
    assert_eq!(model.error.as_deref(), Some("offline"));
}

#[test]
fn only_new_content_of_the_shown_pull_request_pulses() {
    let mut model = showing(1);

    model.set_detail(detail(1, "body"));
    assert_eq!(model.detail_refresh_pulse_gen, 0);
    model.set_detail(detail(1, "edited"));
    assert_eq!(model.detail_refresh_pulse_gen, 1);
    model.set_detail(detail(2, "other"));
    assert_eq!(model.detail_refresh_pulse_gen, 1);
}

#[test]
fn each_tab_lists_its_rows() {
    let mut model = showing(1);

    assert_eq!(
        model.detail_slots(),
        Some(vec![PrDetailSlot::MergeBox, PrDetailSlot::People])
    );
    model.detail_tab = PrDetailTab::Conversation;
    assert_eq!(model.detail_slots(), Some(vec![PrDetailSlot::Composer]));
    model.detail_tab = PrDetailTab::Description;
    model.set_detail(detail(1, "  "));
    assert_eq!(
        model.detail_slots(),
        Some(vec![
            PrDetailSlot::DescriptionEmpty,
            PrDetailSlot::DescriptionFooter
        ])
    );
    model.editing_body = true;
    assert_eq!(
        model.detail_slots(),
        Some(vec![PrDetailSlot::DescriptionEditor])
    );
}

#[test]
fn a_reaction_shows_before_github_answers() {
    let mut model = showing(1);

    assert!(model.toggle_reaction("node-1", ReactionContent::ThumbsUp, true));

    let reactions = &model.detail.as_ref().expect("shown").reactions;
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].content, ReactionContent::ThumbsUp);
}

#[test]
fn a_started_rerun_shows_its_failed_jobs_running_until_github_answers() {
    let job = |name: &str, state, run_id, timed_out| PullRequestCheck {
        name: name.to_string(),
        state,
        url: None,
        required: false,
        timed_out,
        run_id: Some(run_id),
    };
    let mut model = showing(1);
    let mut failed = detail(1, "body");
    failed.merge_state = MergeState::Blocked;
    failed.checks = vec![
        job("mac", CheckState::Failure, 7, true),
        job("gate", CheckState::Failure, 7, false),
        job("lint", CheckState::Success, 7, false),
        job("other", CheckState::Failure, 8, false),
    ];
    model.set_detail(failed);
    assert_eq!(model.detail_cache.as_ref().expect("cache").rerun_runs, [7]);

    assert!(model.mark_rerun(2, &[7]).is_none(), "another pull request");
    let marked = model.mark_rerun(1, &[7]).expect("shown");

    let states: Vec<_> = marked
        .checks
        .iter()
        .map(|c| (c.state, c.timed_out))
        .collect();
    assert_eq!(
        states,
        [
            (CheckState::Pending, false),
            (CheckState::Pending, false),
            (CheckState::Success, false),
            (CheckState::Failure, false),
        ]
    );
    assert!(
        model
            .detail_cache
            .as_ref()
            .expect("cache")
            .rerun_runs
            .is_empty()
    );
    assert!(model.checks_poll_due());

    // GitHub still reports the old failures: it is asked again, a limited number of times.
    let mut stale = marked;
    for check in &mut stale.checks {
        check.state = CheckState::Failure;
    }
    model.set_detail(stale);
    assert_eq!((0..20).filter(|_| model.checks_poll_due()).count(), 10);
}

#[test]
fn an_unknown_merge_state_is_polled_a_limited_number_of_times() {
    let mut model = showing(1);
    assert!(!model.checks_poll_due());

    let mut unknown = detail(1, "body");
    unknown.merge_state = MergeState::Unknown;
    model.set_detail(unknown);

    assert_eq!((0..20).filter(|_| model.checks_poll_due()).count(), 10);
}

#[test]
fn unsent_text_stays_with_the_pull_request_it_was_typed_on() {
    let mut model = showing(1);
    let first = model.hold_unsent(UnsentText::default).expect("first hold");
    assert!(first.comment.is_empty());
    assert!(model.hold_unsent(|| unreachable!()).is_none());

    model.begin_detail_fetch(2);
    let second = model
        .hold_unsent(|| UnsentText {
            comment: "about one".to_string(),
            editing: None,
        })
        .expect("switched");
    assert!(second.comment.is_empty());

    model.begin_detail_fetch(1);
    let back = model
        .hold_unsent(UnsentText::default)
        .expect("switched back");
    assert_eq!(back.comment, "about one");
}

#[test]
fn closing_the_detail_forgets_it_and_outdates_its_fetch() {
    let mut model = showing(1);
    let fetch = model.begin_detail_fetch(1);

    model.close_detail();

    assert_eq!(model.mode, PrMode::List);
    assert!(model.detail.is_none());
    assert!(!model.detail_refreshing);
    assert!(!model.is_current_fetch(fetch.request_id, &GithubTarget::Project(1), 1));
}

fn parked(title: &str) -> ParkedCreate {
    ParkedCreate {
        title: title.to_string(),
        body: "body".to_string(),
        head: "feat/x".to_string(),
        base: "main".to_string(),
        draft: true,
    }
}

fn draft(head: &str, base: &str) -> PullRequestDraft {
    PullRequestDraft {
        title: "Suggested".to_string(),
        body: "Suggested body".to_string(),
        base: base.to_string(),
        head: head.to_string(),
        commits_beyond: Some(2),
        protected: false,
        heads: vec!["feat/y".to_string(), head.to_string()],
    }
}

/// A model of Terminal 1 in project 1.
fn in_terminal() -> PullRequestsModel {
    let mut model = PullRequestsModel::default();
    model.switch_context(Some(1), Some(1), None);
    model
}

#[test]
fn each_terminal_reopens_its_own_pull_request() {
    let mut model = in_terminal();
    model.begin_detail_fetch(7);

    assert_eq!(
        model.switch_context(Some(2), Some(1), None),
        ContextSwitch::SameProject(None)
    );
    model.close_detail();
    assert_eq!(
        model.switch_context(Some(1), Some(1), None),
        ContextSwitch::SameProject(Some(7))
    );
    assert_eq!(
        model.switch_context(Some(1), Some(1), None),
        ContextSwitch::Unchanged
    );
}

#[test]
fn another_project_starts_from_an_empty_list() {
    let mut model = in_terminal();
    model.replace_list(vec![pr(1)], key(), Instant::now());
    model.outcome = Some(("closed", 1));
    model.begin_detail_fetch(7);

    assert_eq!(
        model.switch_context(Some(1), Some(2), None),
        ContextSwitch::NewProject(None)
    );

    assert_eq!(model.mode, PrMode::List);
    assert!(model.prs.is_empty() && model.detail.is_none() && model.outcome.is_none());
    assert_eq!(
        model.switch_context(Some(1), Some(1), None),
        ContextSwitch::NewProject(Some(7))
    );
}

#[test]
fn a_pull_request_shown_in_another_terminal_waits_for_it() {
    let mut model = in_terminal();

    let p1 = GithubTarget::Project(1);
    assert!(model.show_pull_request(1, p1.clone(), 3));
    assert!(!model.show_pull_request(2, p1, 9));

    assert_eq!(
        model.switch_context(Some(2), Some(1), None),
        ContextSwitch::SameProject(Some(9))
    );
}

#[test]
fn a_form_left_half_filled_comes_back_when_opened_again() {
    let mut model = in_terminal();
    assert!(model.begin_create().is_some_and(|c| c.parked.is_none()));
    model.switch_context(Some(2), Some(1), Some(parked("Half")));
    model.switch_context(Some(1), Some(1), None);

    let create = model.begin_create().expect("in a project");

    assert_eq!(model.mode, PrMode::Create);
    assert!(model.create_draft_flag);
    assert_eq!(
        create.parked.as_ref().map(|p| p.title.as_str()),
        Some("Half")
    );
    let fields = model.load_draft(
        draft("feat/x", "develop"),
        Vec::new(),
        create.parked.as_ref(),
    );
    assert_eq!(fields.title, "Half");
    assert_eq!(model.create_base, "main");
    assert_eq!(model.base_branches, vec!["develop".to_string()]);
}

#[test]
fn a_fresh_form_takes_the_suggested_text_and_base() {
    let mut model = in_terminal();
    model.begin_create();

    let fields = model.load_draft(
        draft("feat/x", "develop"),
        vec!["main".to_string(), "develop".to_string()],
        None,
    );

    assert_eq!(
        (fields.title.as_str(), fields.body.as_str()),
        ("Suggested", "Suggested body")
    );
    assert_eq!(fields.head_index, Some(1));
    assert_eq!(fields.base_index, Some(1));
    assert_eq!(model.create_head, "feat/x");
    assert_eq!(model.commits_beyond, Some(2));
}

#[test]
fn a_blank_title_is_refused_before_anything_is_sent() {
    let mut model = in_terminal();
    model.begin_create();

    assert!(model.submit_create("  ", "body").is_none());
    assert_eq!(model.error.as_deref(), Some("Enter a pull request title."));
    assert!(!model.submitting);

    let input = model.submit_create(" Title ", "body").expect("titled");
    assert_eq!(input.title, "Title");
    assert!(model.submitting);
    assert_eq!(model.error, None);
}

#[test]
fn a_created_pull_request_opens_only_where_it_was_sent_from() {
    let mut model = in_terminal();
    model.begin_create();
    let p1 = GithubTarget::Project(1);
    assert!(model.settle_created(Some(1), p1.clone(), 4));

    model.switch_context(Some(2), Some(1), None);
    assert!(!model.settle_created(Some(1), p1, 5));
    assert_eq!(
        model.switch_context(Some(1), Some(1), None),
        ContextSwitch::SameProject(Some(5))
    );
}

fn key() -> ListKey {
    (Some(GithubTarget::Project(1)), false, String::new())
}

fn model_with(prs: Vec<PullRequest>) -> PullRequestsModel {
    let mut model = PullRequestsModel::default();
    model.replace_list(prs, key(), Instant::now());
    model
}

#[test]
fn highlight_steps_through_the_visible_pull_requests_and_stops_at_the_ends() {
    let mut model = model_with(vec![pr(1), pr(2), pr(3)]);

    assert!(model.move_highlight(1));
    assert_eq!(model.highlighted_pr, Some(2));
    assert!(model.highlight_edge(true));
    assert_eq!(model.highlighted_pr, Some(3));
    model.move_highlight(5);
    assert_eq!(model.highlighted_pr, Some(3));
    assert!(model.highlight_edge(false));
    assert_eq!(model.highlighted_pr, Some(1));
}

#[test]
fn highlight_moves_to_the_first_row_when_its_pull_request_leaves() {
    let mut model = model_with(vec![pr(1), pr(2)]);
    model.highlighted_pr = Some(2);

    model.replace_list(vec![pr(1)], key(), Instant::now());

    assert_eq!(model.highlighted_pr, Some(1));
}

#[test]
fn highlighted_row_is_offset_by_the_outcome_row() {
    let mut model = model_with(vec![pr(1), pr(2)]);
    model.highlighted_pr = Some(2);
    assert_eq!(model.highlighted_row(), Some(1));

    model.outcome = Some(("closed", 9));

    assert_eq!(model.highlighted_row(), Some(2));
}

#[test]
fn a_merged_pull_request_keeps_its_row_until_dismissed() {
    let mut model = model_with(vec![pr(1), pr(2), pr(3)]);
    let now = Instant::now();

    let (merged, index) = model.take_merged(2, now).expect("listed");
    model.linger_merged(merged, index, now, Duration::from_secs(5), Task::ready(()));

    assert_eq!(model.visible_pr_numbers(), vec![1, 2, 3]);
    assert_eq!(model.visible_pr_count(), 3);
    assert!(model.is_recently_merged(2));

    assert!(model.dismiss_recently_merged(2));
    assert_eq!(model.visible_pr_numbers(), vec![1, 3]);
    assert!(!model.dismiss_recently_merged(2));
}

#[test]
fn a_pull_request_leaving_the_list_marks_the_others_as_recomputing_then_gives_up() {
    let start = Instant::now();
    let mut model = model_with(vec![pr_with_conflicts(1, MergeState::Behind), pr(2)]);

    model.replace_list(vec![pr_with_conflicts(1, MergeState::Behind)], key(), start);

    assert_eq!(merge_state(&model, 1), Some(MergeState::Unknown));
    assert_eq!(
        model.conflicts_tick(start + Duration::from_secs(6)),
        ConflictsTick::Poll
    );
    assert_eq!(
        model.conflicts_tick(start + Duration::from_secs(60)),
        ConflictsTick::GaveUp
    );
    assert_eq!(merge_state(&model, 1), Some(MergeState::Behind));
    assert_eq!(
        model.conflicts_tick(start + Duration::from_secs(66)),
        ConflictsTick::Idle
    );

    // GitHub still has no answer: the card keeps the last known state.
    model.replace_list(
        vec![pr_with_conflicts(1, MergeState::Unknown)],
        key(),
        start + Duration::from_secs(70),
    );
    assert_eq!(merge_state(&model, 1), Some(MergeState::Behind));
}

#[test]
fn a_list_of_another_filter_does_not_count_as_a_change() {
    let mut model = model_with(vec![pr(1), pr(2)]);
    let generation = model.pr_list_generation;

    model.replace_list(
        vec![pr(1)],
        (Some(GithubTarget::Project(1)), true, String::new()),
        Instant::now(),
    );

    assert_eq!(model.list_refresh_pulse_gen, 0);
    assert_eq!(model.pr_list_generation, generation + 1);
}
