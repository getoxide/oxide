use std::time::{Duration, Instant};

use gpui_kit::Task;
use oxide_core::{MergeState, PullRequest, PullRequestListStatus};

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

fn key() -> ListKey {
    (Some(1), false, String::new())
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

    model.replace_list(vec![pr(1)], (Some(1), true, String::new()), Instant::now());

    assert_eq!(model.list_refresh_pulse_gen, 0);
    assert_eq!(model.pr_list_generation, generation + 1);
}
