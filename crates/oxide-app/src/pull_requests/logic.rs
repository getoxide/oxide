//! Pure helpers for pull request reviews, checks deduplication, merge requirements,
//! readiness verdict, and creation errors — matching upstream `pullRequestReview.ts`.

use std::collections::HashMap;

use oxide_core::{
    CheckState, MergeMethod, MergeState, PullRequest, PullRequestCheck, PullRequestPhase,
    PullRequestReviewer, ReviewDecision, ReviewState,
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

/// Why Merge is disabled, and what to do about it; `None` when nothing stops a merge.
pub fn merge_disabled_reason(
    merge_state: MergeState,
    checks_running: bool,
    base: &str,
) -> Option<String> {
    match merge_state {
        MergeState::Conflicting => Some(format!(
            "This branch has conflicts with {base}. Resolve them to merge."
        )),
        MergeState::Behind => Some(format!("{base} has moved on. Update this branch to merge.")),
        MergeState::Blocked => Some("Required reviews or checks are missing.".into()),
        _ if checks_running => {
            Some("Checks are still running. Merge is available when they finish.".into())
        }
        _ => None,
    }
}

/// What the merge confirmation says: the pull request, the base branch it lands on, how, and
/// for auto-merge, that it lands by itself once the required checks pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeConfirmation {
    pub title: String,
    pub description: String,
}

pub fn merge_confirmation(
    number: u32,
    base: &str,
    head: &str,
    method: MergeMethod,
    delete_branch: bool,
    auto: bool,
) -> MergeConfirmation {
    let how = match method {
        MergeMethod::Merge => "with a merge commit",
        MergeMethod::Squash => "as one squashed commit",
        MergeMethod::Rebase => "by rebasing its commits",
    };
    let when = if auto {
        "Once the required checks pass, "
    } else {
        ""
    };
    let mut description = format!("{when}{head} lands on {base} {how}. A merge cannot be undone.");
    if delete_branch {
        description.push_str(&format!(" The branch {head} is then deleted from GitHub."));
    }
    MergeConfirmation {
        title: if auto {
            format!("Merge pull request #{number} into {base} once checks pass?")
        } else {
            format!("Merge pull request #{number} into {base}?")
        },
        description,
    }
}

pub fn merge_method_help(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "All commits are added to the base branch through a merge commit.",
        MergeMethod::Squash => "The commits are combined into one commit on the base branch.",
        MergeMethod::Rebase => "The commits are rebased and added onto the base branch.",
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
    /// Whether the requirement still stands between the pull request and a merge.
    pub fn is_open(self) -> bool {
        matches!(
            self,
            RowState::Failed | RowState::Attention | RowState::Progress
        )
    }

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
    /// GitHub is still working the row out: the row offers Reload.
    pub reload: bool,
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
            reload: false,
        };
    }
    let deciding = count_deciding_checks(checks);
    let (state, detail) = if deciding.failing > 0 {
        (
            RowState::Failed,
            format!(
                "Fix the {} and push again.",
                if deciding.failing == 1 {
                    "failing check".to_string()
                } else {
                    format!("{} failing checks", deciding.failing)
                }
            ),
        )
    } else if deciding.pending > 0 {
        (
            RowState::Progress,
            "Wait for the checks to finish.".to_string(),
        )
    } else {
        (RowState::Done, "All checks passed".to_string())
    };
    MergeRow {
        kind: MergeRowKind::Ci,
        state,
        title: format!("CI · {}", describe_checks(count_checks(checks), " · ")),
        detail: Some(detail),
        behind: false,
        reload: false,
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
            Some("GitHub is still working this out."),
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
        reload: merge_state == MergeState::Unknown,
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
            Some("Make the requested changes, then ask for another review."),
        ),
        Some(ReviewDecision::ReviewRequired) => (
            RowState::Attention,
            "Review required",
            Some("Ask a reviewer to approve it."),
        ),
        None => (RowState::NotApplicable, "Review not required", None),
    };
    MergeRow {
        kind: MergeRowKind::Review,
        state,
        title: title.to_string(),
        detail: detail.map(str::to_string),
        behind: false,
        reload: false,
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

/// Where a pull request stands, in one word: the detail and the list both show this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    Draft,
    CiFailed,
    Conflicts,
    ChangesRequested,
    ReviewRequired,
    /// The base branch moved on and the branch must be updated before it merges.
    OutOfDate,
    /// CI is running or GitHub is still working out the conflicts.
    Checking,
    Merged,
    Closed,
}

impl Readiness {
    pub fn label(self) -> &'static str {
        match self {
            Readiness::Ready => "Ready",
            Readiness::Draft => "Draft",
            Readiness::CiFailed => "CI failed",
            Readiness::Conflicts => "Conflicts",
            Readiness::ChangesRequested => "Changes requested",
            Readiness::ReviewRequired => "Review required",
            Readiness::OutOfDate => "Out of date",
            Readiness::Checking => "Checking…",
            Readiness::Merged => "Merged",
            Readiness::Closed => "Closed",
        }
    }
}

/// The readiness of a pull request for the signed-in viewer, from the same rows as the merge box,
/// so the admin rule for pending reviews holds here too. What needs a person comes before what
/// is still being worked out.
pub fn readiness(
    phase: PullRequestPhase,
    checks: &[PullRequestCheck],
    merge_state: MergeState,
    review_decision: Option<ReviewDecision>,
    viewer_is_admin: bool,
) -> Readiness {
    match phase {
        PullRequestPhase::Merged => return Readiness::Merged,
        PullRequestPhase::Closed => return Readiness::Closed,
        PullRequestPhase::Draft => return Readiness::Draft,
        PullRequestPhase::Open => {}
    }
    let mb = merge_box_as(phase, checks, merge_state, review_decision, viewer_is_admin);
    let [ci, conflicts, review] = &mb.rows;
    if conflicts.state == RowState::Failed {
        Readiness::Conflicts
    } else if ci.state == RowState::Failed {
        Readiness::CiFailed
    } else if review.state == RowState::Failed {
        Readiness::ChangesRequested
    } else if review.state == RowState::Attention {
        Readiness::ReviewRequired
    } else if conflicts.behind {
        Readiness::OutOfDate
    } else if mb.rows.iter().any(|r| r.state == RowState::Progress) {
        Readiness::Checking
    } else {
        Readiness::Ready
    }
}

/// The readiness a listed pull request shows, for the signed-in viewer; `None` when the list
/// came without CI, conflict and review data and the pull request is not a draft.
pub fn list_readiness(pr: &PullRequest) -> Option<Readiness> {
    let phase = if pr.draft {
        PullRequestPhase::Draft
    } else {
        PullRequestPhase::Open
    };
    match pr.status.as_ref() {
        Some(st) => Some(readiness(
            phase,
            &st.checks,
            st.merge_state,
            st.review_decision,
            st.viewer_is_admin,
        )),
        None => pr.draft.then_some(Readiness::Draft),
    }
}

/// The requirements of a ready pull request in one line, such as
/// "CI passed · No conflicts · Review not required".
pub fn readiness_line(mb: &MergeBox) -> String {
    mb.rows
        .iter()
        .map(|row| match (row.kind, row.state) {
            (MergeRowKind::Ci, RowState::NotApplicable) => "No checks",
            (MergeRowKind::Ci, _) => "CI passed",
            (MergeRowKind::Conflicts, _) => "No conflicts",
            (MergeRowKind::Review, _) => match row.title.as_str() {
                "Changes approved" => "Approved",
                other => other,
            },
        })
        .collect::<Vec<_>>()
        .join(" · ")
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

    #[test]
    fn a_disabled_merge_says_why_and_what_to_do() {
        assert_eq!(
            merge_disabled_reason(MergeState::Conflicting, false, "main").as_deref(),
            Some("This branch has conflicts with main. Resolve them to merge.")
        );
        assert_eq!(
            merge_disabled_reason(MergeState::Behind, true, "main").as_deref(),
            Some("main has moved on. Update this branch to merge.")
        );
        assert_eq!(
            merge_disabled_reason(MergeState::Blocked, false, "main").as_deref(),
            Some("Required reviews or checks are missing.")
        );
        assert_eq!(
            merge_disabled_reason(MergeState::Clean, true, "main").as_deref(),
            Some("Checks are still running. Merge is available when they finish.")
        );
        assert_eq!(
            merge_disabled_reason(MergeState::Clean, false, "main"),
            None
        );
        assert_eq!(
            merge_disabled_reason(MergeState::Unstable, false, "main"),
            None
        );
    }

    #[test]
    fn merge_confirmation_names_the_pull_request_the_base_and_the_method() {
        let c = merge_confirmation(42, "main", "feat/parser", MergeMethod::Squash, false, false);
        assert_eq!(c.title, "Merge pull request #42 into main?");
        assert_eq!(
            c.description,
            "feat/parser lands on main as one squashed commit. A merge cannot be undone."
        );
        let c = merge_confirmation(7, "release", "fix/x", MergeMethod::Merge, true, false);
        assert_eq!(c.title, "Merge pull request #7 into release?");
        assert_eq!(
            c.description,
            "fix/x lands on release with a merge commit. A merge cannot be undone. \
             The branch fix/x is then deleted from GitHub."
        );
    }

    #[test]
    fn auto_merge_confirmation_says_it_waits_for_the_checks() {
        let c = merge_confirmation(9, "main", "feat/y", MergeMethod::Squash, false, true);
        assert_eq!(c.title, "Merge pull request #9 into main once checks pass?");
        assert_eq!(
            c.description,
            "Once the required checks pass, feat/y lands on main as one squashed commit. \
             A merge cannot be undone."
        );
    }

    fn chk(name: &str, state: CheckState, required: bool) -> PullRequestCheck {
        PullRequestCheck {
            name: name.to_string(),
            state,
            url: None,
            required,
        }
    }

    #[test]
    fn readiness_is_one_word_for_every_state_and_keeps_the_admin_rule() {
        use PullRequestPhase::{Closed, Draft, Merged, Open};
        let ok = [chk("ci", CheckState::Success, true)];
        let failing = [chk("ci", CheckState::Failure, true)];
        let running = [chk("ci", CheckState::Pending, true)];
        let approved = Some(ReviewDecision::Approved);
        let required = Some(ReviewDecision::ReviewRequired);
        let changes = Some(ReviewDecision::ChangesRequested);
        let cases = [
            (
                Open,
                &ok[..],
                MergeState::Clean,
                approved,
                false,
                Readiness::Ready,
                "Ready",
            ),
            (
                Open,
                &[][..],
                MergeState::Clean,
                None,
                false,
                Readiness::Ready,
                "Ready",
            ),
            (
                Draft,
                &ok[..],
                MergeState::Clean,
                approved,
                false,
                Readiness::Draft,
                "Draft",
            ),
            (
                Draft,
                &failing[..],
                MergeState::Clean,
                None,
                false,
                Readiness::Draft,
                "Draft",
            ),
            (
                Open,
                &failing[..],
                MergeState::Clean,
                approved,
                false,
                Readiness::CiFailed,
                "CI failed",
            ),
            (
                Open,
                &ok[..],
                MergeState::Conflicting,
                approved,
                false,
                Readiness::Conflicts,
                "Conflicts",
            ),
            (
                Open,
                &failing[..],
                MergeState::Conflicting,
                approved,
                false,
                Readiness::Conflicts,
                "Conflicts",
            ),
            (
                Open,
                &ok[..],
                MergeState::Clean,
                changes,
                false,
                Readiness::ChangesRequested,
                "Changes requested",
            ),
            (
                Open,
                &ok[..],
                MergeState::Blocked,
                required,
                false,
                Readiness::ReviewRequired,
                "Review required",
            ),
            (
                Open,
                &running[..],
                MergeState::Clean,
                approved,
                false,
                Readiness::Checking,
                "Checking…",
            ),
            (
                Open,
                &ok[..],
                MergeState::Unknown,
                approved,
                false,
                Readiness::Checking,
                "Checking…",
            ),
            (
                Open,
                &ok[..],
                MergeState::Behind,
                approved,
                false,
                Readiness::OutOfDate,
                "Out of date",
            ),
            // A pending review does not hold an admin back; asked-for changes still do.
            (
                Open,
                &ok[..],
                MergeState::Blocked,
                required,
                true,
                Readiness::Ready,
                "Ready",
            ),
            (
                Open,
                &ok[..],
                MergeState::Clean,
                changes,
                true,
                Readiness::ChangesRequested,
                "Changes requested",
            ),
            (
                Merged,
                &running[..],
                MergeState::Unknown,
                None,
                false,
                Readiness::Merged,
                "Merged",
            ),
            (
                Closed,
                &failing[..],
                MergeState::Conflicting,
                None,
                false,
                Readiness::Closed,
                "Closed",
            ),
        ];
        for (phase, checks, merge_state, review, admin, expected, word) in cases {
            let got = readiness(phase, checks, merge_state, review, admin);
            assert_eq!(
                got, expected,
                "{phase:?} {merge_state:?} {review:?} admin={admin}"
            );
            assert_eq!(got.label(), word);
        }
    }

    #[test]
    fn every_open_requirement_says_what_to_do_in_one_sentence() {
        let sets = [
            vec![chk("a", CheckState::Failure, true)],
            vec![chk("a", CheckState::Pending, true)],
        ];
        let reviews = [
            Some(ReviewDecision::ReviewRequired),
            Some(ReviewDecision::ChangesRequested),
        ];
        let states = [
            MergeState::Conflicting,
            MergeState::Behind,
            MergeState::Unknown,
        ];
        for checks in &sets {
            for ms in states {
                for rd in reviews {
                    let mb = merge_box(PullRequestPhase::Open, checks, ms, rd);
                    let open: Vec<_> = mb.rows.iter().filter(|r| r.state.is_open()).collect();
                    assert_eq!(open.len(), 3, "{ms:?} {rd:?}");
                    for row in open {
                        let action = row.detail.as_deref().unwrap_or_default();
                        assert!(
                            action.ends_with('.') && !action.trim_end_matches('.').contains(". "),
                            "{:?}: {action:?}",
                            row.kind
                        );
                    }
                }
            }
        }
        let ok = merge_box(
            PullRequestPhase::Open,
            &[chk("a", CheckState::Success, true)],
            MergeState::Clean,
            None,
        );
        assert!(ok.rows.iter().all(|r| !r.state.is_open()));
    }

    #[test]
    fn a_ready_pull_request_reads_as_one_line() {
        let ok = [chk("ci", CheckState::Success, true)];
        let line = |checks: &[PullRequestCheck], review, admin| {
            readiness_line(&merge_box_as(
                PullRequestPhase::Open,
                checks,
                MergeState::Blocked,
                review,
                admin,
            ))
        };
        assert_eq!(
            line(&ok, None, false),
            "CI passed · No conflicts · Review not required"
        );
        assert_eq!(
            line(&[], Some(ReviewDecision::Approved), false),
            "No checks · No conflicts · Approved"
        );
        assert_eq!(
            line(&ok, Some(ReviewDecision::ReviewRequired), true),
            "CI passed · No conflicts · Review not needed as admin"
        );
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
    fn conflicts_still_being_checked_offer_reload_instead_of_asking_to_wait() {
        let mb = merge_box(PullRequestPhase::Open, &[], MergeState::Unknown, None);
        let row = &mb.rows[1];
        assert!(row.reload);
        assert!(!row.detail.as_deref().unwrap_or_default().contains("moment"));
        let clean = merge_box(PullRequestPhase::Open, &[], MergeState::Clean, None);
        assert!(!clean.rows[1].reload);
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
