//! Pure helpers for pull request reviews, checks deduplication, merge requirements,
//! readiness verdict, and creation errors — matching upstream `pullRequestReview.ts`.

use std::collections::HashMap;

use oxide_core::{
    CheckState, MergeMethod, MergeState, PullRequestCheck, PullRequestPhase, PullRequestReviewer,
    ReviewDecision, ReviewState,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Warn,
    Bad,
    Neutral,
}

impl Tone {
    fn rank(self) -> u8 {
        match self {
            Tone::Bad => 0,
            Tone::Warn => 1,
            Tone::Neutral => 2,
            Tone::Ok => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeRequirementKind {
    Draft,
    Conflicts,
    Behind,
    Review,
    Checks,
}

impl MergeRequirementKind {
    fn rank(self) -> u8 {
        match self {
            MergeRequirementKind::Draft => 0,
            MergeRequirementKind::Conflicts => 1,
            MergeRequirementKind::Behind => 2,
            MergeRequirementKind::Review => 3,
            MergeRequirementKind::Checks => 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRequirement {
    pub kind: MergeRequirementKind,
    pub tone: Tone,
    pub title: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CheckCounts {
    pub failing: usize,
    pub pending: usize,
    pub passing: usize,
    pub neutral: usize,
    pub skipped: usize,
}

fn check_rank(state: CheckState) -> u8 {
    match state {
        CheckState::Failure => 0,
        CheckState::Pending => 1,
        CheckState::Success => 2,
        CheckState::Neutral => 3,
        CheckState::Skipped => 4,
    }
}

/// One entry per check name, worst state winning, failing first.
pub fn dedupe_checks(checks: &[PullRequestCheck]) -> Vec<PullRequestCheck> {
    let mut by_name: HashMap<&str, PullRequestCheck> = HashMap::new();
    for c in checks {
        let replace = match by_name.get(c.name.as_str()) {
            None => true,
            Some(seen) => check_rank(c.state) < check_rank(seen.state),
        };
        if replace {
            by_name.insert(c.name.as_str(), c.clone());
        }
    }
    let mut out: Vec<PullRequestCheck> = by_name.into_values().collect();
    out.sort_by(|a, b| {
        check_rank(a.state)
            .cmp(&check_rank(b.state))
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// Checks that decide the merge: the required ones when branch protection names any, else all.
pub fn deciding_checks(checks: &[PullRequestCheck]) -> Vec<PullRequestCheck> {
    let required: Vec<PullRequestCheck> = checks.iter().filter(|c| c.required).cloned().collect();
    if required.is_empty() {
        checks.to_vec()
    } else {
        required
    }
}

pub fn count_checks(checks: &[PullRequestCheck]) -> CheckCounts {
    let mut counts = CheckCounts::default();
    for c in dedupe_checks(checks) {
        match c.state {
            CheckState::Failure => counts.failing += 1,
            CheckState::Pending => counts.pending += 1,
            CheckState::Success => counts.passing += 1,
            CheckState::Neutral => counts.neutral += 1,
            CheckState::Skipped => counts.skipped += 1,
        }
    }
    counts
}

pub fn count_deciding_checks(checks: &[PullRequestCheck]) -> CheckCounts {
    count_checks(&deciding_checks(checks))
}

/// Formats check counts in GitHub's summary order: failing, neutral, skipped, running, passed.
pub fn describe_checks(counts: CheckCounts, separator: &str) -> String {
    let parts = [
        (counts.failing, "failing"),
        (counts.neutral, "neutral"),
        (counts.skipped, "skipped"),
        (counts.pending, "running"),
        (counts.passing, "passed"),
    ];
    parts
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, word)| format!("{n} {word}"))
        .collect::<Vec<_>>()
        .join(separator)
}

pub fn default_merge_method(
    allowed: &[MergeMethod],
    current: Option<MergeMethod>,
    preferred: Option<MergeMethod>,
) -> Option<MergeMethod> {
    if let Some(c) = current
        && allowed.contains(&c)
    {
        return Some(c);
    }
    if let Some(p) = preferred
        && allowed.contains(&p)
    {
        return Some(p);
    }
    allowed.first().copied()
}

pub fn merge_method_label(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "Create a merge commit",
        MergeMethod::Squash => "Squash and merge",
        MergeMethod::Rebase => "Rebase and merge",
    }
}

pub fn merge_method_help(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "All commits are added to the base branch through a merge commit.",
        MergeMethod::Squash => "The commits are combined into one commit on the base branch.",
        MergeMethod::Rebase => "The commits are rebased and added onto the base branch.",
    }
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("{n} {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// Merge box requirements, ordered worst-first just like GitHub and upstream Oxide Tauri.
pub fn merge_requirements(
    phase: PullRequestPhase,
    checks: &[PullRequestCheck],
    merge_state: MergeState,
    review_decision: Option<ReviewDecision>,
) -> Vec<MergeRequirement> {
    let mut rows = Vec::new();
    if phase == PullRequestPhase::Draft {
        rows.push(MergeRequirement {
            kind: MergeRequirementKind::Draft,
            tone: Tone::Neutral,
            title: "This pull request is still a draft".to_string(),
            detail: Some("Mark it ready for review to merge it.".to_string()),
        });
    }
    match review_decision {
        Some(ReviewDecision::ChangesRequested) => rows.push(MergeRequirement {
            kind: MergeRequirementKind::Review,
            tone: Tone::Bad,
            title: "Changes requested".to_string(),
            detail: Some("A reviewer asked for changes.".to_string()),
        }),
        Some(ReviewDecision::ReviewRequired) => rows.push(MergeRequirement {
            kind: MergeRequirementKind::Review,
            tone: Tone::Warn,
            title: "Review required".to_string(),
            detail: Some("An approving review is needed to merge.".to_string()),
        }),
        Some(ReviewDecision::Approved) => rows.push(MergeRequirement {
            kind: MergeRequirementKind::Review,
            tone: Tone::Ok,
            title: "Changes approved".to_string(),
            detail: None,
        }),
        None => {}
    }

    let deciding = count_deciding_checks(checks);
    if deciding.failing > 0 {
        rows.push(MergeRequirement {
            kind: MergeRequirementKind::Checks,
            tone: Tone::Bad,
            title: format!("{} failing", plural(deciding.failing, "check")),
            detail: Some("Open a failing check to see what went wrong.".to_string()),
        });
    } else if deciding.pending == 0 && !checks.is_empty() {
        rows.push(MergeRequirement {
            kind: MergeRequirementKind::Checks,
            tone: Tone::Ok,
            title: if deciding.passing > 0 {
                "All checks passed".to_string()
            } else {
                "All checks completed".to_string()
            },
            detail: None,
        });
    }

    match merge_state {
        MergeState::Conflicting => rows.push(MergeRequirement {
            kind: MergeRequirementKind::Conflicts,
            tone: Tone::Bad,
            title: "This branch has conflicts that must be resolved".to_string(),
            detail: Some("Check the branch out to resolve them, then push.".to_string()),
        }),
        MergeState::Behind => rows.push(MergeRequirement {
            kind: MergeRequirementKind::Behind,
            tone: Tone::Warn,
            title: "This branch is out of date with the base branch".to_string(),
            detail: None,
        }),
        MergeState::Unknown => {
            if matches!(phase, PullRequestPhase::Draft | PullRequestPhase::Open) {
                rows.push(MergeRequirement {
                    kind: MergeRequirementKind::Conflicts,
                    tone: Tone::Neutral,
                    title: "Checking for conflicts…".to_string(),
                    detail: Some("It is still being worked out. Reload in a moment.".to_string()),
                });
            }
        }
        MergeState::Clean | MergeState::Blocked | MergeState::Unstable => {
            rows.push(MergeRequirement {
                kind: MergeRequirementKind::Conflicts,
                tone: Tone::Ok,
                title: "No conflicts with the base branch".to_string(),
                detail: None,
            });
        }
    }

    rows.sort_by(|a, b| {
        a.tone
            .rank()
            .cmp(&b.tone.rank())
            .then_with(|| a.kind.rank().cmp(&b.kind.rank()))
    });
    rows
}

/// One-glance readiness verdict shown above the merge split button.
pub fn readiness(
    phase: PullRequestPhase,
    checks: &[PullRequestCheck],
    merge_state: MergeState,
    review_decision: Option<ReviewDecision>,
) -> (Tone, String) {
    let reqs = merge_requirements(phase, checks, merge_state, review_decision);
    let Some(first) = reqs.first() else {
        return (Tone::Neutral, "No checks reported".to_string());
    };
    if first.tone == Tone::Ok && count_deciding_checks(checks).pending > 0 {
        return (Tone::Warn, "Checks still running".to_string());
    }
    if first.tone == Tone::Ok {
        return (Tone::Ok, "Ready to merge".to_string());
    }
    (first.tone, first.title.clone())
}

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

    fn chk(name: &str, state: CheckState, required: bool) -> PullRequestCheck {
        PullRequestCheck {
            name: name.to_string(),
            state,
            url: None,
            required,
        }
    }

    #[test]
    fn dedupes_checks_worst_first_and_describes_counts() {
        let checks = vec![
            chk("ci", CheckState::Success, true),
            chk("ci", CheckState::Failure, true),
            chk("lint", CheckState::Skipped, false),
            chk("docs", CheckState::Neutral, false),
            chk("test", CheckState::Success, true),
        ];
        let deduped = dedupe_checks(&checks);
        assert_eq!(deduped.len(), 4);
        assert_eq!(deduped[0].name, "ci");
        assert_eq!(deduped[0].state, CheckState::Failure);

        let counts = count_checks(&checks);
        assert_eq!(
            describe_checks(counts, " · "),
            "1 failing · 1 neutral · 1 skipped · 1 passed"
        );
    }

    #[test]
    fn computes_merge_requirements_and_readiness() {
        let checks = vec![
            chk("ci", CheckState::Success, true),
            chk("optional", CheckState::Failure, false),
        ];
        let (tone, label) = readiness(
            PullRequestPhase::Open,
            &checks,
            MergeState::Clean,
            Some(ReviewDecision::Approved),
        );
        assert_eq!(tone, Tone::Ok);
        assert_eq!(label, "Ready to merge");

        let (warn_tone, warn_label) = readiness(
            PullRequestPhase::Open,
            &[chk("ci", CheckState::Pending, true)],
            MergeState::Clean,
            None,
        );
        assert_eq!(warn_tone, Tone::Warn);
        assert_eq!(warn_label, "Checks still running");
    }

    #[test]
    fn summarizes_reviews_and_formats_create_errors() {
        assert_eq!(
            review_summary(Some(ReviewDecision::Approved), &[]),
            "Approved"
        );
        assert_eq!(
            format_create_pr_error("a pull request already exists for branch"),
            "A pull request already exists for this branch."
        );
    }
}
