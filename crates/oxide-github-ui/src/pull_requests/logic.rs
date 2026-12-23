//! Pure helpers for pull request reviews, checks deduplication, merge requirements,
//! readiness verdict, and creation errors — matching upstream `pullRequestReview.ts`.

use std::collections::HashMap;

use oxide_core::{
    CheckState, MergeMethod, MergeState, PullRequest, PullRequestCheck, PullRequestFilter,
    PullRequestPhase, PullRequestReviewer, PullRequestSetting, ReviewDecision, ReviewState,
    UnsetPullRequestSetting,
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
    /// How many of `failing` ran out of time.
    pub timed_out: usize,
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

/// The workflow runs whose failed jobs are worth running again: time ran out in one of their
/// jobs, they hold the merge up, and they are finished, as GitHub reruns no other.
pub fn rerunnable_runs(checks: &[PullRequestCheck]) -> Vec<u64> {
    let deciding = deciding_checks(checks);
    let has = |checks: &[PullRequestCheck], run: u64, state: CheckState| {
        checks
            .iter()
            .any(|c| c.run_id == Some(run) && c.state == state)
    };
    let mut runs: Vec<u64> = checks
        .iter()
        .filter(|c| c.timed_out)
        .filter_map(|c| c.run_id)
        .filter(|&run| {
            has(&deciding, run, CheckState::Failure) && !has(checks, run, CheckState::Pending)
        })
        .collect();
    runs.sort_unstable();
    runs.dedup();
    runs
}

pub fn count_checks(checks: &[PullRequestCheck]) -> CheckCounts {
    let mut counts = CheckCounts::default();
    for c in dedupe_checks(checks) {
        match c.state {
            CheckState::Failure => {
                counts.failing += 1;
                counts.timed_out += usize::from(c.timed_out);
            }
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

/// Formats check counts in GitHub's summary order: failed, timed out, neutral, skipped, running, passed.
pub fn describe_checks(counts: CheckCounts, separator: &str) -> String {
    let parts = [
        (counts.failing - counts.timed_out, "failed"),
        (counts.timed_out, "timed out"),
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

/// What a filter of the list is called.
pub(super) fn filter_label(filter: PullRequestFilter) -> &'static str {
    match filter {
        PullRequestFilter::All => "All",
        PullRequestFilter::Mine => "Mine",
        PullRequestFilter::ReviewRequested => "To review",
    }
}

/// The filters of the list, in the order their menu shows them.
pub(super) const FILTERS: [PullRequestFilter; 3] = [
    PullRequestFilter::All,
    PullRequestFilter::Mine,
    PullRequestFilter::ReviewRequested,
];

/// Whether a filter keeps a pull request the user just opened: it never waits for their review.
pub(super) fn keeps_created(filter: PullRequestFilter) -> bool {
    match filter {
        PullRequestFilter::All | PullRequestFilter::Mine => true,
        PullRequestFilter::ReviewRequested => false,
    }
}

/// Which pull requests a filter of the list keeps.
pub(super) fn filter_help(filter: PullRequestFilter) -> &'static str {
    match filter {
        PullRequestFilter::All => "Every open pull request.",
        PullRequestFilter::Mine => "Opened by you.",
        PullRequestFilter::ReviewRequested => "Waiting for your review.",
    }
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
    /// Work is still running for this row (including CI with both failed and pending checks).
    pub running: bool,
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
            running: false,
        };
    }
    let deciding = count_deciding_checks(checks);
    let all = count_checks(checks);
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
        title: format!("CI · {}", describe_checks(all, " · ")),
        detail: Some(detail),
        behind: false,
        running: state == RowState::Progress || (state == RowState::Failed && all.pending > 0),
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
        running: state == RowState::Progress,
    }
}

fn review_row(review_decision: Option<ReviewDecision>, viewer_is_admin: bool) -> MergeRow {
    let (state, title, detail) = match review_decision {
        // An admin merges without waiting for the review, so it is not a requirement for them.
        Some(ReviewDecision::ReviewRequired) if viewer_is_admin => (
            RowState::Done,
            "Review not needed as admin",
            Some("A review is still pending, but you can merge as an admin."),
        ),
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
        running: state == RowState::Progress,
    }
}

/// Whether a pull request that was in `old` is gone from `new`: it was merged or closed, so the
/// others have a new base to be compared with.
pub fn any_pull_request_left(old: &[PullRequest], new: &[PullRequest]) -> bool {
    old.iter()
        .any(|o| !new.iter().any(|n| n.number == o.number))
}

/// Whether any listed pull request has its conflicts still being worked out by GitHub.
pub fn conflicts_recomputing(prs: &[PullRequest]) -> bool {
    prs.iter().any(|pr| {
        pr.status
            .as_ref()
            .is_some_and(|s| s.merge_state == MergeState::Unknown)
    })
}

/// Puts the conflicts of every pull request that was fine into the "being computed" state and
/// returns what they were, so the list can go back to it if GitHub never answers.
pub fn mark_conflicts_recomputing(prs: &mut [PullRequest]) -> HashMap<u32, MergeState> {
    let mut before = HashMap::new();
    for pr in prs {
        if let Some(status) = pr.status.as_mut()
            && !matches!(
                status.merge_state,
                MergeState::Unknown | MergeState::Conflicting
            )
        {
            before.insert(pr.number, status.merge_state);
            status.merge_state = MergeState::Unknown;
        }
    }
    before
}

/// Puts back the state a pull request had before its conflicts were marked as being computed,
/// for the ones still waiting for an answer (clean when it was not known).
pub fn restore_conflicts(prs: &mut [PullRequest], before: &HashMap<u32, MergeState>) {
    for pr in prs {
        if let Some(status) = pr.status.as_mut()
            && status.merge_state == MergeState::Unknown
        {
            status.merge_state = before.get(&pr.number).copied().unwrap_or(MergeState::Clean);
        }
    }
}

/// Builds the merge box for a live (open or draft) pull request, for a viewer without admin rights.
pub fn merge_box(
    phase: PullRequestPhase,
    checks: &[PullRequestCheck],
    merge_state: MergeState,
    review_decision: Option<ReviewDecision>,
) -> MergeBox {
    merge_box_as(phase, checks, merge_state, review_decision, false)
}

/// Builds the merge box for a live (open or draft) pull request. A repository admin does not
/// wait for a pending review, so that row is done for them.
pub fn merge_box_as(
    phase: PullRequestPhase,
    checks: &[PullRequestCheck],
    merge_state: MergeState,
    review_decision: Option<ReviewDecision>,
    viewer_is_admin: bool,
) -> MergeBox {
    let rows = [
        ci_row(checks),
        conflicts_row(merge_state),
        review_row(review_decision, viewer_is_admin),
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
        Verdict::Ready => ("Ready to merge", String::new()),
        Verdict::Waiting => ("Waiting", count_summary.unwrap_or_default()),
        Verdict::Blocked => ("Blocked", count_summary.unwrap_or_default()),
        Verdict::Draft => ("Draft", count_summary.unwrap_or_default()),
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

/// Says what a pull request just created is missing, and why.
pub fn describe_not_set(not_set: &[UnsetPullRequestSetting]) -> String {
    let name = |setting: PullRequestSetting| match setting {
        PullRequestSetting::Reviewers => "reviewers",
        PullRequestSetting::Assignees => "assignees",
        PullRequestSetting::Labels => "labels",
    };
    let missing: Vec<String> = not_set
        .iter()
        .map(|unset| format!("{} ({})", name(unset.setting), unset.reason.trim()))
        .collect();
    format!(
        "The pull request was created, but GitHub did not set its {}.",
        missing.join(", nor its ")
    )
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
            timed_out: false,
            run_id: None,
        }
    }

    fn job(name: &str, state: CheckState, run_id: u64) -> PullRequestCheck {
        PullRequestCheck {
            run_id: Some(run_id),
            ..chk(name, state, false)
        }
    }

    fn timed_out(name: &str, run_id: u64) -> PullRequestCheck {
        PullRequestCheck {
            timed_out: true,
            ..job(name, CheckState::Failure, run_id)
        }
    }

    #[test]
    fn only_finished_runs_with_a_timeout_that_holds_the_merge_can_rerun() {
        let gate = |run_id| PullRequestCheck {
            required: true,
            ..job("gate", CheckState::Failure, run_id)
        };
        let green_gate = PullRequestCheck {
            state: CheckState::Success,
            ..gate(1)
        };

        assert_eq!(rerunnable_runs(&[timed_out("mac", 1), gate(1)]), [1]);
        assert_eq!(
            rerunnable_runs(&[
                timed_out("mac", 2),
                timed_out("win", 1),
                timed_out("arm", 2)
            ]),
            [1, 2],
            "with no required check every failure holds the merge"
        );
        assert!(
            rerunnable_runs(&[job("rust", CheckState::Failure, 1), gate(1)]).is_empty(),
            "the code failed"
        );
        assert!(
            rerunnable_runs(&[timed_out("mac", 1), green_gate]).is_empty(),
            "only an optional job timed out"
        );
        assert!(
            rerunnable_runs(&[timed_out("remote", 2), gate(1)]).is_empty(),
            "another run holds the merge"
        );
        assert!(
            rerunnable_runs(&[
                timed_out("mac", 1),
                gate(1),
                job("win", CheckState::Pending, 1)
            ])
            .is_empty(),
            "GitHub reruns finished runs only"
        );
    }

    #[test]
    fn timeouts_are_counted_apart_from_other_failures() {
        let checks = [
            timed_out("mac", 1),
            timed_out("arm", 1),
            job("gate", CheckState::Failure, 1),
            job("lint", CheckState::Success, 1),
        ];
        let mb = merge_box(PullRequestPhase::Open, &checks, MergeState::Clean, None);
        assert_eq!(mb.rows[0].title, "CI · 1 failed · 2 timed out · 1 passed");
        assert_eq!(mb.rows[0].detail.as_deref(), Some("3 checks failed"));
        assert_eq!(mb.verdict, Verdict::Blocked);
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
        assert_eq!(mb.summary, "");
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
        assert_eq!(mb.summary, "");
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
    fn a_pending_review_does_not_hold_an_admin_back() {
        let ok = [chk("ci", CheckState::Success, true)];
        let review = Some(ReviewDecision::ReviewRequired);
        let member = merge_box_as(
            PullRequestPhase::Open,
            &ok,
            MergeState::Blocked,
            review,
            false,
        );
        assert_eq!(member.verdict, Verdict::Waiting);
        assert_eq!(member.rows[2].state, RowState::Attention);

        let admin = merge_box_as(
            PullRequestPhase::Open,
            &ok,
            MergeState::Blocked,
            review,
            true,
        );
        assert_eq!(admin.verdict, Verdict::Ready);
        assert_eq!(admin.rows[2].state, RowState::Done);

        // Asked-for changes stay a problem, and so do failing checks and conflicts.
        let changes = Some(ReviewDecision::ChangesRequested);
        let blocked = merge_box_as(
            PullRequestPhase::Open,
            &ok,
            MergeState::Clean,
            changes,
            true,
        );
        assert_eq!(blocked.verdict, Verdict::Blocked);
        let conflicts = merge_box_as(
            PullRequestPhase::Open,
            &ok,
            MergeState::Conflicting,
            review,
            true,
        );
        assert_eq!(conflicts.verdict, Verdict::Blocked);
    }

    fn listed(number: u32, merge_state: MergeState) -> PullRequest {
        PullRequest {
            number,
            title: format!("PR {number}"),
            url: String::new(),
            draft: false,
            base: "main".to_string(),
            head: format!("b{number}"),
            cross_repository: false,
            author: "a".to_string(),
            created_at: String::new(),
            status: Some(oxide_core::PullRequestListStatus {
                checks: vec![],
                merge_state,
                review_decision: None,
                viewer_is_admin: false,
            }),
        }
    }

    fn state_of(pr: &PullRequest) -> MergeState {
        pr.status.as_ref().unwrap().merge_state
    }

    #[test]
    fn a_merged_pull_request_sends_the_others_back_to_computing_conflicts() {
        let before = [listed(1, MergeState::Clean), listed(2, MergeState::Clean)];
        let after = [listed(2, MergeState::Clean)];
        assert!(any_pull_request_left(&before, &after));
        assert!(!any_pull_request_left(&after, &after));

        let mut list = vec![
            listed(2, MergeState::Clean),
            listed(3, MergeState::Behind),
            listed(4, MergeState::Conflicting),
        ];
        let saved = mark_conflicts_recomputing(&mut list);
        assert_eq!(state_of(&list[0]), MergeState::Unknown);
        assert_eq!(state_of(&list[1]), MergeState::Unknown);
        assert_eq!(state_of(&list[2]), MergeState::Conflicting);
        assert!(conflicts_recomputing(&list));

        // GitHub answered for #2 only: the other goes back to what it was.
        list[0] = listed(2, MergeState::Conflicting);
        restore_conflicts(&mut list, &saved);
        assert_eq!(state_of(&list[0]), MergeState::Conflicting);
        assert_eq!(state_of(&list[1]), MergeState::Behind);
        assert!(!conflicts_recomputing(&list));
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
    fn failed_ci_with_pending_checks_keeps_failed_state_and_marks_running() {
        let checks = [
            chk("macos", CheckState::Failure, true),
            chk("windows", CheckState::Pending, true),
        ];
        let mb = merge_box(
            PullRequestPhase::Open,
            &checks,
            MergeState::Clean,
            Some(ReviewDecision::Approved),
        );
        let ci = &mb.rows[0];
        assert_eq!(ci.kind, MergeRowKind::Ci);
        assert_eq!(ci.state, RowState::Failed);
        assert!(ci.running);

        let done_checks = [
            chk("macos", CheckState::Failure, true),
            chk("windows", CheckState::Success, true),
        ];
        let mb_done = merge_box(
            PullRequestPhase::Open,
            &done_checks,
            MergeState::Clean,
            Some(ReviewDecision::Approved),
        );
        assert_eq!(mb_done.rows[0].state, RowState::Failed);
        assert!(!mb_done.rows[0].running);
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
