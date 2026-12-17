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
use std::collections::{HashMap, HashSet};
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
    FormAnswers, GithubAvailability, IssueCloseReason, IssueDetail, IssueStatus, IssueSummary,
    IssueTemplateSet, IssuesState, LinkedIssue, ParsedIssueTemplate, PullRequestCandidates,
    PullRequestLabel,
};

use self::look::IssuePhase;
use crate::assets::LucideIcon;
use crate::bridge::run_core;
use crate::shared::github_cache::GithubProjectCache;
use crate::shared::images::GithubImageCache;
use crate::shared::loading::ButtonLoadingExt as _;
use crate::shared::markdown::{MarkdownBlock, MarkdownViewCache, cached_markdown_blocks};
use crate::theme::{FontRole, OxideTheme};

const SEARCH_DELAY_MS: u64 = 350;
const AUTO_REFRESH_SECS: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IssuesMode {
    List,
    Detail(u32),
    Create,
}

struct IssueHeaderProps<'a> {
    pid: Option<u32>,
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

/// The tabs under the header of the issue detail, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IssueDetailTab {
    Details,
    Description,
    Conversation,
}

impl IssueDetailTab {
    const ALL: [Self; 3] = [Self::Details, Self::Description, Self::Conversation];

    fn label(self) -> &'static str {
        match self {
            Self::Description => "Description",
            Self::Conversation => "Conversation",
            Self::Details => "Details",
        }
    }

    fn icon(self) -> LucideIcon {
        match self {
            Self::Description => LucideIcon::BookMarked,
            Self::Conversation => LucideIcon::MessageSquare,
            Self::Details => LucideIcon::ListChecks,
        }
    }

    fn icon_id(self) -> &'static str {
        match self {
            Self::Description => "issue-tab-description-icon",
            Self::Conversation => "issue-tab-conversation-icon",
            Self::Details => "issue-tab-details-icon",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Description => "issue-tab-description",
            Self::Conversation => "issue-tab-conversation",
            Self::Details => "issue-tab-details",
        }
    }
}

/// One row of the virtualized content of the open tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IssueDetailSlot {
    DescriptionEditor,
    DescriptionEmpty,
    DescriptionBlock(usize),
    DescriptionFooter,
    SubIssues,
    BlockedBy,
    Blocking,
    People,
    Timeline(usize),
    TimelineTruncated,
    Composer,
}

struct IssueDetailCache {
    description_blocks: Arc<[MarkdownBlock]>,
    conversation_count: usize,
}

impl IssueDetailCache {
    fn from_detail(d: &IssueDetail) -> Self {
        let description_blocks = cached_markdown_blocks(&d.body);
        let conversation_count = d
            .timeline
            .iter()
            .filter(|item| {
                matches!(
                    item,
                    oxide_core::TimelineItem::Comment(_) | oxide_core::TimelineItem::Review(_)
                )
            })
            .count();
        Self {
            description_blocks,
            conversation_count,
        }
    }
}

/// The text typed on one issue and not sent yet.
#[derive(Default)]
struct UnsentText {
    comment: String,
    /// The comment being edited and its new text.
    editing: Option<(String, String)>,
}

/// An issue's title and body edits that were not saved.
struct UnsavedEdits {
    title: Option<String>,
    body: Option<String>,
}

/// A new issue form the user was moved away from before sending it.
struct ParkedCreate {
    title: String,
    body: String,
    templates: Option<IssueTemplateSet>,
    chosen_template: Option<Option<ParsedIssueTemplate>>,
    labels: Vec<String>,
    assignees: Vec<String>,
    answers: FormAnswers,
    inputs: HashMap<String, Entity<InputState>>,
    textareas: HashMap<String, Entity<TextareaState>>,
    subscriptions: Vec<Subscription>,
}

pub struct IssuesSurface {
    /// The Terminal whose dock the surface shows.
    terminal_id: Option<u32>,
    project_id: Option<u32>,
    focus_handle: FocusHandle,
    list_focus_handle: FocusHandle,
    detail_tabs_focus: FocusHandle,
    active: bool,
    mode: IssuesMode,
    issue_stack: Vec<u32>,
    /// The issues each Terminal has open, per Project, the shown one last.
    open_issues: HashMap<(Option<u32>, u32), Vec<u32>>,
    /// The issue the comment inputs hold text for, and the text set aside for others.
    inputs_for: Option<(u32, u32)>,
    unsent: HashMap<(u32, u32), UnsentText>,
    parked_create: HashMap<(Option<u32>, u32), ParkedCreate>,
    /// Per Terminal, Project and issue.
    unsaved_edits: HashMap<(Option<u32>, u32, u32), UnsavedEdits>,
    state: Option<IssuesState>,
    issues: Vec<IssueSummary>,
    issues_list_state: ListState,
    issues_list_generation: u64,
    issues_list_synced_generation: u64,
    highlighted_issue_ix: Option<usize>,
    highlighted_issue_number: Option<u32>,
    pending_create_focus: bool,
    pending_surface_focus: bool,
    closed_filter: bool,
    mine_filter: bool,
    search_input: Entity<InputState>,
    loading: bool,
    awaiting_prefetch: bool,
    list_request_id: u64,
    _list_fetch_task: Option<Task<()>>,
    error: Option<String>,

    detail: Option<Arc<IssueDetail>>,
    detail_cache: Option<IssueDetailCache>,
    detail_slots: Vec<IssueDetailSlot>,
    markdown_views: Rc<RefCell<MarkdownViewCache>>,
    back_swipe: Rc<RefCell<crate::shared::back_swipe::BackSwipeGesture>>,
    detail_loading: bool,
    detail_request_id: u64,
    detail_scroll_generation: u64,
    detail_list_state: ListState,
    detail_list_generation: u64,
    _detail_fetch_task: Option<Task<()>>,
    candidates: Option<Arc<PullRequestCandidates>>,
    status_menu_open: bool,
    /// The status menu is asking which issue this one duplicates.
    duplicate_prompt_open: bool,
    /// The last Enter in the duplicate prompt did not name another issue.
    duplicate_invalid: bool,
    status_menu_focus: FocusHandle,
    duplicate_input: Entity<InputState>,
    detail_tab: IssueDetailTab,
    /// The tab strip is too narrow for the icons, as measured on the last frame.
    detail_tabs_compact: bool,
    sub_issues_open: bool,
    blocked_by_open: bool,
    blocking_open: bool,
    copied_link: bool,
    _copy_reset_task: Option<Task<()>>,

    editing_title: bool,
    editing_body: bool,
    edit_title_input: Entity<InputState>,
    edit_body_input: Entity<TextareaState>,
    edit_body_preview: bool,

    comment_input: Entity<TextareaState>,
    comment_preview: bool,
    edit_comment_input: Entity<TextareaState>,
    edit_comment_preview: bool,
    editing_comment: Option<(String, Entity<TextareaState>)>,
    collapsed_comments: HashSet<String>,

    label_filter_input: Entity<InputState>,
    assignee_filter_input: Entity<InputState>,
    close_reason: IssueCloseReason,
    search_debounce: Option<Task<()>>,
    submitting: bool,

    templates: Option<IssueTemplateSet>,
    chosen_template: Option<Option<ParsedIssueTemplate>>,
    create_title_input: Entity<InputState>,
    create_body_input: Entity<TextareaState>,
    create_body_preview: bool,
    create_labels: Vec<String>,
    create_assignees: Vec<String>,
    form_answers: FormAnswers,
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
        let list_focus_handle = cx.focus_handle().tab_stop(true);
        for fh in [&focus_handle, &list_focus_handle] {
            subs.push(cx.on_blur(fh, window, |this, window, cx| {
                if this.mode == IssuesMode::List
                    && !this.focus_handle.is_focused(window)
                    && !this.list_focus_handle.is_focused(window)
                    && (this.highlighted_issue_ix.take().is_some()
                        || this.highlighted_issue_number.take().is_some())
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
                    if this.active && this.project_id.is_some() {
                        this.silent_poll(cx);
                    }
                });
            }
        });

        Self {
            project_id: None,
            focus_handle,
            list_focus_handle,
            detail_tabs_focus: cx.focus_handle().tab_stop(true),
            active: false,
            mode: IssuesMode::List,
            issue_stack: Vec::new(),
            open_issues: HashMap::new(),
            inputs_for: None,
            unsent: HashMap::new(),
            parked_create: HashMap::new(),
            unsaved_edits: HashMap::new(),
            terminal_id: None,
            state: None,
            issues: Vec::new(),
            issues_list_state: ListState::new(0, ListAlignment::Top, px(84.0)),
            issues_list_generation: 0,
            issues_list_synced_generation: 0,
            highlighted_issue_ix: None,
            highlighted_issue_number: None,
            pending_create_focus: false,
            pending_surface_focus: false,
            closed_filter: false,
            mine_filter: false,
            search_input,
            loading: false,
            awaiting_prefetch: false,
            list_request_id: 0,
            _list_fetch_task: None,
            error: None,
            detail: None,
            detail_cache: None,
            detail_slots: Vec::new(),
            markdown_views: Rc::new(RefCell::new(MarkdownViewCache::new())),
            back_swipe: Rc::new(RefCell::new(
                crate::shared::back_swipe::BackSwipeGesture::default(),
            )),
            detail_loading: false,
            detail_request_id: 0,
            detail_scroll_generation: 0,
            detail_list_state: ListState::new(0, ListAlignment::Top, px(240.0)),
            detail_list_generation: 0,
            _detail_fetch_task: None,
            candidates: None,
            status_menu_open: false,
            duplicate_prompt_open: false,
            duplicate_invalid: false,
            status_menu_focus: cx.focus_handle(),
            duplicate_input,
            detail_tab: IssueDetailTab::Details,
            detail_tabs_compact: false,
            sub_issues_open: true,
            blocked_by_open: true,
            blocking_open: true,
            copied_link: false,
            _copy_reset_task: None,
            editing_title: false,
            editing_body: false,
            edit_title_input,
            edit_body_input,
            edit_body_preview: false,
            comment_input,
            comment_preview: false,
            edit_comment_input,
            edit_comment_preview: false,
            editing_comment: None,
            collapsed_comments: HashSet::new(),
            label_filter_input,
            assignee_filter_input,
            close_reason: IssueCloseReason::Completed,
            search_debounce: None,
            submitting: false,
            templates: None,
            chosen_template: None,
            create_title_input,
            create_body_input,
            create_body_preview: false,
            create_labels: Vec::new(),
            create_assignees: Vec::new(),
            form_answers: FormAnswers::new(),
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
        self.highlighted_issue_number
    }

    pub fn active_detail_number(&self) -> Option<u32> {
        match self.mode {
            IssuesMode::Detail(n) => Some(n),
            _ => None,
        }
    }

    pub fn is_create_mode(&self) -> bool {
        self.mode == IssuesMode::Create
    }

    pub fn start_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_create(window, cx);
    }

    pub fn is_closed_filter(&self) -> bool {
        self.closed_filter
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
                .editing_comment
                .as_ref()
                .is_some_and(|(_, ta)| ta.read(cx).focus_handle(cx).is_focused(window))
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
        if active && let Some(pid) = self.project_id {
            let needs_poll = match self.mode {
                IssuesMode::List => {
                    let key = self.list_cache_key(cx);
                    GithubProjectCache::try_entity(cx).is_none_or(|c| {
                        let cache = c.read(cx);
                        if cache.is_prefetching(pid) {
                            return false;
                        }
                        match cache.get_issues_list(pid, &key) {
                            Some((_, at)) => !GithubProjectCache::is_fresh(*at),
                            None => true,
                        }
                    })
                }
                IssuesMode::Detail(num) => GithubProjectCache::try_entity(cx).is_none_or(|c| {
                    c.read(cx)
                        .get_issue_detail(pid, num)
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
        if let Some(pid) = self.project_id {
            self.open_issues.remove(&(self.terminal_id, pid));
        }
        if self.mode != IssuesMode::List {
            self.mode = IssuesMode::List;
            self.issue_stack.clear();
            self.clear_detail();
            self.detail_loading = false;
            self.detail_request_id = self.detail_request_id.wrapping_add(1);
            self._detail_fetch_task = None;
            self.editing_title = false;
            self.editing_body = false;
            self.editing_comment = None;
            self.load_list(cx);
            cx.notify();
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
                IssuesMode::Detail(number) => {
                    self.park_edits(cx);
                    let mut stack = std::mem::take(&mut self.issue_stack);
                    if stack.last().copied() != Some(number) {
                        stack.push(number);
                    }
                    self.open_issues.insert(key, stack);
                }
                IssuesMode::List => {
                    self.open_issues.remove(&key);
                }
                IssuesMode::Create => {
                    self.open_issues.remove(&key);
                    self.park_create(cx);
                }
            }
        }
        self.terminal_id = terminal_id;
        if self.project_id == project_id {
            // Same repository: the list stays, only what is open changes.
            let stack = project_id
                .and_then(|pid| self.open_issues.get(&(terminal_id, pid)).cloned())
                .unwrap_or_default();
            self.issue_stack = stack;
            match self.issue_stack.last().copied() {
                Some(number) => self.fetch_detail(number, cx),
                None => self.leave_to_list(cx),
            }
            return;
        }
        self.project_id = project_id;
        self.mode = IssuesMode::List;
        self.issue_stack.clear();
        self.state = None;
        self.issues.clear();
        self.issues_list_generation = self.issues_list_generation.wrapping_add(1);
        self.clear_detail();
        self.detail_loading = false;
        self.detail_request_id = self.detail_request_id.wrapping_add(1);
        self.detail_scroll_generation = self.detail_scroll_generation.wrapping_add(1);
        self._detail_fetch_task = None;
        self.list_request_id = self.list_request_id.wrapping_add(1);
        self._list_fetch_task = None;
        self.awaiting_prefetch = false;
        self.candidates = None;
        self.templates = None;
        self.chosen_template = None;
        self.error = None;
        if let Some(pid) = project_id {
            let (has_data, is_fresh, prefetching) = self.hydrate_from_cache(pid, cx);
            let reopened_stack = self.open_issues.get(&(terminal_id, pid)).cloned();
            if let Some(stack) = reopened_stack
                && let Some(&number) = stack.last()
            {
                self.issue_stack = stack;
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

    pub(super) fn silent_poll(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        match self.mode {
            IssuesMode::List => {
                let closed = self.closed_filter;
                let mine = self.mine_filter;
                let search = self.search_input.read(cx).value().trim().to_string();
                let key = (closed, mine, search.clone());
                run_core(
                    cx,
                    move |core| core.list_issues(pid, closed, mine, &search),
                    move |this, result, cx| {
                        if let Ok(list) = result {
                            if let Some(cache) = GithubProjectCache::try_entity(cx) {
                                cache.update(cx, |c, _| {
                                    c.put_issues_list(pid, key, list.clone());
                                });
                            }
                            if this.project_id == Some(pid) && this.mode == IssuesMode::List {
                                this.issues = list;
                                cx.notify();
                            }
                        }
                    },
                )
                .detach();
            }
            IssuesMode::Detail(number) => {
                run_core(
                    cx,
                    move |core| core.poll_issue_detail(pid, number),
                    move |this, result, cx| {
                        if let Ok(detail) = result {
                            if let Some(cache) = GithubProjectCache::try_entity(cx) {
                                cache.update(cx, |c, _| {
                                    c.put_issue_detail(pid, number, detail.clone());
                                });
                            }
                            if this.project_id == Some(pid)
                                && this.mode == IssuesMode::Detail(number)
                            {
                                this.set_detail(detail);
                                this.detail_loading = false;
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
        match self.mode {
            IssuesMode::List => {}
            IssuesMode::Detail(_) => self.navigate_back_from_detail(Some(window), cx),
            IssuesMode::Create => {
                if self.submitting {
                    return;
                }
                let has_templates = self
                    .templates
                    .as_ref()
                    .is_some_and(|t| !t.templates.is_empty());
                if has_templates && self.chosen_template.is_some() {
                    self.chosen_template = None;
                    self.pending_create_focus = true;
                } else {
                    self.mode = IssuesMode::List;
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
        let pid = self.project_id;

        if pid.is_none() {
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
                        .child("No Project selected"),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(palette.text_muted)
                        .child("Select a Project terminal to view and manage GitHub issues."),
                )
                .into_any_element();
        }

        if let Some(st) = &self.state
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
                        .disabled(self.loading)
                        .material_loading(
                            "issues-retry-auth-spinner",
                            self.loading,
                            None,
                            "Refresh",
                            Size::Small,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
                .into_any_element();
        }

        let can_go_back = !matches!(self.mode, IssuesMode::List) && !self.submitting;
        let entity = cx.entity();
        let content = match self.mode {
            IssuesMode::List => self.render_list(surfaces_font, window, cx),

            IssuesMode::Create => self.render_create(window, cx),

            IssuesMode::Detail(number) => self.render_detail(number, window, cx),
        };
        crate::shared::back_swipe::wrap_with_back_swipe(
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
