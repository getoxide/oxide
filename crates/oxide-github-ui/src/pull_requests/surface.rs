//! Retained [`PullRequestsSurface`] entity for browsing, creating, reviewing, and merging PRs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::popover::Popover;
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
    Anchor, Animation, AnimationExt as _, AnyElement, App, AppContext as _, Bounds, ClipboardItem,
    Context, Entity, FocusHandle, Focusable as _, Hsla, InteractiveElement as _, IntoElement,
    KeyDownEvent, ListAlignment, ListOffset, ListState, MouseButton, ParentElement as _, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, Window, bounce, canvas, div, ease_in_out, fill, list, px, size,
};
use oxide_core::{
    CheckState, GithubAvailability, MergeMethod, MergeState, PullRequest, PullRequestCandidates,
    PullRequestDetail, PullRequestEdit, PullRequestFilter, PullRequestLabel, PullRequestPhase,
    PullRequestReviewer, ReactionContent, ReviewState,
};

use super::card_status;
use super::logic::{
    FILTERS, MergeBox, MergeRowKind, RowState, Tone, Verdict, count_deciding_checks, filter_help,
    filter_label, format_create_pr_error, keeps_created, merge_action_label, merge_method_help,
    merge_method_label,
};
use crate::github_cache::{GithubProjectCache, PrListKey};
use crate::widgets::avatar::render_avatar_for_target;
use crate::widgets::create_form::{
    CreateFooterProps, CreateHeaderProps, CreateNavProps, FieldProps, SurfaceFocus,
    confirm_text_loss, fill as fill_input, keep_on_one_line, known_repository, new_title_state,
    render_card, render_create_fields, render_create_footer, render_create_header,
    render_create_nav, render_field,
};
use crate::widgets::detail_tabs::{DetailTab, DetailTabsProps, render_detail_tabs};
use crate::widgets::github_link_drag::GithubLinkDragExt as _;
use crate::widgets::markdown_editor::{MarkdownEditorProps, render_markdown_editor};
use crate::widgets::people::{PeopleCardProps, render_people_card};
use crate::widgets::reactions::render_reaction_bar;
use crate::widgets::search_field::render_search_field_with_id;
use crate::widgets::split_button::{SplitButtonProps, render_split_button, render_split_menu_item};
use crate::widgets::state_badge::{self, CARD_ROW_HEIGHT};
use crate::widgets::timeline::{
    TimelineCallbacks, TimelineItemProps, github_markdown_link_handler, render_timeline_item,
    render_timeline_truncated_row,
};
use oxide_ui::assets::LucideIcon;
use oxide_ui::bridge::{CoreGlobal, run_core};
use oxide_ui::drag::DraggedGithubLink;
use oxide_ui::links::open_external_link;
use oxide_ui::preferences;
use oxide_ui::theme::{FontRole, OxideTheme};
use oxide_ui::widgets::images::GithubImageCache;
use oxide_ui::widgets::loading::{
    ButtonLoadingExt as _, GithubListSkeletonKind, MaterialSpinner, render_bars_skeleton,
    render_compact_spinner, render_github_list_skeleton, render_pr_detail_skeleton,
};
use oxide_ui::widgets::markdown::{
    MarkdownBlock, MarkdownContext, MarkdownViewCache, format_opened_ago, format_relative_iso,
    github_repo_slug_from_url, render_markdown_block,
};

mod compose;
mod compose_view;
mod detail;
mod detail_view;
mod list;
mod list_view;
mod merge;
mod merge_view;
mod render;
#[cfg(test)]
mod tests;

use super::model::{
    Blocked, ConflictsTick, ContextSwitch, CreateForm, FormKey, ListKey, LoadedBranches,
    MergeActionInFlight, NotSent, PendingPrAction, PrDetailCache, PrDetailSlot, PrDetailTab,
    PrListEntry, PrMode, PullRequestsModel, Suggestion, UnsentText,
};
use compose::{CreateInputs, ParkedCreate};

pub(super) use render::tone_color;
use render::{apply_refresh_opacity, render_state_badge};

const SEARCH_DELAY_MS: u64 = 350;

const AUTO_REFRESH_SECS: u64 = 15;

const CHECKS_FAST_POLL_SECS: u64 = 6;

type OpenIssueCallback = Arc<dyn Fn(u32, &mut App) + Send + Sync>;

/// Right-dock GitHub Pull Requests surface.
pub struct PullRequestsSurface {
    model: PullRequestsModel,
    focus_handle: FocusHandle,
    detail_tabs_focus: FocusHandle,
    active: bool,
    /// Set when the dock changes pull request on its own, so typing does not land on the new one.
    release_input_focus: bool,
    pr_list_state: ListState,
    pr_list_synced_generation: u64,
    search_input: Entity<InputState>,
    _list_fetch_task: Option<Task<()>>,
    _outcome_task: Option<Task<()>>,

    detail_slots: Vec<PrDetailSlot>,
    markdown_views: Rc<RefCell<MarkdownViewCache>>,
    back_swipe: Rc<RefCell<crate::widgets::back_swipe::BackSwipeGesture>>,
    detail_list_state: ListState,
    detail_list_generation: u64,
    _detail_fetch_task: Option<Task<()>>,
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

    merge_menu_open: bool,
    comment_input: Entity<TextareaState>,
    comment_preview: bool,
    edit_body_input: Entity<TextareaState>,
    edit_body_preview: bool,
    editing_comment: Option<(String, Entity<TextareaState>)>,
    edit_comment_input: Entity<TextareaState>,
    edit_comment_preview: bool,
    label_filter_input: Entity<InputState>,
    reviewer_filter_input: Entity<InputState>,
    assignee_filter_input: Entity<InputState>,
    search_debounce: Option<Task<()>>,

    /// The inputs of the new pull request form, while it is open.
    create: Option<CreateInputs>,
    create_scroll: ScrollHandle,
    create_menu_open: bool,
    /// The forms left before sending them, per Terminal and repository.
    parked_create: HashMap<FormKey, ParkedCreate>,
    pending_surface_focus: Option<SurfaceFocus>,

    on_open_issue: Option<OpenIssueCallback>,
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
        let edit_body_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 16)
                .placeholder("Add a description…")
        });
        let edit_comment_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("Edit comment…")
        });
        let label_filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let reviewer_filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let assignee_filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));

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

        let mut subs = vec![sub];
        if let Some(cache) = GithubImageCache::try_entity(cx) {
            subs.push(cx.observe(&cache, |this, _, cx| {
                if this.active {
                    cx.notify();
                }
            }));
        }
        if let Some(gh_cache) = GithubProjectCache::try_entity(cx) {
            subs.push(cx.observe(&gh_cache, |this, cache, cx| {
                let Some(target) = this.model.target.clone() else {
                    return;
                };
                if cache.read(cx).last_updated_target() == Some(&target) {
                    let awaited = this.model.awaiting_prefetch;
                    let (has_data, _, prefetching) = this.hydrate_from_cache(&target, cx);
                    if awaited && !has_data && !prefetching {
                        // The prefetch failed and kept no reason: load here, which shows one.
                        this.refresh(cx);
                    }
                    cx.notify();
                }
            }));
        }

        let focus_handle = cx.focus_handle();
        subs.push(cx.on_blur(&focus_handle, window, |this, _, cx| {
            if this.model.mode == PrMode::List && this.model.highlighted_pr.take().is_some() {
                cx.notify();
            }
        }));

        let poll_task = cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(AUTO_REFRESH_SECS))
                    .await;
                let _updated = weak.update(cx, |this, cx| {
                    if this.active && this.model.target.is_some() {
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
                    if !this.active || this.model.target.is_none() {
                        return;
                    }
                    if this.model.mode == PrMode::List {
                        this.fast_poll_conflicts(cx);
                        return;
                    }
                    if this.model.checks_poll_due() {
                        this.silent_poll(cx);
                    }
                });
            }
        });

        Self {
            model: PullRequestsModel::default(),
            focus_handle,
            detail_tabs_focus: cx.focus_handle().tab_stop(true),
            active: false,
            release_input_focus: false,
            pr_list_state: ListState::new(0, ListAlignment::Top, px(240.0)),
            pr_list_synced_generation: 0,
            search_input,
            _list_fetch_task: None,
            _outcome_task: None,
            detail_slots: Vec::new(),
            markdown_views: Rc::new(RefCell::new(MarkdownViewCache::new())),
            back_swipe: Rc::new(RefCell::new(
                crate::widgets::back_swipe::BackSwipeGesture::default(),
            )),
            detail_list_state: ListState::new(0, ListAlignment::Top, px(240.0)),
            detail_list_generation: 0,
            _detail_fetch_task: None,
            detail_tabs_compact: false,
            checks_open: false,
            checks_anim: 0.0,
            checks_anim_gen: 0,
            copied_link: false,
            _copy_reset_task: None,
            copied_branch: None,
            _branch_copy_reset_task: None,
            merge_menu_open: false,
            comment_input,
            comment_preview: false,
            edit_body_input,
            edit_body_preview: false,
            editing_comment: None,
            edit_comment_input,
            edit_comment_preview: false,
            label_filter_input,
            reviewer_filter_input,
            assignee_filter_input,
            search_debounce: None,
            create: None,
            create_scroll: ScrollHandle::new(),
            create_menu_open: false,
            parked_create: HashMap::new(),
            pending_surface_focus: None,
            on_open_issue: None,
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
        if active && let Some(target) = self.model.target.clone() {
            let needs_poll = match self.model.mode {
                PrMode::List => GithubProjectCache::try_entity(cx)
                    .is_none_or(|c| !c.read(cx).is_prefetching_target(&target)),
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
        if self.active && self.model.target.is_some() {
            self.silent_poll(cx);
        }
    }

    /// Invalidates cached PR lists after an external `gh pr` mutation (e.g. from a terminal)
    /// and refreshes immediately if this surface is active on the matching project.
    pub fn on_external_pr_mutation(&mut self, project_id: Option<u32>, cx: &mut Context<Self>) {
        let req_target = project_id.map(oxide_core::GithubTarget::Project);
        let target_ref = req_target.as_ref().or(self.model.target.as_ref());
        if let Some(target) = target_ref
            && let Some(cache) = GithubProjectCache::try_entity(cx)
        {
            cache.update(cx, |c, _| c.invalidate_prs_lists_for_target(target));
        }
        if self.active && (req_target.is_none() || req_target == self.model.target) {
            self.silent_poll(cx);
        }
    }

    fn navigate_back_from_gesture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.model.mode {
            PrMode::List => {}
            PrMode::Detail(_) => {
                self.reset_to_list(cx);
                self.focus_handle.focus(window, cx);
                self.scroll_highlighted_into_view();
            }
            PrMode::Create => self.leave_create(window, cx),
        }
    }

    /// Shows the list; a form being filled in is there when it opens again. Nothing happens while
    /// it is being sent.
    pub fn reset_to_list(&mut self, cx: &mut Context<Self>) {
        if self.is_sending_create() {
            return;
        }
        self.park_create(cx);
        self.model.forget_open();
        if !matches!(self.model.mode, PrMode::List) {
            self.model.close_detail();
            self.reset_detail_rows();
            self._detail_fetch_task = None;
            self.editing_comment = None;
            self.load_list(cx);
            cx.notify();
        }
    }

    /// The number of the open pull request; `None` on the list and the new pull request form.
    pub fn open_number(&self) -> Option<u32> {
        self.model.open_number()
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
        if self.model.show_pull_request(
            terminal_id,
            oxide_core::GithubTarget::Project(project_id),
            number,
        ) {
            // A form being sent stays, and opens what it creates.
            if self.is_sending_create() {
                return;
            }
            self.release_input_focus = true;
            self.open_detail(number, cx);
        }
    }

    pub fn set_project(&mut self, project_id: Option<u32>, cx: &mut Context<Self>) {
        self.set_context(self.model.terminal_id, project_id, cx);
    }

    /// Shows what `terminal_id`'s dock had open in `project_id`.
    pub fn set_context(
        &mut self,
        terminal_id: Option<u32>,
        project_id: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        let context = match project_id {
            Some(pid) => crate::GithubContext::Project(pid),
            None => crate::GithubContext::None,
        };
        self.set_github_context(terminal_id, &context, cx);
    }

    /// Shows what `terminal_id`'s dock had open in `context` (local Project, remote GitHub
    /// repository, or unlinked remote folder).
    pub fn set_github_context(
        &mut self,
        terminal_id: Option<u32>,
        context: &crate::GithubContext,
        cx: &mut Context<Self>,
    ) {
        let next_target = context.target();
        if self.model.terminal_id != terminal_id
            || self.model.target != next_target
            || self.model.remote_unlinked != context.is_remote_unlinked()
        {
            self.park_create(cx);
        }
        let number = match self.model.switch_github_context(terminal_id, context) {
            ContextSwitch::Unchanged => return,
            ContextSwitch::SameProject(number) => {
                match number {
                    Some(number) => self.fetch_detail(number, cx),
                    None => self.leave_to_list(cx),
                }
                return;
            }
            ContextSwitch::NewProject(number) => number,
        };
        self.reset_detail_rows();
        self._detail_fetch_task = None;
        self._list_fetch_task = None;
        self._outcome_task = None;
        if let Some(target) = next_target {
            let (has_data, is_fresh, prefetching) = self.hydrate_from_cache(&target, cx);
            if let Some(number) = number {
                self.model.loading = false;
                self.model.awaiting_prefetch = false;
                self.fetch_detail(number, cx);
            } else if has_data {
                self.model.loading = false;
                cx.notify();
                if !is_fresh && !prefetching {
                    self.silent_poll(cx);
                }
            } else if prefetching {
                self.model.loading = true;
                self.model.awaiting_prefetch = true;
                cx.notify();
            } else {
                self.refresh(cx);
            }
        } else {
            self.model.loading = false;
            cx.notify();
        }
    }

    fn leave_to_list(&mut self, cx: &mut Context<Self>) {
        if matches!(self.model.mode, PrMode::List) {
            return;
        }
        self.model.close_detail();
        self.reset_detail_rows();
        self._detail_fetch_task = None;
        self.model.error = None;
        self.load_list(cx);
        cx.notify();
    }

    /// Shows a list a poll brought back, unless the dock moved on to something else meanwhile.
    fn show_polled_list(&mut self, list: Vec<PullRequest>, key: ListKey, cx: &mut Context<Self>) {
        let current = (self.model.target.clone(), self.list_cache_key(cx));
        let moved_on = current != (key.0.clone(), (key.1, key.2.clone()));
        if !moved_on && self.model.mode == PrMode::List {
            let now = cx.background_executor().now();
            self.model.replace_list(list, key, now);
            cx.notify();
        }
    }

    fn silent_poll(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.model.target.clone() else {
            return;
        };
        match self.model.mode {
            PrMode::List => {
                if self.model.list_poll_in_flight {
                    return;
                }
                self.model.list_poll_in_flight = true;
                let filter = self.model.filter;
                let search = self.search_input.read(cx).value().trim().to_string();
                let key = (filter, search.clone());
                let list_key = (Some(target.clone()), filter, search.clone());
                let target_bg = target.clone();
                run_core(
                    cx,
                    move |core| core.list_pull_requests_for_target(&target_bg, filter, &search),
                    move |this, result, cx| {
                        this.model.list_poll_in_flight = false;
                        if let Ok(mut list) = result {
                            list.retain(|pr| !this.model.is_recently_merged(pr.number));
                            if let Some(cache) = GithubProjectCache::try_entity(cx) {
                                cache.update(cx, |c, _| {
                                    c.put_prs_list_for_target(target.clone(), key, list.clone());
                                });
                            }
                            this.show_polled_list(list, list_key, cx);
                        }
                    },
                )
                .detach();
            }
            PrMode::Detail(number) => {
                let target_bg = target.clone();
                run_core(
                    cx,
                    move |core| core.poll_pull_request_detail_for_target(&target_bg, number),
                    move |this, result, cx| {
                        if let Ok(detail) = result {
                            if let Some(cache) = GithubProjectCache::try_entity(cx) {
                                cache.update(cx, |c, _| {
                                    c.put_pr_detail_for_target(
                                        target.clone(),
                                        number,
                                        detail.clone(),
                                    );
                                });
                            }
                            if this.model.target.as_ref() == Some(&target)
                                && this.model.mode == PrMode::Detail(number)
                            {
                                this.set_detail(detail);
                                this.model.detail_loading = false;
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
        let Some(target) = self.model.target.clone() else {
            return;
        };
        self.model.loading = true;
        self.model.awaiting_prefetch = false;
        self.model.error = None;
        self.model.list_request_id = self.model.list_request_id.wrapping_add(1);
        let req_id = self.model.list_request_id;
        cx.notify();

        let target_bg = target.clone();
        self._list_fetch_task = Some(run_core(
            cx,
            move |core| core.issues_state_for_target(&target_bg),
            move |this, result, cx| {
                if req_id != this.model.list_request_id
                    || this.model.target.as_ref() != Some(&target)
                {
                    return;
                }
                match result {
                    Ok(st) => {
                        let ready = st.availability == GithubAvailability::Ready;
                        if let Some(cache) = GithubProjectCache::try_entity(cx) {
                            cache.update(cx, |c, _| {
                                c.put_state_for_target(target.clone(), st.clone())
                            });
                        }
                        this.model.state = Some(st);
                        if ready {
                            this.load_list(cx);
                        } else {
                            this.model.loading = false;
                        }
                    }
                    Err(err) => {
                        this.model.loading = false;
                        this.model.error = Some(err.to_string());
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
        match self.model.mode {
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
            // An open menu closes on its own Escape; only a field of the form leaves it here.
            PrMode::Create => {
                if self.is_create_text_focused(window, cx) {
                    self.leave_create(window, cx);
                } else {
                    cx.propagate();
                }
            }
            PrMode::Detail(_) => {
                let in_comment = self
                    .comment_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window);
                let in_body_edit = self.model.editing_body
                    && self
                        .edit_body_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window);
                let in_edit = self
                    .editing_comment
                    .as_ref()
                    .is_some_and(|(_, input)| input.read(cx).focus_handle(cx).is_focused(window));
                if in_body_edit {
                    self.model.editing_body = false;
                    self.sync_detail_slots();
                    self.focus_handle.focus(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                } else if in_edit {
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
