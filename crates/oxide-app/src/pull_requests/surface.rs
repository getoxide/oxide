//! Retained [`PullRequestsSurface`] entity for browsing, creating, reviewing, and merging PRs.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, TextareaState};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, IndexPath, Selectable as _, Sizable as _,
    Size, StyledExt as _, h_flex,
    scroll::{ScrollableElement as _, Scrollbar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, Bounds, ClipboardItem, Context,
    Entity, FocusHandle, Focusable as _, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    ListAlignment, ListOffset, ListState, MouseButton, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, Window,
    bounce, canvas, div, ease_in_out, fill, list, px, size,
};
use oxide_core::{
    CheckState, GithubAvailability, IssuesState, MergeMethod, MergeState, PullRequest,
    PullRequestCandidates, PullRequestDetail, PullRequestDraft, PullRequestEdit, PullRequestInput,
    PullRequestPhase, ReactionContent,
};

use super::card_status;
use super::logic::{
    MergeBox, MergeRowKind, RowState, Tone, Verdict, any_pull_request_left, conflicts_recomputing,
    count_deciding_checks, dedupe_checks, default_merge_method, format_create_pr_error,
    mark_conflicts_recomputing, merge_action_label, merge_box_as, merge_method_help,
    merge_method_label, restore_conflicts,
};
use crate::assets::LucideIcon;
use crate::bridge::{CoreGlobal, run_core};
use crate::preferences;
use crate::shared::avatar::render_avatar;
use crate::shared::detail_tabs::{DetailTab, DetailTabsProps, render_detail_tabs};
use crate::shared::github_cache::GithubProjectCache;
use crate::shared::github_link_drag::{DraggedGithubLink, GithubLinkDragExt as _};
use crate::shared::images::GithubImageCache;
use crate::shared::links::open_external_link;
use crate::shared::loading::{
    ButtonLoadingExt as _, GithubListSkeletonKind, MaterialSpinner, render_compact_spinner,
    render_github_list_skeleton, render_pr_detail_skeleton,
};
use crate::shared::markdown::{
    MarkdownBlock, MarkdownContext, MarkdownViewCache, cached_markdown_blocks, format_opened_ago,
    format_relative_iso, render_markdown_block,
};
use crate::shared::markdown_editor::{MarkdownEditorProps, render_markdown_editor};
use crate::shared::people::{PeopleCardProps, render_people_card};
use crate::shared::reactions::{render_reaction_bar, toggle_reaction_groups};
use crate::shared::search_field::render_search_field_with_id;
use crate::shared::split_button::{SplitButtonProps, render_split_button, render_split_menu_item};
use crate::shared::state_badge::{self, CARD_ROW_HEIGHT};
use crate::shared::timeline::{
    TimelineCallbacks, TimelineItemProps, render_timeline_item, render_timeline_truncated_row,
};
use crate::theme::{FontRole, OxideTheme};

mod compose;
mod compose_render;
mod detail;
mod detail_render;
mod list;
mod list_render;
mod merge;
mod merge_render;
mod render;
#[cfg(test)]
mod tests;

use compose::ParkedCreate;
use detail::{PrDetailCache, PrDetailSlot, PrDetailTab, UnsentText};
use list::PrListEntry;
use merge::{MergeActionInFlight, RecentlyMergedPr};
pub(super) use render::tone_color;
use render::{apply_refresh_opacity, render_state_badge};

const SEARCH_DELAY_MS: u64 = 350;

const AUTO_REFRESH_SECS: u64 = 15;

const CHECKS_FAST_POLL_SECS: u64 = 6;

const UNKNOWN_MERGE_STATE_MAX_POLLS: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrMode {
    List,
    Detail(u32),
    Create,
}

/// Right-dock GitHub Pull Requests surface.
type OpenIssueCallback = Arc<dyn Fn(u32, &mut App) + Send + Sync>;

pub struct PullRequestsSurface {
    /// The Terminal whose dock the surface shows.
    terminal_id: Option<u32>,
    project_id: Option<u32>,
    focus_handle: FocusHandle,
    detail_tabs_focus: FocusHandle,
    active: bool,
    mode: PrMode,
    /// The pull request each Terminal has open, per Project.
    open_pr: HashMap<(Option<u32>, u32), u32>,
    /// The pull request the comment inputs hold text for, and the text set aside for others.
    inputs_for: Option<(u32, u32)>,
    unsent: HashMap<(u32, u32), UnsentText>,
    parked_create: HashMap<(Option<u32>, u32), ParkedCreate>,
    /// Set when the dock changes pull request on its own, so typing does not land on the new one.
    release_input_focus: bool,
    state: Option<IssuesState>,
    prs: Vec<PullRequest>,
    highlighted_pr: Option<u32>,
    pr_list_state: ListState,
    pr_list_generation: u64,
    pr_list_synced_generation: u64,
    mine_filter: bool,
    search_input: Entity<InputState>,
    loading: bool,
    list_refresh_pulse_gen: u64,
    awaiting_prefetch: bool,
    list_request_id: u64,
    _list_fetch_task: Option<Task<()>>,
    error: Option<String>,
    outcome: Option<(&'static str, u32)>,
    _outcome_task: Option<Task<()>>,
    recently_merged: Vec<RecentlyMergedPr>,

    detail: Option<Arc<PullRequestDetail>>,
    detail_cache: Option<PrDetailCache>,
    detail_slots: Vec<PrDetailSlot>,
    markdown_views: Rc<RefCell<MarkdownViewCache>>,
    back_swipe: Rc<RefCell<crate::shared::back_swipe::BackSwipeGesture>>,
    detail_loading: bool,
    detail_refreshing: bool,
    detail_refresh_pulse_gen: u64,
    detail_request_id: u64,
    detail_scroll_generation: u64,
    detail_list_state: ListState,
    detail_list_generation: u64,
    _detail_fetch_task: Option<Task<()>>,
    candidates: Option<Arc<PullRequestCandidates>>,
    detail_tab: PrDetailTab,
    /// The tab strip is too narrow for the icons, as measured on the last frame.
    detail_tabs_compact: bool,
    checks_open: bool,
    /// Progress of the job list height transition, 0 (closed) to 1 (open).
    checks_anim: f32,
    checks_anim_gen: u64,
    copied_link: bool,
    _copy_reset_task: Option<Task<()>>,
    copied_branch: Option<SharedString>,
    _branch_copy_reset_task: Option<Task<()>>,

    selected_merge_method: Option<MergeMethod>,
    delete_branch_on_merge: bool,
    auto_merge: bool,
    manual_merge_chosen: bool,
    merge_menu_open: bool,
    merge_in_flight: Option<MergeActionInFlight>,
    comment_input: Entity<TextareaState>,
    comment_preview: bool,
    editing_comment: Option<(String, Entity<TextareaState>)>,
    edit_comment_input: Entity<TextareaState>,
    edit_comment_preview: bool,
    collapsed_comments: HashSet<String>,
    label_filter_input: Entity<InputState>,
    reviewer_filter_input: Entity<InputState>,
    assignee_filter_input: Entity<InputState>,
    search_debounce: Option<Task<()>>,
    submitting: bool,

    draft: Option<PullRequestDraft>,
    base_branches: Vec<String>,
    create_head: String,
    create_base: String,
    head_select: Entity<SelectState<SearchableVec<String>>>,
    base_select: Entity<SelectState<SearchableVec<String>>>,
    create_draft_flag: bool,
    commits_beyond: Option<u32>,
    create_title_input: Entity<InputState>,
    create_body_input: Entity<TextareaState>,
    create_body_preview: bool,

    on_open_issue: Option<OpenIssueCallback>,
    unknown_merge_polls: u32,
    /// Since when the list waits for GitHub to recompute conflicts; `None` when it does not.
    conflicts_recompute_since: Option<std::time::Instant>,
    /// What the conflicts of each card were before they were marked as being recomputed.
    conflicts_before: HashMap<u32, MergeState>,
    /// Pull requests whose conflicts GitHub never answered: they keep their last known state.
    conflicts_gave_up: HashSet<u32>,
    /// The project, filter and search the shown list belongs to.
    list_key: Option<(Option<u32>, bool, String)>,
    /// A background refresh of the list is on its way.
    list_poll_in_flight: bool,
    _poll_task: Option<Task<()>>,
    _fast_poll_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl PullRequestsSurface {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search pull requests…"));
        let comment_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("Leave a comment")
        });
        let edit_comment_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("Edit comment…")
        });
        let create_title_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("What does this change?"));
        let create_body_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(6, 16)
                .placeholder("Describe the change and how you tested it.")
        });
        let label_filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let reviewer_filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let assignee_filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let head_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::<String>::new()), None, window, cx)
                .searchable(true)
        });
        let base_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::<String>::new()), None, window, cx)
                .searchable(true)
        });

        let sub = cx.subscribe(&search_input, |this, _, ev: &InputEvent, cx| match ev {
            InputEvent::PressEnter { .. } => {
                this.search_debounce = None;
                this.load_list(cx);
            }
            InputEvent::Change => {
                this.search_debounce = Some(cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(SEARCH_DELAY_MS))
                        .await;
                    let _updated = weak.update(cx, |this, cx| {
                        this.search_debounce = None;
                        this.load_list(cx);
                    });
                }));
            }
            _ => {}
        });

        let sub_head = cx.subscribe_in(
            &head_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(head)) = ev {
                    this.select_head_branch(head.to_string(), window, cx);
                }
            },
        );
        let sub_base = cx.subscribe(
            &base_select,
            |this, _, ev: &SelectEvent<SearchableVec<String>>, cx| {
                if let SelectEvent::Confirm(Some(base)) = ev {
                    this.select_base_branch(base.to_string(), cx);
                }
            },
        );

        let mut subs = vec![sub, sub_head, sub_base];
        if let Some(cache) = GithubImageCache::try_entity(cx) {
            subs.push(cx.observe(&cache, |this, _, cx| {
                if this.active {
                    cx.notify();
                }
            }));
        }
        if let Some(gh_cache) = GithubProjectCache::try_entity(cx) {
            subs.push(cx.observe(&gh_cache, |this, cache, cx| {
                let Some(pid) = this.project_id else {
                    return;
                };
                if cache.read(cx).last_updated_project() == Some(pid) {
                    this.hydrate_from_cache(pid, cx);
                    cx.notify();
                }
            }));
        }

        let focus_handle = cx.focus_handle();
        subs.push(cx.on_blur(&focus_handle, window, |this, _, cx| {
            if this.mode == PrMode::List && this.highlighted_pr.take().is_some() {
                cx.notify();
            }
        }));

        let poll_task = cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(AUTO_REFRESH_SECS))
                    .await;
                let _updated = weak.update(cx, |this, cx| {
                    if this.active && this.project_id.is_some() {
                        this.silent_poll(cx);
                    }
                });
            }
        });

        let fast_poll_task = cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(CHECKS_FAST_POLL_SECS))
                    .await;
                let _updated = weak.update(cx, |this, cx| {
                    if !this.active || this.project_id.is_none() {
                        return;
                    }
                    if this.mode == PrMode::List {
                        this.fast_poll_conflicts(cx);
                        return;
                    }
                    if let (PrMode::Detail(_), Some(d)) = (this.mode, &this.detail)
                        && matches!(d.phase, PullRequestPhase::Open | PullRequestPhase::Draft)
                    {
                        let pending_checks =
                            d.checks.iter().any(|c| c.state == CheckState::Pending);
                        if pending_checks {
                            this.silent_poll(cx);
                        } else if d.merge_state == MergeState::Unknown
                            && this.unknown_merge_polls < UNKNOWN_MERGE_STATE_MAX_POLLS
                        {
                            this.unknown_merge_polls += 1;
                            this.silent_poll(cx);
                        }
                    }
                });
            }
        });

        Self {
            terminal_id: None,
            project_id: None,
            focus_handle,
            detail_tabs_focus: cx.focus_handle().tab_stop(true),
            active: false,
            mode: PrMode::List,
            open_pr: HashMap::new(),
            inputs_for: None,
            unsent: HashMap::new(),
            parked_create: HashMap::new(),
            release_input_focus: false,
            state: None,
            prs: Vec::new(),
            highlighted_pr: None,
            pr_list_state: ListState::new(0, ListAlignment::Top, px(240.0)),
            pr_list_generation: 0,
            pr_list_synced_generation: 0,
            mine_filter: false,
            search_input,
            loading: false,
            list_refresh_pulse_gen: 0,
            awaiting_prefetch: false,
            list_request_id: 0,
            _list_fetch_task: None,
            error: None,
            outcome: None,
            _outcome_task: None,
            recently_merged: Vec::new(),
            detail: None,
            detail_cache: None,
            detail_slots: Vec::new(),
            markdown_views: Rc::new(RefCell::new(MarkdownViewCache::new())),
            back_swipe: Rc::new(RefCell::new(
                crate::shared::back_swipe::BackSwipeGesture::default(),
            )),
            detail_loading: false,
            detail_refreshing: false,
            detail_refresh_pulse_gen: 0,
            detail_request_id: 0,
            detail_scroll_generation: 0,
            detail_list_state: ListState::new(0, ListAlignment::Top, px(240.0)),
            detail_list_generation: 0,
            _detail_fetch_task: None,
            candidates: None,
            detail_tab: PrDetailTab::Overview,
            detail_tabs_compact: false,
            checks_open: false,
            checks_anim: 0.0,
            checks_anim_gen: 0,
            copied_link: false,
            _copy_reset_task: None,
            copied_branch: None,
            _branch_copy_reset_task: None,
            selected_merge_method: None,
            delete_branch_on_merge: false,
            auto_merge: false,
            manual_merge_chosen: false,
            merge_menu_open: false,
            merge_in_flight: None,
            comment_input,
            comment_preview: false,
            editing_comment: None,
            edit_comment_input,
            edit_comment_preview: false,
            collapsed_comments: HashSet::new(),
            label_filter_input,
            reviewer_filter_input,
            assignee_filter_input,
            search_debounce: None,
            submitting: false,
            draft: None,
            base_branches: Vec::new(),
            create_head: String::new(),
            create_base: String::new(),
            head_select,
            base_select,
            create_draft_flag: false,
            commits_beyond: None,
            create_title_input,
            create_body_input,
            create_body_preview: false,
            on_open_issue: None,
            unknown_merge_polls: 0,
            conflicts_recompute_since: None,
            conflicts_before: HashMap::new(),
            conflicts_gave_up: HashSet::new(),
            list_key: None,
            list_poll_in_flight: false,
            _poll_task: Some(poll_task),
            _fast_poll_task: Some(fast_poll_task),
            _subscriptions: subs,
        }
    }

    pub fn set_on_open_issue(&mut self, cb: OpenIssueCallback) {
        self.on_open_issue = Some(cb);
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn checks_open(&self) -> bool {
        self.checks_open
    }

    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.active == active {
            return;
        }
        self.active = active;
        if active && let Some(pid) = self.project_id {
            let needs_poll = match self.mode {
                PrMode::List => GithubProjectCache::try_entity(cx)
                    .is_none_or(|c| !c.read(cx).is_prefetching(pid)),
                PrMode::Detail(_) => true,
                PrMode::Create => false,
            };
            if needs_poll {
                self.silent_poll(cx);
            }
        }
    }

    /// Triggers a background refresh if this surface is currently active and bound to a project.
    pub fn poll_if_active(&mut self, cx: &mut Context<Self>) {
        if self.active && self.project_id.is_some() {
            self.silent_poll(cx);
        }
    }

    /// Invalidates cached PR lists after an external `gh pr` mutation (e.g. from a terminal)
    /// and refreshes immediately if this surface is active on the matching project.
    pub fn on_external_pr_mutation(&mut self, project_id: Option<u32>, cx: &mut Context<Self>) {
        let target_pid = project_id.or(self.project_id);
        if let Some(pid) = target_pid
            && let Some(cache) = GithubProjectCache::try_entity(cx)
        {
            cache.update(cx, |c, _| c.invalidate_prs_lists(pid));
        }
        if self.active && (project_id.is_none() || project_id == self.project_id) {
            self.silent_poll(cx);
        }
    }

    fn navigate_back_from_gesture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.mode {
            PrMode::List => {}
            PrMode::Detail(_) => {
                self.reset_to_list(cx);
                self.focus_handle.focus(window, cx);
                self.scroll_highlighted_into_view();
            }
            PrMode::Create => {
                if self.submitting {
                    return;
                }
                self.mode = PrMode::List;
                self.focus_handle.focus(window, cx);
                self.scroll_highlighted_into_view();
                cx.notify();
            }
        }
    }

    pub fn reset_to_list(&mut self, cx: &mut Context<Self>) {
        if let Some(pid) = self.project_id {
            self.open_pr.remove(&(self.terminal_id, pid));
        }
        if !matches!(self.mode, PrMode::List) {
            self.mode = PrMode::List;
            self.clear_detail();
            self.detail_loading = false;
            self.detail_refreshing = false;
            self.detail_refresh_pulse_gen = 0;
            self.detail_request_id = self.detail_request_id.wrapping_add(1);
            self._detail_fetch_task = None;
            self.editing_comment = None;
            self.load_list(cx);
            cx.notify();
        }
    }

    /// The number of the open pull request; `None` on the list and the new pull request form.
    pub fn open_number(&self) -> Option<u32> {
        match self.mode {
            PrMode::Detail(number) => Some(number),
            PrMode::List | PrMode::Create => None,
        }
    }

    /// Opens a pull request its Terminal showed, without moving focus: at once when the surface
    /// is on that Terminal, else the next time it is.
    pub fn show_pull_request(
        &mut self,
        terminal_id: u32,
        project_id: u32,
        number: u32,
        cx: &mut Context<Self>,
    ) {
        if self.terminal_id == Some(terminal_id) && self.project_id == Some(project_id) {
            self.park_create(cx);
            self.release_input_focus = true;
            self.open_detail(number, cx);
        } else {
            self.open_pr.insert((Some(terminal_id), project_id), number);
        }
    }

    pub fn set_project(&mut self, project_id: Option<u32>, cx: &mut Context<Self>) {
        self.set_context(self.terminal_id, project_id, cx);
    }

    /// Shows what `terminal_id`'s dock had open in `project_id`.
    pub fn set_context(
        &mut self,
        terminal_id: Option<u32>,
        project_id: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        if self.terminal_id == terminal_id && self.project_id == project_id {
            return;
        }
        if let Some(prev_pid) = self.project_id {
            let key = (self.terminal_id, prev_pid);
            match self.mode {
                PrMode::Detail(number) => {
                    self.open_pr.insert(key, number);
                }
                PrMode::List => {
                    self.open_pr.remove(&key);
                }
                PrMode::Create => {
                    self.open_pr.remove(&key);
                    self.park_create(cx);
                }
            }
        }
        self.terminal_id = terminal_id;
        if self.project_id == project_id {
            // Same repository: the list stays, only what is open changes.
            let number = project_id.and_then(|pid| self.open_pr.get(&(terminal_id, pid)).copied());
            match number {
                Some(number) => self.fetch_detail(number, cx),
                None => self.leave_to_list(cx),
            }
            return;
        }
        self.project_id = project_id;
        self.mode = PrMode::List;
        self.state = None;
        self.prs.clear();
        self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
        self.clear_detail();
        self.detail_loading = false;
        self.detail_refreshing = false;
        self.detail_refresh_pulse_gen = 0;
        self.list_refresh_pulse_gen = 0;
        self.detail_request_id = self.detail_request_id.wrapping_add(1);
        self.detail_scroll_generation = self.detail_scroll_generation.wrapping_add(1);
        self._detail_fetch_task = None;
        self.list_request_id = self.list_request_id.wrapping_add(1);
        self._list_fetch_task = None;
        self.awaiting_prefetch = false;
        self.candidates = None;
        self.draft = None;
        self.outcome = None;
        self._outcome_task = None;
        self.recently_merged.clear();
        self.merge_in_flight = None;
        self.error = None;
        if let Some(pid) = project_id {
            let (has_data, is_fresh, prefetching) = self.hydrate_from_cache(pid, cx);
            if let Some(number) = self.open_pr.get(&(terminal_id, pid)).copied() {
                self.loading = false;
                self.awaiting_prefetch = false;
                self.fetch_detail(number, cx);
            } else if has_data {
                self.loading = false;
                cx.notify();
                if !is_fresh && !prefetching {
                    self.silent_poll(cx);
                }
            } else if prefetching {
                self.loading = true;
                self.awaiting_prefetch = true;
                cx.notify();
            } else {
                self.refresh(cx);
            }
        } else {
            self.loading = false;
            cx.notify();
        }
    }

    fn leave_to_list(&mut self, cx: &mut Context<Self>) {
        if matches!(self.mode, PrMode::List) {
            return;
        }
        self.mode = PrMode::List;
        self.clear_detail();
        self.detail_loading = false;
        self.detail_refreshing = false;
        self.detail_refresh_pulse_gen = 0;
        self.detail_request_id = self.detail_request_id.wrapping_add(1);
        self._detail_fetch_task = None;
        self.error = None;
        self.load_list(cx);
        cx.notify();
    }

    fn silent_poll(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        match self.mode {
            PrMode::List => {
                if self.list_poll_in_flight {
                    return;
                }
                self.list_poll_in_flight = true;
                let mine = self.mine_filter;
                let search = self.search_input.read(cx).value().trim().to_string();
                let key = (mine, search.clone());
                let list_key = (Some(pid), mine, search.clone());
                run_core(
                    cx,
                    move |core| core.list_pull_requests(pid, mine, &search),
                    move |this, result, cx| {
                        this.list_poll_in_flight = false;
                        if let Ok(mut list) = result {
                            list.retain(|pr| !this.is_recently_merged(pr.number));
                            if let Some(cache) = GithubProjectCache::try_entity(cx) {
                                cache.update(cx, |c, _| {
                                    c.put_prs_list(pid, key, list.clone());
                                });
                            }
                            if this.project_id == Some(pid) && this.mode == PrMode::List {
                                this.replace_list(list, list_key, cx);
                                cx.notify();
                            }
                        }
                    },
                )
                .detach();
            }
            PrMode::Detail(number) => {
                run_core(
                    cx,
                    move |core| core.poll_pull_request_detail(pid, number),
                    move |this, result, cx| {
                        if let Ok(detail) = result {
                            if let Some(cache) = GithubProjectCache::try_entity(cx) {
                                cache.update(cx, |c, _| {
                                    c.put_pr_detail(pid, number, detail.clone());
                                });
                            }
                            if this.project_id == Some(pid) && this.mode == PrMode::Detail(number) {
                                this.set_detail(detail);
                                this.detail_loading = false;
                                cx.notify();
                            }
                        }
                    },
                )
                .detach();
            }
            PrMode::Create => {}
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.loading = true;
        self.awaiting_prefetch = false;
        self.error = None;
        self.list_request_id = self.list_request_id.wrapping_add(1);
        let req_id = self.list_request_id;
        cx.notify();

        self._list_fetch_task = Some(run_core(
            cx,
            move |core| core.issues_state(pid),
            move |this, result, cx| {
                if req_id != this.list_request_id || this.project_id != Some(pid) {
                    return;
                }
                match result {
                    Ok(st) => {
                        let ready = st.availability == GithubAvailability::Ready;
                        if let Some(cache) = GithubProjectCache::try_entity(cx) {
                            cache.update(cx, |c, _| c.put_state(pid, st.clone()));
                        }
                        this.state = Some(st);
                        if ready {
                            this.load_list(cx);
                        } else {
                            this.loading = false;
                        }
                    }
                    Err(err) => {
                        this.loading = false;
                        this.error = Some(err.to_string());
                    }
                }
                cx.notify();
            },
        ));
    }

    fn handle_input_escape(
        &mut self,
        _: &gpui_kit::component::input::Escape,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.mode {
            PrMode::List => {
                if self
                    .search_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                {
                    if !self.search_input.read(cx).value().is_empty() {
                        self.search_input
                            .update(cx, |s, cx| s.set_value("", window, cx));
                        self.load_list(cx);
                    } else {
                        self.focus_handle.focus(window, cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }
            PrMode::Create => {
                self.mode = PrMode::List;
                self.focus_handle.focus(window, cx);
                self.scroll_highlighted_into_view();
                cx.stop_propagation();
                cx.notify();
            }
            PrMode::Detail(_) => {
                let in_comment = self
                    .comment_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window);
                let in_edit = self
                    .editing_comment
                    .as_ref()
                    .is_some_and(|(_, input)| input.read(cx).focus_handle(cx).is_focused(window));
                if in_edit {
                    self.editing_comment = None;
                    self.focus_handle.focus(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                } else if in_comment {
                    self.focus_handle.focus(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                } else {
                    self.reset_to_list(cx);
                    self.focus_handle.focus(window, cx);
                    self.scroll_highlighted_into_view();
                    cx.stop_propagation();
                }
            }
        }
    }
}
