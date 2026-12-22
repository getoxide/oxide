//! Retained [`IssuesSurface`] entity for browsing, creating, and updating GitHub issues.

mod actions;
mod compose;
mod compose_view;
mod detail;
mod detail_view;
mod list;
mod list_view;
mod look;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, Size, StyledExt as _, v_flex};
use gpui_kit::{
    AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _,
    IntoElement, ListAlignment, ListState, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Task, TestSupportExt as _, Window, div, px,
};
use oxide_core::{
    GithubAvailability, IssueCloseReason, IssueStatus, LinkedIssue, PullRequestLabel,
};

use self::look::IssuePhase;

use crate::github_cache::GithubProjectCache;
use crate::issues::model::compose::Compose;
use crate::issues::model::{ContextSwitch, IssuesMode, IssuesModel};
use oxide_ui::assets::LucideIcon;
use oxide_ui::bridge::run_core;
use oxide_ui::theme::{FontRole, OxideTheme};
use oxide_ui::widgets::images::GithubImageCache;
use oxide_ui::widgets::loading::ButtonLoadingExt as _;
use oxide_ui::widgets::markdown::MarkdownViewCache;

const SEARCH_DELAY_MS: u64 = 350;
const AUTO_REFRESH_SECS: u64 = 60;

struct IssueHeaderProps<'a> {
    pid: Option<&'a oxide_core::GithubTarget>,
    number: u32,
    phase: IssuePhase,
    title: &'a str,
    author: &'a str,
    created_at: &'a str,
    blocked_by_count: u32,
    parent: Option<LinkedIssue>,
    labels: &'a [PullRequestLabel],
    /// The title can be edited once the detail has arrived.
    editable: bool,
    status: Option<&'a IssueStatus>,
    /// The statuses the badge offers; empty when the user cannot change it.
    statuses: &'a [IssueStatus],
}

/// Right-dock GitHub Issues surface.
type OpenPrCallback = Arc<dyn Fn(u32, &mut gpui_kit::App) + Send + Sync>;

/// A new issue form the user was moved away from before sending it.
struct ParkedCreate {
    title: String,
    body: String,
    compose: Compose,
    inputs: HashMap<String, Entity<InputState>>,
    textareas: HashMap<String, Entity<TextareaState>>,
    subscriptions: Vec<Subscription>,
}

pub struct IssuesSurface {
    model: IssuesModel,
    focus_handle: FocusHandle,
    list_focus_handle: FocusHandle,
    detail_tabs_focus: FocusHandle,
    active: bool,
    parked_create: HashMap<(Option<u32>, oxide_core::GithubTarget), ParkedCreate>,
    issues_list_state: ListState,
    issues_list_synced_generation: u64,
    pending_create_focus: bool,
    pending_surface_focus: bool,
    search_input: Entity<InputState>,
    _list_fetch_task: Option<Task<()>>,

    markdown_views: Rc<RefCell<MarkdownViewCache>>,
    back_swipe: Rc<RefCell<crate::widgets::back_swipe::BackSwipeGesture>>,
    detail_list_state: ListState,
    _detail_fetch_task: Option<Task<()>>,
    status_menu_open: bool,
    /// The status menu is asking which issue this one duplicates.
    duplicate_prompt_open: bool,
    /// The last Enter in the duplicate prompt did not name another issue.
    duplicate_invalid: bool,
    status_menu_focus: FocusHandle,
    duplicate_input: Entity<InputState>,
    /// The tab strip is too narrow for the icons, as measured on the last frame.
    detail_tabs_compact: bool,
    copied_link: bool,
    _copy_reset_task: Option<Task<()>>,

    edit_title_input: Entity<InputState>,
    edit_body_input: Entity<TextareaState>,
    edit_body_preview: bool,

    comment_input: Entity<TextareaState>,
    comment_preview: bool,
    edit_comment_input: Entity<TextareaState>,
    edit_comment_preview: bool,

    label_filter_input: Entity<InputState>,
    assignee_filter_input: Entity<InputState>,
    close_reason: IssueCloseReason,
    search_debounce: Option<Task<()>>,

    create_title_input: Entity<InputState>,
    create_body_input: Entity<TextareaState>,
    create_body_preview: bool,
    form_inputs: HashMap<String, Entity<InputState>>,
    form_textareas: HashMap<String, Entity<TextareaState>>,
    form_subscriptions: Vec<Subscription>,

    on_open_pr: Option<OpenPrCallback>,
    _poll_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl IssuesSurface {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Search issues…"));
        let edit_title_input = cx.new(|cx| InputState::new(window, cx).placeholder("Issue title"));
        let edit_body_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 14)
                .placeholder("Issue description…")
        });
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
        let create_title_input = cx.new(|cx| InputState::new(window, cx).placeholder("Title"));
        let create_body_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(6, 16)
                .placeholder("Add a description, Markdown is supported")
        });
        let duplicate_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Duplicate of #, then Enter"));
        let label_filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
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
                    let awaited = this.model.list.awaiting_prefetch;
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
        let list_focus_handle = cx.focus_handle().tab_stop(true);
        for fh in [&focus_handle, &list_focus_handle] {
            subs.push(cx.on_blur(fh, window, |this, window, cx| {
                if this.model.mode == IssuesMode::List
                    && !this.focus_handle.is_focused(window)
                    && !this.list_focus_handle.is_focused(window)
                    && this.model.list.clear_highlight()
                {
                    cx.notify();
                }
            }));
        }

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

        Self {
            model: IssuesModel::default(),
            focus_handle,
            list_focus_handle,
            detail_tabs_focus: cx.focus_handle().tab_stop(true),
            active: false,
            parked_create: HashMap::new(),
            issues_list_state: ListState::new(0, ListAlignment::Top, px(84.0)),
            issues_list_synced_generation: 0,
            pending_create_focus: false,
            pending_surface_focus: false,
            search_input,
            _list_fetch_task: None,
            markdown_views: Rc::new(RefCell::new(MarkdownViewCache::new())),
            back_swipe: Rc::new(RefCell::new(
                crate::widgets::back_swipe::BackSwipeGesture::default(),
            )),
            detail_list_state: ListState::new(0, ListAlignment::Top, px(240.0)),
            _detail_fetch_task: None,
            status_menu_open: false,
            duplicate_prompt_open: false,
            duplicate_invalid: false,
            status_menu_focus: cx.focus_handle(),
            duplicate_input,
            detail_tabs_compact: false,
            copied_link: false,
            _copy_reset_task: None,
            edit_title_input,
            edit_body_input,
            edit_body_preview: false,
            comment_input,
            comment_preview: false,
            edit_comment_input,
            edit_comment_preview: false,
            label_filter_input,
            assignee_filter_input,
            close_reason: IssueCloseReason::Completed,
            search_debounce: None,
            create_title_input,
            create_body_input,
            create_body_preview: false,
            form_inputs: HashMap::new(),
            form_textareas: HashMap::new(),
            form_subscriptions: Vec::new(),
            on_open_pr: None,
            _poll_task: Some(poll_task),
            _subscriptions: subs,
        }
    }

    pub fn set_on_open_pr(&mut self, cb: OpenPrCallback) {
        self.on_open_pr = Some(cb);
    }

    pub fn focus(&self, window: &mut Window, cx: &mut gpui_kit::App) {
        self.focus_handle.focus(window, cx);
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn is_search_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    pub fn search_query(&self, cx: &gpui_kit::App) -> String {
        self.search_input.read(cx).value().to_string()
    }

    pub fn highlighted_issue_number(&self) -> Option<u32> {
        self.model.list.highlighted_number
    }

    pub fn active_detail_number(&self) -> Option<u32> {
        match self.model.mode {
            IssuesMode::Detail(n) => Some(n),
            _ => None,
        }
    }

    pub fn is_create_mode(&self) -> bool {
        self.model.mode == IssuesMode::Create
    }

    pub fn start_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_create(window, cx);
    }

    pub fn is_closed_filter(&self) -> bool {
        self.model.list.closed_filter
    }

    pub fn is_comment_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.comment_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    pub fn is_create_title_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.create_title_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    pub(super) fn is_any_text_input_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
            || self
                .edit_title_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .edit_body_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .comment_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .edit_comment_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .duplicate_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .label_filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .assignee_filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .create_title_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .create_body_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .form_inputs
                .values()
                .any(|i| i.read(cx).focus_handle(cx).is_focused(window))
            || self
                .form_textareas
                .values()
                .any(|t| t.read(cx).focus_handle(cx).is_focused(window))
    }

    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.active == active {
            return;
        }
        self.active = active;
        if active && let Some(target) = self.model.target.clone() {
            let needs_poll = match self.model.mode {
                IssuesMode::List => {
                    let key = self.list_cache_key(cx);
                    GithubProjectCache::try_entity(cx).is_none_or(|c| {
                        let cache = c.read(cx);
                        if cache.is_prefetching_target(&target) {
                            return false;
                        }
                        match cache.get_issues_list_for_target(&target, &key) {
                            Some((_, at)) => !GithubProjectCache::is_fresh(*at),
                            None => true,
                        }
                    })
                }
                IssuesMode::Detail(num) => GithubProjectCache::try_entity(cx).is_none_or(|c| {
                    c.read(cx)
                        .get_issue_detail_for_target(&target, num)
                        .is_none_or(|(_, at)| !GithubProjectCache::is_fresh(*at))
                }),
                IssuesMode::Create => false,
            };
            if needs_poll {
                self.silent_poll(cx);
            }
        }
    }

    pub fn reset_to_list(&mut self, cx: &mut Context<Self>) {
        if self.model.reset_to_list() {
            self.drop_detail_view();
            self.load_list(cx);
            cx.notify();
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
        let next_unlinked = context.is_remote_unlinked();
        let changes = self.model.terminal_id != terminal_id
            || self.model.target != next_target
            || self.model.remote_unlinked != next_unlinked;
        if changes && self.model.target.is_some() {
            match self.model.mode {
                IssuesMode::Detail(_) => self.park_edits(cx),
                IssuesMode::Create => self.park_create(cx),
                IssuesMode::List => {}
            }
        }
        let reopen = match self.model.switch_github_context(terminal_id, context) {
            ContextSwitch::Unchanged => return,
            ContextSwitch::SameProject { reopen } => {
                match reopen {
                    Some(number) => self.fetch_detail(number, cx),
                    None => self.leave_to_list(cx),
                }
                return;
            }
            ContextSwitch::OtherProject { reopen } => reopen,
        };
        self.drop_detail_view();
        self._list_fetch_task = None;
        if let Some(target) = next_target {
            let (has_data, is_fresh, prefetching) = self.hydrate_from_cache(&target, cx);
            if let Some(number) = reopen {
                self.model.list.loading = false;
                self.model.list.awaiting_prefetch = false;
                self.fetch_detail(number, cx);
            } else if has_data {
                self.model.list.loading = false;
                cx.notify();
                if !is_fresh && !prefetching {
                    self.silent_poll(cx);
                }
            } else if prefetching {
                self.model.list.loading = true;
                self.model.list.awaiting_prefetch = true;
                cx.notify();
            } else {
                self.refresh(cx);
            }
        } else {
            self.model.list.loading = false;
            cx.notify();
        }
    }

    pub(super) fn silent_poll(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.model.target.clone() else {
            return;
        };
        match self.model.mode {
            IssuesMode::List => {
                let closed = self.model.list.closed_filter;
                let mine = self.model.list.mine_filter;
                let search = self.search_input.read(cx).value().trim().to_string();
                let key = (closed, mine, search.clone());
                let target_bg = target.clone();
                run_core(
                    cx,
                    move |core| core.list_issues_for_target(&target_bg, closed, mine, &search),
                    move |this, result, cx| {
                        if let Ok(list) = result {
                            if let Some(cache) = GithubProjectCache::try_entity(cx) {
                                cache.update(cx, |c, _| {
                                    c.put_issues_list_for_target(target.clone(), key, list.clone());
                                });
                            }
                            if this.model.target.as_ref() == Some(&target)
                                && this.model.mode == IssuesMode::List
                            {
                                this.model.list.issues = list;
                                cx.notify();
                            }
                        }
                    },
                )
                .detach();
            }
            IssuesMode::Detail(number) => {
                let target_bg = target.clone();
                run_core(
                    cx,
                    move |core| core.poll_issue_detail_for_target(&target_bg, number),
                    move |this, result, cx| {
                        if let Ok(detail) = result {
                            if let Some(cache) = GithubProjectCache::try_entity(cx) {
                                cache.update(cx, |c, _| {
                                    c.put_issue_detail_for_target(
                                        target.clone(),
                                        number,
                                        detail.clone(),
                                    );
                                });
                            }
                            if this.model.target.as_ref() == Some(&target)
                                && this.model.mode == IssuesMode::Detail(number)
                            {
                                this.set_detail(detail);
                                this.model.open.loading = false;
                                cx.notify();
                            }
                        }
                    },
                )
                .detach();
            }
            IssuesMode::Create => {}
        }
    }

    pub(super) fn navigate_back_from_gesture(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.model.mode {
            IssuesMode::List => {}
            IssuesMode::Detail(_) => self.navigate_back_from_detail(Some(window), cx),
            IssuesMode::Create => {
                if self.model.submitting {
                    return;
                }
                if self.model.compose.back_to_chooser() {
                    self.pending_create_focus = true;
                } else {
                    self.model.mode = IssuesMode::List;
                    self.focus_handle.focus(window, cx);
                }
                cx.notify();
            }
        }
    }
}

impl Render for IssuesSurface {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_unsent_text(window, cx);
        self.restore_edits(window, cx);
        if std::mem::take(&mut self.pending_surface_focus) {
            self.focus_handle.focus(window, cx);
        }
        let theme_state = OxideTheme::read(cx);
        let palette = theme_state.palette;
        let surfaces_font: SharedString = theme_state
            .appearance
            .font_family(FontRole::Surfaces)
            .to_string()
            .into();
        if self.model.target.is_none() {
            let (title, message) = if self.model.remote_unlinked {
                (
                    "No GitHub repository linked",
                    "This remote folder is outside Git or has no GitHub remote.",
                )
            } else {
                (
                    "No Project selected",
                    "Select a Project terminal to view and manage GitHub issues.",
                )
            };
            return v_flex()
                .id("issues-surface")
                .test_support()
                .track_focus(&self.focus_handle)
                .size_full()
                .font_family(surfaces_font)
                .p_4()
                .gap_2()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(LucideIcon::CircleDot)
                        .size(px(28.0))
                        .text_color(palette.text_disabled),
                )
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(palette.text_bright)
                        .child(title),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(palette.text_muted)
                        .child(message),
                )
                .into_any_element();
        }

        if let Some(st) = &self.model.list.state
            && st.availability != GithubAvailability::Ready
        {
            let guidance = st.guidance.clone().unwrap_or_else(|| {
                "Sign in with `gh auth login` to use GitHub Issues.".to_string()
            });
            return v_flex()
                .id("issues-surface")
                .test_support()
                .track_focus(&self.focus_handle)
                .size_full()
                .font_family(surfaces_font)
                .p_4()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(palette.text_bright)
                        .child("GitHub CLI required"),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(palette.text_muted)
                        .child(guidance),
                )
                .child(
                    Button::new("issues-retry-auth")
                        .outline()
                        .small()
                        .disabled(self.model.list.loading)
                        .material_loading(
                            "issues-retry-auth-spinner",
                            self.model.list.loading,
                            None,
                            "Refresh",
                            Size::Small,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
                .into_any_element();
        }

        let can_go_back = !matches!(self.model.mode, IssuesMode::List) && !self.model.submitting;
        let entity = cx.entity();
        let content = match self.model.mode {
            IssuesMode::List => self.render_list(surfaces_font, window, cx),

            IssuesMode::Create => self.render_create(window, cx),

            IssuesMode::Detail(number) => self.render_detail(number, window, cx),
        };
        crate::widgets::back_swipe::wrap_with_back_swipe(
            can_go_back,
            &self.back_swipe,
            &palette,
            window,
            cx,
            move |window, cx| {
                entity.update(cx, |this, cx| {
                    this.navigate_back_from_gesture(window, cx);
                });
            },
            content,
        )
    }
}
