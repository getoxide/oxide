//! The Pull request Surface's state and rules: which Terminal and Project it shows, the list with
//! its highlight, merged rows and conflicts being recomputed, and the pull request open in detail.
//! It opens no window: the view owns it
//! and keeps focus, scroll, popovers, input handling and drawing.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::Task;
use oxide_core::{
    CheckState, MergeMethod, MergeState, PullRequest, PullRequestCandidates, PullRequestCheck,
    PullRequestDetail, PullRequestPhase, ReactionContent, TimelineItem,
};

use super::logic::{
    MergeBox, any_pull_request_left, conflicts_recomputing, dedupe_checks, default_merge_method,
    mark_conflicts_recomputing, merge_box_as, restore_conflicts,
};
use crate::shared::markdown::{MarkdownBlock, cached_markdown_blocks};
use crate::shared::reactions::toggle_reaction_groups;

/// How long the list keeps polling quickly for conflicts GitHub is still computing.
const CONFLICTS_RECOMPUTE_WINDOW_SECS: u64 = 60;

/// How many times in a row the detail asks again for a merge state GitHub does not know yet.
const UNKNOWN_MERGE_STATE_MAX_POLLS: u32 = 10;

/// The project, "Mine" filter and search a list belongs to.
pub(super) type ListKey = (Option<u32>, bool, String);

/// What the Surface shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PrMode {
    #[default]
    List,
    Detail(u32),
    Create,
}

/// The tabs under the header of the pull request detail, in display order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PrDetailTab {
    #[default]
    Overview,
    Description,
    Conversation,
}

/// One row of the virtualized content of the open tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PrDetailSlot {
    DescriptionEmpty,
    DescriptionBlock(usize),
    DescriptionReactions,
    MergeBox,
    People,
    Timeline(usize),
    TimelineTruncated,
    Composer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MergeActionInFlight {
    Merging,
    EnablingAutoMerge,
    DisablingAutoMerge,
}

/// What the shown detail derives from GitHub's answer, computed once per answer.
pub(super) struct PrDetailCache {
    pub(super) description_blocks: Arc<[MarkdownBlock]>,
    /// One entry per job, failed first, then running, passed and skipped.
    pub(super) deduped_checks: Vec<PullRequestCheck>,
    pub(super) has_required_checks: bool,
    /// Only for live (open or draft) pull requests.
    pub(super) merge_box: Option<MergeBox>,
    /// Open or draft; finished pull requests show the CI row and its jobs only.
    pub(super) live: bool,
    pub(super) conversation_count: usize,
}

impl PrDetailCache {
    fn from_detail(d: &PullRequestDetail) -> Self {
        let description_blocks = cached_markdown_blocks(&d.body);
        let deduped_checks = dedupe_checks(&d.checks);
        let has_required_checks = d.checks.iter().any(|c| c.required);
        let live = is_live(d.phase);
        let merge_box = (live || !deduped_checks.is_empty()).then(|| {
            merge_box_as(
                d.phase,
                &d.checks,
                d.merge_state,
                d.review_decision,
                d.viewer_is_admin,
            )
        });
        let conversation_count = d
            .timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::Comment(_) | TimelineItem::Review(_)))
            .count();
        Self {
            description_blocks,
            deduped_checks,
            has_required_checks,
            merge_box,
            live,
            conversation_count,
        }
    }
}

fn is_live(phase: PullRequestPhase) -> bool {
    matches!(phase, PullRequestPhase::Open | PullRequestPhase::Draft)
}

/// The text typed on one pull request and not sent yet.
#[derive(Default)]
pub(super) struct UnsentText {
    pub(super) comment: String,
    /// The comment being edited and its new text.
    pub(super) editing: Option<(String, String)>,
}

/// A started fetch of a pull request's detail.
#[derive(Debug, Clone, Copy)]
pub(super) struct DetailFetch {
    pub(super) request_id: u64,
    /// Another pull request than the one shown until now.
    pub(super) switching: bool,
}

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
    pub(super) mode: PrMode,
    /// What a failed load or action says.
    pub(super) error: Option<String>,
    /// An action on the shown pull request or the new one is on its way.
    pub(super) submitting: bool,

    pub(super) detail: Option<Arc<PullRequestDetail>>,
    pub(super) detail_cache: Option<PrDetailCache>,
    pub(super) detail_loading: bool,
    pub(super) detail_refreshing: bool,
    pub(super) detail_refresh_pulse_gen: u64,
    pub(super) detail_request_id: u64,
    /// Bumped when the detail shows another pull request, so it starts at its top.
    pub(super) detail_scroll_generation: u64,
    pub(super) detail_tab: PrDetailTab,
    pub(super) candidates: Option<Arc<PullRequestCandidates>>,
    pub(super) collapsed_comments: HashSet<String>,
    pub(super) selected_merge_method: Option<MergeMethod>,
    pub(super) delete_branch_on_merge: bool,
    pub(super) auto_merge: bool,
    pub(super) manual_merge_chosen: bool,
    pub(super) merge_in_flight: Option<MergeActionInFlight>,
    unknown_merge_polls: u32,
    /// The pull request the comment inputs hold text for, and the text set aside for others.
    inputs_for: Option<(u32, u32)>,
    unsent: HashMap<(u32, u32), UnsentText>,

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

impl PullRequestsModel {
    /// Starts showing `number`: another pull request starts afresh, the same one keeps what was
    /// chosen on it. The result of an earlier fetch is no longer wanted.
    pub(super) fn begin_detail_fetch(&mut self, number: u32) -> DetailFetch {
        let switching = self.mode != PrMode::Detail(number);
        self.mode = PrMode::Detail(number);
        self.list_refresh_pulse_gen = 0;
        if switching {
            self.detail_scroll_generation = self.detail_scroll_generation.wrapping_add(1);
            self.detail_refresh_pulse_gen = 0;
            self.reset_detail_choices();
        }
        self.error = None;
        self.detail_request_id = self.detail_request_id.wrapping_add(1);
        DetailFetch {
            request_id: self.detail_request_id,
            switching,
        }
    }

    /// Back to the Overview tab, with nothing collapsed and no merge choice made.
    pub(super) fn reset_detail_choices(&mut self) {
        self.detail_tab = PrDetailTab::Overview;
        self.collapsed_comments.clear();
        self.auto_merge = false;
        self.manual_merge_chosen = false;
        self.unknown_merge_polls = 0;
    }

    /// What to show while `number` is fetched: the cached answer, else what is already shown of
    /// it, else nothing.
    pub(super) fn show_while_fetching(&mut self, number: u32, cached: Option<PullRequestDetail>) {
        if let Some(detail) = cached {
            self.apply_merge_defaults(&detail);
            self.detail_loading = false;
            self.detail_refreshing = true;
            self.set_detail(detail);
        } else if self.shows(number) {
            self.detail_loading = false;
            self.detail_refreshing = true;
        } else {
            self.clear_detail();
            self.detail_loading = true;
            self.detail_refreshing = false;
        }
    }

    fn shows(&self, number: u32) -> bool {
        self.detail
            .as_ref()
            .is_some_and(|d| d.pull_request.number == number)
    }

    fn apply_merge_defaults(&mut self, detail: &PullRequestDetail) {
        self.selected_merge_method = default_merge_method(
            &detail.merge_methods,
            self.selected_merge_method,
            detail.default_merge_method,
        );
        self.delete_branch_on_merge = detail.delete_branch_on_merge;
    }

    /// Whether the answer to fetch `request_id` of `number` in project `pid` is still wanted.
    pub(super) fn is_current_fetch(&self, request_id: u64, pid: u32, number: u32) -> bool {
        request_id == self.detail_request_id
            && self.project_id == Some(pid)
            && self.mode == PrMode::Detail(number)
    }

    /// Takes in the answer to the current fetch of `number`. A failure is only reported when
    /// there is nothing of that pull request to show.
    pub(super) fn finish_detail_fetch(
        &mut self,
        number: u32,
        result: Result<(PullRequestDetail, Option<PullRequestCandidates>), String>,
    ) {
        self.detail_loading = false;
        self.detail_refreshing = false;
        match result {
            Ok((detail, candidates)) => {
                self.apply_merge_defaults(&detail);
                self.set_detail(detail);
                if let Some(cands) = candidates {
                    self.candidates = Some(Arc::new(cands));
                }
            }
            Err(err) => {
                if !self.shows(number) {
                    self.error = Some(err);
                }
            }
        }
    }

    /// Derives the cache of a shown detail that has none.
    pub(super) fn ensure_detail_cache(&mut self) {
        if self.detail_cache.is_none() {
            self.detail_cache = self.detail.as_deref().map(PrDetailCache::from_detail);
        }
    }

    /// Shows `detail`, pulsing when it changes the pull request already shown outside a refresh.
    pub(super) fn set_detail(&mut self, detail: PullRequestDetail) {
        let same_pr_changed = self.detail.as_ref().is_some_and(|prev| {
            prev.pull_request.number == detail.pull_request.number && **prev != detail
        });
        if same_pr_changed && !self.detail_refreshing {
            self.detail_refresh_pulse_gen = self.detail_refresh_pulse_gen.wrapping_add(1);
        }
        let arc = Arc::new(detail);
        self.detail_cache = Some(PrDetailCache::from_detail(&arc));
        self.detail = Some(arc);
    }

    pub(super) fn clear_detail(&mut self) {
        self.detail = None;
        self.detail_cache = None;
        self.collapsed_comments.clear();
    }

    /// Leaves the detail for the list; a fetch still on its way is no longer wanted.
    pub(super) fn close_detail(&mut self) {
        self.mode = PrMode::List;
        self.clear_detail();
        self.stop_detail_fetch();
    }

    /// Drops the fetch on its way, if any: its answer is no longer wanted.
    pub(super) fn stop_detail_fetch(&mut self) {
        self.detail_loading = false;
        self.detail_refreshing = false;
        self.detail_refresh_pulse_gen = 0;
        self.detail_request_id = self.detail_request_id.wrapping_add(1);
    }

    /// The rows of the open tab; `None` without a detail to show.
    pub(super) fn detail_slots(&self) -> Option<Vec<PrDetailSlot>> {
        let d = self.detail.as_ref()?;
        let cache = self.detail_cache.as_ref()?;
        let mut slots = Vec::new();
        match self.detail_tab {
            PrDetailTab::Overview => {
                if cache.merge_box.is_some() {
                    slots.push(PrDetailSlot::MergeBox);
                }
                slots.push(PrDetailSlot::People);
            }
            PrDetailTab::Description => {
                if d.body.trim().is_empty() || cache.description_blocks.is_empty() {
                    slots.push(PrDetailSlot::DescriptionEmpty);
                } else {
                    slots.extend(
                        (0..cache.description_blocks.len()).map(PrDetailSlot::DescriptionBlock),
                    );
                }
                slots.push(PrDetailSlot::DescriptionReactions);
            }
            PrDetailTab::Conversation => {
                slots.extend((0..d.timeline.len()).map(PrDetailSlot::Timeline));
                if d.timeline_truncated && !d.pull_request.url.is_empty() {
                    slots.push(PrDetailSlot::TimelineTruncated);
                }
                slots.push(PrDetailSlot::Composer);
            }
        }
        Some(slots)
    }

    /// Whether the shown pull request is worth asking about again soon: checks still run, or
    /// GitHub has not said yet whether it can be merged.
    pub(super) fn checks_poll_due(&mut self) -> bool {
        let (PrMode::Detail(_), Some(d)) = (self.mode, &self.detail) else {
            return false;
        };
        if !is_live(d.phase) {
            return false;
        }
        if d.checks.iter().any(|c| c.state == CheckState::Pending) {
            true
        } else if d.merge_state == MergeState::Unknown
            && self.unknown_merge_polls < UNKNOWN_MERGE_STATE_MAX_POLLS
        {
            self.unknown_merge_polls += 1;
            true
        } else {
            false
        }
    }

    /// Flips a reaction on the shown detail ahead of GitHub's answer. Returns whether there was
    /// a detail to change.
    pub(super) fn toggle_reaction(
        &mut self,
        subject_id: &str,
        content: ReactionContent,
        add: bool,
    ) -> bool {
        let Some(detail_arc) = self.detail.as_mut() else {
            return false;
        };
        let d = Arc::make_mut(detail_arc);
        if d.node_id == subject_id {
            d.reactions = toggle_reaction_groups(&d.reactions, content, add);
        } else {
            for item in &mut d.timeline {
                match item {
                    TimelineItem::Comment(c) if c.id == subject_id => {
                        if let Some(r) = c.reactions.as_mut() {
                            *r = toggle_reaction_groups(r, content, add);
                        }
                    }
                    TimelineItem::Review(r_item) if r_item.id == subject_id => {
                        if let Some(r) = r_item.reactions.as_mut() {
                            *r = toggle_reaction_groups(r, content, add);
                        }
                    }
                    _ => {}
                }
            }
        }
        self.detail_cache = Some(PrDetailCache::from_detail(detail_arc));
        true
    }

    /// Hands the comment inputs over to the pull request now open, if they hold another one's
    /// text: `take_current` reads that text to set it aside, and what was typed earlier on the
    /// open one comes back.
    pub(super) fn hold_unsent(
        &mut self,
        take_current: impl FnOnce() -> UnsentText,
    ) -> Option<UnsentText> {
        let (Some(pid), PrMode::Detail(number)) = (self.project_id, self.mode) else {
            return None;
        };
        let key = (pid, number);
        if self.inputs_for == Some(key) {
            return None;
        }
        if let Some(previous) = self.inputs_for.replace(key) {
            self.unsent.insert(previous, take_current());
        }
        Some(self.unsent.remove(&key).unwrap_or_default())
    }

    /// An action is on its way; the last failure no longer applies.
    pub(super) fn begin_action(&mut self) {
        self.submitting = true;
        self.error = None;
    }

    pub(super) fn begin_merge(&mut self, method: MergeMethod, auto: bool) {
        self.selected_merge_method = Some(method);
        self.merge_in_flight = Some(if auto {
            MergeActionInFlight::EnablingAutoMerge
        } else {
            MergeActionInFlight::Merging
        });
        self.begin_action();
    }

    pub(super) fn begin_disable_auto_merge(&mut self) {
        self.merge_in_flight = Some(MergeActionInFlight::DisablingAutoMerge);
        self.begin_action();
    }

    pub(super) fn end_merge_action(&mut self) {
        self.submitting = false;
        self.merge_in_flight = None;
    }
}

#[cfg(test)]
mod tests;
