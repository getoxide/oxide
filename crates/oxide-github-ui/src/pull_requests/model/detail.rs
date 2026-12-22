//! The open pull request: fetching, tabs and rows, merge choices, reactions and unsent text.

use super::*;

/// How many times in a row the detail asks again for a merge state GitHub does not know yet.
const UNKNOWN_MERGE_STATE_MAX_POLLS: u32 = 10;
/// How many times to ask again after a rerun while GitHub still reports the old failures.
const RERUN_MAX_POLLS: u32 = 10;

/// The tabs under the header of the pull request detail, in display order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::pull_requests) enum PrDetailTab {
    #[default]
    Overview,
    Description,
    Conversation,
}

/// One row of the virtualized content of the open tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::pull_requests) enum PrDetailSlot {
    DescriptionEditor,
    DescriptionEmpty,
    DescriptionBlock(usize),
    DescriptionFooter,
    MergeBox,
    People,
    Timeline(usize),
    TimelineTruncated,
    Composer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::pull_requests) enum MergeActionInFlight {
    Merging,
    EnablingAutoMerge,
    DisablingAutoMerge,
    RerunningJobs,
}

/// What the shown detail derives from GitHub's answer, computed once per answer.
pub(in crate::pull_requests) struct PrDetailCache {
    pub(in crate::pull_requests) description_blocks: Arc<[MarkdownBlock]>,
    /// One entry per job, failed first, then running, passed and skipped.
    pub(in crate::pull_requests) deduped_checks: Vec<PullRequestCheck>,
    pub(in crate::pull_requests) has_required_checks: bool,
    /// Only for live (open or draft) pull requests.
    pub(in crate::pull_requests) merge_box: Option<MergeBox>,
    /// Open or draft; finished pull requests show the CI row and its jobs only.
    pub(in crate::pull_requests) live: bool,
    pub(in crate::pull_requests) conversation_count: usize,
    /// The workflow runs "Rerun failed jobs" starts again; empty when it is not offered.
    pub(in crate::pull_requests) rerun_runs: Vec<u64>,
}

impl PrDetailCache {
    fn from_detail(d: &PullRequestDetail) -> Self {
        let repo_slug = oxide_ui::widgets::markdown::github_repo_slug_from_url(&d.pull_request.url);
        let description_blocks =
            oxide_ui::widgets::markdown::cached_markdown_blocks_for_repo(&d.body, repo_slug);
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
        // Only a blocked merge gives its button up: with no required check GitHub still merges.
        let rerun_runs = if live && d.merge_state == MergeState::Blocked {
            rerunnable_runs(&d.checks)
        } else {
            Vec::new()
        };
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
            rerun_runs,
        }
    }
}

fn is_live(phase: PullRequestPhase) -> bool {
    matches!(phase, PullRequestPhase::Open | PullRequestPhase::Draft)
}

/// The text typed on one pull request and not sent yet.
#[derive(Default)]
pub(in crate::pull_requests) struct UnsentText {
    pub(in crate::pull_requests) comment: String,
    /// The comment being edited and its new text.
    pub(in crate::pull_requests) editing: Option<(String, String)>,
}

/// A started fetch of a pull request's detail.
#[derive(Debug, Clone, Copy)]
pub(in crate::pull_requests) struct DetailFetch {
    pub(in crate::pull_requests) request_id: u64,
    /// Another pull request than the one shown until now.
    pub(in crate::pull_requests) switching: bool,
}

impl PullRequestsModel {
    /// Starts showing `number`: another pull request starts afresh, the same one keeps what was
    /// chosen on it. The result of an earlier fetch is no longer wanted.
    pub(in crate::pull_requests) fn begin_detail_fetch(&mut self, number: u32) -> DetailFetch {
        let switching = self.mode != PrMode::Detail(number);
        self.mode = PrMode::Detail(number);
        self.list_refresh_pulse_gen = 0;
        if switching {
            self.detail_scroll_generation = self.detail_scroll_generation.wrapping_add(1);
            self.detail_refresh_pulse_gen = 0;
            self.reset_detail_choices();
        }
        let terminal = self.terminal_id;
        self.error = self
            .target
            .clone()
            .and_then(|target| self.create_notices.remove(&(terminal, target, number)));
        self.detail_request_id = self.detail_request_id.wrapping_add(1);
        DetailFetch {
            request_id: self.detail_request_id,
            switching,
        }
    }

    /// Back to the Overview tab, with nothing collapsed and no merge choice made.
    pub(in crate::pull_requests) fn reset_detail_choices(&mut self) {
        self.detail_tab = PrDetailTab::Overview;
        self.editing_body = false;
        self.collapsed_comments.clear();
        self.auto_merge = false;
        self.manual_merge_chosen = false;
        self.unknown_merge_polls = 0;
        self.rerun_polls_left = 0;
    }

    /// What to show while `number` is fetched: the cached answer, else what is already shown of
    /// it, else nothing.
    pub(in crate::pull_requests) fn show_while_fetching(
        &mut self,
        number: u32,
        cached: Option<PullRequestDetail>,
    ) {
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
    pub(in crate::pull_requests) fn is_current_fetch(
        &self,
        request_id: u64,
        target: &GithubTarget,
        number: u32,
    ) -> bool {
        request_id == self.detail_request_id
            && self.target.as_ref() == Some(target)
            && self.mode == PrMode::Detail(number)
    }

    /// Takes in the answer to the current fetch of `number`. A failure is only reported when
    /// there is nothing of that pull request to show.
    pub(in crate::pull_requests) fn finish_detail_fetch(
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
    pub(in crate::pull_requests) fn ensure_detail_cache(&mut self) {
        if self.detail_cache.is_none() {
            self.detail_cache = self.detail.as_deref().map(PrDetailCache::from_detail);
        }
    }

    /// Shows `detail`, pulsing when it changes the pull request already shown outside a refresh.
    pub(in crate::pull_requests) fn set_detail(&mut self, detail: PullRequestDetail) {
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

    pub(in crate::pull_requests) fn clear_detail(&mut self) {
        self.detail = None;
        self.detail_cache = None;
        self.editing_body = false;
        self.collapsed_comments.clear();
    }

    /// Leaves the detail for the list; a fetch still on its way is no longer wanted.
    pub(in crate::pull_requests) fn close_detail(&mut self) {
        self.mode = PrMode::List;
        self.clear_detail();
        self.stop_detail_fetch();
    }

    /// Drops the fetch on its way, if any: its answer is no longer wanted.
    pub(in crate::pull_requests) fn stop_detail_fetch(&mut self) {
        self.detail_loading = false;
        self.detail_refreshing = false;
        self.detail_refresh_pulse_gen = 0;
        self.detail_request_id = self.detail_request_id.wrapping_add(1);
    }

    /// The rows of the open tab; `None` without a detail to show.
    pub(in crate::pull_requests) fn detail_slots(&self) -> Option<Vec<PrDetailSlot>> {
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
                if self.editing_body {
                    slots.push(PrDetailSlot::DescriptionEditor);
                } else {
                    if d.body.trim().is_empty() || cache.description_blocks.is_empty() {
                        slots.push(PrDetailSlot::DescriptionEmpty);
                    } else {
                        slots.extend(
                            (0..cache.description_blocks.len()).map(PrDetailSlot::DescriptionBlock),
                        );
                    }
                    slots.push(PrDetailSlot::DescriptionFooter);
                }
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

    /// Whether the shown pull request is worth asking about again soon: checks still run,
    /// GitHub has not said yet whether it can be merged, or a rerun was just accepted.
    pub(in crate::pull_requests) fn checks_poll_due(&mut self) -> bool {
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
        } else if self.rerun_polls_left > 0 {
            self.rerun_polls_left -= 1;
            true
        } else {
            false
        }
    }

    /// Shows the failed jobs of `runs` as running, ahead of GitHub's answer, once their rerun was
    /// accepted. Returns the changed detail, or `None` when `number` is no longer shown.
    pub(in crate::pull_requests) fn mark_rerun(
        &mut self,
        number: u32,
        runs: &[u64],
    ) -> Option<PullRequestDetail> {
        if !self.shows(number) {
            return None;
        }
        let mut detail = self.detail.as_deref()?.clone();
        for check in &mut detail.checks {
            if check.state == CheckState::Failure && check.run_id.is_some_and(|r| runs.contains(&r))
            {
                check.state = CheckState::Pending;
                check.timed_out = false;
            }
        }
        self.set_detail(detail.clone());
        self.rerun_polls_left = RERUN_MAX_POLLS;
        Some(detail)
    }

    /// Flips a reaction on the shown detail ahead of GitHub's answer. Returns whether there was
    /// a detail to change.
    pub(in crate::pull_requests) fn toggle_reaction(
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
    pub(in crate::pull_requests) fn hold_unsent(
        &mut self,
        take_current: impl FnOnce() -> UnsentText,
    ) -> Option<UnsentText> {
        let (Some(target), PrMode::Detail(number)) = (self.target.clone(), self.mode) else {
            return None;
        };
        let key = (target, number);
        if self.inputs_for.as_ref() == Some(&key) {
            return None;
        }
        if let Some(previous) = self.inputs_for.replace(key.clone()) {
            self.unsent.insert(previous, take_current());
        }
        Some(self.unsent.remove(&key).unwrap_or_default())
    }

    pub(in crate::pull_requests) fn begin_merge(&mut self, method: MergeMethod, auto: bool) {
        self.selected_merge_method = Some(method);
        self.merge_in_flight = Some(if auto {
            MergeActionInFlight::EnablingAutoMerge
        } else {
            MergeActionInFlight::Merging
        });
        self.begin_action_kind(PendingPrAction::Merge);
    }

    pub(in crate::pull_requests) fn begin_disable_auto_merge(&mut self) {
        self.merge_in_flight = Some(MergeActionInFlight::DisablingAutoMerge);
        self.begin_action_kind(PendingPrAction::DisableAutoMerge);
    }

    pub(in crate::pull_requests) fn begin_rerun(&mut self) {
        self.merge_in_flight = Some(MergeActionInFlight::RerunningJobs);
        self.begin_action();
    }

    pub(in crate::pull_requests) fn end_merge_action(&mut self) {
        self.end_action();
        self.merge_in_flight = None;
    }
}
