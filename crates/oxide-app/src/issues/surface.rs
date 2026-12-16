//! Retained [`IssuesSurface`] entity for browsing, creating, and updating GitHub issues.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::collapsible::Collapsible;
use gpui_kit::component::input::{Input, InputEvent, InputState, TextareaState};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, Size,
    StyledExt as _, h_flex,
    scroll::{ScrollableElement as _, Scrollbar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable as _, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, ListAlignment, ListState,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, TestSupportExt as _, Window, div, list, px,
};
use oxide_core::{
    GithubAvailability, IssueCloseReason, IssueDetail, IssueEdit, IssueStatus, IssueSummary,
    IssuesState, LinkedIssue, PullRequestCandidates, PullRequestLabel, ReactionContent,
};

use super::templates::{
    FormAnswer, FormAnswers, FormElement, IssueTemplateSet, ParsedIssueTemplate, initial_answers,
    missing_required, parse_issue_templates, render_form_body,
};
use crate::assets::LucideIcon;
use crate::bridge::run_core;
use crate::shared::avatar::render_avatar;
use crate::shared::detail_tabs::{DetailTab, DetailTabsProps, render_detail_tabs};
use crate::shared::github_cache::GithubProjectCache;
use crate::shared::github_link_drag::{DraggedGithubLink, GithubLinkDragExt as _};
use crate::shared::images::GithubImageCache;
use crate::shared::loading::{
    ButtonLoadingExt as _, GithubListSkeletonKind, render_compact_spinner,
    render_github_list_skeleton, render_issue_detail_skeleton, render_templates_skeleton,
};
use crate::shared::markdown::{
    MarkdownBlock, MarkdownContext, MarkdownViewCache, cached_markdown_blocks, format_opened_ago,
    format_relative_iso, render_label_badge, render_markdown, render_markdown_block,
};
use crate::shared::markdown_editor::{MarkdownEditorProps, render_markdown_editor};
use crate::shared::people::{PeopleCardProps, render_people_card};
use crate::shared::reactions::{render_reaction_bar, toggle_reaction_groups};
use crate::shared::search_field::render_search_field;
use crate::shared::split_button::{SplitButtonProps, render_split_button, render_split_menu_item};
use crate::shared::state_badge::{CARD_ROW_HEIGHT, render_state_badge};
use crate::shared::timeline::{
    TimelineCallbacks, TimelineItemProps, render_timeline_item, render_timeline_truncated_row,
};
use crate::theme::{FontRole, OxideTheme};
use crate::workspace::model::WorkspaceModel;

const SEARCH_DELAY_MS: u64 = 350;
const AUTO_REFRESH_SECS: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IssuesMode {
    List,
    Detail(u32),
    Create,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IssuePhase {
    Open,
    Completed,
    NotPlanned,
}

fn issue_phase(state: &str, state_reason: &str) -> IssuePhase {
    if state.eq_ignore_ascii_case("OPEN") {
        IssuePhase::Open
    } else if state_reason.eq_ignore_ascii_case("NOT_PLANNED")
        || state_reason.eq_ignore_ascii_case("DUPLICATE")
    {
        IssuePhase::NotPlanned
    } else {
        IssuePhase::Completed
    }
}

fn issue_phase_label(phase: IssuePhase) -> &'static str {
    match phase {
        IssuePhase::Open => "Open",
        IssuePhase::Completed => "Completed",
        IssuePhase::NotPlanned => "Not planned",
    }
}

fn render_issue_state_icon(phase: IssuePhase, size_px: f32, cx: &gpui_kit::App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let (icon, color) = match phase {
        IssuePhase::Open => (LucideIcon::CircleDot, palette.success),
        IssuePhase::Completed => (LucideIcon::CircleCheck, palette.purple_on_tint()),
        IssuePhase::NotPlanned => (LucideIcon::CircleSlash, palette.text_disabled),
    };
    Icon::new(icon)
        .size(px(size_px))
        .text_color(color)
        .flex_shrink_0()
        .into_any_element()
}

/// The colour and icon of an issue status, as GitHub draws them. A name GitHub does not ship,
/// or a repository without statuses, falls back to the open or closed phase.
fn issue_status_look(
    name: Option<&str>,
    phase: IssuePhase,
    cx: &gpui_kit::App,
) -> (Icon, Hsla, Hsla) {
    let palette = OxideTheme::read(cx).palette;
    let green = (palette.tint(palette.success, 0.14), palette.green_on_tint());
    let purple = (palette.tint(palette.hint, 0.14), palette.purple_on_tint());
    let neutral = (palette.element, palette.text_muted);
    let arc = |path: &'static str| Icon::default().path(path);
    let (icon, (bg, fg)) = match name {
        Some("Draft") => (Icon::new(LucideIcon::CircleDashed), neutral),
        Some("Backlog") => (arc("status-icons/issue-backlog.svg"), neutral),
        Some("Todo") => (arc("status-icons/issue-todo.svg"), green),
        Some("In progress") => (arc("status-icons/issue-in-progress.svg"), green),
        Some("In review") => (arc("status-icons/issue-in-review.svg"), green),
        Some("Done") => (Icon::new(LucideIcon::CircleCheck), purple),
        Some("Not planned" | "Duplicate") => (Icon::new(LucideIcon::CircleSlash), neutral),
        _ => match phase {
            IssuePhase::Open => (Icon::new(LucideIcon::CircleDot), green),
            IssuePhase::Completed => (Icon::new(LucideIcon::CircleCheck), purple),
            IssuePhase::NotPlanned => (Icon::new(LucideIcon::CircleSlash), neutral),
        },
    };
    (icon, bg, fg)
}

fn is_closing_status(name: &str) -> bool {
    matches!(name, "Done" | "Not planned" | "Duplicate")
}

/// The state of an issue, shaped like the pull request one: its status when it has one.
fn render_issue_state_badge(
    id: SharedString,
    phase: IssuePhase,
    status: Option<&IssueStatus>,
    menu: bool,
    cx: &gpui_kit::App,
) -> AnyElement {
    let name = status.map(|s| s.name.as_str());
    let (icon, bg, fg) = issue_status_look(name, phase, cx);
    let label: SharedString = match name {
        Some(name) => name.to_string().into(),
        None => issue_phase_label(phase).into(),
    };
    render_state_badge(id, icon, label, bg, fg, menu)
}

fn render_blocked_badge(blocked_by_count: u32, cx: &gpui_kit::App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    h_flex()
        .flex_shrink_0()
        .h(px(20.0))
        .px(px(7.0))
        .gap(px(4.0))
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(palette.tint(palette.error, 0.35))
        .bg(palette.tint(palette.error, 0.14))
        .text_size(px(11.0))
        .font_medium()
        .text_color(palette.red_on_tint())
        .child(Icon::new(LucideIcon::OctagonMinus).size(px(11.0)))
        .child(if blocked_by_count > 1 {
            format!("Blocked · {blocked_by_count}")
        } else {
            "Blocked".to_string()
        })
        .into_any_element()
}

/// The labels of an issue as the third row of a card or header, where a pull request has its
/// branches. The row keeps its height when there is none.
fn render_labels_row(labels: &[PullRequestLabel], cx: &gpui_kit::App) -> Vec<AnyElement> {
    if labels.is_empty() {
        let palette = OxideTheme::read(cx).palette;
        return vec![
            div()
                .text_xs()
                .text_color(palette.text_disabled)
                .child("No labels")
                .into_any_element(),
        ];
    }
    labels
        .iter()
        .map(|label| {
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .child(render_label_badge(label, cx))
                .into_any_element()
        })
        .collect()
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
    workspace_model: Entity<WorkspaceModel>,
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
    pub fn new(
        workspace_model: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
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
            workspace_model,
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

    fn is_any_text_input_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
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

    fn sync_highlighted_issue(&mut self) {
        if self.issues.is_empty() {
            self.highlighted_issue_ix = None;
            self.highlighted_issue_number = None;
            return;
        }
        if let Some(num) = self.highlighted_issue_number
            && let Some(pos) = self.issues.iter().position(|i| i.number == num)
        {
            self.highlighted_issue_ix = Some(pos);
            return;
        }
        if let Some(ix) = self.highlighted_issue_ix {
            let clamped = ix.min(self.issues.len() - 1);
            self.highlighted_issue_ix = Some(clamped);
            self.highlighted_issue_number = Some(self.issues[clamped].number);
        }
    }

    fn highlight_issue_at(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.issues.is_empty() {
            self.highlighted_issue_ix = None;
            self.highlighted_issue_number = None;
            return;
        }
        let clamped = ix.min(self.issues.len() - 1);
        self.highlighted_issue_ix = Some(clamped);
        self.highlighted_issue_number = Some(self.issues[clamped].number);
        if clamped == 0 {
            self.issues_list_state.scroll_to(gpui_kit::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.0),
            });
        } else if clamped + 1 == self.issues.len() {
            self.issues_list_state.scroll_to_end();
        } else {
            self.issues_list_state.scroll_to_reveal_item(clamped);
        }
        cx.notify();
    }

    fn move_issue_highlight(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.issues.is_empty() {
            return;
        }
        let next = match self.highlighted_issue_ix {
            Some(cur) => {
                let Some(next) = crate::shared::step_list_index(cur, self.issues.len(), delta)
                else {
                    return;
                };
                next
            }
            None => 0,
        };
        self.highlight_issue_at(next, cx);
    }

    fn handle_detail_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let m = &ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();

        if key == "escape" && !m.control && !m.platform && !m.alt && !m.shift {
            if self.editing_title {
                self.editing_title = false;
                self.focus_handle.focus(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.editing_body {
                self.editing_body = false;
                self.focus_handle.focus(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.editing_comment.is_some() {
                self.editing_comment = None;
                self.focus_handle.focus(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.is_any_text_input_focused(window, cx) {
                self.focus_handle.focus(window, cx);
                cx.stop_propagation();
                return;
            }
            self.navigate_back_from_detail(Some(window), cx);
            cx.stop_propagation();
            return;
        }

        if self.is_any_text_input_focused(window, cx) {
            return;
        }

        if (key == "left" && m.alt && !m.control && !m.platform && !m.shift)
            || (key == "backspace" && !m.control && !m.platform && !m.alt && !m.shift)
        {
            self.navigate_back_from_detail(Some(window), cx);
            cx.stop_propagation();
            return;
        }

        if !m.control && !m.platform && !m.alt && !m.shift {
            match key {
                "c" => {
                    self.comment_preview = false;
                    self.set_detail_tab(IssueDetailTab::Conversation, cx);
                    if let Some(ix) = self
                        .detail_slots
                        .iter()
                        .position(|s| matches!(s, IssueDetailSlot::Composer))
                    {
                        self.detail_list_state.scroll_to_reveal_item(ix);
                    }
                    self.comment_input.update(cx, |s, cx| s.focus(window, cx));
                    cx.notify();
                    cx.stop_propagation();
                }
                "down" => {
                    self.detail_list_state.scroll_by(px(64.0));
                    cx.notify();
                    cx.stop_propagation();
                }
                "up" => {
                    self.detail_list_state.scroll_by(px(-64.0));
                    cx.notify();
                    cx.stop_propagation();
                }
                "pagedown" => {
                    let page = self
                        .detail_list_state
                        .viewport_bounds()
                        .size
                        .height
                        .max(px(280.0));
                    self.detail_list_state.scroll_by(page * 0.85);
                    cx.notify();
                    cx.stop_propagation();
                }
                "pageup" => {
                    let page = self
                        .detail_list_state
                        .viewport_bounds()
                        .size
                        .height
                        .max(px(280.0));
                    self.detail_list_state.scroll_by(-page * 0.85);
                    cx.notify();
                    cx.stop_propagation();
                }
                "home" => {
                    self.detail_list_state.scroll_to(gpui_kit::ListOffset {
                        item_ix: 0,
                        offset_in_item: px(0.0),
                    });
                    cx.notify();
                    cx.stop_propagation();
                }
                "end" => {
                    self.detail_list_state.scroll_to_end();
                    cx.notify();
                    cx.stop_propagation();
                }
                _ => {}
            }
        }
    }

    fn handle_list_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let m = &ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();

        // Mod+F focuses search from anywhere in list mode.
        if key == "f" && crate::shared::is_mod_key(m) && !m.alt && !m.shift {
            self.search_input.update(cx, |s, cx| s.focus(window, cx));
            cx.stop_propagation();
            return;
        }

        if self.is_any_text_input_focused(window, cx) {
            return;
        }

        if key == "/" && !m.control && !m.platform && !m.alt {
            self.search_input.update(cx, |s, cx| s.focus(window, cx));
            cx.stop_propagation();
            return;
        }

        let list_focused =
            self.focus_handle.is_focused(window) || self.list_focus_handle.is_focused(window);
        if !list_focused {
            return;
        }

        let no_mods = !m.control && !m.platform && !m.alt && !m.shift;
        if no_mods {
            match key {
                "down" | "j" => {
                    self.move_issue_highlight(1, cx);
                    cx.stop_propagation();
                }
                "up" | "k" => {
                    self.move_issue_highlight(-1, cx);
                    cx.stop_propagation();
                }
                "home" => {
                    self.highlight_issue_at(0, cx);
                    cx.stop_propagation();
                }
                "end" => {
                    if !self.issues.is_empty() {
                        self.highlight_issue_at(self.issues.len() - 1, cx);
                    }
                    cx.stop_propagation();
                }
                "pagedown" => {
                    self.move_issue_highlight(6, cx);
                    cx.stop_propagation();
                }
                "pageup" => {
                    self.move_issue_highlight(-6, cx);
                    cx.stop_propagation();
                }
                "enter" => {
                    if let Some(num) = self.highlighted_issue_number {
                        self.issue_stack.clear();
                        self.open_detail(num, cx);
                        cx.stop_propagation();
                    }
                }
                "escape"
                    if self.highlighted_issue_ix.take().is_some()
                        || self.highlighted_issue_number.take().is_some() =>
                {
                    cx.notify();
                    cx.stop_propagation();
                }
                _ => {}
            }
        }
    }

    fn list_cache_key(&self, cx: &gpui_kit::App) -> (bool, bool, String) {
        (
            self.closed_filter,
            self.mine_filter,
            self.search_input.read(cx).value().trim().to_string(),
        )
    }

    /// Hydrates state, list, candidates, and templates from [`GithubProjectCache`].
    /// Returns `(has_data, is_fresh, is_prefetching)`.
    fn hydrate_from_cache(&mut self, pid: u32, cx: &gpui_kit::App) -> (bool, bool, bool) {
        let Some(cache_entity) = GithubProjectCache::try_entity(cx) else {
            return (false, false, false);
        };
        let key = self.list_cache_key(cx);
        let cache = cache_entity.read(cx);
        let prefetching = cache.is_prefetching(pid);

        let mut has_data = false;
        let mut fresh = false;
        if let Some((st, st_at)) = cache.get_state(pid) {
            self.state = Some(st.clone());
            if st.availability != GithubAvailability::Ready {
                has_data = true;
                fresh = GithubProjectCache::is_fresh(*st_at);
            } else if let Some((list, list_at)) = cache.get_issues_list(pid, &key) {
                self.issues = list.clone();
                self.sync_highlighted_issue();
                self.issues_list_generation = self.issues_list_generation.wrapping_add(1);
                has_data = true;
                fresh =
                    GithubProjectCache::is_fresh(*st_at) && GithubProjectCache::is_fresh(*list_at);
            }
        }
        if let Some((cands, _)) = cache.get_candidates(pid) {
            self.candidates = Some(Arc::new(cands.clone()));
        }
        if let Some((tpls, _)) = cache.get_issue_templates(pid) {
            self.templates = Some(tpls.clone());
        }
        if has_data && !prefetching {
            self.loading = false;
            self.awaiting_prefetch = false;
        } else if self.awaiting_prefetch && !prefetching {
            self.awaiting_prefetch = false;
            self.loading = false;
        }
        (has_data, fresh, prefetching)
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

    fn silent_poll(&mut self, cx: &mut Context<Self>) {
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

    pub fn load_list(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let closed = self.closed_filter;
        let mine = self.mine_filter;
        let search = self.search_input.read(cx).value().trim().to_string();
        let key = (closed, mine, search.clone());
        self.list_request_id = self.list_request_id.wrapping_add(1);
        let req_id = self.list_request_id;
        self._list_fetch_task = None;

        if let Some(cache) = GithubProjectCache::try_entity(cx)
            && let Some((cached, at)) = cache.read(cx).get_issues_list(pid, &key).cloned()
        {
            self.issues = cached;
            self.sync_highlighted_issue();
            self.issues_list_generation = self.issues_list_generation.wrapping_add(1);
            self.loading = false;
            self.awaiting_prefetch = false;
            self.error = None;
            cx.notify();
            if GithubProjectCache::is_fresh(at) {
                return;
            }
        } else {
            self.loading = true;
            self.awaiting_prefetch = false;
            self.error = None;
            cx.notify();
        }

        self._list_fetch_task = Some(run_core(
            cx,
            move |core| core.list_issues(pid, closed, mine, &search),
            move |this, result, cx| {
                if let Ok(ref list) = result
                    && let Some(cache) = GithubProjectCache::try_entity(cx)
                {
                    cache.update(cx, |c, _| c.put_issues_list(pid, key, list.clone()));
                }
                if req_id != this.list_request_id || this.project_id != Some(pid) {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(list) => {
                        this.issues = list;
                        this.sync_highlighted_issue();
                        this.issues_list_generation = this.issues_list_generation.wrapping_add(1);
                    }
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            },
        ));
    }

    fn leave_to_list(&mut self, cx: &mut Context<Self>) {
        if self.mode == IssuesMode::List {
            return;
        }
        self.mode = IssuesMode::List;
        self.clear_detail();
        self.detail_loading = false;
        self.detail_request_id = self.detail_request_id.wrapping_add(1);
        self._detail_fetch_task = None;
        self.editing_title = false;
        self.editing_body = false;
        self.error = None;
        self.load_list(cx);
        cx.notify();
    }

    fn park_edits(&mut self, cx: &gpui_kit::App) {
        let (Some(pid), IssuesMode::Detail(number)) = (self.project_id, self.mode) else {
            return;
        };
        if !self.editing_title && !self.editing_body {
            return;
        }
        let edits = UnsavedEdits {
            title: self
                .editing_title
                .then(|| self.edit_title_input.read(cx).value().to_string()),
            body: self
                .editing_body
                .then(|| self.edit_body_input.read(cx).value().to_string()),
        };
        self.unsaved_edits
            .insert((self.terminal_id, pid, number), edits);
    }

    fn restore_edits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pid), IssuesMode::Detail(number)) = (self.project_id, self.mode) else {
            return;
        };
        let Some(edits) = self.unsaved_edits.remove(&(self.terminal_id, pid, number)) else {
            return;
        };
        if let Some(title) = edits.title {
            self.edit_title_input
                .update(cx, |s, cx| s.set_value(title, window, cx));
            self.editing_title = true;
        }
        if let Some(body) = edits.body {
            self.edit_body_input
                .update(cx, |s, cx| s.set_value(body, window, cx));
            self.editing_body = true;
        }
    }

    /// Sets a half-filled new issue form aside, to be there when it is opened again.
    fn park_create(&mut self, cx: &gpui_kit::App) {
        let Some(pid) = self.project_id else {
            return;
        };
        let parked = ParkedCreate {
            title: self.create_title_input.read(cx).value().to_string(),
            body: self.create_body_input.read(cx).value().to_string(),
            templates: self.templates.clone(),
            chosen_template: self.chosen_template.clone(),
            labels: std::mem::take(&mut self.create_labels),
            assignees: std::mem::take(&mut self.create_assignees),
            answers: std::mem::take(&mut self.form_answers),
            inputs: std::mem::take(&mut self.form_inputs),
            textareas: std::mem::take(&mut self.form_textareas),
            subscriptions: std::mem::take(&mut self.form_subscriptions),
        };
        self.parked_create.insert((self.terminal_id, pid), parked);
    }

    /// Gives the comment inputs the text typed on the open issue, setting aside what was typed on
    /// the one they held before.
    fn sync_unsent_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pid), IssuesMode::Detail(number)) = (self.project_id, self.mode) else {
            return;
        };
        let key = (pid, number);
        if self.inputs_for == Some(key) {
            return;
        }
        if let Some(previous) = self.inputs_for.replace(key) {
            let text = UnsentText {
                comment: self.comment_input.read(cx).value().to_string(),
                editing: self
                    .editing_comment
                    .take()
                    .map(|(id, input)| (id, input.read(cx).value().to_string())),
            };
            self.unsent.insert(previous, text);
        }
        let text = self.unsent.remove(&key).unwrap_or_default();
        self.comment_preview = false;
        self.comment_input
            .update(cx, |s, cx| s.set_value(text.comment, window, cx));
        if let Some((id, body)) = text.editing {
            self.edit_comment_input
                .update(cx, |s, cx| s.set_value(body, window, cx));
            self.editing_comment = Some((id, self.edit_comment_input.clone()));
        }
    }

    pub fn open_detail(&mut self, number: u32, cx: &mut Context<Self>) {
        if self.issue_stack.last().copied() != Some(number) {
            self.issue_stack.push(number);
        }
        self.fetch_detail(number, cx);
    }

    fn navigate_back_from_gesture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn navigate_back_from_detail(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let popped = self.issue_stack.pop();
        self.editing_title = false;
        self.editing_body = false;
        self.editing_comment = None;
        if let Some(&prev) = self.issue_stack.last() {
            self.fetch_detail(prev, cx);
        } else {
            self.mode = IssuesMode::List;
            if let Some(num) = popped {
                self.highlighted_issue_number = Some(num);
                self.sync_highlighted_issue();
            }
            self.clear_detail();
            self.detail_loading = false;
            self.detail_request_id = self.detail_request_id.wrapping_add(1);
            self._detail_fetch_task = None;
            self.load_list(cx);
            if let Some(window) = window {
                self.focus_handle.focus(window, cx);
            }
            cx.notify();
        }
    }

    /// Reads an item again after a change to it, unless the dock has moved on since.
    fn refetch_if_open(&mut self, project_id: u32, number: u32, cx: &mut Context<Self>) {
        if self.project_id == Some(project_id) && self.mode == IssuesMode::Detail(number) {
            self.fetch_detail(number, cx);
        }
    }

    fn fetch_detail(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let switching_issue = self.mode != IssuesMode::Detail(number);
        self.mode = IssuesMode::Detail(number);
        if switching_issue {
            self.detail_scroll_generation = self.detail_scroll_generation.wrapping_add(1);
            self.markdown_views.borrow_mut().clear();
            self.copied_link = false;
            self._copy_reset_task = None;
            self.sub_issues_open = true;
            self.blocked_by_open = true;
            self.blocking_open = true;
            self.detail_tab = IssueDetailTab::Details;
            self.status_menu_open = false;
            self.duplicate_prompt_open = false;
            self.collapsed_comments.clear();
        }
        self.editing_title = false;
        self.editing_body = false;
        // On a switch the edit in progress stays for `sync_unsent_text` to set aside.
        if !switching_issue {
            self.editing_comment = None;
        }
        self.error = None;

        self.detail_request_id = self.detail_request_id.wrapping_add(1);
        let req_id = self.detail_request_id;

        let cached_detail = GithubProjectCache::try_entity(cx)
            .and_then(|c| c.read(cx).get_issue_detail(pid, number).cloned());
        if let Some((detail, _)) = cached_detail {
            self.set_detail(detail);
            self.detail_loading = false;
        } else if self.detail.as_ref().is_some_and(|d| d.number == number) {
            // Already showing this exact issue; silently refresh without blanking.
            self.detail_loading = false;
        } else {
            self.clear_detail();
            self.detail_loading = true;
        }
        cx.notify();

        self._detail_fetch_task = Some(run_core(
            cx,
            move |core| {
                let detail = core.issue_detail(pid, number)?;
                let candidates = core.pull_request_candidates(pid).ok();
                Ok::<_, oxide_core::Error>((detail, candidates))
            },
            move |this, result, cx| {
                this.apply_detail_result(req_id, pid, number, result, cx);
            },
        ));
    }

    fn apply_detail_result(
        &mut self,
        req_id: u64,
        pid: u32,
        number: u32,
        result: oxide_core::Result<(IssueDetail, Option<PullRequestCandidates>)>,
        cx: &mut Context<Self>,
    ) {
        if let Ok((ref detail, ref candidates)) = result
            && let Some(cache) = GithubProjectCache::try_entity(cx)
        {
            cache.update(cx, |c, _| {
                c.put_issue_detail(pid, number, detail.clone());
                if let Some(cands) = candidates {
                    c.put_candidates(pid, cands.clone());
                }
            });
        }
        if req_id != self.detail_request_id
            || self.project_id != Some(pid)
            || self.mode != IssuesMode::Detail(number)
        {
            return;
        }
        self.detail_loading = false;
        match result {
            Ok((detail, candidates)) => {
                self.set_detail(detail);
                if let Some(cands) = candidates {
                    self.candidates = Some(Arc::new(cands));
                }
            }
            Err(err) => {
                if self.detail.as_ref().is_none_or(|d| d.number != number) {
                    self.error = Some(err.to_string());
                }
            }
        }
        cx.notify();
    }

    fn open_linked_issue(
        &mut self,
        linked: &LinkedIssue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !linked.cross_repository && linked.number > 0 {
            self.open_detail(linked.number, cx);
        } else if !linked.url.is_empty() {
            let url = linked.url.clone();
            self.workspace_model
                .update(cx, |m, cx| m.open_external_link(&url, window, cx));
        }
    }

    fn copy_link(&mut self, url: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(url.to_string()));
        self.copied_link = true;
        cx.notify();
        self._copy_reset_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _updated = weak.update(cx, |this, cx| {
                this.copied_link = false;
                cx.notify();
            });
        }));
    }

    fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let parked = self.parked_create.remove(&(self.terminal_id, pid));
        self.mode = IssuesMode::Create;
        self.detail_loading = false;
        self.detail_request_id = self.detail_request_id.wrapping_add(1);
        self._detail_fetch_task = None;
        self.error = None;
        self.chosen_template = None;
        self.create_labels.clear();
        self.create_assignees.clear();
        self.create_body_preview = false;
        self.form_answers.clear();
        self.form_inputs.clear();
        self.form_textareas.clear();
        self.form_subscriptions.clear();
        self.create_title_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.create_body_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.pending_create_focus = true;
        cx.notify();

        if let Some(parked) = parked {
            self.create_title_input
                .update(cx, |s, cx| s.set_value(parked.title, window, cx));
            self.create_body_input
                .update(cx, |s, cx| s.set_value(parked.body, window, cx));
            self.templates = parked.templates;
            self.chosen_template = parked.chosen_template;
            self.create_labels = parked.labels;
            self.create_assignees = parked.assignees;
            self.form_answers = parked.answers;
            self.form_inputs = parked.inputs;
            self.form_textareas = parked.textareas;
            self.form_subscriptions = parked.subscriptions;
            // Templates still loading when the form was set aside are fetched again.
            if self.templates.is_some() {
                return;
            }
        }

        run_core(
            cx,
            move |core| {
                let files = core.issue_templates(pid)?;
                let candidates = core.pull_request_candidates(pid).ok();
                Ok::<_, oxide_core::Error>((files, candidates))
            },
            move |this, result, cx| {
                if this.project_id != Some(pid) || this.mode != IssuesMode::Create {
                    return;
                }
                match result {
                    Ok((files, candidates)) => {
                        let set = parse_issue_templates(&files);
                        let has_choices =
                            !set.templates.is_empty() || !set.contact_links.is_empty();
                        if !has_choices {
                            this.chosen_template = Some(None);
                        }
                        if let Some(cache) = GithubProjectCache::try_entity(cx) {
                            cache.update(cx, |c, _| {
                                c.put_issue_templates(pid, set.clone());
                                if let Some(ref cands) = candidates {
                                    c.put_candidates(pid, cands.clone());
                                }
                            });
                        }
                        this.templates = Some(set);
                        if let Some(cands) = candidates {
                            this.candidates = Some(Arc::new(cands));
                        }
                        this.pending_create_focus = true;
                    }
                    Err(_) => {
                        this.templates = Some(IssueTemplateSet {
                            blank_issues_enabled: true,
                            contact_links: Vec::new(),
                            templates: Vec::new(),
                        });
                        this.chosen_template = Some(None);
                        this.pending_create_focus = true;
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn select_template(
        &mut self,
        tpl: Option<ParsedIssueTemplate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.form_answers.clear();
        self.form_inputs.clear();
        self.form_textareas.clear();
        self.form_subscriptions.clear();
        self.create_body_preview = false;

        if let Some(ref t) = tpl {
            let title = t.title.clone();
            let body = t.body.clone();
            self.create_title_input
                .update(cx, |s, cx| s.set_value(title, window, cx));
            self.create_body_input
                .update(cx, |s, cx| s.set_value(body, window, cx));
            self.create_labels = t.labels.clone();
            self.create_assignees = t.assignees.clone();
            if let Some(form) = &t.form {
                self.form_answers = initial_answers(form);
                for el in form {
                    match el {
                        FormElement::Input {
                            id,
                            placeholder,
                            value,
                            ..
                        } => {
                            let ph = placeholder.clone();
                            let val = value.clone();
                            let fid = id.clone();
                            let input = cx.new(|cx| {
                                let mut s = InputState::new(window, cx).placeholder(ph);
                                if !val.is_empty() {
                                    s.set_value(val, window, cx);
                                }
                                s
                            });
                            let sub = cx.subscribe(&input, move |this, st, ev: &InputEvent, cx| {
                                if matches!(ev, InputEvent::Change) {
                                    let v = st.read(cx).value().to_string();
                                    this.form_answers.insert(fid.clone(), FormAnswer::Text(v));
                                    cx.notify();
                                }
                            });
                            self.form_subscriptions.push(sub);
                            self.form_inputs.insert(id.clone(), input);
                        }
                        FormElement::Textarea {
                            id,
                            placeholder,
                            value,
                            ..
                        } => {
                            let ph = placeholder.clone();
                            let val = value.clone();
                            let fid = id.clone();
                            let ta = cx.new(|cx| {
                                let mut s = TextareaState::new(window, cx)
                                    .auto_grow(4, 12)
                                    .placeholder(ph);
                                if !val.is_empty() {
                                    s.set_value(val, window, cx);
                                }
                                s
                            });
                            let sub = cx.subscribe(&ta, move |this, st, ev: &InputEvent, cx| {
                                if matches!(ev, InputEvent::Change) {
                                    let v = st.read(cx).value().to_string();
                                    this.form_answers.insert(fid.clone(), FormAnswer::Text(v));
                                    cx.notify();
                                }
                            });
                            self.form_subscriptions.push(sub);
                            self.form_textareas.insert(id.clone(), ta);
                        }
                        _ => {}
                    }
                }
            }
        } else {
            self.create_title_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.create_body_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.create_labels.clear();
            self.create_assignees.clear();
        }
        self.chosen_template = Some(tpl);
        self.pending_create_focus = false;
        self.create_title_input
            .update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn submit_create(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let title = self.create_title_input.read(cx).value().trim().to_string();
        if title.is_empty() {
            self.error = Some("Enter an issue title.".to_string());
            cx.notify();
            return;
        }
        let body = if let Some(Some(tpl)) = &self.chosen_template
            && let Some(form) = &tpl.form
        {
            let missing = missing_required(form, &self.form_answers);
            if !missing.is_empty() {
                self.error = Some(format!("Fill in required fields: {}", missing.join(", ")));
                cx.notify();
                return;
            }
            render_form_body(form, &self.form_answers)
        } else {
            self.create_body_input.read(cx).value().trim().to_string()
        };

        let labels: Vec<String> = if let Some(cand) = &self.candidates {
            self.create_labels
                .iter()
                .filter(|name| cand.labels.iter().any(|l| &l.name == *name))
                .cloned()
                .collect()
        } else {
            self.create_labels.clone()
        };
        let assignees = self.create_assignees.clone();
        self.submitting = true;
        self.error = None;
        cx.notify();
        let terminal_id = self.terminal_id;

        run_core(
            cx,
            move |core| core.create_issue(pid, &title, &body, &assignees, &labels),
            move |this, result, cx| {
                this.submitting = false;
                match result {
                    Ok(summary) => {
                        if let Some(cache) = GithubProjectCache::try_entity(cx) {
                            cache.update(cx, |c, _| c.invalidate_issues_lists(pid));
                        }
                        // A form set aside while it was being sent is done with.
                        this.parked_create.remove(&(terminal_id, pid));
                        if this.terminal_id != terminal_id || this.project_id != Some(pid) {
                            this.open_issues
                                .insert((terminal_id, pid), vec![summary.number]);
                        } else if this.mode == IssuesMode::Create {
                            this.issue_stack.clear();
                            this.open_detail(summary.number, cx);
                            this.pending_surface_focus = true;
                            this.load_list(cx);
                        }
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                        cx.notify();
                    }
                }
            },
        )
        .detach();
    }

    fn submit_comment(&mut self, number: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let body = self.comment_input.read(cx).value().trim().to_string();
        if body.is_empty() {
            return;
        }
        self.submitting = true;
        self.error = None;
        self.comment_preview = false;
        self.comment_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();

        run_core(
            cx,
            move |core| core.comment_issue(pid, number, &body),
            move |this, result, cx| {
                this.submitting = false;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.refetch_if_open(pid, number, cx);
                }
            },
        )
        .detach();
    }

    fn close_or_reopen(
        &mut self,
        number: u32,
        reopen: bool,
        reason: IssueCloseReason,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.project_id else {
            return;
        };
        let comment = self.comment_input.read(cx).value().trim().to_string();
        if !reopen && !comment.is_empty() {
            self.comment_input
                .update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.submitting = true;
        self.error = None;
        cx.notify();

        run_core(
            cx,
            move |core| {
                if reopen {
                    core.reopen_issue(pid, number)
                } else {
                    core.close_issue(pid, number, reason, &comment)
                }
            },
            move |this, result, cx| {
                this.submitting = false;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    if let Some(cache) = GithubProjectCache::try_entity(cx) {
                        cache.update(cx, |c, _| c.invalidate_issues_lists(pid));
                    }
                    this.refetch_if_open(pid, number, cx);
                    this.load_list(cx);
                }
            },
        )
        .detach();
    }

    fn set_status(
        &mut self,
        number: u32,
        status_id: String,
        duplicate_of: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.status_menu_open = false;
        self.duplicate_prompt_open = false;
        self.submitting = true;
        self.error = None;
        cx.notify();
        run_core(
            cx,
            move |core| core.set_issue_status(pid, number, &status_id, duplicate_of),
            move |this, result, cx| {
                this.submitting = false;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    if let Some(cache) = GithubProjectCache::try_entity(cx) {
                        cache.update(cx, |c, _| c.invalidate_issues_lists(pid));
                    }
                    this.refetch_if_open(pid, number, cx);
                    this.load_list(cx);
                }
            },
        )
        .detach();
    }

    fn save_title_edit(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let next = self.edit_title_input.read(cx).value().trim().to_string();
        if next.is_empty() {
            return;
        }
        if self.detail.as_ref().is_some_and(|d| d.title == next) {
            self.editing_title = false;
            cx.notify();
            return;
        }
        let edit = IssueEdit {
            title: Some(next),
            ..Default::default()
        };
        self.submitting = true;
        cx.notify();
        run_core(
            cx,
            move |core| core.edit_issue(pid, number, &edit),
            move |this, result, cx| {
                this.submitting = false;
                this.editing_title = false;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    if let Some(cache) = GithubProjectCache::try_entity(cx) {
                        cache.update(cx, |c, _| c.invalidate_issues_lists(pid));
                    }
                    this.refetch_if_open(pid, number, cx);
                    this.load_list(cx);
                }
            },
        )
        .detach();
    }

    fn save_body_edit(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let next = self.edit_body_input.read(cx).value().to_string();
        let edit = IssueEdit {
            body: Some(next),
            ..Default::default()
        };
        self.submitting = true;
        cx.notify();
        run_core(
            cx,
            move |core| core.edit_issue(pid, number, &edit),
            move |this, result, cx| {
                this.submitting = false;
                this.editing_body = false;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.refetch_if_open(pid, number, cx);
                }
            },
        )
        .detach();
    }

    fn toggle_issue_label(
        &mut self,
        number: u32,
        label: String,
        add: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.project_id else {
            return;
        };
        let mut edit = IssueEdit::default();
        if add {
            edit.add_labels.push(label);
        } else {
            edit.remove_labels.push(label);
        }
        run_core(
            cx,
            move |core| core.edit_issue(pid, number, &edit),
            move |this, result, cx| {
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.refetch_if_open(pid, number, cx);
                }
            },
        )
        .detach();
    }

    fn toggle_issue_assignee(
        &mut self,
        number: u32,
        user: String,
        add: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.project_id else {
            return;
        };
        let mut edit = IssueEdit::default();
        if add {
            edit.add_assignees.push(user);
        } else {
            edit.remove_assignees.push(user);
        }
        run_core(
            cx,
            move |core| core.edit_issue(pid, number, &edit),
            move |this, result, cx| {
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.refetch_if_open(pid, number, cx);
                }
            },
        )
        .detach();
    }

    fn toggle_reaction(
        &mut self,
        subject_id: String,
        content: ReactionContent,
        add: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.project_id else {
            return;
        };
        let IssuesMode::Detail(number) = self.mode else {
            return;
        };
        if let Some(detail_arc) = self.detail.as_mut() {
            let d = Arc::make_mut(detail_arc);
            if d.node_id == subject_id {
                d.reactions = toggle_reaction_groups(&d.reactions, content, add);
            } else {
                for item in &mut d.timeline {
                    if let oxide_core::TimelineItem::Comment(c) = item
                        && c.id == subject_id
                        && let Some(r) = c.reactions.as_mut()
                    {
                        *r = toggle_reaction_groups(r, content, add);
                    }
                }
            }
            self.refresh_detail_cache();
            cx.notify();
        }
        run_core(
            cx,
            move |core| core.toggle_reaction(pid, &subject_id, content, add),
            move |this, result, cx| {
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    this.refetch_if_open(pid, number, cx);
                }
            },
        )
        .detach();
    }

    fn set_detail(&mut self, detail: IssueDetail) {
        let arc = Arc::new(detail);
        self.detail_cache = Some(IssueDetailCache::from_detail(&arc));
        self.detail = Some(arc);
        self.sync_detail_slots();
    }

    fn clear_detail(&mut self) {
        self.detail = None;
        self.detail_cache = None;
        self.detail_slots.clear();
        self.detail_list_state.reset(0);
        self.collapsed_comments.clear();
    }

    fn refresh_detail_cache(&mut self) {
        if let Some(d) = &self.detail {
            self.detail_cache = Some(IssueDetailCache::from_detail(d));
            self.sync_detail_slots();
        }
    }

    fn remeasure_slot(&mut self, slot: IssueDetailSlot) {
        if let Some(ix) = self.detail_slots.iter().position(|&s| s == slot) {
            self.detail_list_state.remeasure_items(ix..ix + 1);
        }
    }

    fn remeasure_editing_comment_slot(&mut self, comment_id: &str) {
        let Some(d) = &self.detail else {
            return;
        };
        let Some(tl_ix) = d.timeline.iter().position(|item| match item {
            oxide_core::TimelineItem::Comment(c) => c.id == comment_id,
            oxide_core::TimelineItem::Review(r) => r.id == comment_id,
            _ => false,
        }) else {
            return;
        };
        self.remeasure_slot(IssueDetailSlot::Timeline(tl_ix));
    }

    fn build_detail_slots(
        &self,
        d: &IssueDetail,
        cache: &IssueDetailCache,
    ) -> Vec<IssueDetailSlot> {
        let mut slots = Vec::new();
        match self.detail_tab {
            IssueDetailTab::Description => {
                if self.editing_body {
                    slots.push(IssueDetailSlot::DescriptionEditor);
                } else {
                    if d.body.trim().is_empty() || cache.description_blocks.is_empty() {
                        slots.push(IssueDetailSlot::DescriptionEmpty);
                    } else {
                        slots.extend(
                            (0..cache.description_blocks.len())
                                .map(IssueDetailSlot::DescriptionBlock),
                        );
                    }
                    slots.push(IssueDetailSlot::DescriptionFooter);
                }
            }
            IssueDetailTab::Conversation => {
                slots.extend((0..d.timeline.len()).map(IssueDetailSlot::Timeline));
                if d.timeline_truncated && !d.url.is_empty() {
                    slots.push(IssueDetailSlot::TimelineTruncated);
                }
                slots.push(IssueDetailSlot::Composer);
            }
            IssueDetailTab::Details => {
                slots.push(IssueDetailSlot::People);
                if d.sub_issues_total > 0 || !d.sub_issues.is_empty() {
                    slots.push(IssueDetailSlot::SubIssues);
                }
                if !d.blocked_by.is_empty() {
                    slots.push(IssueDetailSlot::BlockedBy);
                }
                if !d.blocking.is_empty() {
                    slots.push(IssueDetailSlot::Blocking);
                }
            }
        }
        slots
    }

    /// Opens a tab of the detail at its top.
    fn set_detail_tab(&mut self, tab: IssueDetailTab, cx: &mut Context<Self>) {
        if self.detail_tab == tab {
            return;
        }
        self.detail_tab = tab;
        if let (Some(d), Some(cache)) = (&self.detail, &self.detail_cache) {
            self.detail_slots = self.build_detail_slots(d, cache);
            self.detail_list_state
                .reset_with_uniform_height(self.detail_slots.len(), px(48.0));
        }
        cx.notify();
    }

    fn sync_detail_slots(&mut self) {
        let (Some(d), Some(cache)) = (&self.detail, &self.detail_cache) else {
            return;
        };
        let new_slots = self.build_detail_slots(d, cache);
        if self.detail_list_generation != self.detail_scroll_generation {
            self.detail_list_generation = self.detail_scroll_generation;
            self.detail_slots = new_slots;
            self.detail_list_state
                .reset_with_uniform_height(self.detail_slots.len(), px(48.0));
            return;
        }
        if self.detail_slots != new_slots {
            if self.detail_list_state.item_count() != self.detail_slots.len() {
                self.detail_slots = new_slots;
                self.detail_list_state
                    .reset_with_uniform_height(self.detail_slots.len(), px(48.0));
                return;
            }
            let old_len = self.detail_slots.len();
            let new_len = new_slots.len();
            let mut prefix = 0usize;
            while prefix < old_len
                && prefix < new_len
                && self.detail_slots[prefix] == new_slots[prefix]
            {
                prefix += 1;
            }
            let mut suffix = 0usize;
            while suffix < (old_len - prefix)
                && suffix < (new_len - prefix)
                && self.detail_slots[old_len - 1 - suffix] == new_slots[new_len - 1 - suffix]
            {
                suffix += 1;
            }
            self.detail_list_state
                .splice(prefix..old_len - suffix, new_len - prefix - suffix);
            self.detail_slots = new_slots;
        }
    }

    fn timeline_callbacks(&self, cx: &mut Context<Self>) -> TimelineCallbacks {
        let weak_edit = cx.entity().downgrade();
        let weak_save = cx.entity().downgrade();
        let weak_cancel = cx.entity().downgrade();
        let weak_preview = cx.entity().downgrade();
        let weak_del = cx.entity().downgrade();
        let weak_collapse = cx.entity().downgrade();
        let weak_react = cx.entity().downgrade();
        let weak_ref = cx.entity().downgrade();

        TimelineCallbacks {
            on_start_edit_comment: Arc::new(move |id, body, window, cx| {
                let _updated = weak_edit.update(cx, |this, cx| {
                    this.edit_comment_preview = false;
                    this.edit_comment_input
                        .update(cx, |s, cx| s.set_value(body, window, cx));
                    this.collapsed_comments.remove(&id);
                    this.remeasure_editing_comment_slot(&id);
                    this.editing_comment = Some((id, this.edit_comment_input.clone()));
                    cx.notify();
                });
            }),
            on_save_edit_comment: Arc::new(move |id, body, cx| {
                let _updated = weak_save.update(cx, |this, cx| {
                    let Some(pid) = this.project_id else {
                        return;
                    };
                    let IssuesMode::Detail(number) = this.mode else {
                        return;
                    };
                    this.remeasure_editing_comment_slot(&id);
                    this.editing_comment = None;
                    run_core(
                        cx,
                        move |core| core.edit_comment(pid, &id, &body),
                        move |this, res, cx| {
                            if let Err(e) = res {
                                this.error = Some(e.to_string());
                                cx.notify();
                            } else {
                                this.refetch_if_open(pid, number, cx);
                            }
                        },
                    )
                    .detach();
                });
            }),
            on_cancel_edit_comment: Arc::new(move |cx| {
                let _updated = weak_cancel.update(cx, |this, cx| {
                    if let Some((id, _)) = this.editing_comment.take() {
                        this.remeasure_editing_comment_slot(&id);
                    }
                    cx.notify();
                });
            }),
            on_toggle_edit_preview: Arc::new(move |preview, _, cx| {
                let _updated = weak_preview.update(cx, |this, cx| {
                    this.edit_comment_preview = preview;
                    if let Some((id, _)) = this.editing_comment.clone() {
                        this.remeasure_editing_comment_slot(&id);
                    }
                    cx.notify();
                });
            }),
            on_delete_comment: Arc::new(move |id, cx| {
                let _updated = weak_del.update(cx, |this, cx| {
                    let Some(pid) = this.project_id else {
                        return;
                    };
                    let IssuesMode::Detail(number) = this.mode else {
                        return;
                    };
                    run_core(
                        cx,
                        move |core| core.delete_comment(pid, &id),
                        move |this, res, cx| {
                            if let Err(e) = res {
                                this.error = Some(e.to_string());
                                cx.notify();
                            } else {
                                this.refetch_if_open(pid, number, cx);
                            }
                        },
                    )
                    .detach();
                });
            }),
            on_toggle_comment_collapse: Arc::new(move |key, idx, cx| {
                let _updated = weak_collapse.update(cx, |this, cx| {
                    if !this.collapsed_comments.remove(&key) {
                        this.collapsed_comments.insert(key);
                    }
                    this.remeasure_slot(IssueDetailSlot::Timeline(idx));
                    cx.notify();
                });
            }),
            on_toggle_reaction: Arc::new(move |sid, content, add, cx| {
                let _updated = weak_react.update(cx, |this, cx| {
                    this.toggle_reaction(sid, content, add, cx);
                });
            }),
            on_open_reference: Arc::new(move |num, is_pr, cx| {
                let _updated = weak_ref.update(cx, |this, cx| {
                    if is_pr {
                        if let Some(cb) = &this.on_open_pr {
                            cb(num, cx);
                        }
                    } else {
                        this.open_detail(num, cx);
                    }
                });
            }),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_linked_section(
        &self,
        id_prefix: &str,
        title: &'static str,
        icon: LucideIcon,
        count_label: String,
        items: &[LinkedIssue],
        open: bool,
        progress: Option<(u32, u32)>,
        on_toggle_open: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mono_font = cx.theme().mono_font_family.clone();
        let radius_lg = cx.theme().radius_lg;
        let palette = OxideTheme::read(cx).palette;
        let pid = self.project_id;

        Collapsible::new()
            .open(open && !items.is_empty())
            .w_full()
            .rounded(radius_lg)
            .border_1()
            .border_color(palette.border)
            .bg(palette.surface)
            .overflow_hidden()
            .child(
                h_flex()
                    .id(SharedString::from(format!("{id_prefix}-toggle")))
                    .w_full()
                    .min_h(px(36.0))
                    .px_3()
                    .gap_2()
                    .rounded_t(radius_lg)
                    .when(!open || items.is_empty(), |el| el.rounded_b(radius_lg))
                    .items_center()
                    .when(!items.is_empty(), |el| {
                        el.cursor_pointer()
                            .hover(|s| s.bg(palette.elevated))
                            .active(|s| s.bg(palette.element_active))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                on_toggle_open(this, cx);
                            }))
                    })
                    .when(open && !items.is_empty(), |el| {
                        el.border_b_1().border_color(palette.border)
                    })
                    .child(Icon::new(icon).xsmall().text_color(palette.text_disabled))
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child(title),
                    )
                    .child(
                        div()
                            .h(px(18.0))
                            .px(px(6.0))
                            .rounded_full()
                            .bg(palette.element)
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .font_medium()
                            .text_color(palette.text_muted)
                            .child(count_label),
                    )
                    .when_some(progress, |row, (done, total)| {
                        let pct = if total == 0 {
                            0.0
                        } else {
                            (done as f32 / total as f32).clamp(0.0, 1.0)
                        };
                        row.child(
                            div()
                                .ml_auto()
                                .w(px(56.0))
                                .h(px(5.0))
                                .rounded_full()
                                .bg(palette.element)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui_kit::relative(pct))
                                        .rounded_full()
                                        .bg(palette.success),
                                ),
                        )
                    })
                    .when(progress.is_none(), |row| row.child(div().flex_1()))
                    .when(!items.is_empty(), |row| {
                        row.child(
                            Icon::new(if open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .xsmall()
                            .text_color(palette.text_disabled),
                        )
                    }),
            )
            .content(
                v_flex()
                    .w_full()
                    .children(items.iter().enumerate().map(|(idx, item)| {
                        let linked = item.clone();
                        let phase = issue_phase(&item.state, &item.state_reason);
                        let closed = phase != IssuePhase::Open;
                        h_flex()
                            .id(SharedString::from(format!("{id_prefix}-item-{idx}")))
                            .w_full()
                            .min_h(px(34.0))
                            .px_3()
                            .py_1p5()
                            .gap_2()
                            .items_center()
                            .cursor_pointer()
                            .when(idx > 0, |r| r.border_t_1().border_color(palette.border))
                            .hover(|s| s.bg(palette.elevated))
                            .active(|s| s.bg(palette.element_active))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_linked_issue(&linked, window, cx);
                            }))
                            .child(render_issue_state_icon(phase, 14.0, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(if closed {
                                        palette.text_muted
                                    } else {
                                        palette.text
                                    })
                                    .child(item.title.clone()),
                            )
                            .when(!closed && item.blocked_by_count > 0, |row| {
                                row.child(
                                    h_flex()
                                        .h(px(18.0))
                                        .px(px(6.0))
                                        .gap(px(3.0))
                                        .items_center()
                                        .rounded_full()
                                        .bg(palette.tint(palette.error, 0.14))
                                        .text_size(px(11.0))
                                        .font_semibold()
                                        .text_color(palette.red_on_tint())
                                        .child(Icon::new(LucideIcon::OctagonMinus).size(px(10.0)))
                                        .child("Blocked"),
                                )
                            })
                            .when(!item.assignees.is_empty(), |row| {
                                row.child(
                                    h_flex().items_center().children(
                                        item.assignees
                                            .iter()
                                            .take(2)
                                            .map(|u| render_avatar(u, 16.0, pid, cx)),
                                    ),
                                )
                            })
                            .child(
                                div()
                                    .font_family(mono_font.clone())
                                    .text_size(px(11.5))
                                    .text_color(palette.text_disabled)
                                    .child(format!("#{}", item.number)),
                            )
                    })),
            )
            .into_any_element()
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
            IssuesMode::List => {
                let surface_entity = cx.entity();
                let closed_filter = self.closed_filter;
                let mine_filter = self.mine_filter;
                let filtered = !self.search_input.read(cx).value().trim().is_empty()
                    || closed_filter
                    || mine_filter;

                v_flex()
                    .id("issues-surface")
                    .test_support()
                    .track_focus(&self.focus_handle)
                    .on_key_down(cx.listener(Self::handle_list_key_down))
                    .size_full()
                    .font_family(surfaces_font)
                    .bg(palette.background)
                    .child(
                        h_flex()
                            .w_full()
                            .min_h(px(48.0))
                            .px_3()
                            .py_2()
                            .gap_2()
                            .items_center()
                            .bg(palette.surface)
                            .border_b_1()
                            .border_color(palette.border)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .capture_action(cx.listener(
                                        |this,
                                         _: &gpui_kit::component::input::Escape,
                                         window,
                                         cx| {
                                            if !this.search_input.read(cx).value().is_empty() {
                                                this.search_input.update(cx, |s, cx| {
                                                    s.set_value("", window, cx)
                                                });
                                                this.load_list(cx);
                                            } else {
                                                this.focus_handle.focus(window, cx);
                                            }
                                            cx.stop_propagation();
                                        },
                                    ))
                                    .capture_action(cx.listener(
                                        |this,
                                         _: &gpui_kit::component::input::MoveDown,
                                         window,
                                         cx| {
                                            if !this.issues.is_empty() {
                                                this.highlight_issue_at(0, cx);
                                                this.focus_handle.focus(window, cx);
                                                cx.stop_propagation();
                                            }
                                        },
                                    ))
                                    .child(
                                        render_search_field(&self.search_input, window, cx),
                                    ),
                            )
                            .when(self.loading && !self.issues.is_empty(), |row| {
                                row.child(
                                    div()
                                        .id("issues-list-refresh-spinner")
                                        .test_support()
                                        .flex_shrink_0()
                                        .child(render_compact_spinner(cx)),
                                )
                            })
                            .child({
                                let filter_popover_focus = window
                                    .use_keyed_state("issues-filter-popover-focus", cx, |_, cx| {
                                        cx.focus_handle()
                                    })
                                    .read(cx)
                                    .clone();
                                let filter_popover_focus_content = filter_popover_focus.clone();
                                Popover::new("issues-filter-popover")
                                    .track_focus(&filter_popover_focus)
                                    .trigger(
                                        Button::new("issues-filter-trigger")
                                            .outline()
                                            .small().h_8().px_3()
                                            .selected(closed_filter || mine_filter)
                                            .dropdown_caret(true)
                                            .label(if closed_filter {
                                                "Closed"
                                            } else if mine_filter {
                                                "Mine"
                                            } else {
                                                "Open"
                                            }),
                                    )
                                    .content(move |_, _, _| {
                                        let se1 = surface_entity.clone();
                                        let se2 = surface_entity.clone();
                                        let se3 = surface_entity.clone();
                                        crate::shared::wire_vertical_arrow_focus_nav(
                                            v_flex()
                                                .w(px(160.0))
                                                .gap_1()
                                                .track_focus(&filter_popover_focus_content),
                                        )
                                            .child({
                                                let se = se1.clone();
                                                Button::new("issues-filter-open-btn")
                                                    .ghost()
                                                    .xsmall()
                                                    .w_full()
                                                    .selected(!closed_filter)
                                                    .label("Open")
                                                    .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                                                        if matches!(
                                                            ev.keystroke.key.as_str(),
                                                            "enter" | "space"
                                                        ) {
                                                            se.update(cx, |this, cx| {
                                                                this.closed_filter = false;
                                                                this.load_list(cx);
                                                            });
                                                            cx.stop_propagation();
                                                        }
                                                    })
                                                    .on_click(move |_, _, cx| {
                                                        se1.update(cx, |this, cx| {
                                                            this.closed_filter = false;
                                                            this.load_list(cx);
                                                        });
                                                    })
                                            })
                                            .child({
                                                let se = se2.clone();
                                                Button::new("issues-filter-closed-btn")
                                                    .ghost()
                                                    .xsmall()
                                                    .w_full()
                                                    .selected(closed_filter)
                                                    .label("Closed")
                                                    .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                                                        if matches!(
                                                            ev.keystroke.key.as_str(),
                                                            "enter" | "space"
                                                        ) {
                                                            se.update(cx, |this, cx| {
                                                                this.closed_filter = true;
                                                                this.load_list(cx);
                                                            });
                                                            cx.stop_propagation();
                                                        }
                                                    })
                                                    .on_click(move |_, _, cx| {
                                                        se2.update(cx, |this, cx| {
                                                            this.closed_filter = true;
                                                            this.load_list(cx);
                                                        });
                                                    })
                                            })
                                            .child({
                                                let se = se3.clone();
                                                Button::new("issues-filter-mine")
                                                    .ghost()
                                                    .xsmall()
                                                    .w_full()
                                                    .selected(mine_filter)
                                                    .label("Mine")
                                                    .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                                                        if matches!(
                                                            ev.keystroke.key.as_str(),
                                                            "enter" | "space"
                                                        ) {
                                                            se.update(cx, |this, cx| {
                                                                this.mine_filter =
                                                                    !this.mine_filter;
                                                                this.load_list(cx);
                                                            });
                                                            cx.stop_propagation();
                                                        }
                                                    })
                                                    .on_click(move |_, _, cx| {
                                                        se3.update(cx, |this, cx| {
                                                            this.mine_filter = !this.mine_filter;
                                                            this.load_list(cx);
                                                        });
                                                    })
                                            })
                                    })
                            })
                            .child(
                                div().id("issues-new-btn").test_support().child(
                                    Button::new("issues-new-btn-inner")
                                        .primary()
                                        .small().h_8().px_3()
                                        .icon(LucideIcon::CircleDot)
                                        .label("New issue")
                                        .on_key_down(cx.listener(
                                            |this, ev: &KeyDownEvent, window, cx| {
                                                if matches!(
                                                    ev.keystroke.key.as_str(),
                                                    "enter" | "space"
                                                ) {
                                                    this.open_create(window, cx);
                                                    cx.stop_propagation();
                                                }
                                            },
                                        ))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_create(window, cx);
                                        })),
                                ),
                            ),
                    )
                    .when_some(self.error.clone(), |col, err| {
                        col.child(
                            div()
                                .px_3()
                                .py_1p5()
                                .text_xs()
                                .text_color(palette.error)
                                .child(err),
                        )
                    })
                    .child({
                        let show_skeleton = self.loading && self.issues.is_empty();
                        let show_empty = !self.loading && self.issues.is_empty();
                        if show_skeleton || show_empty {
                            v_flex()
                                .id("issues-list-scroll")
                                .flex_1()
                                .min_h_0()
                                .p_3()
                                .gap_2()
                                .overflow_y_scrollbar()
                                .when(show_skeleton, |col| {
                                    col.child(render_github_list_skeleton(
                                        "issues",
                                        GithubListSkeletonKind::Issues,
                                        cx,
                                    ))
                                })
                                .when(show_empty, |col| {
                                    col.child(
                                        v_flex()
                                            .w_full()
                                            .py_8()
                                            .px_4()
                                            .gap_2p5()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                Icon::new(LucideIcon::CircleDot)
                                                    .size(px(32.0))
                                                    .text_color(palette.text_muted),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_semibold()
                                                    .text_color(palette.text_bright)
                                                    .child(if filtered {
                                                        "No issues match."
                                                    } else {
                                                        "No open issues."
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .text_color(palette.text_muted)
                                                    .child(if filtered {
                                                        "Nothing in this Project’s repository matches these filters."
                                                    } else {
                                                        "Issues opened in this Project’s repository appear here."
                                                    }),
                                            )
                                            .child(
                                                Button::new("issues-empty-new")
                                                    .primary()
                                                    .small()
                                                    .icon(LucideIcon::CircleDot)
                                                    .label("New issue")
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.open_create(window, cx);
                                                    })),
                                            ),
                                    )
                                })
                                .into_any_element()
                        } else {
                            let total_rows = self.issues.len();
                            if self.issues_list_synced_generation != self.issues_list_generation
                                || self.issues_list_state.item_count() != total_rows
                            {
                                self.issues_list_synced_generation = self.issues_list_generation;
                                self.issues_list_state
                                    .reset_with_uniform_height(total_rows, px(120.0));
                            }
                            let list_state = self.issues_list_state.clone();
                            let surface = cx.entity();
                            let list_active = self.focus_handle.is_focused(window)
                                || self.list_focus_handle.is_focused(window);
                            div()
                                .id("issues-list-scroll")
                                .track_focus(&self.list_focus_handle)
                                .relative()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .overflow_hidden()
                                .child(
                                    list(list_state.clone(), move |ix, window, cx| {
                                        surface.update(cx, |this, cx| {
                                            this.render_issue_list_row(
                                                ix,
                                                total_rows,
                                                list_active,
                                                window,
                                                cx,
                                            )
                                        })
                                    })
                                    .size_full(),
                                )
                                .child(Scrollbar::vertical(&list_state))
                                .into_any_element()
                        }
                    })
                    .into_any_element()
            }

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

impl IssuesSurface {
    fn render_issue_list_row(
        &self,
        ix: usize,
        total_rows: usize,
        list_active: bool,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(issue) = self.issues.get(ix) else {
            return div().id(("issue-list-missing", ix)).into_any_element();
        };
        let palette = OxideTheme::read(cx).palette;
        let radius = cx.theme().radius;
        let mono_font = cx.theme().mono_font_family.clone();
        let pid = self.project_id;
        let number = issue.number;
        let is_highlighted = crate::shared::is_keyboard_focus_visible(cx)
            && list_active
            && self.highlighted_issue_number == Some(number);
        let phase = issue_phase(&issue.state, &issue.state_reason);
        let is_first = ix == 0;
        let is_last = ix + 1 >= total_rows;

        // State, number, author and age, then the title, then the labels.
        let row_body = v_flex()
            .w_full()
            .p_3()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .h(px(CARD_ROW_HEIGHT))
                    .gap_2()
                    .items_center()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(render_issue_state_badge(
                        format!("issue-row-{number}-state").into(),
                        phase,
                        issue.status.as_ref(),
                        false,
                        cx,
                    ))
                    .child(
                        div()
                            .id(SharedString::from(format!("issue-row-{number}-number")))
                            .test_support()
                            .flex_shrink_0()
                            .font_family(mono_font)
                            .text_color(palette.text_disabled)
                            .child(format!("#{number}")),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .gap_1p5()
                            .items_center()
                            .child(render_avatar(&issue.author, 16.0, pid, cx))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(issue.author.clone()),
                            )
                            .when(!issue.created_at.is_empty(), |row| {
                                row.child(
                                    div()
                                        .flex_shrink_0()
                                        .child(format_relative_iso(&issue.created_at)),
                                )
                            }),
                    )
                    .when(issue.comments_count > 0, |row| {
                        row.child(
                            h_flex()
                                .flex_shrink_0()
                                .gap(px(3.0))
                                .items_center()
                                .text_color(palette.text_disabled)
                                .child(Icon::new(LucideIcon::MessageSquare).size(px(12.0)))
                                .child(issue.comments_count.to_string()),
                        )
                    })
                    .when(!issue.assignees.is_empty(), |row| {
                        row.child(
                            h_flex().flex_shrink_0().children(
                                issue
                                    .assignees
                                    .iter()
                                    .take(3)
                                    .map(|login| render_avatar(login, 18.0, pid, cx)),
                            ),
                        )
                    }),
            )
            .child(
                div()
                    .id(SharedString::from(format!("issue-row-{number}-title")))
                    .test_support()
                    .w_full()
                    .text_base()
                    .font_semibold()
                    .text_color(palette.text_bright)
                    .child(issue.title.clone()),
            )
            // One line, which scrolls sideways when it does not fit. A vertical wheel over it
            // still scrolls the list.
            .child(
                h_flex()
                    // Per Project, so one never inherits another's sideways scroll.
                    .id(SharedString::from(format!(
                        "issue-row-{number}-labels-{pid:?}"
                    )))
                    .w_full()
                    .min_w_0()
                    .h(px(CARD_ROW_HEIGHT))
                    .gap_1()
                    .items_center()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .when(issue.blocked_by_count > 0, |row| {
                        row.child(render_blocked_badge(issue.blocked_by_count, cx))
                    })
                    .when(issue.sub_issues_total > 0, |row| {
                        row.child(
                            h_flex()
                                .flex_shrink_0()
                                .h(px(20.0))
                                .px(px(7.0))
                                .gap(px(4.0))
                                .items_center()
                                .rounded_full()
                                .border_1()
                                .border_color(palette.element_border)
                                .bg(palette.element)
                                .text_size(px(11.0))
                                .font_medium()
                                .text_color(palette.text_muted)
                                .child(Icon::new(LucideIcon::ListChecks).size(px(11.0)))
                                .child(format!(
                                    "{}/{}",
                                    issue.sub_issues_completed, issue.sub_issues_total
                                )),
                        )
                    })
                    .when_some(issue.parent.as_ref(), |row, p| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .h(px(20.0))
                                .px(px(7.0))
                                .rounded_full()
                                .border_1()
                                .border_color(palette.border)
                                .bg(palette.elevated)
                                .flex()
                                .items_center()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child(format!("Parent #{}", p.number)),
                        )
                    })
                    .children(render_labels_row(&issue.labels, cx)),
            );

        div()
            .id(("issue-list-slot", number as usize))
            .w_full()
            .px_3()
            .when(is_first, |d| d.pt_3())
            .map(|d| if is_last { d.pb_3() } else { d.pb_2() })
            .child(
                v_flex()
                    .id(SharedString::from(format!("issue-row-{number}")))
                    .test_support()
                    .w_full()
                    .rounded(radius)
                    .border_1()
                    .border_color(if is_highlighted {
                        palette.focus_ring
                    } else {
                        palette.border
                    })
                    .bg(if is_highlighted {
                        palette.elevated
                    } else {
                        palette.surface
                    })
                    .overflow_hidden()
                    .cursor_pointer()
                    .when(!is_highlighted, |el| {
                        el.hover(|el| el.bg(palette.elevated).border_color(palette.element_border))
                    })
                    .active(|el| el.bg(palette.element_active))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.highlighted_issue_ix = Some(ix);
                        this.highlighted_issue_number = Some(number);
                        this.issue_stack.clear();
                        this.open_detail(number, cx);
                    }))
                    .draggable_github_link(DraggedGithubLink::issue(
                        number,
                        &issue.title,
                        &issue.url,
                    ))
                    .child(row_body),
            )
            .into_any_element()
    }

    fn render_create(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let radius = cx.theme().radius;
        let palette = OxideTheme::read(cx).palette;
        let pid = self.project_id;
        let md_ctx = MarkdownContext {
            project_id: pid,
            signed_images: &[],
            workspace_model: self.workspace_model.clone(),
            text_views: None,
        };

        let Some(chosen_opt) = &self.chosen_template else {
            // Template chooser step
            let templates = self.templates.clone();
            let first_tpl_focus = window
                .use_keyed_state("issue-tpl-focus-0", cx, |_, cx| {
                    cx.focus_handle().tab_stop(true)
                })
                .read(cx)
                .clone();
            let blank_tpl_focus = window
                .use_keyed_state("issue-tpl-blank-focus", cx, |_, cx| {
                    cx.focus_handle().tab_stop(true)
                })
                .read(cx)
                .clone();
            if let Some(tset) = &templates
                && std::mem::take(&mut self.pending_create_focus)
            {
                if !tset.templates.is_empty() {
                    first_tpl_focus.focus(window, cx);
                } else {
                    blank_tpl_focus.focus(window, cx);
                }
            }
            return v_flex()
                .id("issues-surface")
                .test_support()
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    let m = &ev.keystroke.modifiers;
                    if ev.keystroke.key == "escape"
                        && !m.control
                        && !m.platform
                        && !m.alt
                        && !m.shift
                    {
                        this.mode = IssuesMode::List;
                        this.focus_handle.focus(window, cx);
                        cx.notify();
                        cx.stop_propagation();
                    }
                }))
                .size_full()
                .bg(palette.background)
                .child(
                    h_flex()
                        .w_full()
                        .h_9()
                        .px_3()
                        .gap_2()
                        .items_center()
                        .border_b_1()
                        .border_color(palette.border)
                        .child(
                            Button::new("issue-tpl-back")
                                .ghost()
                                .xsmall()
                                .icon(IconName::ArrowLeft)
                                .label("Issues")
                                .cursor_pointer()
                                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                    if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                        this.mode = IssuesMode::List;
                                        this.focus_handle.focus(window, cx);
                                        cx.notify();
                                        cx.stop_propagation();
                                    }
                                }))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.mode = IssuesMode::List;
                                    this.focus_handle.focus(window, cx);
                                    cx.notify();
                                })),
                        ),
                )
                .child(if let Some(tset) = templates {
                    crate::shared::wire_vertical_arrow_focus_nav(
                        v_flex()
                            .id("issue-tpl-scroll")
                            .flex_1()
                            .min_h_0()
                            .p_3()
                            .gap_2()
                            .overflow_y_scrollbar(),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child("Create new issue"),
                    )
                    .children(tset.templates.into_iter().enumerate().map(|(idx, tpl)| {
                        let tpl_pick = tpl.clone();
                        let tpl_pick_key = tpl.clone();
                        let tpl_focus = if idx == 0 {
                            first_tpl_focus.clone()
                        } else {
                            window
                                .use_keyed_state(
                                    SharedString::from(format!("issue-tpl-focus-{idx}")),
                                    cx,
                                    |_, cx| cx.focus_handle().tab_stop(true),
                                )
                                .read(cx)
                                .clone()
                        };
                        let tpl_focused = crate::shared::is_keyboard_focus_visible(cx)
                            && tpl_focus.is_focused(window);
                        h_flex()
                            .id(SharedString::from(format!("issue-tpl-{idx}")))
                            .test_support()
                            .track_focus(&tpl_focus)
                            .w_full()
                            .py_2p5()
                            .px_2()
                            .gap_3()
                            .items_center()
                            .justify_between()
                            .rounded(radius)
                            .border_1()
                            .border_color(if tpl_focused {
                                palette.focus_ring
                            } else {
                                palette.border
                            })
                            .when(tpl_focused, |el| el.bg(palette.elevated))
                            .cursor_pointer()
                            .when(!tpl_focused, |el| el.hover(|s| s.bg(palette.elevated)))
                            .active(|s| s.bg(palette.element_active))
                            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                    this.select_template(Some(tpl_pick_key.clone()), window, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_template(Some(tpl_pick.clone()), window, cx);
                            }))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(palette.text_bright)
                                            .child(tpl.name),
                                    )
                                    .when(!tpl.description.is_empty(), |col| {
                                        col.child(
                                            div()
                                                .text_xs()
                                                .text_color(palette.text_muted)
                                                .child(tpl.description),
                                        )
                                    }),
                            )
                            .child(
                                Icon::new(LucideIcon::ArrowRight)
                                    .xsmall()
                                    .text_color(palette.text_muted),
                            )
                    }))
                    .child({
                        let blank_focused = crate::shared::is_keyboard_focus_visible(cx)
                            && blank_tpl_focus.is_focused(window);
                        h_flex()
                            .id("issue-tpl-blank")
                            .test_support()
                            .track_focus(&blank_tpl_focus)
                            .w_full()
                            .py_2p5()
                            .px_2()
                            .gap_3()
                            .items_center()
                            .justify_between()
                            .rounded(radius)
                            .border_1()
                            .border_color(if blank_focused {
                                palette.focus_ring
                            } else {
                                palette.border
                            })
                            .when(blank_focused, |el| el.bg(palette.elevated))
                            .cursor_pointer()
                            .when(!blank_focused, |el| el.hover(|s| s.bg(palette.elevated)))
                            .active(|s| s.bg(palette.element_active))
                            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                    this.select_template(None, window, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.select_template(None, window, cx);
                            }))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.0))
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(palette.text_bright)
                                                    .child("Blank issue"),
                                            )
                                            .when(!tset.blank_issues_enabled, |row| {
                                                row.child(
                                                    div()
                                                        .px_1p5()
                                                        .rounded_full()
                                                        .border_1()
                                                        .border_color(palette.element_border)
                                                        .text_size(px(10.5))
                                                        .text_color(palette.text_muted)
                                                        .child("Maintainers only"),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.text_muted)
                                            .child("Create a new issue from scratch"),
                                    ),
                            )
                            .child(
                                Icon::new(LucideIcon::ArrowRight)
                                    .xsmall()
                                    .text_color(palette.text_muted),
                            )
                    })
                    .children(
                        tset.contact_links
                            .into_iter()
                            .enumerate()
                            .map(|(idx, link)| {
                                let wm = self.workspace_model.clone();
                                let url = link.url.clone();
                                h_flex()
                                    .id(SharedString::from(format!("issue-contact-{idx}")))
                                    .w_full()
                                    .py_2p5()
                                    .px_2()
                                    .gap_3()
                                    .items_center()
                                    .justify_between()
                                    .rounded(radius)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(palette.elevated))
                                    .active(|s| s.bg(palette.element_active))
                                    .on_click(move |_, window, cx| {
                                        wm.update(cx, |m, cx| {
                                            m.open_external_link(&url, window, cx)
                                        });
                                    })
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(palette.text_bright)
                                                    .child(link.name),
                                            )
                                            .when(!link.about.is_empty(), |col| {
                                                col.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(palette.text_muted)
                                                        .child(link.about),
                                                )
                                            }),
                                    )
                                    .child(
                                        Icon::new(IconName::ExternalLink)
                                            .xsmall()
                                            .text_color(palette.text_muted),
                                    )
                            }),
                    )
                    .into_any_element()
                } else {
                    render_templates_skeleton("issues", cx)
                })
                .into_any_element();
        };

        // Issue form step
        if std::mem::take(&mut self.pending_create_focus) {
            self.create_title_input
                .update(cx, |s, cx| s.focus(window, cx));
        }
        let has_templates = self
            .templates
            .as_ref()
            .is_some_and(|t| !t.templates.is_empty() || !t.contact_links.is_empty());
        let heading = chosen_opt
            .as_ref()
            .map(|t| format!("New issue: {}", t.name))
            .unwrap_or_else(|| "New issue".to_string());
        let form_elements = chosen_opt.as_ref().and_then(|t| t.form.as_ref()).cloned();

        let entity_preview = cx.entity();
        let entity_submit = cx.entity();
        let entity_assignee = cx.entity();
        let entity_label = cx.entity();
        let selected_labels_for_card: Vec<PullRequestLabel> = self
            .create_labels
            .iter()
            .map(|name| {
                self.candidates
                    .as_ref()
                    .and_then(|c| c.labels.iter().find(|l| &l.name == name).cloned())
                    .unwrap_or_else(|| PullRequestLabel {
                        name: name.clone(),
                        color: String::new(),
                    })
            })
            .collect();

        v_flex()
            .id("issues-surface")
            .test_support()
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let m = &ev.keystroke.modifiers;
                if ev.keystroke.key == "enter" && crate::shared::is_mod_key(m) && !m.alt {
                    this.submit_create(cx);
                    cx.stop_propagation();
                } else if ev.keystroke.key == "escape"
                    && !m.control
                    && !m.platform
                    && !m.alt
                    && !m.shift
                {
                    this.mode = IssuesMode::List;
                    this.focus_handle.focus(window, cx);
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(
                |this, _: &gpui_kit::component::input::Escape, window, cx| {
                    this.mode = IssuesMode::List;
                    this.focus_handle.focus(window, cx);
                    cx.notify();
                    cx.stop_propagation();
                },
            ))
            .size_full()
            .bg(palette.background)
            .child(
                h_flex()
                    .w_full()
                    .h_9()
                    .px_3()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(palette.border)
                    .child(
                        Button::new("issue-create-back")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowLeft)
                            .label(if has_templates { "Templates" } else { "Issues" })
                            .disabled(self.submitting)
                            .when(!self.submitting, |b| b.cursor_pointer())
                            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                    if has_templates {
                                        this.chosen_template = None;
                                        this.pending_create_focus = true;
                                    } else {
                                        this.mode = IssuesMode::List;
                                        this.focus_handle.focus(window, cx);
                                    }
                                    cx.notify();
                                    cx.stop_propagation();
                                }
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if has_templates {
                                    this.chosen_template = None;
                                    this.pending_create_focus = true;
                                } else {
                                    this.mode = IssuesMode::List;
                                    this.focus_handle.focus(window, cx);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .id("issue-create-scroll")
                    .flex_1()
                    .min_h_0()
                    .p_3()
                    .gap_3()
                    .overflow_y_scrollbar()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(render_issue_state_icon(IssuePhase::Open, 16.0, cx))
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(heading),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child("Add a title *"),
                            )
                            .child(Input::new(&self.create_title_input).small()),
                    )
                    .child(if let Some(elements) = form_elements {
                        self.render_template_form_fields(&elements, &md_ctx, cx)
                    } else {
                        v_flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child("Description"),
                            )
                            .child(render_markdown_editor(
                                MarkdownEditorProps {
                                    id_prefix: "issue-create-md",
                                    textarea: &self.create_body_input,
                                    preview_active: self.create_body_preview,
                                    disabled: self.submitting,
                                    md: md_ctx,
                                    on_toggle_preview: Arc::new(move |preview, _, cx| {
                                        entity_preview.update(cx, |this, cx| {
                                            this.create_body_preview = preview;
                                            cx.notify();
                                        });
                                    }),
                                    on_submit: Some(Arc::new(move |_, cx| {
                                        entity_submit.update(cx, |this, cx| {
                                            this.submit_create(cx);
                                        });
                                    })),
                                },
                                cx,
                            ))
                            .into_any_element()
                    })
                    .child(render_people_card(
                        PeopleCardProps {
                            id_prefix: "issue-create",
                            project_id: pid,
                            editable: true,
                            busy: self.submitting,
                            viewer: "",
                            author: "",
                            assignees: &self.create_assignees,
                            labels: &selected_labels_for_card,
                            reviewers: None,
                            show_convert_to_draft: false,
                            candidates: self.candidates.as_ref(),
                            reviewer_filter: None,
                            assignee_filter: &self.assignee_filter_input,
                            label_filter: &self.label_filter_input,
                            on_toggle_reviewer: None,
                            on_toggle_assignee: Rc::new(move |user, add, cx| {
                                entity_assignee.update(cx, |this, cx| {
                                    if add {
                                        if !this.create_assignees.contains(&user) {
                                            this.create_assignees.push(user);
                                        }
                                    } else {
                                        this.create_assignees.retain(|u| u != &user);
                                    }
                                    cx.notify();
                                });
                            }),
                            on_toggle_label: Rc::new(move |lbl, add, cx| {
                                entity_label.update(cx, |this, cx| {
                                    if add {
                                        if !this.create_labels.contains(&lbl) {
                                            this.create_labels.push(lbl);
                                        }
                                    } else {
                                        this.create_labels.retain(|l| l != &lbl);
                                    }
                                    cx.notify();
                                });
                            }),
                            on_convert_to_draft: None,
                        },
                        cx,
                    ))
                    .when_some(self.error.clone(), |col, err| {
                        col.child(div().text_xs().text_color(palette.error).child(err))
                    })
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("issue-create-cancel")
                                    .outline()
                                    .small()
                                    .disabled(self.submitting)
                                    .label("Cancel")
                                    .on_key_down(cx.listener(
                                        |this, ev: &KeyDownEvent, window, cx| {
                                            if matches!(
                                                ev.keystroke.key.as_str(),
                                                "enter" | "space"
                                            ) {
                                                this.mode = IssuesMode::List;
                                                this.focus_handle.focus(window, cx);
                                                cx.notify();
                                                cx.stop_propagation();
                                            }
                                        },
                                    ))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.mode = IssuesMode::List;
                                        this.focus_handle.focus(window, cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("issue-create-submit")
                                    .primary()
                                    .small()
                                    .disabled(self.submitting)
                                    .material_loading(
                                        "issue-create-submit-spinner",
                                        self.submitting,
                                        None,
                                        if self.submitting {
                                            "Creating…"
                                        } else {
                                            "Create issue"
                                        },
                                        Size::Small,
                                    )
                                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                            this.submit_create(cx);
                                            cx.stop_propagation();
                                        }
                                    }))
                                    .on_click(cx.listener(|this, _, _, cx| this.submit_create(cx))),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_template_form_fields(
        &self,
        elements: &[FormElement],
        md_ctx: &MarkdownContext<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let children: Vec<AnyElement> =
            elements
                .iter()
                .enumerate()
                .map(|(idx, el)| match el {
                    FormElement::Markdown { value } => render_markdown(
                        SharedString::from(format!("issue-form-md-{idx}")),
                        value,
                        md_ctx,
                        cx,
                    ),
                    FormElement::Input {
                        id,
                        label,
                        description,
                        required,
                        ..
                    } => {
                        let input = self.form_inputs.get(id).cloned();
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(if *required {
                                        format!("{label} *")
                                    } else {
                                        label.clone()
                                    }),
                            )
                            .when(!description.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(description.clone()),
                                )
                            })
                            .when_some(input, |col, inp| col.child(Input::new(&inp).small()))
                            .into_any_element()
                    }
                    FormElement::Textarea {
                        id,
                        label,
                        description,
                        required,
                        ..
                    } => {
                        let ta = self.form_textareas.get(id).cloned();
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(if *required {
                                        format!("{label} *")
                                    } else {
                                        label.clone()
                                    }),
                            )
                            .when(!description.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(description.clone()),
                                )
                            })
                            .when_some(ta, |col, t| {
                                col.child(gpui_kit::component::input::Textarea::new(&t).small())
                            })
                            .into_any_element()
                    }
                    FormElement::Dropdown {
                        id,
                        label,
                        description,
                        options,
                        multiple,
                        required,
                        ..
                    } => {
                        let answer = self.form_answers.get(id).cloned();
                        let fid = id.clone();
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(if *required {
                                        format!("{label} *")
                                    } else {
                                        label.clone()
                                    }),
                            )
                            .when(!description.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(description.clone()),
                                )
                            })
                            .child(v_flex().gap_1().children(options.iter().enumerate().map(
                                |(opt_idx, opt)| {
                                    let opt_val = opt.clone();
                                    let fid_opt = fid.clone();
                                    let is_multi = *multiple;
                                    let checked = match &answer {
                                        Some(FormAnswer::Multi(v)) => v.contains(&opt_val),
                                        Some(FormAnswer::Text(v)) => v == &opt_val,
                                        _ => false,
                                    };
                                    Checkbox::new(SharedString::from(format!(
                                        "issue-form-dd-{idx}-{opt_idx}"
                                    )))
                                    .checked(checked)
                                    .label(opt.clone())
                                    .on_click(cx.listener(move |this, next: &bool, _, cx| {
                                        if is_multi {
                                            let entry = this
                                                .form_answers
                                                .entry(fid_opt.clone())
                                                .or_insert_with(|| FormAnswer::Multi(Vec::new()));
                                            if let FormAnswer::Multi(list) = entry {
                                                if *next {
                                                    if !list.contains(&opt_val) {
                                                        list.push(opt_val.clone());
                                                    }
                                                } else {
                                                    list.retain(|x| x != &opt_val);
                                                }
                                            }
                                        } else {
                                            this.form_answers.insert(
                                                fid_opt.clone(),
                                                FormAnswer::Text(if *next {
                                                    opt_val.clone()
                                                } else {
                                                    String::new()
                                                }),
                                            );
                                        }
                                        cx.notify();
                                    }))
                                },
                            )))
                            .into_any_element()
                    }
                    FormElement::Checkboxes {
                        id,
                        label,
                        description,
                        options,
                    } => {
                        let checks = match self.form_answers.get(id) {
                            Some(FormAnswer::Checks(c)) => c.clone(),
                            _ => vec![false; options.len()],
                        };
                        let fid = id.clone();
                        let len = options.len();
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(label.clone()),
                            )
                            .when(!description.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(description.clone()),
                                )
                            })
                            .child(v_flex().gap_1().children(options.iter().enumerate().map(
                                |(opt_idx, opt)| {
                                    let fid_opt = fid.clone();
                                    let checked = checks.get(opt_idx).copied().unwrap_or(false);
                                    let lbl = if opt.required {
                                        format!("{} *", opt.label)
                                    } else {
                                        opt.label.clone()
                                    };
                                    Checkbox::new(SharedString::from(format!(
                                        "issue-form-cb-{idx}-{opt_idx}"
                                    )))
                                    .checked(checked)
                                    .label(lbl)
                                    .on_click(cx.listener(move |this, next: &bool, _, cx| {
                                        let entry = this
                                            .form_answers
                                            .entry(fid_opt.clone())
                                            .or_insert_with(|| {
                                                FormAnswer::Checks(vec![false; len])
                                            });
                                        if let FormAnswer::Checks(vec) = entry {
                                            if vec.len() < len {
                                                vec.resize(len, false);
                                            }
                                            vec[opt_idx] = *next;
                                        }
                                        cx.notify();
                                    }))
                                },
                            )))
                            .into_any_element()
                    }
                })
                .collect();

        v_flex()
            .w_full()
            .gap_3()
            .children(children)
            .into_any_element()
    }

    fn render_issue_header(
        &self,
        props: IssueHeaderProps<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let IssueHeaderProps {
            pid,
            number,
            phase,
            title,
            author,
            created_at,
            blocked_by_count,
            parent,
            labels,
            editable,
            status,
            statuses,
        } = props;
        let state_badge = render_issue_state_badge(
            "issue-detail-state".into(),
            phase,
            status,
            !statuses.is_empty(),
            cx,
        );
        let state_control = if statuses.is_empty() {
            state_badge
        } else {
            self.render_status_menu(number, phase, state_badge, status, statuses, cx)
        };
        let mono_font = cx.theme().mono_font_family.clone();
        let palette = OxideTheme::read(cx).palette;

        let title_row = if self.editing_title {
            h_flex()
                .w_full()
                .gap_1p5()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&self.edit_title_input).small()),
                )
                .child(
                    Button::new("issue-title-save")
                        .primary()
                        .xsmall()
                        .disabled(self.submitting)
                        .material_loading(
                            "issue-title-save-spinner",
                            self.submitting,
                            None,
                            if self.submitting { "Saving…" } else { "Save" },
                            Size::XSmall,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.save_title_edit(number, cx);
                        })),
                )
                .child(
                    Button::new("issue-title-cancel")
                        .ghost()
                        .xsmall()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.editing_title = false;
                            cx.notify();
                        })),
                )
        } else {
            let title_owned = title.to_string();
            h_flex()
                .w_full()
                .gap_1()
                .items_start()
                .child(
                    div()
                        .id("issue-detail-title")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .text_base()
                        .font_semibold()
                        .text_color(palette.text_bright)
                        .child(title.to_string()),
                )
                .when(editable, |row| {
                    row.child(
                        Button::new("issue-title-edit-btn")
                            .ghost()
                            .xsmall()
                            .icon(LucideIcon::Pencil)
                            .tooltip("Edit title")
                            .disabled(self.submitting)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let title = title_owned.clone();
                                this.edit_title_input
                                    .update(cx, |s, cx| s.set_value(title, window, cx));
                                this.editing_title = true;
                                cx.notify();
                            })),
                    )
                })
        };

        let parent_chip = parent.map(|parent| {
            let p_phase = issue_phase(&parent.state, &parent.state_reason);
            let p_clone = parent.clone();
            h_flex()
                .id("issue-parent-pill")
                .test_support()
                .flex_shrink_0()
                .max_w(px(220.0))
                .h(px(20.0))
                .px(px(7.0))
                .gap_1()
                .items_center()
                .rounded_full()
                .border_1()
                .border_color(palette.border)
                .bg(palette.elevated)
                .text_size(px(11.0))
                .cursor_pointer()
                .hover(|s| s.border_color(palette.element_border))
                .active(|s| s.bg(palette.element_active))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_linked_issue(&p_clone, window, cx);
                }))
                .child(render_issue_state_icon(p_phase, 11.0, cx))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(palette.text)
                        .child(parent.title),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(mono_font)
                        .text_color(palette.text_disabled)
                        .child(format!("#{}", parent.number)),
                )
        });

        v_flex()
            .id("issue-detail-header-meta")
            .test_support()
            .w_full()
            .flex_shrink_0()
            .px_3()
            .pt_3()
            .pb_2()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .h(px(CARD_ROW_HEIGHT))
                    .gap_2()
                    .items_center()
                    .child(state_control)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .gap_1p5()
                            .items_center()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(render_avatar(author, 16.0, pid, cx))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(author.to_string()),
                            )
                            .when(!created_at.is_empty(), |r| {
                                r.child(div().flex_shrink_0().child(format_opened_ago(created_at)))
                            }),
                    )
                    .when(blocked_by_count > 0, |row| {
                        row.child(render_blocked_badge(blocked_by_count, cx))
                    }),
            )
            .child(title_row)
            .child(
                h_flex()
                    // Per issue, so one never inherits another's sideways scroll.
                    .id(("issue-detail-labels", self.detail_scroll_generation))
                    .w_full()
                    .min_w_0()
                    .h(px(CARD_ROW_HEIGHT))
                    .gap_1()
                    .items_center()
                    .overflow_x_scroll()
                    .children(parent_chip)
                    .children(render_labels_row(labels, cx)),
            )
            .into_any_element()
    }

    /// The state badge as the button that changes the status, as on GitHub.
    fn render_status_menu(
        &self,
        number: u32,
        phase: IssuePhase,
        badge: AnyElement,
        status: Option<&IssueStatus>,
        statuses: &[IssueStatus],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let surface = cx.entity();
        let open_surface = cx.entity();
        // A closed issue without a status is checked by why it was closed.
        let current_name = match (status, phase) {
            (Some(status), _) => Some(status.name.clone()),
            (None, IssuePhase::Completed) => Some("Done".to_string()),
            (None, IssuePhase::NotPlanned) => Some("Not planned".to_string()),
            (None, IssuePhase::Open) => None,
        };
        let current = statuses
            .iter()
            .find(|s| Some(&s.name) == current_name.as_ref())
            .map(|s| s.id.clone());
        let duplicate_invalid = self.duplicate_invalid;
        let menu_focus = self.status_menu_focus.clone();
        let content_focus = menu_focus.clone();
        let statuses = statuses.to_vec();
        let duplicate_input = self.duplicate_input.clone();
        let duplicate_prompt_open = self.duplicate_prompt_open;

        Popover::new("issue-status-popover")
            .track_focus(&menu_focus)
            .open(self.status_menu_open)
            .on_open_change(move |open, _, cx| {
                open_surface.update(cx, |this, cx| {
                    this.status_menu_open = *open;
                    this.duplicate_prompt_open = false;
                    cx.notify();
                });
            })
            .trigger(
                Button::new("issue-status-trigger")
                    .ghost()
                    .xsmall()
                    .p_0()
                    .h(px(CARD_ROW_HEIGHT))
                    .disabled(self.submitting)
                    .child(badge),
            )
            .content(move |_, _, cx| {
                let palette = OxideTheme::read(cx).palette;
                let row = |status: &IssueStatus, cx: &gpui_kit::App| {
                    let selected = current.as_ref() == Some(&status.id);
                    let phase = if is_closing_status(&status.name) {
                        IssuePhase::Completed
                    } else {
                        IssuePhase::Open
                    };
                    let (icon, _, color) = issue_status_look(Some(&status.name), phase, cx);
                    let surface = surface.clone();
                    let id = status.id.clone();
                    let duplicate = status.name == "Duplicate";
                    Button::new(SharedString::from(format!("issue-status-{}", status.id)))
                        .ghost()
                        .small()
                        .w_full()
                        .selected(selected)
                        .child(
                            h_flex()
                                .w_full()
                                .gap_2()
                                .items_center()
                                .child(div().w(px(14.0)).when(selected, |mark| {
                                    mark.child(Icon::new(IconName::Check).size(px(14.0)))
                                }))
                                .child(icon.size(px(14.0)).text_color(color))
                                .child(status.name.clone()),
                        )
                        .on_click(move |_, window, cx| {
                            surface.update(cx, |this, cx| {
                                if duplicate {
                                    this.duplicate_prompt_open = true;
                                    this.duplicate_invalid = false;
                                    this.duplicate_input.update(cx, |input, cx| {
                                        input.set_value("", window, cx);
                                        input.focus(window, cx);
                                    });
                                    cx.notify();
                                } else {
                                    this.set_status(number, id.clone(), None, cx);
                                }
                            });
                        })
                };
                let (closing, open): (Vec<_>, Vec<_>) = statuses
                    .iter()
                    .partition(|status| is_closing_status(&status.name));
                let duplicate_id = closing
                    .iter()
                    .find(|status| status.name == "Duplicate")
                    .map(|status| status.id.clone());
                let surface_for_input = surface.clone();
                crate::shared::wire_vertical_arrow_focus_nav(
                    v_flex()
                        .w(px(220.0))
                        .gap(px(2.0))
                        .track_focus(&content_focus),
                )
                .children(open.iter().map(|status| row(status, cx)))
                .when(!closing.is_empty(), |menu| {
                    menu.child(
                        div()
                            .mt_1()
                            .pt_2()
                            .px_2()
                            .border_t_1()
                            .border_color(palette.border)
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text_muted)
                            .child("Close issue as"),
                    )
                    .children(closing.iter().map(|status| row(status, cx)))
                })
                .when_some(
                    duplicate_id.filter(|_| duplicate_prompt_open),
                    |menu, status_id| {
                        menu.child(
                            div()
                                .px_2()
                                .pt_1()
                                .on_key_down(move |event: &KeyDownEvent, _, cx| {
                                    if event.keystroke.key != "enter" {
                                        return;
                                    }
                                    surface_for_input.update(cx, |this, cx| {
                                        let text = this.duplicate_input.read(cx).value();
                                        let other = text.trim().trim_start_matches('#').parse();
                                        match other {
                                            Ok(other) if other != number => this.set_status(
                                                number,
                                                status_id.clone(),
                                                Some(other),
                                                cx,
                                            ),
                                            _ => {
                                                this.duplicate_invalid = true;
                                                cx.notify();
                                            }
                                        }
                                    });
                                })
                                .child(Input::new(&duplicate_input).small())
                                .when(duplicate_invalid, |prompt| {
                                    prompt.child(
                                        div()
                                            .id("issue-duplicate-error")
                                            .test_support()
                                            .pt_1()
                                            .text_xs()
                                            .text_color(palette.error)
                                            .child("Enter another issue's number"),
                                    )
                                }),
                        )
                    },
                )
            })
            .into_any_element()
    }

    fn render_issue_detail_tabs(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let count = self
            .detail_cache
            .as_ref()
            .map_or(0, |c| c.conversation_count);
        let surface = cx.entity();
        let compact_surface = cx.entity();
        render_detail_tabs(
            DetailTabsProps {
                id: "issue-detail-tabs",
                tabs: IssueDetailTab::ALL
                    .map(|tab| DetailTab {
                        id: tab.id(),
                        icon_id: tab.icon_id(),
                        icon: tab.icon(),
                        label: tab.label(),
                        count: (tab == IssueDetailTab::Conversation)
                            .then_some(("issue-conversation-count", count)),
                    })
                    .into(),
                focus: self.detail_tabs_focus.clone(),
                surface_focus: self.focus_handle.clone(),
                selected: IssueDetailTab::ALL
                    .iter()
                    .position(|&tab| tab == self.detail_tab)
                    .unwrap_or_default(),
                compact: self.detail_tabs_compact,
                on_select: Rc::new(move |ix, cx| {
                    if let Some(&tab) = IssueDetailTab::ALL.get(ix) {
                        surface.update(cx, |this, cx| this.set_detail_tab(tab, cx));
                    }
                }),
                on_compact_change: Rc::new(move |compact, cx| {
                    compact_surface.update(cx, |this, cx| {
                        if this.detail_tabs_compact != compact {
                            this.detail_tabs_compact = compact;
                            cx.notify();
                        }
                    });
                }),
            },
            window,
            cx,
        )
    }

    fn render_detail(
        &mut self,
        number: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mono_font = cx.theme().mono_font_family.clone();
        let palette = OxideTheme::read(cx).palette;
        let pid = self.project_id;
        // Strictly gate detail rendering so a previous issue's detail can never render here.
        let detail = self.detail.as_ref().filter(|d| d.number == number).cloned();
        let summary = if detail.is_none() {
            self.issues.iter().find(|i| i.number == number).cloned()
        } else {
            None
        };
        let header_url = detail
            .as_ref()
            .map(|d| d.url.clone())
            .or_else(|| summary.as_ref().map(|s| s.url.clone()))
            .filter(|u| !u.is_empty());
        let back_label = if self.issue_stack.len() > 1 {
            format!("#{}", self.issue_stack[self.issue_stack.len() - 2])
        } else {
            "Issues".to_string()
        };

        let nav = h_flex()
            .w_full()
            .min_h(px(40.0))
            .px_3()
            .py_1p5()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(palette.border)
            .child(
                Button::new("issue-detail-back")
                    .ghost()
                    .small()
                    // The button pads 8px; pull it back so the arrow sits on the 12px inset.
                    .ml_neg_2()
                    .icon(IconName::ArrowLeft)
                    .label(back_label)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.navigate_back_from_detail(Some(window), cx);
                    }))
                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            this.navigate_back_from_detail(Some(window), cx);
                            cx.stop_propagation();
                        }
                    })),
            )
            .child(div().flex_1())
            .child(
                div()
                    .font_family(mono_font)
                    .text_xs()
                    .text_color(palette.text_disabled)
                    .flex_shrink_0()
                    .child(format!("#{number}")),
            )
            .when_some(header_url, |row, url| {
                let url_copy = url.clone();
                let url_open = url;
                let wm = self.workspace_model.clone();
                row.child(
                    h_flex()
                        .gap(px(2.0))
                        .items_center()
                        .flex_shrink_0()
                        .child(
                            Button::new("issue-copy-link")
                                .ghost()
                                .xsmall()
                                .icon(if self.copied_link {
                                    Icon::new(IconName::Check)
                                } else {
                                    Icon::new(LucideIcon::Link)
                                })
                                .tooltip(if self.copied_link {
                                    "Copied link"
                                } else {
                                    "Copy link"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.copy_link(&url_copy, cx);
                                })),
                        )
                        .child(
                            Button::new("issue-open-github")
                                .ghost()
                                .xsmall()
                                .icon(LucideIcon::Github)
                                .tooltip("Open this issue on GitHub")
                                .on_click(move |_, window, cx| {
                                    wm.update(cx, |m, cx| {
                                        m.open_external_link(&url_open, window, cx)
                                    });
                                }),
                        ),
                )
            });

        let header = if let Some(d) = &detail {
            Some(self.render_issue_header(
                IssueHeaderProps {
                    pid,
                    number,
                    phase: issue_phase(&d.state, &d.state_reason),
                    title: &d.title,
                    author: &d.author,
                    created_at: &d.created_at,
                    blocked_by_count: d.blocked_by_count,
                    parent: d.parent.clone(),
                    labels: &d.labels,
                    editable: true,
                    status: d.status.as_ref(),
                    statuses: &d.statuses,
                },
                cx,
            ))
        } else {
            summary.as_ref().map(|s| {
                self.render_issue_header(
                    IssueHeaderProps {
                        pid,
                        number,
                        phase: issue_phase(&s.state, &s.state_reason),
                        title: &s.title,
                        author: &s.author,
                        created_at: &s.created_at,
                        blocked_by_count: s.blocked_by_count,
                        parent: s.parent.clone(),
                        labels: &s.labels,
                        editable: false,
                        status: s.status.as_ref(),
                        statuses: &[],
                    },
                    cx,
                )
            })
        };
        let has_header = header.is_some();
        if let Some(d) = &detail
            && self.detail_cache.is_none()
        {
            self.detail_cache = Some(IssueDetailCache::from_detail(d));
        }
        // Also while loading under a known header, so the content does not shift when it arrives.
        let tabs = (detail.is_some() || (self.detail_loading && has_header))
            .then(|| self.render_issue_detail_tabs(window, cx));

        let body_and_footer = if let Some(d) = detail {
            self.sync_detail_slots();

            let phase = issue_phase(&d.state, &d.state_reason);
            let is_open = phase == IssuePhase::Open;
            let callbacks = self.timeline_callbacks(cx);
            let has_comment_draft = !self.comment_input.read(cx).value().trim().is_empty();

            let list_state = self.detail_list_state.clone();
            let surface = cx.entity();

            let scroll_area = div()
                .id(("issue-detail-scroll", self.detail_scroll_generation))
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(
                    list(list_state.clone(), move |ix, _window, cx| {
                        let callbacks = callbacks.clone();
                        surface.update(cx, |this, cx| {
                            div()
                                .w_full()
                                .when(ix == 0, |row| row.pt_3())
                                .child(this.render_issue_detail_slot(number, ix, &callbacks, cx))
                                .into_any_element()
                        })
                    })
                    .size_full(),
                )
                .child(Scrollbar::vertical(&list_state));

            // Sticky footer
            let footer = if is_open {
                let entity_close = cx.entity();
                let entity_menu = cx.entity();
                let current_reason = self.close_reason;
                let main_label: SharedString = if has_comment_draft {
                    "Close with comment".into()
                } else if current_reason == IssueCloseReason::NotPlanned {
                    "Close as not planned".into()
                } else {
                    "Close as completed".into()
                };

                v_flex()
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .bg(palette.surface)
                    .border_t_1()
                    .border_color(palette.border)
                    .child(render_split_button(
                        SplitButtonProps {
                            id_prefix: "issue-close-split".into(),
                            label: if self.submitting {
                                "Closing…".into()
                            } else {
                                main_label
                            },
                            icon: None,
                            disabled: self.submitting,
                            loading: self.submitting,
                            menu_disabled: self.submitting,
                            risky: false,
                            tooltip: None,
                            menu_open: None,
                            on_menu_open_change: None,
                            on_click: Rc::new(move |window, cx| {
                                entity_close.update(cx, |this, cx| {
                                    this.close_or_reopen(number, false, current_reason, window, cx);
                                });
                            }),
                            menu_content: Rc::new(move |window, cx| {
                                let e1 = entity_menu.clone();
                                let e2 = entity_menu.clone();
                                v_flex()
                                    .w_full()
                                    .gap_1()
                                    .child(
                                        div()
                                            .px_2()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(palette.text_muted)
                                            .child("Close reason"),
                                    )
                                    .child(render_split_menu_item(
                                        "issue-close-completed",
                                        "Close as completed",
                                        "Done, closed, fixed, resolved",
                                        current_reason == IssueCloseReason::Completed,
                                        false,
                                        false,
                                        Rc::new(move |window, cx| {
                                            e1.update(cx, |this, cx| {
                                                this.close_reason = IssueCloseReason::Completed;
                                                this.close_or_reopen(
                                                    number,
                                                    false,
                                                    IssueCloseReason::Completed,
                                                    window,
                                                    cx,
                                                );
                                            });
                                        }),
                                        window,
                                        cx,
                                    ))
                                    .child(render_split_menu_item(
                                        "issue-close-not-planned",
                                        "Close as not planned",
                                        "Won't fix, can't repro, duplicate, stale",
                                        current_reason == IssueCloseReason::NotPlanned,
                                        false,
                                        false,
                                        Rc::new(move |window, cx| {
                                            e2.update(cx, |this, cx| {
                                                this.close_reason = IssueCloseReason::NotPlanned;
                                                this.close_or_reopen(
                                                    number,
                                                    false,
                                                    IssueCloseReason::NotPlanned,
                                                    window,
                                                    cx,
                                                );
                                            });
                                        }),
                                        window,
                                        cx,
                                    ))
                                    .into_any_element()
                            }),
                        },
                        window,
                        cx,
                    ))
                    .into_any_element()
            } else {
                v_flex()
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .gap_2()
                    .bg(palette.surface)
                    .border_t_1()
                    .border_color(palette.border)
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text_muted)
                            .child(render_issue_state_icon(phase, 14.0, cx))
                            .child(if phase == IssuePhase::NotPlanned {
                                "Closed as not planned"
                            } else {
                                "Closed as completed"
                            }),
                    )
                    .child(
                        Button::new("issue-reopen-btn")
                            .outline()
                            .small()
                            .w_full()
                            .disabled(self.submitting)
                            .material_loading(
                                "issue-reopen-btn-spinner",
                                self.submitting,
                                None,
                                if self.submitting {
                                    "Reopening…"
                                } else {
                                    "Reopen issue"
                                },
                                Size::Small,
                            )
                            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                    this.close_or_reopen(
                                        number,
                                        true,
                                        IssueCloseReason::Completed,
                                        window,
                                        cx,
                                    );
                                    cx.stop_propagation();
                                }
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_or_reopen(
                                    number,
                                    true,
                                    IssueCloseReason::Completed,
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .into_any_element()
            };

            v_flex()
                .id("issue-detail-loaded")
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(scroll_area)
                .child(footer)
                .into_any_element()
        } else if self.detail_loading {
            v_flex()
                .flex_1()
                .min_h_0()
                .p_3()
                .gap_3()
                .overflow_y_scrollbar()
                .id(("issue-detail-scroll", self.detail_scroll_generation))
                .child(render_issue_detail_skeleton("issue", !has_header, cx))
                .into_any_element()
        } else {
            div().into_any_element()
        };

        v_flex()
            .id("issues-surface")
            .test_support()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_detail_key_down))
            .capture_action(cx.listener(
                |this, _: &gpui_kit::component::input::Escape, window, cx| {
                    if this.editing_title {
                        this.editing_title = false;
                        this.focus_handle.focus(window, cx);
                        cx.notify();
                        cx.stop_propagation();
                    } else if this.editing_body {
                        this.editing_body = false;
                        this.focus_handle.focus(window, cx);
                        cx.notify();
                        cx.stop_propagation();
                    } else if this.editing_comment.is_some() {
                        this.editing_comment = None;
                        this.focus_handle.focus(window, cx);
                        cx.notify();
                        cx.stop_propagation();
                    } else if this.is_comment_focused(window, cx) {
                        this.focus_handle.focus(window, cx);
                        cx.stop_propagation();
                    }
                },
            ))
            .size_full()
            .bg(palette.background)
            .child(nav)
            .when_some(self.error.clone(), |col, err| {
                col.child(
                    div()
                        .px_3()
                        .py_1p5()
                        .text_xs()
                        .text_color(palette.error)
                        .child(err),
                )
            })
            .children(header)
            .children(tabs)
            .child(body_and_footer)
            .into_any_element()
    }

    fn render_issue_detail_slot(
        &mut self,
        number: u32,
        ix: usize,
        callbacks: &TimelineCallbacks,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(&slot) = self.detail_slots.get(ix) else {
            return div().id(("issue-slot-missing", ix)).into_any_element();
        };
        let (Some(d), Some(cache)) = (self.detail.as_ref(), self.detail_cache.as_ref()) else {
            return div().id(("issue-slot-empty", ix)).into_any_element();
        };
        let pid = self.project_id;

        match slot {
            IssueDetailSlot::DescriptionEditor => {
                let md_ctx = MarkdownContext {
                    project_id: pid,
                    signed_images: &d.signed_images,
                    workspace_model: self.workspace_model.clone(),
                    text_views: Some(Rc::clone(&self.markdown_views)),
                };
                let entity_body_preview = cx.entity();
                let entity_body_save = cx.entity();
                div()
                    .id(("issue-slot-desc-editor", number as usize))
                    .w_full()
                    .px_3()
                    .pb_3()
                    .child(
                        v_flex()
                            .w_full()
                            .gap_2()
                            .child(render_markdown_editor(
                                MarkdownEditorProps {
                                    id_prefix: "issue-body-edit-md",
                                    textarea: &self.edit_body_input,
                                    preview_active: self.edit_body_preview,
                                    disabled: self.submitting,
                                    md: md_ctx,
                                    on_toggle_preview: Arc::new(move |preview, _, cx| {
                                        entity_body_preview.update(cx, |this, cx| {
                                            this.edit_body_preview = preview;
                                            this.remeasure_slot(IssueDetailSlot::DescriptionEditor);
                                            cx.notify();
                                        });
                                    }),
                                    on_submit: Some(Arc::new(move |_, cx| {
                                        entity_body_save.update(cx, |this, cx| {
                                            this.save_body_edit(number, cx);
                                        });
                                    })),
                                },
                                cx,
                            ))
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .justify_end()
                                    .child(
                                        Button::new("issue-body-cancel")
                                            .ghost()
                                            .xsmall()
                                            .label("Cancel")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.editing_body = false;
                                                this.sync_detail_slots();
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("issue-body-save")
                                            .primary()
                                            .xsmall()
                                            .disabled(self.submitting)
                                            .material_loading(
                                                "issue-body-save-spinner",
                                                self.submitting,
                                                None,
                                                if self.submitting { "Saving…" } else { "Save" },
                                                Size::XSmall,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.save_body_edit(number, cx);
                                            })),
                                    ),
                            ),
                    )
                    .into_any_element()
            }

            IssueDetailSlot::DescriptionEmpty => div()
                .id("issue-detail-description")
                .test_support()
                .w_full()
                .px_3()
                .pb_2()
                .text_xs()
                .italic()
                .text_color(cx.theme().muted_foreground)
                .child("No description provided.")
                .into_any_element(),

            IssueDetailSlot::DescriptionBlock(block_idx) => {
                let Some(block) = cache.description_blocks.get(block_idx) else {
                    return div()
                        .id(("issue-slot-desc-blk", block_idx))
                        .into_any_element();
                };
                let compact_this = matches!(
                    block,
                    MarkdownBlock::Text {
                        compact_gap: true,
                        ..
                    }
                );
                let compact_next = matches!(
                    cache.description_blocks.get(block_idx + 1),
                    Some(MarkdownBlock::Text {
                        compact_gap: true,
                        ..
                    })
                );
                let pb = if compact_this && compact_next {
                    px(2.0)
                } else {
                    px(8.0)
                };
                let md_ctx = MarkdownContext {
                    project_id: pid,
                    signed_images: &d.signed_images,
                    workspace_model: self.workspace_model.clone(),
                    text_views: Some(Rc::clone(&self.markdown_views)),
                };
                let block_id = SharedString::from(format!("issue-desc-md-{number}-{block_idx}"));
                let body = div()
                    .w_full()
                    .px_3()
                    .pb(pb)
                    .child(render_markdown_block(block_id, block, &md_ctx, cx));
                if block_idx == 0 {
                    body.id("issue-detail-description")
                        .test_support()
                        .into_any_element()
                } else {
                    body.into_any_element()
                }
            }

            IssueDetailSlot::DescriptionFooter => {
                let body = d.body.clone();
                h_flex()
                    .id("issue-desc-reactions")
                    .test_support()
                    .w_full()
                    .px_3()
                    .pb_3()
                    .gap_2()
                    .items_start()
                    .justify_between()
                    .child(div().flex_1().min_w_0().child(render_reaction_bar(
                        "issue-desc",
                        &d.node_id,
                        &d.reactions,
                        &callbacks.on_toggle_reaction,
                        cx,
                    )))
                    .child(
                        Button::new("issue-body-edit-btn")
                            .ghost()
                            .xsmall()
                            .icon(LucideIcon::Pencil)
                            .label("Edit description")
                            .disabled(self.submitting)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let body = body.clone();
                                this.edit_body_input
                                    .update(cx, |s, cx| s.set_value(body, window, cx));
                                this.editing_body = true;
                                this.edit_body_preview = false;
                                this.sync_detail_slots();
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }

            IssueDetailSlot::SubIssues => div()
                .id(("issue-slot-sub", number as usize))
                .w_full()
                .px_3()
                .pb_3()
                .child(
                    self.render_linked_section(
                        "issue-sub",
                        "Sub-issues",
                        LucideIcon::ListChecks,
                        format!("{}/{}", d.sub_issues_completed, d.sub_issues_total),
                        &d.sub_issues,
                        self.sub_issues_open,
                        (d.sub_issues_total > 0)
                            .then_some((d.sub_issues_completed, d.sub_issues_total)),
                        |this, cx| {
                            this.sub_issues_open = !this.sub_issues_open;
                            this.remeasure_slot(IssueDetailSlot::SubIssues);
                            cx.notify();
                        },
                        cx,
                    ),
                )
                .into_any_element(),

            IssueDetailSlot::BlockedBy => div()
                .id(("issue-slot-blk-by", number as usize))
                .w_full()
                .px_3()
                .pb_3()
                .child(self.render_linked_section(
                    "issue-blk-by",
                    "Blocked by",
                    LucideIcon::OctagonMinus,
                    d.blocked_by.len().to_string(),
                    &d.blocked_by,
                    self.blocked_by_open,
                    None,
                    |this, cx| {
                        this.blocked_by_open = !this.blocked_by_open;
                        this.remeasure_slot(IssueDetailSlot::BlockedBy);
                        cx.notify();
                    },
                    cx,
                ))
                .into_any_element(),

            IssueDetailSlot::Blocking => div()
                .id(("issue-slot-blocking", number as usize))
                .w_full()
                .px_3()
                .pb_3()
                .child(self.render_linked_section(
                    "issue-blocking",
                    "Blocking",
                    LucideIcon::CircleAlert,
                    d.blocking.len().to_string(),
                    &d.blocking,
                    self.blocking_open,
                    None,
                    |this, cx| {
                        this.blocking_open = !this.blocking_open;
                        this.remeasure_slot(IssueDetailSlot::Blocking);
                        cx.notify();
                    },
                    cx,
                ))
                .into_any_element(),

            IssueDetailSlot::People => {
                let entity_assignee = cx.entity();
                let entity_label = cx.entity();
                div()
                    .id(("issue-slot-people", number as usize))
                    .w_full()
                    .px_3()
                    .pb_3()
                    .child(render_people_card(
                        PeopleCardProps {
                            id_prefix: "issue-detail",
                            project_id: pid,
                            editable: true,
                            busy: self.submitting,
                            viewer: &d.viewer,
                            author: &d.author,
                            assignees: &d.assignees,
                            labels: &d.labels,
                            reviewers: None,
                            show_convert_to_draft: false,
                            candidates: self.candidates.as_ref(),
                            reviewer_filter: None,
                            assignee_filter: &self.assignee_filter_input,
                            label_filter: &self.label_filter_input,
                            on_toggle_reviewer: None,
                            on_toggle_assignee: Rc::new(move |user, add, cx| {
                                entity_assignee.update(cx, |this, cx| {
                                    this.toggle_issue_assignee(number, user, add, cx);
                                });
                            }),
                            on_toggle_label: Rc::new(move |lbl, add, cx| {
                                entity_label.update(cx, |this, cx| {
                                    this.toggle_issue_label(number, lbl, add, cx);
                                });
                            }),
                            on_convert_to_draft: None,
                        },
                        cx,
                    ))
                    .into_any_element()
            }

            IssueDetailSlot::Timeline(tl_idx) => {
                let Some(item) = d.timeline.get(tl_idx) else {
                    return div().id(("issue-slot-tl", tl_idx)).into_any_element();
                };
                let has_truncated_row = d.timeline_truncated && !d.url.is_empty();
                let timeline_rows = d.timeline.len() + usize::from(has_truncated_row);
                let editing_ref = self
                    .editing_comment
                    .as_ref()
                    .map(|(id, input)| (id.as_str(), input, self.edit_comment_preview));
                let item_props = TimelineItemProps {
                    id_prefix: "issue-tl",
                    project_id: pid,
                    root_author: &d.author,
                    viewer: &d.viewer,
                    signed_images: &d.signed_images,
                    workspace_model: &self.workspace_model,
                    text_views: Some(Rc::clone(&self.markdown_views)),
                    editing_comment: editing_ref,
                    collapsed_comments: &self.collapsed_comments,
                    submitting: self.submitting,
                    callbacks,
                };
                div()
                    .id(("issue-slot-tl", tl_idx))
                    .w_full()
                    .px_3()
                    .child(render_timeline_item(
                        tl_idx,
                        timeline_rows,
                        item,
                        &item_props,
                        cx,
                    ))
                    .into_any_element()
            }

            IssueDetailSlot::TimelineTruncated => {
                let timeline_rows = d.timeline.len() + 1;
                div()
                    .id(("issue-slot-tl-trunc", number as usize))
                    .w_full()
                    .px_3()
                    .child(render_timeline_truncated_row(
                        "issue-tl",
                        d.timeline.len(),
                        timeline_rows,
                        &d.url,
                        &self.workspace_model,
                        cx,
                    ))
                    .into_any_element()
            }

            IssueDetailSlot::Composer => self.render_issue_detail_composer_slot(number, cx),
        }
    }

    fn render_issue_detail_composer_slot(
        &mut self,
        number: u32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(d) = self.detail.as_ref() else {
            return div().into_any_element();
        };
        let pid = self.project_id;
        let md_ctx = MarkdownContext {
            project_id: pid,
            signed_images: &d.signed_images,
            workspace_model: self.workspace_model.clone(),
            text_views: Some(Rc::clone(&self.markdown_views)),
        };
        let has_comment_draft = !self.comment_input.read(cx).value().trim().is_empty();
        let entity_comment_preview = cx.entity();
        let entity_comment_submit = cx.entity();

        h_flex()
            .id(("issue-slot-composer", number as usize))
            .w_full()
            .px_3()
            .pt_2()
            .pb_3()
            .gap_2()
            .items_start()
            .when(!d.viewer.is_empty(), |row| {
                row.child(
                    div()
                        .mt(px(4.0))
                        .flex_shrink_0()
                        .child(render_avatar(&d.viewer, 24.0, pid, cx)),
                )
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .items_end()
                    .child(render_markdown_editor(
                        MarkdownEditorProps {
                            id_prefix: "issue-comment-md",
                            textarea: &self.comment_input,
                            preview_active: self.comment_preview,
                            disabled: self.submitting,
                            md: md_ctx,
                            on_toggle_preview: Arc::new(move |preview, _, cx| {
                                entity_comment_preview.update(cx, |this, cx| {
                                    this.comment_preview = preview;
                                    cx.notify();
                                });
                            }),
                            on_submit: Some(Arc::new(move |window, cx| {
                                entity_comment_submit.update(cx, |this, cx| {
                                    this.submit_comment(number, window, cx);
                                });
                            })),
                        },
                        cx,
                    ))
                    .child(
                        Button::new("issue-comment-submit")
                            .outline()
                            .small()
                            .disabled(self.submitting || !has_comment_draft)
                            .material_loading(
                                "issue-comment-submit-spinner",
                                self.submitting,
                                None,
                                if self.submitting {
                                    "Commenting…"
                                } else {
                                    "Comment"
                                },
                                Size::Small,
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.submit_comment(number, window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pull_requests::surface::PullRequestsSurface;
    use crate::shared::github_link_drag::DraggedGithubLink;
    use crate::shared::github_link_drag::test_support::drag_onto_probe;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};
    use oxide_core::Core;

    fn sample_summary(number: u32, title: &str) -> IssueSummary {
        IssueSummary {
            number,
            title: title.to_string(),
            state: "OPEN".to_string(),
            state_reason: String::new(),
            author: format!("author-{number}"),
            url: format!("https://github.com/org/repo/issues/{number}"),
            comments_count: 2,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            labels: vec![PullRequestLabel {
                name: "bug".to_string(),
                color: "d73a4a".to_string(),
            }],
            assignees: vec![],
            parent: None,
            sub_issues_total: 0,
            sub_issues_completed: 0,
            blocked_by_count: 0,
            status: None,
        }
    }

    fn sample_detail(number: u32, title: &str, body: &str) -> IssueDetail {
        IssueDetail {
            number,
            title: title.to_string(),
            body: body.to_string(),
            state: "OPEN".to_string(),
            state_reason: String::new(),
            author: format!("author-{number}"),
            url: format!("https://github.com/org/repo/issues/{number}"),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            labels: vec![PullRequestLabel {
                name: "bug".to_string(),
                color: "d73a4a".to_string(),
            }],
            assignees: vec![],
            viewer: "me".to_string(),
            node_id: format!("I_node_{number}"),
            participants: vec![],
            timeline: vec![],
            timeline_truncated: false,
            reactions: vec![],
            signed_images: vec![],
            parent: None,
            sub_issues_total: 0,
            sub_issues_completed: 0,
            sub_issues: vec![],
            blocked_by_count: 0,
            blocked_by: vec![],
            blocking: vec![],
            status: None,
            statuses: vec![],
        }
    }

    fn setup_surface(
        cx: &mut gpui_kit::TestAppContext,
    ) -> (
        tempfile::TempDir,
        gpui_kit::AnyWindowHandle,
        Entity<IssuesSurface>,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(Core::open(temp.path()).expect("open core"));
        let storage = crate::storage::UiStorage::in_memory();
        let task = cx.update(|cx| {
            crate::init_app(&core, storage, cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(480.), px(720.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    let model = cx.new(WorkspaceModel::new);
                    cx.new(|cx| IssuesSurface::new(model, window, cx))
                },
            )
        });
        cx.run_until_parked();
        let mut task = std::pin::pin!(task);
        let (handle, surface) = match Future::poll(
            task.as_mut(),
            &mut std::task::Context::from_waker(std::task::Waker::noop()),
        ) {
            std::task::Poll::Ready(res) => res.expect("open window"),
            std::task::Poll::Pending => panic!("open_window task did not finish"),
        };
        (temp, handle, surface)
    }

    #[gpui_kit::test]
    fn dragging_an_issue_row_carries_its_url_without_opening_it(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);

        cx.update_window(handle, |_, window, cx| {
            GithubProjectCache::try_entity(cx)
                .expect("cache global")
                .update(cx, |cache, _| {
                    cache.put_state(
                        1,
                        IssuesState {
                            availability: GithubAvailability::Ready,
                            guidance: None,
                        },
                    );
                    cache.put_issues_list(
                        1,
                        (false, false, String::new()),
                        vec![sample_summary(7, "Issue Seven")],
                    );
                });
            surface.update(cx, |s, cx| s.set_project(Some(1), cx));

            let dropped = drag_onto_probe(surface.clone(), "issue-row-7", window, cx);

            assert_eq!(
                dropped,
                Some(DraggedGithubLink::issue(
                    7,
                    "Issue Seven",
                    "https://github.com/org/repo/issues/7"
                ))
            );
            assert!(window.try_find("issue-row-7").is_some());
        })
        .expect("update window");
    }

    #[gpui_kit::test]
    fn switching_from_loaded_issue_to_uncached_clears_stale_detail_and_renders_summary_skeleton(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        let d1 = sample_detail(1, "Issue One", "Body for issue one");
        let s1 = sample_summary(1, "Issue One");
        let s2 = sample_summary(2, "Issue Two");

        cx.update_window(handle, |_, window, cx| {
            GithubProjectCache::try_entity(cx)
                .expect("cache global")
                .update(cx, |cache, _| {
                    cache.put_state(
                        1,
                        IssuesState {
                            availability: GithubAvailability::Ready,
                            guidance: None,
                        },
                    );
                    cache.put_issues_list(1, (false, false, String::new()), vec![s1, s2]);
                    cache.put_issue_detail(1, 1, d1);
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(1, cx);
            });
            window.render_frame(cx);
            assert!(window.try_find("issue-detail-loaded").is_some());
            surface.update(cx, |s, cx| {
                s.set_detail_tab(IssueDetailTab::Description, cx)
            });
            window.render_frame(cx);
            assert!(window.try_find("issue-detail-description").is_some());
            assert!(window.try_find("issue-detail-skeleton").is_none());

            let prev_scroll_gen = surface.read(cx).detail_scroll_generation;
            surface.update(cx, |s, cx| {
                s.open_detail(2, cx);
            });
            window.render_frame(cx);

            let state = surface.read(cx);
            assert_eq!(state.mode, IssuesMode::Detail(2));
            assert!(state.detail.is_none());
            assert!(state.detail_loading);
            assert_eq!(state.detail_scroll_generation, prev_scroll_gen + 1);

            // Issue 1's loaded view must disappear immediately and Issue 2's header + skeleton show.
            assert!(window.try_find("issue-detail-loaded").is_none());
            assert!(window.try_find("issue-detail-description").is_none());
            assert!(window.try_find("issue-detail-title").is_some());
            assert!(window.try_find("issue-detail-header-meta").is_some());
            assert!(window.try_find("issue-detail-skeleton").is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn late_out_of_order_response_for_previous_issue_does_not_overwrite_current_issue(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        let d1 = sample_detail(1, "Issue One", "Stale body 1");
        let d2 = sample_detail(2, "Issue Two", "Fresh body 2");

        cx.update_window(handle, |_, window, cx| {
            GithubProjectCache::try_entity(cx)
                .expect("cache global")
                .update(cx, |cache, _| {
                    cache.put_state(
                        1,
                        IssuesState {
                            availability: GithubAvailability::Ready,
                            guidance: None,
                        },
                    );
                    cache.put_issues_list(
                        1,
                        (false, false, String::new()),
                        vec![
                            sample_summary(1, "Issue One"),
                            sample_summary(2, "Issue Two"),
                        ],
                    );
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(1, cx);
            });
            let req_1 = surface.read(cx).detail_request_id;

            surface.update(cx, |s, cx| {
                s.open_detail(2, cx);
            });
            let req_2 = surface.read(cx).detail_request_id;
            assert_ne!(req_1, req_2);

            // Simulate a late response for Issue 1 arriving while Issue 2 is selected.
            surface.update(cx, |s, cx| {
                s.apply_detail_result(req_1, 1, 1, Ok((d1, None)), cx);
            });
            window.render_frame(cx);

            let state = surface.read(cx);
            assert_eq!(state.mode, IssuesMode::Detail(2));
            assert!(state.detail.is_none());
            assert!(state.detail_loading);
            assert!(window.try_find("issue-detail-loaded").is_none());
            assert!(window.try_find("issue-detail-skeleton").is_some());

            // Now deliver Issue 2's response.
            surface.update(cx, |s, cx| {
                s.apply_detail_result(req_2, 1, 2, Ok((d2, None)), cx);
            });
            window.render_frame(cx);

            let state = surface.read(cx);
            assert_eq!(state.detail.as_ref().map(|d| d.number), Some(2));
            assert!(!state.detail_loading);
            assert!(window.try_find("issue-detail-loaded").is_some());
            assert!(window.try_find("issue-detail-skeleton").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn switching_to_cached_issue_renders_immediately_without_skeleton(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        let d1 = sample_detail(1, "Issue One", "Body 1");
        let d3 = sample_detail(3, "Issue Three", "Body 3");

        cx.update_window(handle, |_, window, cx| {
            GithubProjectCache::try_entity(cx)
                .expect("cache global")
                .update(cx, |cache, _| {
                    cache.put_state(
                        1,
                        IssuesState {
                            availability: GithubAvailability::Ready,
                            guidance: None,
                        },
                    );
                    cache.put_issues_list(
                        1,
                        (false, false, String::new()),
                        vec![
                            sample_summary(1, "Issue One"),
                            sample_summary(3, "Issue Three"),
                        ],
                    );
                    cache.put_issue_detail(1, 1, d1);
                    cache.put_issue_detail(1, 3, d3);
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(1, cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).detail.as_ref().map(|d| d.number), Some(1));

            surface.update(cx, |s, cx| {
                s.open_detail(3, cx);
            });
            window.render_frame(cx);

            let state = surface.read(cx);
            assert_eq!(state.mode, IssuesMode::Detail(3));
            assert_eq!(state.detail.as_ref().map(|d| d.number), Some(3));
            assert!(!state.detail_loading);
            assert!(window.try_find("issue-detail-skeleton").is_none());
            assert!(window.try_find("issue-detail-loaded").is_some());
            surface.update(cx, |s, cx| {
                s.set_detail_tab(IssueDetailTab::Description, cx)
            });
            window.render_frame(cx);
            assert!(window.try_find("issue-detail-description").is_some());
        })
        .unwrap();
    }

    fn open_cached_detail(
        surface: &Entity<IssuesSurface>,
        detail: IssueDetail,
        cx: &mut gpui_kit::App,
    ) {
        let number = detail.number;
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state(
                    1,
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_issue_detail(1, number, detail);
            });
        surface.update(cx, |s, cx| {
            s.set_project(Some(1), cx);
            s.open_detail(number, cx);
        });
    }

    #[gpui_kit::test]
    fn issue_detail_opens_on_details_and_tabs_split_the_content(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);
        cx.update_window(handle, |_, window, cx| {
            open_cached_detail(&surface, sample_detail(1, "Issue One", "Body"), cx);
            window.render_frame(cx);
            assert!(window.try_find("issue-detail-header-meta").is_some());
            surface.update(cx, |s, cx| {
                s.set_detail_tab(IssueDetailTab::Description, cx)
            });
            window.render_frame(cx);
            assert!(window.try_find("issue-detail-description").is_some());
            assert!(window.try_find("issue-comment-submit").is_none());

            window.click("issue-tab-conversation", cx);
            window.render_frame(cx);
            assert!(window.try_find("issue-detail-header-meta").is_some());
            assert!(window.try_find("issue-detail-description").is_none());
            assert!(window.try_find("issue-comment-submit").is_some());

            window.click("issue-tab-details", cx);
            window.render_frame(cx);
            assert!(window.try_find("issue-comment-submit").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn the_duplicate_prompt_keeps_typed_keys_and_rejects_a_bad_number(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        cx.update_window(handle, |_, _, cx| {
            open_cached_detail(&surface, sample_detail(1, "Issue One", "Body"), cx);
        })
        .unwrap();
        // Let the background fetch finish before giving the detail statuses: what it finds
        // depends on the machine's `gh`, signed in or not.
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            let mut detail = sample_detail(1, "Issue One", "Body");
            detail.statuses = vec![IssueStatus {
                id: "dup".into(),
                name: "Duplicate".into(),
            }];
            surface.update(cx, |s, cx| {
                s.state = Some(IssuesState {
                    availability: GithubAvailability::Ready,
                    guidance: None,
                });
                s.set_detail(detail);
                cx.notify();
            });
            window.render_frame(cx);
            window.click("issue-status-trigger", cx);
            window.render_frame(cx);
            window.click("issue-status-dup", cx);
            window.render_frame(cx);
        })
        .unwrap();

        cx.simulate_keystrokes(handle, "c enter");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let state = surface.read(cx);
            assert_eq!(state.duplicate_input.read(cx).value(), "c");
            assert_eq!(state.detail_tab, IssueDetailTab::Details);
            assert!(window.try_find("issue-duplicate-error").is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn refreshing_an_issue_keeps_its_tab_while_switching_issues_resets_it(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        cx.update_window(handle, |_, window, cx| {
            open_cached_detail(&surface, sample_detail(2, "Issue Two", "Two"), cx);
            open_cached_detail(&surface, sample_detail(1, "Issue One", "One"), cx);
            window.render_frame(cx);
            window.click("issue-tab-conversation", cx);

            surface.update(cx, |s, cx| s.fetch_detail(1, cx));
            assert_eq!(surface.read(cx).detail_tab, IssueDetailTab::Conversation);

            surface.update(cx, |s, cx| s.open_detail(2, cx));
            assert_eq!(surface.read(cx).detail_tab, IssueDetailTab::Details);
        })
        .unwrap();
    }

    fn sample_pr(number: u32, title: &str) -> oxide_core::PullRequest {
        oxide_core::PullRequest {
            number,
            title: title.to_string(),
            url: format!("https://github.com/org/repo/pull/{number}"),
            draft: false,
            base: "main".to_string(),
            head: format!("feat/{number}"),
            cross_repository: false,
            author: format!("author-{number}"),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            status: None,
        }
    }

    #[gpui_kit::test]
    fn issue_and_pull_request_cards_are_the_same_height(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, issues_window, issues) = setup_surface(cx);
        let task = cx.update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                let model = cx.new(WorkspaceModel::new);
                cx.new(|cx| PullRequestsSurface::new(model, window, cx))
            })
        });
        cx.run_until_parked();
        let mut task = std::pin::pin!(task);
        let std::task::Poll::Ready(Ok((prs_window, prs))) = Future::poll(
            task.as_mut(),
            &mut std::task::Context::from_waker(std::task::Waker::noop()),
        ) else {
            panic!("open_window task did not finish");
        };

        let issue_height = cx
            .update_window(issues_window, |_, window, cx| {
                GithubProjectCache::try_entity(cx)
                    .expect("cache global")
                    .update(cx, |cache, _| {
                        cache.put_state(
                            1,
                            IssuesState {
                                availability: GithubAvailability::Ready,
                                guidance: None,
                            },
                        );
                        cache.put_issues_list(
                            1,
                            (false, false, String::new()),
                            vec![sample_summary(1, "Title")],
                        );
                        cache.put_prs_list(1, (false, String::new()), vec![sample_pr(1, "Title")]);
                    });
                issues.update(cx, |s, cx| s.set_project(Some(1), cx));
                window.render_frame(cx);
                window.find("issue-row-1").bounds().size.height
            })
            .unwrap();
        let pr_height = cx
            .update_window(prs_window, |_, window, cx| {
                prs.update(cx, |s, cx| s.set_project(Some(1), cx));
                window.render_frame(cx);
                window.find("pr-row-1").bounds().size.height
            })
            .unwrap();
        assert_eq!(issue_height, pr_height);
    }

    #[gpui_kit::test]
    fn list_card_keeps_three_rows_with_and_without_labels(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);
        let mut bare = sample_summary(2, "Issue Two");
        bare.labels.clear();
        cx.update_window(handle, |_, window, cx| {
            GithubProjectCache::try_entity(cx)
                .expect("cache global")
                .update(cx, |cache, _| {
                    cache.put_state(
                        1,
                        IssuesState {
                            availability: GithubAvailability::Ready,
                            guidance: None,
                        },
                    );
                    cache.put_issues_list(
                        1,
                        (false, false, String::new()),
                        vec![sample_summary(1, "Issue One"), bare],
                    );
                });
            surface.update(cx, |s, cx| s.set_project(Some(1), cx));
            window.render_frame(cx);

            let labelled = window.find("issue-row-1").bounds();
            let unlabelled = window.find("issue-row-2").bounds();
            assert_eq!(labelled.size.height, unlabelled.size.height);
            let number = window.find("issue-row-1-number").bounds();
            let title = window.find("issue-row-1-title").bounds();
            assert!(number.bottom() <= title.origin.y);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn collapsing_comment_hides_body_and_persists_across_refresh_but_resets_on_switch(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        let comment = oxide_core::TimelineComment {
            id: "IC_comment_1".to_string(),
            author: "alice".to_string(),
            body: "Comment body to collapse".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            reactions: None,
        };
        let mut d1 = sample_detail(1, "Issue One", "Body for issue one");
        d1.timeline = vec![oxide_core::TimelineItem::Comment(comment.clone())];
        let mut d1_refreshed = sample_detail(1, "Issue One", "Body for issue one");
        d1_refreshed.timeline = vec![oxide_core::TimelineItem::Comment(comment)];
        let d2 = sample_detail(2, "Issue Two", "Body for issue two");

        cx.update_window(handle, |_, window, cx| {
            GithubProjectCache::try_entity(cx)
                .expect("cache global")
                .update(cx, |cache, _| {
                    cache.put_state(
                        1,
                        IssuesState {
                            availability: GithubAvailability::Ready,
                            guidance: None,
                        },
                    );
                    cache.put_issues_list(
                        1,
                        (false, false, String::new()),
                        vec![
                            sample_summary(1, "Issue One"),
                            sample_summary(2, "Issue Two"),
                        ],
                    );
                    cache.put_issue_detail(1, 1, d1);
                    cache.put_issue_detail(1, 2, d2);
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(1, cx);
                s.set_detail_tab(IssueDetailTab::Conversation, cx);
            });
            window.render_frame(cx);
            assert!(window.try_find("issue-tl-body-0").is_some());
            assert!(window.try_find("issue-tl-collapse-0").is_some());

            // Click collapse button on the comment.
            window.click("issue-tl-collapse-0", cx);
            window.render_frame(cx);
            assert!(surface.read(cx).collapsed_comments.contains("IC_comment_1"));
            assert!(window.try_find("issue-tl-body-0").is_none());

            // Refreshing the same issue preserves the collapsed comment.
            surface.update(cx, |s, cx| {
                s.fetch_detail(1, cx);
            });
            let req_id = surface.read(cx).detail_request_id;
            surface.update(cx, |s, cx| {
                s.apply_detail_result(req_id, 1, 1, Ok((d1_refreshed, None)), cx);
            });
            window.render_frame(cx);
            assert!(surface.read(cx).collapsed_comments.contains("IC_comment_1"));
            assert!(window.try_find("issue-tl-body-0").is_none());

            // Clicking expand restores the comment body.
            window.click("issue-tl-collapse-0", cx);
            window.render_frame(cx);
            assert!(surface.read(cx).collapsed_comments.is_empty());
            assert!(window.try_find("issue-tl-body-0").is_some());

            // Collapse again, then switch to another issue: collapsed state resets.
            window.click("issue-tl-collapse-0", cx);
            window.render_frame(cx);
            assert!(surface.read(cx).collapsed_comments.contains("IC_comment_1"));

            surface.update(cx, |s, cx| {
                s.open_detail(2, cx);
            });
            window.render_frame(cx);
            assert!(surface.read(cx).collapsed_comments.is_empty());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn switching_projects_preserves_open_issue_and_stack_per_project(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        let d1 = sample_detail(1, "Project 1 Issue 1", "Body 1");
        let d2 = sample_detail(2, "Project 1 Issue 2", "Body 2");
        let d20 = sample_detail(20, "Project 2 Issue 20", "Body 20");

        cx.update_window(handle, |_, window, cx| {
            GithubProjectCache::try_entity(cx)
                .expect("cache global")
                .update(cx, |cache, _| {
                    for pid in [1, 2] {
                        cache.put_state(
                            pid,
                            IssuesState {
                                availability: GithubAvailability::Ready,
                                guidance: None,
                            },
                        );
                    }
                    cache.put_issues_list(
                        1,
                        (false, false, String::new()),
                        vec![
                            sample_summary(1, "Project 1 Issue 1"),
                            sample_summary(2, "Project 1 Issue 2"),
                        ],
                    );
                    cache.put_issues_list(
                        2,
                        (false, false, String::new()),
                        vec![sample_summary(20, "Project 2 Issue 20")],
                    );
                    cache.put_issue_detail(1, 1, d1);
                    cache.put_issue_detail(1, 2, d2);
                    cache.put_issue_detail(2, 20, d20);
                });

            // Open issue #1 then #2 in project 1 (stack = [1, 2]).
            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(1, cx);
                s.open_detail(2, cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, IssuesMode::Detail(2));
            assert_eq!(surface.read(cx).issue_stack, vec![1, 2]);

            // Switch to project 2 (starts on list) and open issue #20.
            surface.update(cx, |s, cx| {
                s.set_project(Some(2), cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, IssuesMode::List);

            surface.update(cx, |s, cx| {
                s.open_detail(20, cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, IssuesMode::Detail(20));

            // Switch back to project 1: issue #2 and its stack [1, 2] are restored.
            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, IssuesMode::Detail(2));
            assert_eq!(surface.read(cx).issue_stack, vec![1, 2]);
            assert_eq!(surface.read(cx).detail.as_ref().map(|d| d.number), Some(2));

            // Navigating back from #2 returns to #1.
            surface.update(cx, |s, cx| {
                s.navigate_back_from_detail(None, cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, IssuesMode::Detail(1));

            // Reset to list on project 1, switch to project 2 and back: project 1 stays on list,
            // and project 2 still has #20 open.
            surface.update(cx, |s, cx| {
                s.reset_to_list(cx);
                s.set_project(Some(2), cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, IssuesMode::Detail(20));

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, IssuesMode::List);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn trackpad_back_swipe_navigates_back_from_detail(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);
        let d1 = sample_detail(1, "Issue One", "Body one");

        cx.update_window(handle, |_, window, cx| {
            GithubProjectCache::try_entity(cx)
                .expect("cache global")
                .update(cx, |cache, _| {
                    cache.put_issues_list(
                        1,
                        (false, false, String::new()),
                        vec![sample_summary(1, "Issue One")],
                    );
                    cache.put_issue_detail(1, 1, d1);
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(1, cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, IssuesMode::Detail(1));

            let pos = window.find("issues-surface").bounds().center();

            // Vertical scroll must not show the back-swipe indicator or leave detail.
            for (phase, dx, dy) in [
                (gpui_kit::TouchPhase::Started, 2.0, -14.0),
                (gpui_kit::TouchPhase::Moved, 40.0, -4.0),
                (gpui_kit::TouchPhase::Ended, 0.0, 0.0),
            ] {
                window.dispatch_event(
                    gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                        position: pos,
                        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(dx), px(dy))),
                        touch_phase: phase,
                        ..Default::default()
                    }),
                    cx,
                );
                window.render_frame(cx);
            }
            assert!(window.try_find("back-swipe-indicator").is_none());
            assert_eq!(surface.read(cx).mode, IssuesMode::Detail(1));

            // Rightward trackpad swipe shows the indicator and navigates back on release.
            for (phase, dx, dy) in [
                (gpui_kit::TouchPhase::Started, 24.0, 0.0),
                (gpui_kit::TouchPhase::Moved, 90.0, 0.0),
            ] {
                window.dispatch_event(
                    gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                        position: pos,
                        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(dx), px(dy))),
                        touch_phase: phase,
                        ..Default::default()
                    }),
                    cx,
                );
                window.render_frame(cx);
            }
            assert!(window.try_find("back-swipe-indicator").is_some());

            window.dispatch_event(
                gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                    position: pos,
                    delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.0), px(0.0))),
                    touch_phase: gpui_kit::TouchPhase::Ended,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, IssuesMode::List);
            assert!(window.try_find("back-swipe-indicator").is_none());
        })
        .unwrap();
    }
}
