//! Pure helpers for pull request reviews, checks, merge readiness, and creation errors.

use oxide_core::{
    CheckState, MergeState, PullRequestCheck, PullRequestPhase, PullRequestReviewer,
    ReviewDecision, ReviewState,
};

pub fn review_summary(
    decision: Option<ReviewDecision>,
    reviewers: &[PullRequestReviewer],
) -> &'static str {
    match decision {
        Some(ReviewDecision::Approved) => "Approved",
        Some(ReviewDecision::ChangesRequested) => "Changes requested",
        Some(ReviewDecision::ReviewRequired) => "Review required",
        None => {
            if reviewers
                .iter()
                .any(|r| r.state == ReviewState::ChangesRequested)
            {
                "Changes requested"
            } else if reviewers.iter().any(|r| r.state == ReviewState::Approved) {
                "Approved"
            } else if reviewers.iter().any(|r| r.state == ReviewState::Requested) {
                "Review requested"
            } else {
                "No reviews"
            }
        }
    }
}

pub fn checks_summary(checks: &[PullRequestCheck]) -> (usize, usize, usize) {
    let mut passed = 0;
    let mut failed = 0;
    let mut pending = 0;
    for check in checks {
        match check.state {
            CheckState::Success | CheckState::Neutral | CheckState::Skipped => passed += 1,
            CheckState::Failure => failed += 1,
            CheckState::Pending => pending += 1,
        }
    }
    (passed, failed, pending)
}

pub fn merge_state_message(state: MergeState, phase: PullRequestPhase) -> &'static str {
    match phase {
        PullRequestPhase::Merged => "Merged",
        PullRequestPhase::Closed => "Closed without merging",
        PullRequestPhase::Draft => "Draft pull request — mark ready for review to merge.",
        PullRequestPhase::Open => match state {
            MergeState::Clean => "Ready to merge",
            MergeState::Conflicting => "This branch has conflicts that must be resolved.",
            MergeState::Behind => "This branch is behind the base branch.",
            MergeState::Blocked => "Merging is blocked by required checks or reviews.",
            MergeState::Unstable => "Some non-required checks failed.",
            MergeState::Unknown => "Checking mergeability…",
        },
    }
}

pub fn format_create_pr_error(err: &str) -> String {
    let trimmed = err.trim();
    if trimmed.contains("already exists") {
        "A pull request already exists for this branch.".to_string()
    } else if trimmed.contains("No commits between") {
        "There are no commits between the base and head branches.".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_reviews_and_checks() {
        assert_eq!(
            review_summary(Some(ReviewDecision::Approved), &[]),
            "Approved"
        );
        let reviewers = vec![PullRequestReviewer {
            login: "alice".to_string(),
            state: ReviewState::Requested,
        }];
        assert_eq!(review_summary(None, &reviewers), "Review requested");

        let checks = vec![
            PullRequestCheck {
                name: "ci".to_string(),
                state: CheckState::Success,
                url: None,
                required: true,
            },
            PullRequestCheck {
                name: "lint".to_string(),
                state: CheckState::Failure,
                url: None,
                required: false,
            },
            PullRequestCheck {
                name: "build".to_string(),
                state: CheckState::Pending,
                url: None,
                required: true,
            },
        ];
        assert_eq!(checks_summary(&checks), (1, 1, 1));
    }

    #[test]
    fn maps_merge_state_and_create_errors() {
        assert_eq!(
            merge_state_message(MergeState::Clean, PullRequestPhase::Open),
            "Ready to merge"
        );
        assert_eq!(
            merge_state_message(MergeState::Behind, PullRequestPhase::Draft),
            "Draft pull request — mark ready for review to merge."
        );
        assert_eq!(
            format_create_pr_error("a pull request already exists for branch"),
            "A pull request already exists for this branch."
        );
    }
}
