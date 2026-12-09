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

/// Formats check counts in GitHub's summary order: failed, neutral, skipped, running, passed.
pub fn describe_checks(counts: CheckCounts, separator: &str) -> String {
    let parts = [
        (counts.failing, "failed"),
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

/// State of one merge box requirement row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowState {
    Done,
    Failed,
    /// Something is needed from a person (a review, a branch update).
    Attention,
    /// The system is still working it out (CI running, conflicts being computed).
    Progress,
    NotApplicable,
}

impl RowState {
    pub fn tone(self) -> Tone {
        match self {
            RowState::Done => Tone::Ok,
            RowState::Failed => Tone::Bad,
            RowState::Attention | RowState::Progress => Tone::Warn,
            RowState::NotApplicable => Tone::Neutral,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeRowKind {
    Ci,
    Conflicts,
    Review,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRow {
    pub kind: MergeRowKind,
    pub state: RowState,
    pub title: String,
    pub detail: Option<String>,
    /// The branch is behind its base: the row offers "Update branch".
    pub behind: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Ready,
    Waiting,
    Blocked,
    Draft,
}

impl Verdict {
    pub fn tone(self) -> Tone {
        match self {
            Verdict::Ready => Tone::Ok,
            Verdict::Waiting => Tone::Warn,
            Verdict::Blocked => Tone::Bad,
            Verdict::Draft => Tone::Neutral,
        }
    }
}

/// The merge box: one verdict and three requirement rows in a fixed order (CI, Conflicts, Review).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeBox {
    pub verdict: Verdict,
    pub headline: String,
    pub summary: String,
    pub rows: [MergeRow; 3],
}

fn ci_row(checks: &[PullRequestCheck]) -> MergeRow {
    let deduped = dedupe_checks(checks);
    if deduped.is_empty() {
        return MergeRow {
            kind: MergeRowKind::Ci,
            state: RowState::NotApplicable,
            title: "CI".to_string(),
            detail: Some("No checks reported".to_string()),
            behind: false,
        };
    }
    let deciding = count_deciding_checks(checks);
    let (state, detail) = if deciding.failing > 0 {
        (
            RowState::Failed,
            format!("{} failed", plural(deciding.failing, "check")),
        )
    } else if deciding.pending > 0 {
        (RowState::Progress, "Checks are still running".to_string())
    } else {
        (RowState::Done, "All checks passed".to_string())
    };
    MergeRow {
        kind: MergeRowKind::Ci,
        state,
        title: format!("CI · {}", describe_checks(count_checks(checks), " · ")),
        detail: Some(detail),
        behind: false,
    }
}

fn conflicts_row(merge_state: MergeState) -> MergeRow {
    let (state, title, detail, behind) = match merge_state {
        MergeState::Conflicting => (
            RowState::Failed,
            "Conflicts with the base branch",
            Some("Check the branch out to resolve them, then push."),
            false,
        ),
        MergeState::Behind => (
            RowState::Attention,
            "Branch is behind the base branch",
            Some("Update the branch to merge."),
            true,
        ),
        MergeState::Unknown => (
            RowState::Progress,
            "Checking for conflicts…",
            Some("It is still being worked out. Reload in a moment."),
            false,
        ),
        MergeState::Clean | MergeState::Blocked | MergeState::Unstable => (
            RowState::Done,
            "No conflicts with the base branch",
            None,
            false,
        ),
    };
    MergeRow {
        kind: MergeRowKind::Conflicts,
        state,
        title: title.to_string(),
        detail: detail.map(str::to_string),
        behind,
    }
}

fn review_row(review_decision: Option<ReviewDecision>) -> MergeRow {
    let (state, title, detail) = match review_decision {
        Some(ReviewDecision::Approved) => (RowState::Done, "Changes approved", None),
        Some(ReviewDecision::ChangesRequested) => (
            RowState::Failed,
            "Changes requested",
            Some("A reviewer asked for changes."),
        ),
        Some(ReviewDecision::ReviewRequired) => (
            RowState::Attention,
            "Review required",
            Some("An approving review is needed to merge."),
        ),
        None => (RowState::NotApplicable, "Review not required", None),
    };
    MergeRow {
        kind: MergeRowKind::Review,
        state,
        title: title.to_string(),
        detail: detail.map(str::to_string),
        behind: false,
    }
}

/// Builds the merge box for a live (open or draft) pull request.
pub fn merge_box(
    phase: PullRequestPhase,
    checks: &[PullRequestCheck],
    merge_state: MergeState,
    review_decision: Option<ReviewDecision>,
) -> MergeBox {
    let rows = [
        ci_row(checks),
        conflicts_row(merge_state),
        review_row(review_decision),
    ];
    let to_fix = rows.iter().filter(|r| r.state == RowState::Failed).count();
    let pending = rows
        .iter()
        .filter(|r| matches!(r.state, RowState::Attention | RowState::Progress))
        .count();
    let verdict = if phase == PullRequestPhase::Draft {
        Verdict::Draft
    } else if to_fix > 0 {
        Verdict::Blocked
    } else if pending > 0 {
        Verdict::Waiting
    } else {
        Verdict::Ready
    };
    let count_summary = match (to_fix, pending) {
        (0, 0) => None,
        (f, 0) => Some(format!("{f} to fix")),
        (0, p) => Some(format!("{p} pending")),
        (f, p) => Some(format!("{f} to fix · {p} pending")),
    };
    let (headline, summary) = match verdict {
        Verdict::Ready => (
            "Ready to merge",
            "Everything required is in place".to_string(),
        ),
        Verdict::Waiting => ("Waiting", count_summary.unwrap_or_default()),
        Verdict::Blocked => ("Blocked", count_summary.unwrap_or_default()),
        Verdict::Draft => (
            "Draft",
            count_summary.unwrap_or_else(|| "Everything required is in place".to_string()),
        ),
    };
    MergeBox {
        verdict,
        headline: headline.to_string(),
        summary,
        rows,
    }
}

/// Text of the main merge button for a verdict.
pub fn merge_action_label(verdict: Verdict, method: MergeMethod) -> &'static str {
    match verdict {
        Verdict::Ready => merge_method_label(method),
        Verdict::Waiting => "Merge when ready",
        Verdict::Draft => "Ready for review",
        Verdict::Blocked => "Merge unavailable",
    }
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
            "1 failed · 1 neutral · 1 skipped · 1 passed"
        );
    }

    #[test]
    fn merge_box_has_three_fixed_rows_and_one_verdict() {
        let ok = [chk("ci", CheckState::Success, true)];
        let mb = merge_box(
            PullRequestPhase::Open,
            &ok,
            MergeState::Clean,
            Some(ReviewDecision::Approved),
        );
        assert_eq!(mb.verdict, Verdict::Ready);
        assert_eq!(
            mb.rows.iter().map(|r| r.kind).collect::<Vec<_>>(),
            vec![
                MergeRowKind::Ci,
                MergeRowKind::Conflicts,
                MergeRowKind::Review
            ]
        );
        assert!(mb.rows.iter().all(|r| r.state == RowState::Done));
    }

    #[test]
    fn optional_failures_do_not_block_and_review_not_required_is_neutral() {
        let checks = [
            chk("ci", CheckState::Success, true),
            chk("optional", CheckState::Failure, false),
        ];
        let mb = merge_box(PullRequestPhase::Open, &checks, MergeState::Clean, None);
        assert_eq!(mb.verdict, Verdict::Ready);
        assert_eq!(mb.rows[2].state, RowState::NotApplicable);
        assert_eq!(mb.rows[0].title, "CI · 1 failed · 1 passed");
    }

    #[test]
    fn failure_blocks_and_running_waits() {
        let failed = merge_box(
            PullRequestPhase::Open,
            &[
                chk("a", CheckState::Failure, false),
                chk("b", CheckState::Pending, false),
            ],
            MergeState::Conflicting,
            Some(ReviewDecision::ReviewRequired),
        );
        assert_eq!(failed.verdict, Verdict::Blocked);
        assert_eq!(failed.summary, "2 to fix · 1 pending");
        assert_eq!(failed.rows[0].state, RowState::Failed);
        assert_eq!(failed.rows[1].state, RowState::Failed);
        assert_ne!(failed.rows[0].title, failed.rows[1].title);

        let waiting = merge_box(
            PullRequestPhase::Open,
            &[chk("a", CheckState::Pending, false)],
            MergeState::Unknown,
            None,
        );
        assert_eq!(waiting.verdict, Verdict::Waiting);
        assert_eq!(waiting.rows[0].state, RowState::Progress);
        assert_eq!(waiting.rows[1].state, RowState::Progress);
        assert_eq!(waiting.summary, "2 pending");
    }

    #[test]
    fn behind_branch_waits_and_offers_update() {
        let mb = merge_box(PullRequestPhase::Open, &[], MergeState::Behind, None);
        assert_eq!(mb.verdict, Verdict::Waiting);
        assert!(mb.rows[1].behind);
        assert_eq!(mb.rows[0].state, RowState::NotApplicable);
        assert_eq!(mb.rows[0].detail.as_deref(), Some("No checks reported"));
    }

    #[test]
    fn draft_keeps_rows_and_says_draft() {
        let mb = merge_box(
            PullRequestPhase::Draft,
            &[chk("ci", CheckState::Success, true)],
            MergeState::Clean,
            Some(ReviewDecision::Approved),
        );
        assert_eq!(mb.verdict, Verdict::Draft);
        assert_eq!(mb.headline, "Draft");
        assert!(mb.rows.iter().all(|r| r.state == RowState::Done));
        assert_eq!(
            merge_action_label(mb.verdict, MergeMethod::Squash),
            "Ready for review"
        );
    }

    #[test]
    fn every_combination_yields_a_coherent_verdict() {
        let sets: Vec<Vec<PullRequestCheck>> = vec![
            vec![],
            vec![chk("a", CheckState::Pending, true)],
            vec![chk("a", CheckState::Success, true)],
            vec![chk("a", CheckState::Failure, true)],
            vec![
                chk("a", CheckState::Failure, true),
                chk("b", CheckState::Pending, true),
            ],
        ];
        for phase in [PullRequestPhase::Open, PullRequestPhase::Draft] {
            for checks in &sets {
                for ms in [
                    MergeState::Unknown,
                    MergeState::Clean,
                    MergeState::Conflicting,
                    MergeState::Behind,
                ] {
                    for rd in [
                        None,
                        Some(ReviewDecision::ReviewRequired),
                        Some(ReviewDecision::Approved),
                        Some(ReviewDecision::ChangesRequested),
                    ] {
                        let mb = merge_box(phase, checks, ms, rd);
                        let failed = mb.rows.iter().any(|r| r.state == RowState::Failed);
                        let open = mb
                            .rows
                            .iter()
                            .any(|r| matches!(r.state, RowState::Attention | RowState::Progress));
                        let expected = if phase == PullRequestPhase::Draft {
                            Verdict::Draft
                        } else if failed {
                            Verdict::Blocked
                        } else if open {
                            Verdict::Waiting
                        } else {
                            Verdict::Ready
                        };
                        assert_eq!(mb.verdict, expected);
                        assert!(!mb.headline.is_empty());
                    }
                }
            }
        }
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
