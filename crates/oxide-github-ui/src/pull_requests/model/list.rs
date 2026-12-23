//! The list: its rows, highlight, merged pull requests and conflicts being recomputed.

use super::*;

/// How long the list keeps polling quickly for conflicts GitHub is still computing.
const CONFLICTS_RECOMPUTE_WINDOW_SECS: u64 = 60;

/// The project, filter and search a list belongs to.
pub(in crate::pull_requests) type ListKey = (Option<GithubTarget>, PullRequestFilter, String);

/// A pull request merged from here, still shown in its row for a while.
pub(in crate::pull_requests) struct RecentlyMergedPr {
    pub(in crate::pull_requests) pr: PullRequest,
    pub(in crate::pull_requests) merged_at: Instant,
    pub(in crate::pull_requests) duration: Duration,
    pub(in crate::pull_requests) preferred_index: usize,
    /// Dismisses the row; dropped with it.
    _dismiss_task: Task<()>,
}

pub(in crate::pull_requests) enum PrListEntry<'a> {
    Open(&'a PullRequest),
    Merged(&'a RecentlyMergedPr),
}

/// What a tick of the fast refresh of the list asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::pull_requests) enum ConflictsTick {
    /// No conflicts are being recomputed.
    Idle,
    /// Ask GitHub again.
    Poll,
    /// GitHub never answered: the cards show their last known state.
    GaveUp,
}

impl PullRequestsModel {
    /// Shows a list read from the cache for the current project, pulsing if it changed.
    pub(in crate::pull_requests) fn hydrate_list(&mut self, list: Vec<PullRequest>) {
        let changed = !self.prs.is_empty() && self.prs != list;
        self.prs = list;
        self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
        if changed {
            self.list_refresh_pulse_gen = self.list_refresh_pulse_gen.wrapping_add(1);
        }
    }

    /// Swaps in a fresh list. When a pull request left it, the others are being compared with a
    /// new base, so their conflicts show as being recomputed until GitHub answers.
    pub(in crate::pull_requests) fn replace_list(
        &mut self,
        list: Vec<PullRequest>,
        key: ListKey,
        now: Instant,
    ) {
        // Only a list of the same project, filter and search can tell that a pull request left.
        let same_key = self.list_key.as_ref() == Some(&key);
        let left = same_key && any_pull_request_left(&self.prs, &list);
        let changed = same_key && !self.prs.is_empty() && self.prs != list;
        if !same_key {
            self.conflicts_recompute_since = None;
            self.conflicts_before.clear();
            self.conflicts_gave_up.clear();
        }
        let reordered = self.prs.len() != list.len()
            || self
                .prs
                .iter()
                .zip(&list)
                .any(|(a, b)| a.number != b.number);
        self.list_key = Some(key);
        self.prs = list;
        self.sync_highlighted_pr();
        self.track_conflicts(left, now);
        if reordered {
            self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
        }
        if changed && !self.loading {
            self.list_refresh_pulse_gen = self.list_refresh_pulse_gen.wrapping_add(1);
        }
    }

    fn track_conflicts(&mut self, left: bool, now: Instant) {
        // Cards GitHub never answered for keep their last known state instead of pulsing again.
        if !self.conflicts_gave_up.is_empty() {
            let gave_up = std::mem::take(&mut self.conflicts_gave_up);
            let mut still_waiting = Vec::new();
            for pr in &mut self.prs {
                if gave_up.contains(&pr.number)
                    && let Some(status) = pr.status.as_mut()
                    && status.merge_state == MergeState::Unknown
                {
                    still_waiting.push(pr.number);
                    status.merge_state = self
                        .conflicts_before
                        .get(&pr.number)
                        .copied()
                        .unwrap_or(MergeState::Clean);
                }
            }
            self.conflicts_gave_up = still_waiting.into_iter().collect();
        }
        if left {
            let marked = mark_conflicts_recomputing(&mut self.prs);
            self.conflicts_before.extend(marked);
            self.conflicts_recompute_since.get_or_insert(now);
        }
        if conflicts_recomputing(&self.prs) {
            self.conflicts_recompute_since.get_or_insert(now);
        } else {
            self.conflicts_recompute_since = None;
            if self.conflicts_gave_up.is_empty() {
                self.conflicts_before.clear();
            }
        }
    }

    /// One tick of the fast refresh of the list: poll while GitHub recomputes conflicts, and give
    /// up after a minute, showing the last known state.
    pub(in crate::pull_requests) fn conflicts_tick(&mut self, now: Instant) -> ConflictsTick {
        let Some(since) = self.conflicts_recompute_since else {
            return ConflictsTick::Idle;
        };
        if now.duration_since(since) < Duration::from_secs(CONFLICTS_RECOMPUTE_WINDOW_SECS) {
            return ConflictsTick::Poll;
        }
        self.conflicts_gave_up.extend(
            self.prs
                .iter()
                .filter(|pr| {
                    pr.status
                        .as_ref()
                        .is_some_and(|s| s.merge_state == MergeState::Unknown)
                })
                .map(|pr| pr.number),
        );
        restore_conflicts(&mut self.prs, &self.conflicts_before);
        self.conflicts_recompute_since = None;
        ConflictsTick::GaveUp
    }

    pub(in crate::pull_requests) fn is_recently_merged(&self, number: u32) -> bool {
        self.recently_merged.iter().any(|m| m.pr.number == number)
    }

    /// Takes a just merged pull request out of the list and returns what its row showed and where,
    /// so it can linger there.
    pub(in crate::pull_requests) fn take_merged(
        &mut self,
        number: u32,
        now: Instant,
    ) -> Option<(PullRequest, usize)> {
        let existing_index = self.prs.iter().position(|pr| pr.number == number);
        let snapshot = self
            .detail
            .as_ref()
            .filter(|d| d.pull_request.number == number)
            .map(|d| d.pull_request.clone())
            .or_else(|| existing_index.and_then(|idx| self.prs.get(idx).cloned()));

        self.prs.retain(|pr| pr.number != number);
        self.track_conflicts(true, now);
        self.recently_merged.retain(|m| m.pr.number != number);
        self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
        snapshot.map(|pr| (pr, existing_index.unwrap_or(0)))
    }

    pub(in crate::pull_requests) fn linger_merged(
        &mut self,
        mut pr: PullRequest,
        preferred_index: usize,
        merged_at: Instant,
        duration: Duration,
        dismiss_task: Task<()>,
    ) {
        pr.draft = false;
        self.recently_merged.push(RecentlyMergedPr {
            pr,
            merged_at,
            duration,
            preferred_index,
            _dismiss_task: dismiss_task,
        });
    }

    /// Removes a merged row. Returns whether there was one.
    pub(in crate::pull_requests) fn dismiss_recently_merged(&mut self, number: u32) -> bool {
        let before = self.recently_merged.len();
        self.recently_merged.retain(|m| m.pr.number != number);
        self.prs.retain(|pr| pr.number != number);
        let dismissed = self.recently_merged.len() != before;
        if dismissed {
            self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
        }
        dismissed
    }

    pub(in crate::pull_requests) fn visible_pr_entries(&self) -> Vec<PrListEntry<'_>> {
        let mut entries: Vec<PrListEntry<'_>> = self
            .prs
            .iter()
            .filter(|pr| !self.is_recently_merged(pr.number))
            .map(PrListEntry::Open)
            .collect();
        for merged in &self.recently_merged {
            let idx = merged.preferred_index.min(entries.len());
            entries.insert(idx, PrListEntry::Merged(merged));
        }
        entries
    }

    pub(in crate::pull_requests) fn visible_pr_count(&self) -> usize {
        self.prs
            .iter()
            .filter(|pr| !self.is_recently_merged(pr.number))
            .count()
            + self.recently_merged.len()
    }

    pub(in crate::pull_requests) fn visible_pr_numbers(&self) -> Vec<u32> {
        self.visible_pr_entries()
            .into_iter()
            .map(|entry| match entry {
                PrListEntry::Open(pr) => pr.number,
                PrListEntry::Merged(merged) => merged.pr.number,
            })
            .collect()
    }

    fn sync_highlighted_pr(&mut self) {
        let Some(cur) = self.highlighted_pr else {
            return;
        };
        let numbers = self.visible_pr_numbers();
        if !numbers.contains(&cur) {
            self.highlighted_pr = numbers.first().copied();
        }
    }

    pub(in crate::pull_requests) fn ensure_highlighted_pr(&mut self) -> Option<u32> {
        let numbers = self.visible_pr_numbers();
        if let Some(cur) = self.highlighted_pr
            && numbers.contains(&cur)
        {
            return Some(cur);
        }
        self.highlighted_pr = numbers.first().copied();
        self.highlighted_pr
    }

    /// Where the highlighted pull request is among the rows of the list.
    pub(in crate::pull_requests) fn highlighted_row(&self) -> Option<usize> {
        let target = self.highlighted_pr?;
        let ix = self
            .visible_pr_numbers()
            .iter()
            .position(|&n| n == target)?;
        Some(ix + usize::from(self.outcome.is_some()))
    }

    /// Moves the highlight by `delta` rows. Returns whether there was a row to highlight.
    pub(in crate::pull_requests) fn move_highlight(&mut self, delta: isize) -> bool {
        let numbers = self.visible_pr_numbers();
        if numbers.is_empty() {
            self.highlighted_pr = None;
            return false;
        }
        let cur_ix = self
            .highlighted_pr
            .and_then(|cur| numbers.iter().position(|&n| n == cur))
            .unwrap_or(0);
        let Some(next_ix) = oxide_ui::widgets::step_list_index(cur_ix, numbers.len(), delta) else {
            return false;
        };
        self.highlighted_pr = Some(numbers[next_ix]);
        true
    }

    /// Highlights the first or last row. Returns whether there was one.
    pub(in crate::pull_requests) fn highlight_edge(&mut self, end: bool) -> bool {
        let numbers = self.visible_pr_numbers();
        self.highlighted_pr = if end {
            numbers.last().copied()
        } else {
            numbers.first().copied()
        };
        self.highlighted_pr.is_some()
    }

    /// Puts a pull request just opened at the top of the list, unless a search is on or the list
    /// shows the ones to review: the user's own never waits for their review.
    pub(in crate::pull_requests) fn insert_created(
        &mut self,
        target: &GithubTarget,
        pr: &PullRequest,
        search_empty: bool,
    ) {
        if self.target.as_ref() == Some(target)
            && search_empty
            && self.filter != PullRequestFilter::ReviewRequested
            && !self.prs.iter().any(|existing| existing.number == pr.number)
        {
            self.prs.insert(0, pr.clone());
            self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
        }
    }

    /// Goes back to the list after `number` was merged or closed. Returns whether it did: not
    /// when the dock moved on.
    pub(in crate::pull_requests) fn leave_done(&mut self, number: u32) -> bool {
        let leaving = self.mode == PrMode::List || self.mode == PrMode::Detail(number);
        if leaving {
            self.mode = PrMode::List;
        }
        leaving
    }
}
