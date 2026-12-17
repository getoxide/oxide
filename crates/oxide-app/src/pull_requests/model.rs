//! The Pull request Surface's state and rules: which Terminal and Project it shows, the list with
//! its highlight, merged rows and conflicts being recomputed. It opens no window: the view owns it
//! and keeps focus, scroll, popovers, input handling and drawing.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::Task;
use oxide_core::{MergeState, PullRequest, PullRequestDetail};

use super::logic::{
    any_pull_request_left, conflicts_recomputing, mark_conflicts_recomputing, restore_conflicts,
};

/// How long the list keeps polling quickly for conflicts GitHub is still computing.
const CONFLICTS_RECOMPUTE_WINDOW_SECS: u64 = 60;

/// The project, "Mine" filter and search a list belongs to.
pub(super) type ListKey = (Option<u32>, bool, String);

/// A pull request merged from here, still shown in its row for a while.
pub(super) struct RecentlyMergedPr {
    pub(super) pr: PullRequest,
    pub(super) merged_at: Instant,
    pub(super) duration: Duration,
    pub(super) preferred_index: usize,
    /// Dismisses the row; dropped with it.
    _dismiss_task: Task<()>,
}

pub(super) enum PrListEntry<'a> {
    Open(&'a PullRequest),
    Merged(&'a RecentlyMergedPr),
}

/// What a tick of the fast refresh of the list asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConflictsTick {
    /// No conflicts are being recomputed.
    Idle,
    /// Ask GitHub again.
    Poll,
    /// GitHub never answered: the cards show their last known state.
    GaveUp,
}

#[derive(Default)]
pub(super) struct PullRequestsModel {
    pub(super) project_id: Option<u32>,
    pub(super) detail: Option<Arc<PullRequestDetail>>,
    pub(super) prs: Vec<PullRequest>,
    pub(super) highlighted_pr: Option<u32>,
    /// Bumped when the rows of the list change, so the view lays them out again.
    pub(super) pr_list_generation: u64,
    pub(super) list_refresh_pulse_gen: u64,
    pub(super) mine_filter: bool,
    pub(super) loading: bool,
    pub(super) awaiting_prefetch: bool,
    pub(super) list_request_id: u64,
    /// The project, filter and search the shown list belongs to.
    pub(super) list_key: Option<ListKey>,
    /// A background refresh of the list is on its way.
    pub(super) list_poll_in_flight: bool,
    pub(super) outcome: Option<(&'static str, u32)>,
    pub(super) recently_merged: Vec<RecentlyMergedPr>,
    /// Since when the list waits for GitHub to recompute conflicts; `None` when it does not.
    conflicts_recompute_since: Option<Instant>,
    /// What the conflicts of each card were before they were marked as being recomputed.
    conflicts_before: HashMap<u32, MergeState>,
    /// Pull requests whose conflicts GitHub never answered: they keep their last known state.
    conflicts_gave_up: HashSet<u32>,
}

impl PullRequestsModel {
    /// Shows a list read from the cache for the current project, pulsing if it changed.
    pub(super) fn hydrate_list(&mut self, list: Vec<PullRequest>) {
        let changed = !self.prs.is_empty() && self.prs != list;
        self.prs = list;
        self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
        if changed {
            self.list_refresh_pulse_gen = self.list_refresh_pulse_gen.wrapping_add(1);
        }
    }

    /// Swaps in a fresh list. When a pull request left it, the others are being compared with a
    /// new base, so their conflicts show as being recomputed until GitHub answers.
    pub(super) fn replace_list(&mut self, list: Vec<PullRequest>, key: ListKey, now: Instant) {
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
    pub(super) fn conflicts_tick(&mut self, now: Instant) -> ConflictsTick {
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

    pub(super) fn is_recently_merged(&self, number: u32) -> bool {
        self.recently_merged.iter().any(|m| m.pr.number == number)
    }

    /// Takes a just merged pull request out of the list and returns what its row showed and where,
    /// so it can linger there.
    pub(super) fn take_merged(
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

    pub(super) fn linger_merged(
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
    pub(super) fn dismiss_recently_merged(&mut self, number: u32) -> bool {
        let before = self.recently_merged.len();
        self.recently_merged.retain(|m| m.pr.number != number);
        self.prs.retain(|pr| pr.number != number);
        let dismissed = self.recently_merged.len() != before;
        if dismissed {
            self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
        }
        dismissed
    }

    pub(super) fn visible_pr_entries(&self) -> Vec<PrListEntry<'_>> {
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

    pub(super) fn visible_pr_count(&self) -> usize {
        self.prs
            .iter()
            .filter(|pr| !self.is_recently_merged(pr.number))
            .count()
            + self.recently_merged.len()
    }

    pub(super) fn visible_pr_numbers(&self) -> Vec<u32> {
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

    pub(super) fn ensure_highlighted_pr(&mut self) -> Option<u32> {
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
    pub(super) fn highlighted_row(&self) -> Option<usize> {
        let target = self.highlighted_pr?;
        let ix = self
            .visible_pr_numbers()
            .iter()
            .position(|&n| n == target)?;
        Some(ix + usize::from(self.outcome.is_some()))
    }

    /// Moves the highlight by `delta` rows. Returns whether there was a row to highlight.
    pub(super) fn move_highlight(&mut self, delta: isize) -> bool {
        let numbers = self.visible_pr_numbers();
        if numbers.is_empty() {
            self.highlighted_pr = None;
            return false;
        }
        let cur_ix = self
            .highlighted_pr
            .and_then(|cur| numbers.iter().position(|&n| n == cur))
            .unwrap_or(0);
        let Some(next_ix) = crate::shared::step_list_index(cur_ix, numbers.len(), delta) else {
            return false;
        };
        self.highlighted_pr = Some(numbers[next_ix]);
        true
    }

    /// Highlights the first or last row. Returns whether there was one.
    pub(super) fn highlight_edge(&mut self, end: bool) -> bool {
        let numbers = self.visible_pr_numbers();
        self.highlighted_pr = if end {
            numbers.last().copied()
        } else {
            numbers.first().copied()
        };
        self.highlighted_pr.is_some()
    }
}

#[cfg(test)]
mod tests;
