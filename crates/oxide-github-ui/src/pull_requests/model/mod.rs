//! The Pull request Surface's state and rules: which Terminal and Project it shows, the list with
//! its highlight, merged rows and conflicts being recomputed, the pull request open in detail and
//! the new pull request form. It opens no window: the view owns it and keeps focus, scroll,
//! popovers, input handling and drawing.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::GithubContext;
use gpui_kit::Task;
use oxide_core::{
    CheckState, GithubTarget, IssuesState, MergeMethod, MergeState, PullRequest,
    PullRequestCandidates, PullRequestCheck, PullRequestDetail, PullRequestDraft, PullRequestInput,
    PullRequestPhase, ReactionContent, TimelineItem,
};

use super::logic::{
    MergeBox, any_pull_request_left, conflicts_recomputing, dedupe_checks, default_merge_method,
    mark_conflicts_recomputing, merge_box_as, rerunnable_runs, restore_conflicts,
};
use crate::widgets::reactions::toggle_reaction_groups;
use oxide_ui::widgets::markdown::MarkdownBlock;

mod compose;
mod detail;
mod list;
#[cfg(test)]
mod tests;

pub(super) use compose::{CreateFields, NewCreate, ParkedCreate};
pub(super) use detail::{
    MergeActionInFlight, PrDetailCache, PrDetailSlot, PrDetailTab, UnsentText,
};
use list::RecentlyMergedPr;
pub(super) use list::{ConflictsTick, ListKey, PrListEntry};

/// What the Surface shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PrMode {
    #[default]
    List,
    Detail(u32),
    Create,
}

/// What a change of Terminal or Project leaves to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ContextSwitch {
    Unchanged,
    /// Same repository: the list stays; open this pull request, or else show the list.
    SameProject(Option<u32>),
    /// Another repository, shown from scratch; reopen this pull request, if any.
    NewProject(Option<u32>),
}

#[derive(Default)]
pub(super) struct PullRequestsModel {
    /// The Terminal whose dock the surface shows.
    pub(super) terminal_id: Option<u32>,
    pub(super) target: Option<GithubTarget>,
    pub(super) remote_unlinked: bool,
    /// The pull request each Terminal has open, per repository target.
    open_pr: HashMap<(Option<u32>, GithubTarget), u32>,
    parked_create: HashMap<(Option<u32>, GithubTarget), ParkedCreate>,
    /// Whether GitHub can be asked about the project.
    pub(super) state: Option<IssuesState>,
    pub(super) draft: Option<PullRequestDraft>,
    pub(super) base_branches: Vec<String>,
    pub(super) create_head: String,
    pub(super) create_base: String,
    pub(super) create_draft_flag: bool,
    /// How many commits the head has beyond the base, when it can be told.
    pub(super) commits_beyond: Option<u32>,
    pub(super) mode: PrMode,
    /// What a failed load or action says.
    pub(super) error: Option<String>,
    /// An action on the shown pull request or the new one is on its way.
    pub(super) submitting: bool,
    pub(super) pending_action: Option<PendingPrAction>,

    pub(super) detail: Option<Arc<PullRequestDetail>>,
    pub(super) detail_cache: Option<PrDetailCache>,
    pub(super) detail_loading: bool,
    pub(super) detail_refreshing: bool,
    pub(super) detail_refresh_pulse_gen: u64,
    pub(super) detail_request_id: u64,
    /// Bumped when the detail shows another pull request, so it starts at its top.
    pub(super) detail_scroll_generation: u64,
    pub(super) detail_tab: PrDetailTab,
    pub(super) editing_body: bool,
    pub(super) candidates: Option<Arc<PullRequestCandidates>>,
    pub(super) collapsed_comments: HashSet<String>,
    pub(super) selected_merge_method: Option<MergeMethod>,
    pub(super) delete_branch_on_merge: bool,
    pub(super) auto_merge: bool,
    pub(super) manual_merge_chosen: bool,
    pub(super) merge_in_flight: Option<MergeActionInFlight>,
    unknown_merge_polls: u32,
    /// Polls left for GitHub to report the jobs of an accepted rerun as running.
    rerun_polls_left: u32,
    /// The pull request the comment inputs hold text for, and the text set aside for others.
    inputs_for: Option<(GithubTarget, u32)>,
    unsent: HashMap<(GithubTarget, u32), UnsentText>,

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::pull_requests) enum PendingPrAction {
    Merge,
    DisableAutoMerge,
    Close,
    ConvertToDraft,
    MarkReady,
    UpdateBranch,
    AssignSelf,
    SaveBody,
    Comment,
    Other,
}

impl PullRequestsModel {
    /// An action is on its way; the last failure no longer applies.
    pub(super) fn begin_action(&mut self) {
        self.submitting = true;
        self.pending_action = Some(PendingPrAction::Other);
        self.error = None;
    }

    pub(super) fn begin_action_kind(&mut self, action: PendingPrAction) {
        self.submitting = true;
        self.pending_action = Some(action);
        self.error = None;
    }

    pub(super) fn end_action(&mut self) {
        self.submitting = false;
        self.pending_action = None;
    }

    /// The number of the open pull request; `None` on the list and the new pull request form.
    pub(super) fn open_number(&self) -> Option<u32> {
        match self.mode {
            PrMode::Detail(number) => Some(number),
            PrMode::List | PrMode::Create => None,
        }
    }

    /// Forgets the pull request this Terminal had open in the project.
    pub(super) fn forget_open(&mut self) {
        if let Some(target) = self.target.clone() {
            self.open_pr.remove(&(self.terminal_id, target));
        }
    }

    /// Moves to another Terminal or Project, remembering what this one had open; `typed` is the
    /// new pull request form, if it is shown.
    #[cfg(test)]
    pub(super) fn switch_context(
        &mut self,
        terminal_id: Option<u32>,
        project_id: Option<u32>,
        typed: Option<ParkedCreate>,
    ) -> ContextSwitch {
        let context = match project_id {
            Some(pid) => GithubContext::Project(pid),
            None => GithubContext::None,
        };
        self.switch_github_context(terminal_id, &context, typed)
    }

    pub(super) fn switch_github_context(
        &mut self,
        terminal_id: Option<u32>,
        context: &GithubContext,
        typed: Option<ParkedCreate>,
    ) -> ContextSwitch {
        let next_target = context.target();
        let next_unlinked = context.is_remote_unlinked();
        if self.terminal_id == terminal_id
            && self.target == next_target
            && self.remote_unlinked == next_unlinked
        {
            return ContextSwitch::Unchanged;
        }
        if let Some(prev_target) = self.target.clone() {
            let key = (self.terminal_id, prev_target);
            match self.mode {
                PrMode::Detail(number) => {
                    self.open_pr.insert(key, number);
                }
                PrMode::List => {
                    self.open_pr.remove(&key);
                }
                PrMode::Create => {
                    self.open_pr.remove(&key);
                    if let Some(typed) = typed {
                        self.park_create(typed);
                    }
                }
            }
        }
        self.terminal_id = terminal_id;
        self.remote_unlinked = next_unlinked;
        let number = next_target
            .as_ref()
            .and_then(|t| self.open_pr.get(&(terminal_id, t.clone())).copied());
        if self.target == next_target {
            return ContextSwitch::SameProject(number);
        }
        self.target = next_target;
        self.reset_project();
        ContextSwitch::NewProject(number)
    }

    fn reset_project(&mut self) {
        self.close_detail();
        self.detail_scroll_generation = self.detail_scroll_generation.wrapping_add(1);
        self.state = None;
        self.prs.clear();
        self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
        self.list_refresh_pulse_gen = 0;
        self.list_request_id = self.list_request_id.wrapping_add(1);
        self.awaiting_prefetch = false;
        self.candidates = None;
        self.draft = None;
        self.outcome = None;
        self.recently_merged.clear();
        self.merge_in_flight = None;
        self.error = None;
    }

    /// Whether a pull request a Terminal showed can open now; else it waits for that Terminal.
    pub(super) fn show_pull_request(
        &mut self,
        terminal_id: u32,
        target: GithubTarget,
        number: u32,
    ) -> bool {
        let here = self.terminal_id == Some(terminal_id) && self.target.as_ref() == Some(&target);
        if !here {
            self.open_pr.insert((Some(terminal_id), target), number);
        }
        here
    }
}
