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
use super::merged_pr_linger_duration;
use crate::assets::LucideIcon;
use crate::bridge::{CoreGlobal, run_core};
use crate::shared::avatar::render_avatar;
use crate::shared::detail_tabs::{DetailTab, DetailTabsProps, render_detail_tabs};
use crate::shared::github_cache::GithubProjectCache;
use crate::shared::github_link_drag::{DraggedGithubLink, GithubLinkDragExt as _};
use crate::shared::images::GithubImageCache;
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
use crate::workspace::model::WorkspaceModel;

const SEARCH_DELAY_MS: u64 = 350;
const AUTO_REFRESH_SECS: u64 = 15;
const CHECKS_FAST_POLL_SECS: u64 = 6;
const UNKNOWN_MERGE_STATE_MAX_POLLS: u32 = 10;
/// How long the list keeps polling quickly for conflicts GitHub is still computing.
const CONFLICTS_RECOMPUTE_WINDOW_SECS: u64 = 60;
const REFRESH_DIM_OPACITY: f32 = 0.62;
const REFRESH_PULSE_MIN_OPACITY: f32 = 0.55;
const REFRESH_PULSE_DURATION_MS: u64 = 420;

/// Dims a surface section while a refresh is in flight, or plays a brief opacity dip
/// when background polling delivers updated content.
fn apply_refresh_opacity<E>(
    el: E,
    refreshing: bool,
    pulse_id: (&'static str, u64),
    pulse_gen: u64,
) -> AnyElement
where
    E: gpui_kit::Styled + gpui_kit::AnimationExt + IntoElement + 'static,
{
    if refreshing {
        el.opacity(REFRESH_DIM_OPACITY).into_any_element()
    } else if pulse_gen > 0 {
        el.with_animation(
            pulse_id,
            Animation::new(Duration::from_millis(REFRESH_PULSE_DURATION_MS))
                .with_easing(bounce(ease_in_out)),
            |el, delta| el.opacity(1.0 - (1.0 - REFRESH_PULSE_MIN_OPACITY) * delta),
        )
        .into_any_element()
    } else {
        el.into_any_element()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrMode {
    List,
    Detail(u32),
    Create,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MergeActionInFlight {
    Merging,
    EnablingAutoMerge,
    DisablingAutoMerge,
}

struct RecentlyMergedPr {
    pr: PullRequest,
    merged_at: std::time::Instant,
    duration: Duration,
    preferred_index: usize,
    _dismiss_task: Task<()>,
}

enum PrListEntry<'a> {
    Open(&'a PullRequest),
    Merged(&'a RecentlyMergedPr),
}

fn phase_label(phase: PullRequestPhase) -> &'static str {
    match phase {
        PullRequestPhase::Draft => "Draft",
        PullRequestPhase::Open => "Open",
        PullRequestPhase::Merged => "Merged",
        PullRequestPhase::Closed => "Closed",
    }
}

/// The state of a pull request, squared like the CI, conflicts and review glyphs of the list.
fn render_state_badge(id: SharedString, phase: PullRequestPhase, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let (bg, fg, icon) = match phase {
        PullRequestPhase::Open => (
            palette.tint(palette.success, 0.14),
            palette.green_on_tint(),
            LucideIcon::GitPullRequest,
        ),
        PullRequestPhase::Draft => (
            palette.element,
            palette.text_muted,
            LucideIcon::GitPullRequestDraft,
        ),
        PullRequestPhase::Merged => (
            palette.tint(palette.hint, 0.14),
            palette.purple_on_tint(),
            LucideIcon::GitMerge,
        ),
        PullRequestPhase::Closed => (
            palette.tint(palette.error, 0.14),
            palette.red_on_tint(),
            LucideIcon::GitPullRequestClosed,
        ),
    };
    state_badge::render_state_badge(
        id,
        Icon::new(icon),
        phase_label(phase).into(),
        bg,
        fg,
        false,
    )
}

pub(super) fn tone_color(tone: Tone, palette: &crate::theme::OxidePalette) -> Hsla {
    match tone {
        Tone::Ok => palette.success,
        Tone::Warn => palette.warning,
        Tone::Bad => palette.error,
        Tone::Neutral => palette.text_disabled,
    }
}

/// Large state glyph at the right of a merge box row; in-progress is a spinning ring.
fn render_row_glyph(kind: MergeRowKind, state: RowState, color: Hsla) -> AnyElement {
    let glyph = match state {
        RowState::Progress => {
            return div()
                .size(px(20.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    MaterialSpinner::new(SharedString::from(format!(
                        "pr-merge-row-spinner-{kind:?}"
                    )))
                    .small()
                    .color(color),
                )
                .into_any_element();
        }
        RowState::Done => LucideIcon::CircleCheck,
        RowState::Failed => LucideIcon::CircleX,
        RowState::Attention => LucideIcon::TriangleAlert,
        RowState::NotApplicable => LucideIcon::CircleSlash,
    };
    Icon::new(glyph)
        .size(px(20.0))
        .text_color(color)
        .flex_shrink_0()
        .into_any_element()
}

/// Segments of the continuous CI bar, in order: failed, running, passed, skipped.
fn ci_bar_segments(
    checks: &[oxide_core::PullRequestCheck],
    palette: &crate::theme::OxidePalette,
) -> Vec<(usize, Hsla)> {
    let count = |f: fn(CheckState) -> bool| checks.iter().filter(|c| f(c.state)).count();
    [
        (count(|s| s == CheckState::Failure), palette.error),
        (count(|s| s == CheckState::Pending), palette.warning),
        (count(|s| s == CheckState::Success), palette.success),
        (
            count(|s| matches!(s, CheckState::Skipped | CheckState::Neutral)),
            palette.text_disabled,
        ),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .collect()
}

fn check_state_word(state: CheckState) -> &'static str {
    match state {
        CheckState::Success => "Passed",
        CheckState::Failure => "Failed",
        CheckState::Pending => "Running",
        CheckState::Neutral => "Neutral",
        CheckState::Skipped => "Skipped",
    }
}

fn render_check_icon(id: &str, state: CheckState, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let (icon, color) = match state {
        CheckState::Success => (LucideIcon::CircleCheck, palette.success),
        CheckState::Failure => (LucideIcon::CircleX, palette.error),
        CheckState::Pending => (LucideIcon::Clock, palette.warning),
        CheckState::Neutral => (LucideIcon::Square, palette.text_muted),
        CheckState::Skipped => (LucideIcon::CircleSlash, palette.text_disabled),
    };
    let icon_el = Icon::new(icon)
        .size(px(14.0))
        .text_color(color)
        .flex_shrink_0();
    if state == CheckState::Pending {
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(icon_el)
            .with_animation(
                SharedString::from(format!("{id}-pulse")),
                Animation::new(Duration::from_millis(1800))
                    .repeat_synced()
                    .with_steps(12)
                    .with_easing(bounce(ease_in_out)),
                |el, delta| el.opacity(0.35 + 0.65 * delta),
            )
            .into_any_element()
    } else {
        icon_el.into_any_element()
    }
}

#[derive(Clone, Copy)]
struct PrHeaderProps<'a> {
    pid: Option<u32>,
    phase: PullRequestPhase,
    title: &'a str,
    author: &'a str,
    created_at: &'a str,
    head: &'a str,
    base: &'a str,
    diff_stats: Option<(u32, u32, u32)>,
}

/// Right-dock GitHub Pull Requests surface.
type OpenIssueCallback = Arc<dyn Fn(u32, &mut App) + Send + Sync>;

/// The tabs under the header of the pull request detail, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrDetailTab {
    Overview,
    Description,
    Conversation,
}

impl PrDetailTab {
    const ALL: [Self; 3] = [Self::Overview, Self::Description, Self::Conversation];

    fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Description => "Description",
            Self::Conversation => "Conversation",
        }
    }

    fn icon(self) -> LucideIcon {
        match self {
            Self::Overview => LucideIcon::ListChecks,
            Self::Description => LucideIcon::BookMarked,
            Self::Conversation => LucideIcon::MessageSquare,
        }
    }

    fn icon_id(self) -> &'static str {
        match self {
            Self::Overview => "pr-tab-overview-icon",
            Self::Description => "pr-tab-description-icon",
            Self::Conversation => "pr-tab-conversation-icon",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Overview => "pr-tab-overview",
            Self::Description => "pr-tab-description",
            Self::Conversation => "pr-tab-conversation",
        }
    }
}

/// One row of the virtualized content of the open tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrDetailSlot {
    DescriptionEmpty,
    DescriptionBlock(usize),
    DescriptionReactions,
    MergeBox,
    People,
    Timeline(usize),
    TimelineTruncated,
    Composer,
}

struct PrDetailCache {
    description_blocks: Arc<[MarkdownBlock]>,
    /// One entry per job, failed first, then running, passed and skipped.
    deduped_checks: Vec<oxide_core::PullRequestCheck>,
    has_required_checks: bool,
    /// Only for live (open or draft) pull requests.
    merge_box: Option<MergeBox>,
    /// Open or draft; finished pull requests show the CI row and its jobs only.
    live: bool,
    conversation_count: usize,
}

impl PrDetailCache {
    fn from_detail(d: &PullRequestDetail) -> Self {
        let description_blocks = cached_markdown_blocks(&d.body);
        let deduped_checks = dedupe_checks(&d.checks);
        let has_required_checks = d.checks.iter().any(|c| c.required);
        let live = matches!(d.phase, PullRequestPhase::Open | PullRequestPhase::Draft);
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
            .filter(|item| {
                matches!(
                    item,
                    oxide_core::TimelineItem::Comment(_) | oxide_core::TimelineItem::Review(_)
                )
            })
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

/// The text typed on one pull request and not sent yet.
#[derive(Default)]
struct UnsentText {
    comment: String,
    /// The comment being edited and its new text.
    editing: Option<(String, String)>,
}

/// A new pull request form the user was moved away from before sending it.
#[derive(Clone)]
struct ParkedCreate {
    title: String,
    body: String,
    head: String,
    base: String,
    draft: bool,
}

pub struct PullRequestsSurface {
    /// The Terminal whose dock the surface shows.
    terminal_id: Option<u32>,
    project_id: Option<u32>,
    workspace_model: Entity<WorkspaceModel>,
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
    pub fn new(
        workspace_model: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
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
            workspace_model,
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

    pub fn start_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_create(window, cx);
    }

    pub fn comment_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.comment_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    pub fn create_first_field_focused(&self, window: &Window, cx: &App) -> bool {
        let has_heads = self.draft.as_ref().is_some_and(|d| !d.heads.is_empty());
        if has_heads {
            self.head_select
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        } else {
            self.create_title_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        }
    }

    fn list_cache_key(&self, cx: &App) -> (bool, String) {
        (
            self.mine_filter,
            self.search_input.read(cx).value().trim().to_string(),
        )
    }

    /// Hydrates state, PR list, and candidates from [`GithubProjectCache`].
    /// Returns `(has_data, is_fresh, is_prefetching)`.
    fn hydrate_from_cache(&mut self, pid: u32, cx: &App) -> (bool, bool, bool) {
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
            } else if let Some((list, list_at)) = cache.get_prs_list(pid, &key) {
                let changed = !self.prs.is_empty() && self.prs != *list;
                self.prs = list.clone();
                self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
                if changed {
                    self.list_refresh_pulse_gen = self.list_refresh_pulse_gen.wrapping_add(1);
                }
                has_data = true;
                fresh =
                    GithubProjectCache::is_fresh(*st_at) && GithubProjectCache::is_fresh(*list_at);
            }
        }
        if let Some((cands, _)) = cache.get_candidates(pid) {
            self.candidates = Some(Arc::new(cands.clone()));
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

    pub fn create_title(&self, cx: &App) -> String {
        self.create_title_input.read(cx).value().to_string()
    }

    pub fn focus_create_title(&self, window: &mut Window, cx: &mut App) {
        self.create_title_input
            .update(cx, |input, cx| input.focus(window, cx));
    }

    pub fn comment_text(&self, cx: &App) -> String {
        self.comment_input.read(cx).value().to_string()
    }

    pub fn focus_comment(&self, window: &mut Window, cx: &mut App) {
        self.comment_input
            .update(cx, |input, cx| input.focus(window, cx));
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

    /// Sets a half-filled new pull request form aside, to be there when it is opened again.
    fn park_create(&mut self, cx: &App) {
        if self.mode != PrMode::Create {
            return;
        }
        let Some(pid) = self.project_id else {
            return;
        };
        let parked = ParkedCreate {
            title: self.create_title_input.read(cx).value().to_string(),
            body: self.create_body_input.read(cx).value().to_string(),
            head: self.create_head.clone(),
            base: self.create_base.clone(),
            draft: self.create_draft_flag,
        };
        self.parked_create.insert((self.terminal_id, pid), parked);
    }

    /// Gives the comment inputs the text typed on the open pull request, setting aside what was
    /// typed on the one they held before.
    fn sync_unsent_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pid), PrMode::Detail(number)) = (self.project_id, self.mode) else {
            return;
        };
        let key = (pid, number);
        if self.inputs_for == Some(key) {
            return;
        }
        if let Some(previous) = self.inputs_for.replace(key) {
            let text = UnsentText {
                comment: self.comment_text(cx),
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

    /// Swaps in a fresh list. When a pull request left it, the others are being compared with a
    /// new base, so their conflicts show as being recomputed until GitHub answers.
    fn replace_list(
        &mut self,
        list: Vec<PullRequest>,
        key: (Option<u32>, bool, String),
        cx: &mut Context<Self>,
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
        self.track_conflicts(left, cx);
        if reordered {
            self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
        }
        if changed && !self.loading {
            self.list_refresh_pulse_gen = self.list_refresh_pulse_gen.wrapping_add(1);
        }
    }

    fn track_conflicts(&mut self, left: bool, cx: &mut Context<Self>) {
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
            if self.conflicts_recompute_since.is_none() {
                self.conflicts_recompute_since = Some(cx.background_executor().now());
            }
        }
        if conflicts_recomputing(&self.prs) {
            if self.conflicts_recompute_since.is_none() {
                self.conflicts_recompute_since = Some(cx.background_executor().now());
            }
        } else {
            self.conflicts_recompute_since = None;
            if self.conflicts_gave_up.is_empty() {
                self.conflicts_before.clear();
            }
        }
    }

    /// One tick of the fast refresh of the list: poll while GitHub recomputes conflicts, and give
    /// up after a minute, showing the last known state.
    fn fast_poll_conflicts(&mut self, cx: &mut Context<Self>) {
        let Some(since) = self.conflicts_recompute_since else {
            return;
        };
        let waited = cx.background_executor().now().duration_since(since);
        if waited >= Duration::from_secs(CONFLICTS_RECOMPUTE_WINDOW_SECS) {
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
            cx.notify();
        } else {
            self.silent_poll(cx);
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
        let mine = self.mine_filter;
        let search = self.search_input.read(cx).value().trim().to_string();
        let key = (mine, search.clone());
        let list_key = (Some(pid), mine, search.clone());
        self.list_request_id = self.list_request_id.wrapping_add(1);
        let req_id = self.list_request_id;
        self._list_fetch_task = None;

        if let Some(cache) = GithubProjectCache::try_entity(cx)
            && let Some((cached, at)) = cache.read(cx).get_prs_list(pid, &key).cloned()
        {
            self.prs = cached;
            self.list_key = Some(list_key.clone());
            self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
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
            move |core| core.list_pull_requests(pid, mine, &search),
            move |this, result, cx| {
                let result = result.map(|mut list| {
                    list.retain(|pr| !this.is_recently_merged(pr.number));
                    list
                });
                if let Ok(ref list) = result
                    && let Some(cache) = GithubProjectCache::try_entity(cx)
                {
                    cache.update(cx, |c, _| c.put_prs_list(pid, key, list.clone()));
                }
                if req_id != this.list_request_id || this.project_id != Some(pid) {
                    return;
                }
                let was_loading = this.loading;
                this.loading = false;
                match result {
                    Ok(list) => {
                        this.replace_list(list, list_key, cx);
                        if was_loading {
                            // Clear any stale pulse so returning from `loading` doesn't double-dip.
                            this.list_refresh_pulse_gen = 0;
                        }
                    }
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            },
        ));
    }

    pub fn open_detail(&mut self, number: u32, cx: &mut Context<Self>) {
        self.highlighted_pr = Some(number);
        self.detail_tab = PrDetailTab::Overview;
        self.collapsed_comments.clear();
        self.checks_open = false;
        self.checks_anim = 0.0;
        self.checks_anim_gen = self.checks_anim_gen.wrapping_add(1);
        self.auto_merge = false;
        self.manual_merge_chosen = false;
        self.merge_menu_open = false;
        self.unknown_merge_polls = 0;
        self.fetch_detail(number, cx);
    }

    /// Reads an item again after a change to it, unless the dock has moved on since.
    fn refetch_if_open(&mut self, project_id: u32, number: u32, cx: &mut Context<Self>) {
        if self.project_id == Some(project_id) && self.mode == PrMode::Detail(number) {
            self.fetch_detail(number, cx);
        }
    }

    fn fetch_detail(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let switching_pr = self.mode != PrMode::Detail(number);
        self.mode = PrMode::Detail(number);
        self.list_refresh_pulse_gen = 0;
        if switching_pr {
            self.detail_scroll_generation = self.detail_scroll_generation.wrapping_add(1);
            self.detail_refresh_pulse_gen = 0;
            self.markdown_views.borrow_mut().clear();
            self.detail_tab = PrDetailTab::Overview;
            self.collapsed_comments.clear();
            self.checks_open = false;
            self.checks_anim = 0.0;
            self.checks_anim_gen = self.checks_anim_gen.wrapping_add(1);
            self.auto_merge = false;
            self.manual_merge_chosen = false;
            self.merge_menu_open = false;
            self.unknown_merge_polls = 0;
            self.copied_link = false;
            self._copy_reset_task = None;
        }
        // On a switch the edit in progress stays for `sync_unsent_text` to set aside.
        if !switching_pr {
            self.editing_comment = None;
        }
        self.error = None;

        self.detail_request_id = self.detail_request_id.wrapping_add(1);
        let req_id = self.detail_request_id;

        let cached_detail = GithubProjectCache::try_entity(cx)
            .and_then(|c| c.read(cx).get_pr_detail(pid, number).cloned());
        if let Some((detail, _)) = cached_detail {
            self.selected_merge_method = default_merge_method(
                &detail.merge_methods,
                self.selected_merge_method,
                detail.default_merge_method,
            );
            self.delete_branch_on_merge = detail.delete_branch_on_merge;
            self.detail_loading = false;
            self.detail_refreshing = true;
            self.set_detail(detail);
        } else if self
            .detail
            .as_ref()
            .is_some_and(|d| d.pull_request.number == number)
        {
            self.detail_loading = false;
            self.detail_refreshing = true;
        } else {
            self.clear_detail();
            self.detail_loading = true;
            self.detail_refreshing = false;
        }
        cx.notify();

        self._detail_fetch_task = Some(run_core(
            cx,
            move |core| {
                let detail = core.pull_request_detail(pid, number)?;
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
        result: oxide_core::Result<(PullRequestDetail, Option<PullRequestCandidates>)>,
        cx: &mut Context<Self>,
    ) {
        if let Ok((ref detail, ref candidates)) = result
            && let Some(cache) = GithubProjectCache::try_entity(cx)
        {
            cache.update(cx, |c, _| {
                c.put_pr_detail(pid, number, detail.clone());
                if let Some(cands) = candidates {
                    c.put_candidates(pid, cands.clone());
                }
            });
        }
        if req_id != self.detail_request_id
            || self.project_id != Some(pid)
            || self.mode != PrMode::Detail(number)
        {
            return;
        }
        self.detail_loading = false;
        self.detail_refreshing = false;
        match result {
            Ok((detail, candidates)) => {
                self.selected_merge_method = default_merge_method(
                    &detail.merge_methods,
                    self.selected_merge_method,
                    detail.default_merge_method,
                );
                self.delete_branch_on_merge = detail.delete_branch_on_merge;
                self.set_detail(detail);
                if let Some(cands) = candidates {
                    self.candidates = Some(Arc::new(cands));
                }
            }
            Err(err) => {
                if self
                    .detail
                    .as_ref()
                    .is_none_or(|d| d.pull_request.number != number)
                {
                    self.error = Some(err.to_string());
                }
            }
        }
        cx.notify();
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

    fn copy_branch(&mut self, pill_id: SharedString, branch: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(branch.to_string()));
        self.copied_branch = Some(pill_id);
        cx.notify();
        self._branch_copy_reset_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _updated = weak.update(cx, |this, cx| {
                this.copied_branch = None;
                cx.notify();
            });
        }));
    }

    fn show_outcome(&mut self, kind: &'static str, number: u32, cx: &mut Context<Self>) {
        self.outcome = Some((kind, number));
        self._outcome_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _updated = weak.update(cx, |this, cx| {
                this.outcome = None;
                cx.notify();
            });
        }));
    }

    fn is_recently_merged(&self, number: u32) -> bool {
        self.recently_merged.iter().any(|m| m.pr.number == number)
    }

    fn visible_pr_entries(&self) -> Vec<PrListEntry<'_>> {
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

    fn visible_pr_count(&self) -> usize {
        self.prs
            .iter()
            .filter(|pr| !self.is_recently_merged(pr.number))
            .count()
            + self.recently_merged.len()
    }

    fn visible_pr_numbers(&self) -> Vec<u32> {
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

    fn ensure_highlighted_pr(&mut self) -> Option<u32> {
        let numbers = self.visible_pr_numbers();
        if let Some(cur) = self.highlighted_pr
            && numbers.contains(&cur)
        {
            return Some(cur);
        }
        self.highlighted_pr = numbers.first().copied();
        self.highlighted_pr
    }

    fn scroll_highlighted_into_view(&self) {
        let Some(target) = self.highlighted_pr else {
            return;
        };
        let numbers = self.visible_pr_numbers();
        if let Some(pr_ix) = numbers.iter().position(|&n| n == target) {
            let row_ix = pr_ix + usize::from(self.outcome.is_some());
            self.pr_list_state.scroll_to_reveal_item(row_ix);
        }
    }

    fn move_highlight(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let numbers = self.visible_pr_numbers();
        if numbers.is_empty() {
            self.highlighted_pr = None;
            return;
        }
        let cur_ix = self
            .highlighted_pr
            .and_then(|cur| numbers.iter().position(|&n| n == cur))
            .unwrap_or(0);
        let Some(next_ix) = crate::shared::step_list_index(cur_ix, numbers.len(), delta) else {
            return;
        };
        self.highlighted_pr = Some(numbers[next_ix]);
        self.scroll_highlighted_into_view();
        if !self.focus_handle.is_focused(window) {
            self.focus_handle.focus(window, cx);
        }
        cx.notify();
    }

    fn highlight_edge(&mut self, end: bool, window: &mut Window, cx: &mut Context<Self>) {
        let numbers = self.visible_pr_numbers();
        if numbers.is_empty() {
            self.highlighted_pr = None;
            return;
        }
        self.highlighted_pr = if end {
            numbers.last().copied()
        } else {
            numbers.first().copied()
        };
        self.scroll_highlighted_into_view();
        if !self.focus_handle.is_focused(window) {
            self.focus_handle.focus(window, cx);
        }
        cx.notify();
    }

    fn any_list_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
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

    fn any_detail_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.comment_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
            || self
                .editing_comment
                .as_ref()
                .is_some_and(|(_, input)| input.read(cx).focus_handle(cx).is_focused(window))
            || self
                .label_filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .reviewer_filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .assignee_filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
    }

    fn focus_comment_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_detail_tab(PrDetailTab::Conversation, cx);
        if let Some(ix) = self
            .detail_slots
            .iter()
            .position(|slot| matches!(slot, PrDetailSlot::Composer))
        {
            self.detail_list_state.scroll_to_reveal_item(ix);
        }
        self.comment_input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn handle_detail_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.any_detail_input_focused(window, cx) {
            return;
        }
        let mods = &ev.keystroke.modifiers;
        let alt_only = mods.alt && !mods.control && !mods.platform && !mods.shift;
        let plain = !mods.control && !mods.platform && !mods.alt && !mods.shift;

        if alt_only && ev.keystroke.key == "left" {
            self.reset_to_list(cx);
            self.focus_handle.focus(window, cx);
            self.scroll_highlighted_into_view();
            cx.stop_propagation();
            return;
        }
        if !plain {
            return;
        }

        match ev.keystroke.key.as_str() {
            "escape" | "backspace" => {
                self.reset_to_list(cx);
                self.focus_handle.focus(window, cx);
                self.scroll_highlighted_into_view();
                cx.stop_propagation();
            }
            "1" => {
                self.set_detail_tab(PrDetailTab::Overview, cx);
                cx.stop_propagation();
            }
            "2" => {
                self.set_detail_tab(PrDetailTab::Description, cx);
                cx.stop_propagation();
            }
            "3" => {
                self.set_detail_tab(PrDetailTab::Conversation, cx);
                cx.stop_propagation();
            }
            "c" => {
                self.focus_comment_composer(window, cx);
                cx.stop_propagation();
            }
            "up" => {
                self.detail_list_state.scroll_by(px(-48.0));
                cx.stop_propagation();
            }
            "down" => {
                self.detail_list_state.scroll_by(px(48.0));
                cx.stop_propagation();
            }
            "pageup" => {
                let page = f32::from(self.detail_list_state.viewport_bounds().size.height)
                    .max(200.0)
                    * 0.85;
                self.detail_list_state.scroll_by(px(-page));
                cx.stop_propagation();
            }
            "pagedown" => {
                let page = f32::from(self.detail_list_state.viewport_bounds().size.height)
                    .max(200.0)
                    * 0.85;
                self.detail_list_state.scroll_by(px(page));
                cx.stop_propagation();
            }
            "home" => {
                self.detail_list_state.scroll_to(ListOffset {
                    item_ix: 0,
                    offset_in_item: px(0.0),
                });
                cx.stop_propagation();
            }
            "end" => {
                self.detail_list_state.scroll_to_end();
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn handle_create_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mods = &ev.keystroke.modifiers;
        let is_mod = crate::shared::is_mod_key(mods);
        if ev.keystroke.key == "enter" && is_mod && !mods.alt {
            self.submit_create(cx);
            cx.stop_propagation();
            return;
        }
        if ev.keystroke.key == "escape"
            && !mods.control
            && !mods.platform
            && !mods.alt
            && !mods.shift
        {
            self.reset_to_list(cx);
            self.focus_handle.focus(window, cx);
            self.scroll_highlighted_into_view();
            cx.stop_propagation();
        }
    }

    fn handle_list_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.any_list_input_focused(window, cx) {
            return;
        }
        let mods = &ev.keystroke.modifiers;
        let is_mod = crate::shared::is_mod_key(mods);
        let plain = !mods.control && !mods.platform && !mods.alt && !mods.shift;
        if (ev.keystroke.key == "/" && plain)
            || (ev.keystroke.key == "f" && is_mod && !mods.alt && !mods.shift)
        {
            self.search_input.update(cx, |s, cx| s.focus(window, cx));
            cx.stop_propagation();
            return;
        }
        if !plain {
            return;
        }
        match ev.keystroke.key.as_str() {
            "up" | "k" => {
                self.move_highlight(-1, window, cx);
                cx.stop_propagation();
            }
            "down" | "j" => {
                self.move_highlight(1, window, cx);
                cx.stop_propagation();
            }
            "home" => {
                self.highlight_edge(false, window, cx);
                cx.stop_propagation();
            }
            "end" => {
                self.highlight_edge(true, window, cx);
                cx.stop_propagation();
            }
            "pageup" => {
                self.move_highlight(-5, window, cx);
                cx.stop_propagation();
            }
            "pagedown" => {
                self.move_highlight(5, window, cx);
                cx.stop_propagation();
            }
            "enter" if self.focus_handle.is_focused(window) => {
                if let Some(number) = self.ensure_highlighted_pr() {
                    self.open_detail(number, cx);
                    cx.stop_propagation();
                }
            }
            "escape"
                if self.focus_handle.is_focused(window) && self.highlighted_pr.take().is_some() =>
            {
                cx.notify();
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn finish_pr_merge(&mut self, number: u32, cx: &mut Context<Self>) {
        let existing_index = self.prs.iter().position(|pr| pr.number == number);
        let snapshot = self
            .detail
            .as_ref()
            .filter(|d| d.pull_request.number == number)
            .map(|d| d.pull_request.clone())
            .or_else(|| existing_index.and_then(|idx| self.prs.get(idx).cloned()));

        self.prs.retain(|pr| pr.number != number);
        self.track_conflicts(true, cx);
        self.recently_merged.retain(|m| m.pr.number != number);

        let linger_duration = merged_pr_linger_duration(&CoreGlobal::read(cx).storage);
        if let Some(pid) = self.project_id
            && let Some(cache) = GithubProjectCache::try_entity(cx)
        {
            cache.update(cx, |c, _| c.invalidate_prs_lists(pid));
        }
        if !linger_duration.is_zero()
            && let Some(mut pr) = snapshot
        {
            pr.draft = false;
            let merged_at = cx.background_executor().now();
            let dismiss_task = cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(linger_duration).await;
                let _updated = weak.update(cx, |this, cx| {
                    this.dismiss_recently_merged(number, cx);
                });
            });
            self.recently_merged.push(RecentlyMergedPr {
                pr,
                merged_at,
                duration: linger_duration,
                preferred_index: existing_index.unwrap_or(0),
                _dismiss_task: dismiss_task,
            });
        }
        self.pr_list_generation = self.pr_list_generation.wrapping_add(1);

        self.outcome = None;
        self._outcome_task = None;
        self.leave_done_pr(number, cx);
    }

    /// Goes back to the list after `number` was merged or closed, unless the dock moved on.
    fn leave_done_pr(&mut self, number: u32, cx: &mut Context<Self>) {
        if self.mode == PrMode::List || self.mode == PrMode::Detail(number) {
            self.mode = PrMode::List;
            self.load_list(cx);
        }
        cx.notify();
    }

    fn dismiss_recently_merged(&mut self, number: u32, cx: &mut Context<Self>) {
        let before = self.recently_merged.len();
        self.recently_merged.retain(|m| m.pr.number != number);
        self.prs.retain(|pr| pr.number != number);
        if self.recently_merged.len() != before {
            self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
            cx.notify();
        }
    }

    fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.mode = PrMode::Create;
        self.detail_loading = false;
        self.detail_refreshing = false;
        self.detail_refresh_pulse_gen = 0;
        self.list_refresh_pulse_gen = 0;
        self.detail_request_id = self.detail_request_id.wrapping_add(1);
        self._detail_fetch_task = None;
        self.error = None;
        self.draft = None;
        let parked = self.parked_create.remove(&(self.terminal_id, pid));
        self.create_draft_flag = parked.as_ref().is_some_and(|p| p.draft);
        self.create_body_preview = false;
        let (title, body) = parked
            .as_ref()
            .map(|p| (p.title.clone(), p.body.clone()))
            .unwrap_or_default();
        self.create_title_input.update(cx, |s, cx| {
            s.set_value(title, window, cx);
            s.focus(window, cx);
        });
        self.create_body_input
            .update(cx, |s, cx| s.set_value(body, window, cx));
        cx.notify();

        let window_handle = window.window_handle();
        let head = parked
            .as_ref()
            .map(|p| p.head.clone())
            .filter(|h| !h.is_empty());
        run_core(
            cx,
            move |core| {
                let draft = core.pull_request_draft(pid, head.as_deref())?;
                let bases = core.pull_request_base_branches(pid).unwrap_or_default();
                Ok::<_, oxide_core::Error>((draft, bases))
            },
            move |this, result, cx| {
                if this.project_id != Some(pid) || this.mode != PrMode::Create {
                    return;
                }
                match result {
                    Ok((draft, bases)) => {
                        this.create_head = draft.head.clone();
                        this.create_base = parked
                            .as_ref()
                            .map(|p| p.base.clone())
                            .filter(|b| !b.is_empty())
                            .unwrap_or_else(|| draft.base.clone());
                        this.commits_beyond = draft.commits_beyond;
                        // A form set aside before its draft loaded has nothing to restore.
                        let (title, body) = match &parked {
                            Some(p) if !p.title.is_empty() || !p.body.is_empty() => {
                                (p.title.clone(), p.body.clone())
                            }
                            _ => (draft.title.clone(), draft.body.clone()),
                        };
                        this.base_branches = if bases.is_empty() {
                            vec![draft.base.clone()]
                        } else {
                            bases
                        };
                        let heads = draft.heads.clone();
                        let has_heads = !heads.is_empty();
                        let head_idx = heads.iter().position(|h| h == &draft.head);
                        let base_list = this.base_branches.clone();
                        let base_idx = base_list.iter().position(|b| b == &this.create_base);
                        this.draft = Some(draft);
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            this.head_select.update(cx, |s, cx| {
                                s.set_items(SearchableVec::new(heads), window, cx);
                                s.set_selected_index(
                                    head_idx.map(|i| IndexPath::default().row(i)),
                                    window,
                                    cx,
                                );
                            });
                            this.base_select.update(cx, |s, cx| {
                                s.set_items(SearchableVec::new(base_list), window, cx);
                                s.set_selected_index(
                                    base_idx.map(|i| IndexPath::default().row(i)),
                                    window,
                                    cx,
                                );
                            });
                            this.create_title_input.update(cx, |s, cx| {
                                s.set_value(title, window, cx);
                            });
                            this.create_body_input.update(cx, |s, cx| {
                                s.set_value(body, window, cx);
                            });
                            if has_heads {
                                this.head_select.read(cx).focus_handle(cx).focus(window, cx);
                            } else {
                                this.create_title_input
                                    .update(cx, |s, cx| s.focus(window, cx));
                            }
                        });
                    }
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn select_head_branch(&mut self, head: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.create_head = head.clone();
        let window_handle = window.window_handle();
        run_core(
            cx,
            move |core| core.pull_request_draft(pid, Some(&head)),
            move |this, result, cx| {
                if let Ok(draft) = result {
                    this.commits_beyond = draft.commits_beyond;
                    let title = draft.title.clone();
                    let body = draft.body.clone();
                    this.draft = Some(draft);
                    let _updated = window_handle.update(cx, |_, window, cx| {
                        this.create_title_input
                            .update(cx, |s, cx| s.set_value(title, window, cx));
                        this.create_body_input
                            .update(cx, |s, cx| s.set_value(body, window, cx));
                    });
                    cx.notify();
                }
            },
        )
        .detach();
    }

    fn select_base_branch(&mut self, base: String, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.create_base = base.clone();
        let head = self.create_head.clone();
        run_core(
            cx,
            move |core| core.pull_request_commits_beyond(pid, &head, &base),
            |this, result, cx| {
                if let Ok(beyond) = result {
                    this.commits_beyond = beyond;
                    cx.notify();
                }
            },
        )
        .detach();
    }

    fn insert_created_pr(&mut self, pid: u32, pr: &PullRequest, cx: &mut Context<Self>) {
        let search_empty = self.search_input.read(cx).value().trim().is_empty();
        if self.project_id == Some(pid)
            && search_empty
            && !self.prs.iter().any(|existing| existing.number == pr.number)
        {
            self.prs.insert(0, pr.clone());
            self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
        }
        if let Some(cache) = GithubProjectCache::try_entity(cx) {
            cache.update(cx, |c, _| {
                let mut updated_lists = Vec::new();
                for mine in [false, true] {
                    let key = (mine, String::new());
                    if let Some((list, _)) = c.get_prs_list(pid, &key) {
                        let mut next = list.clone();
                        if !next.iter().any(|existing| existing.number == pr.number) {
                            next.insert(0, pr.clone());
                        }
                        updated_lists.push((key, next));
                    }
                }
                c.invalidate_prs_lists(pid);
                for (key, next) in updated_lists {
                    c.put_prs_list(pid, key, next);
                }
            });
        }
    }

    fn submit_create(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let title = self.create_title_input.read(cx).value().trim().to_string();
        if title.is_empty() {
            self.error = Some("Enter a pull request title.".to_string());
            cx.notify();
            return;
        }
        let input = PullRequestInput {
            title,
            body: self.create_body_input.read(cx).value().to_string(),
            base: self.create_base.clone(),
            head: self.create_head.clone(),
            draft: self.create_draft_flag,
        };
        self.submitting = true;
        self.error = None;
        cx.notify();
        let terminal_id = self.terminal_id;

        run_core(
            cx,
            move |core| core.create_pull_request(pid, &input),
            move |this, result, cx| {
                this.submitting = false;
                match result {
                    Ok(pr) => {
                        // A form set aside while it was being sent is done with.
                        this.parked_create.remove(&(terminal_id, pid));
                        let here = this.terminal_id == terminal_id && this.project_id == Some(pid);
                        if this.project_id == Some(pid) {
                            this.insert_created_pr(pid, &pr, cx);
                        } else if let Some(cache) = GithubProjectCache::try_entity(cx) {
                            cache.update(cx, |c, _| c.invalidate_prs_lists(pid));
                        }
                        if !here {
                            this.open_pr.insert((terminal_id, pid), pr.number);
                        } else if this.mode == PrMode::Create {
                            this.open_detail(pr.number, cx);
                        }
                    }
                    Err(err) => {
                        this.error = Some(format_create_pr_error(&err.to_string()));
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
        self.comment_preview = false;
        self.comment_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();

        run_core(
            cx,
            move |core| core.comment_pull_request(pid, number, &body),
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

    fn merge_pr(&mut self, number: u32, method: MergeMethod, auto: bool, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.selected_merge_method = Some(method);
        let delete_branch = self.delete_branch_on_merge;
        self.merge_menu_open = false;
        self.merge_in_flight = Some(if auto {
            MergeActionInFlight::EnablingAutoMerge
        } else {
            MergeActionInFlight::Merging
        });
        self.submitting = true;
        self.error = None;
        cx.notify();

        run_core(
            cx,
            move |core| core.merge_pull_request(pid, number, method, delete_branch, auto),
            move |this, result, cx| {
                this.submitting = false;
                this.merge_in_flight = None;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else if auto {
                    this.auto_merge = true;
                    this.refetch_if_open(pid, number, cx);
                } else if this.project_id == Some(pid) {
                    this.finish_pr_merge(number, cx);
                } else if let Some(cache) = GithubProjectCache::try_entity(cx) {
                    cache.update(cx, |c, _| c.invalidate_prs_lists(pid));
                }
            },
        )
        .detach();
    }

    fn disable_auto_merge(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.merge_menu_open = false;
        self.merge_in_flight = Some(MergeActionInFlight::DisablingAutoMerge);
        self.submitting = true;
        self.error = None;
        cx.notify();

        run_core(
            cx,
            move |core| core.disable_pull_request_auto_merge(pid, number),
            move |this, result, cx| {
                this.submitting = false;
                this.merge_in_flight = None;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.auto_merge = false;
                    this.refetch_if_open(pid, number, cx);
                }
            },
        )
        .detach();
    }

    fn close_pr(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.submitting = true;
        self.error = None;
        cx.notify();
        run_core(
            cx,
            move |core| core.close_pull_request(pid, number),
            move |this, result, cx| {
                this.submitting = false;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    if let Some(cache) = GithubProjectCache::try_entity(cx) {
                        cache.update(cx, |c, _| c.invalidate_prs_lists(pid));
                    }
                    if this.project_id == Some(pid) {
                        this.show_outcome("closed", number, cx);
                        this.leave_done_pr(number, cx);
                    }
                }
            },
        )
        .detach();
    }

    fn set_draft_flag(&mut self, number: u32, draft: bool, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.submitting = true;
        self.error = None;
        cx.notify();
        run_core(
            cx,
            move |core| core.set_pull_request_draft(pid, number, draft),
            move |this, result, cx| {
                this.submitting = false;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    if let Some(cache) = GithubProjectCache::try_entity(cx) {
                        cache.update(cx, |c, _| c.invalidate_prs_lists(pid));
                    }
                    this.refetch_if_open(pid, number, cx);
                    this.load_list(cx);
                }
            },
        )
        .detach();
    }

    fn update_branch(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.submitting = true;
        self.error = None;
        cx.notify();
        run_core(
            cx,
            move |core| core.update_pull_request_branch(pid, number),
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

    fn edit_pr(&mut self, number: u32, edit: PullRequestEdit, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        run_core(
            cx,
            move |core| core.edit_pull_request(pid, number, &edit),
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
        let PrMode::Detail(number) = self.mode else {
            return;
        };
        if let Some(detail_arc) = self.detail.as_mut() {
            let d = Arc::make_mut(detail_arc);
            if d.node_id == subject_id {
                d.reactions = toggle_reaction_groups(&d.reactions, content, add);
            } else {
                for item in &mut d.timeline {
                    match item {
                        oxide_core::TimelineItem::Comment(c) if c.id == subject_id => {
                            if let Some(r) = c.reactions.as_mut() {
                                *r = toggle_reaction_groups(r, content, add);
                            }
                        }
                        oxide_core::TimelineItem::Review(r_item) if r_item.id == subject_id => {
                            if let Some(r) = r_item.reactions.as_mut() {
                                *r = toggle_reaction_groups(r, content, add);
                            }
                        }
                        _ => {}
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

    fn set_detail(&mut self, detail: PullRequestDetail) {
        let same_pr_changed = self.detail.as_ref().is_some_and(|prev| {
            prev.pull_request.number == detail.pull_request.number && **prev != detail
        });
        if same_pr_changed && !self.detail_refreshing {
            self.detail_refresh_pulse_gen = self.detail_refresh_pulse_gen.wrapping_add(1);
        }
        let arc = Arc::new(detail);
        self.detail_cache = Some(PrDetailCache::from_detail(&arc));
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
            self.detail_cache = Some(PrDetailCache::from_detail(d));
            self.sync_detail_slots();
        }
    }

    /// Opens or closes the job list with a smooth, monitor-refresh-rate height transition.
    fn toggle_checks(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.checks_open = !self.checks_open;
        self.checks_anim_gen = self.checks_anim_gen.wrapping_add(1);
        let target = if self.checks_open { 1.0_f32 } else { 0.0 };
        if cx.reduce_motion() {
            self.checks_anim = target;
            self.remeasure_slot(PrDetailSlot::MergeBox);
            cx.notify();
            return;
        }
        let anim_gen = self.checks_anim_gen;
        let start = self.checks_anim;
        let started_at = std::time::Instant::now();
        Self::schedule_checks_anim_frame(
            cx.entity().downgrade(),
            anim_gen,
            start,
            target,
            started_at,
            window,
        );
    }

    fn schedule_checks_anim_frame(
        weak: gpui_kit::WeakEntity<Self>,
        anim_gen: u64,
        start: f32,
        target: f32,
        started_at: std::time::Instant,
        window: &Window,
    ) {
        const DURATION_SECS: f32 = 0.22;
        window.on_next_frame(move |window, cx| {
            let should_continue = weak
                .update(cx, |this, cx| {
                    if this.checks_anim_gen != anim_gen {
                        return false;
                    }
                    let t = (started_at.elapsed().as_secs_f32() / DURATION_SECS).clamp(0.0, 1.0);
                    this.checks_anim = if t >= 1.0 {
                        target
                    } else {
                        start + (target - start) * t
                    };
                    this.remeasure_slot(PrDetailSlot::MergeBox);
                    cx.notify();
                    t < 1.0
                })
                .unwrap_or(false);
            if should_continue {
                Self::schedule_checks_anim_frame(weak, anim_gen, start, target, started_at, window);
            }
        });
    }

    fn remeasure_slot(&mut self, slot: PrDetailSlot) {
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
        self.remeasure_slot(PrDetailSlot::Timeline(tl_ix));
    }

    fn build_detail_slots(
        &self,
        d: &PullRequestDetail,
        cache: &PrDetailCache,
    ) -> Vec<PrDetailSlot> {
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
        slots
    }

    /// Opens a tab of the detail at its top.
    fn set_detail_tab(&mut self, tab: PrDetailTab, cx: &mut Context<Self>) {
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
                    let PrMode::Detail(number) = this.mode else {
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
                    let PrMode::Detail(number) = this.mode else {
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
                    this.remeasure_slot(PrDetailSlot::Timeline(idx));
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
                        this.open_detail(num, cx);
                    } else if let Some(cb) = &this.on_open_issue {
                        cb(num, cx);
                    }
                });
            }),
        }
    }
}

impl Render for PullRequestsSurface {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_unsent_text(window, cx);
        if std::mem::take(&mut self.release_input_focus) {
            let typing = [
                self.comment_input.focus_handle(cx),
                self.edit_comment_input.focus_handle(cx),
                self.create_title_input.focus_handle(cx),
                self.create_body_input.focus_handle(cx),
            ]
            .iter()
            .any(|handle| handle.is_focused(window));
            if typing {
                self.focus_handle.focus(window, cx);
            }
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
                .id("prs-surface")
                .test_support()
                .track_focus(&self.focus_handle)
                .size_full()
                .font_family(surfaces_font)
                .p_4()
                .gap_2()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(LucideIcon::GitPullRequest)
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
                        .child("Select a Project terminal to view and manage pull requests."),
                )
                .into_any_element();
        }

        if let Some(st) = &self.state
            && st.availability != GithubAvailability::Ready
        {
            let guidance = st.guidance.clone().unwrap_or_else(|| {
                "Sign in with `gh auth login` to use Pull Requests.".to_string()
            });
            return v_flex()
                .id("prs-surface")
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
                    Button::new("prs-retry-auth")
                        .outline()
                        .small()
                        .disabled(self.loading)
                        .material_loading(
                            "prs-retry-auth-spinner",
                            self.loading,
                            None,
                            "Refresh",
                            Size::Small,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
                .into_any_element();
        }

        let can_go_back = !matches!(self.mode, PrMode::List) && !self.submitting;
        let entity = cx.entity();
        let content = match self.mode {
            PrMode::List => {
                let filtered =
                    !self.search_input.read(cx).value().trim().is_empty() || self.mine_filter;
                v_flex()
                    .id("prs-surface")
                    .test_support()
                    .track_focus(&self.focus_handle)
                    .on_action(cx.listener(Self::handle_input_escape))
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
                                    .capture_key_down(cx.listener(
                                        |this, ev: &KeyDownEvent, window, cx| {
                                            let mods = &ev.keystroke.modifiers;
                                            let plain = !mods.control
                                                && !mods.platform
                                                && !mods.alt
                                                && !mods.shift;
                                            if ev.keystroke.key == "escape" && plain {
                                                if !this.search_input.read(cx).value().is_empty() {
                                                    this.search_input.update(cx, |s, cx| {
                                                        s.set_value("", window, cx)
                                                    });
                                                    this.load_list(cx);
                                                } else {
                                                    this.focus_handle.focus(window, cx);
                                                }
                                                cx.stop_propagation();
                                                cx.notify();
                                            } else if ev.keystroke.key == "down" && plain {
                                                this.ensure_highlighted_pr();
                                                this.scroll_highlighted_into_view();
                                                this.focus_handle.focus(window, cx);
                                                cx.stop_propagation();
                                                cx.notify();
                                            }
                                        },
                                    ))
                                    .child(render_search_field_with_id(
                                        "prs-search",
                                        &self.search_input,
                                        window,
                                        cx,
                                    )),
                            )
                            .when(self.loading && self.visible_pr_count() > 0, |row| {
                                row.child(
                                    div()
                                        .id("prs-list-refresh-spinner")
                                        .test_support()
                                        .flex_shrink_0()
                                        .child(render_compact_spinner(cx)),
                                )
                            })
                            .child(
                                Button::new("prs-filter-mine")
                                    .outline()
                                    .small().h_8().px_3()
                                    .selected(self.mine_filter)
                                    .label("Mine")
                                    .tooltip("Only pull requests you opened")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.mine_filter = !this.mine_filter;
                                        this.load_list(cx);
                                    })),
                            )
                            .child(
                                div().id("prs-new-btn").test_support().child(
                                    Button::new("prs-new-btn-inner")
                                        .primary()
                                        .small().h_8().px_3()
                                        .icon(LucideIcon::GitPullRequest)
                                        .label("New pull request")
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
                        let outcome = self.outcome;
                        let visible_count = self.visible_pr_count();
                        let has_visible_prs = visible_count > 0;
                        let show_skeleton = self.loading && !has_visible_prs;
                        let show_empty = !self.loading && !has_visible_prs;
                        if show_skeleton || show_empty {
                            v_flex()
                                .id("prs-list-scroll")
                                .flex_1()
                                .min_h_0()
                                .p_3()
                                .gap_2()
                                .overflow_y_scrollbar()
                                .when(show_skeleton, |col| {
                                    col.child(render_github_list_skeleton(
                                        "prs",
                                        GithubListSkeletonKind::PullRequests,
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
                                                Icon::new(LucideIcon::GitPullRequest)
                                                    .size(px(32.0))
                                                    .text_color(palette.text_muted),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_semibold()
                                                    .text_color(palette.text_bright)
                                                    .child(if filtered {
                                                        "No pull requests match."
                                                    } else {
                                                        "No open pull requests."
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .text_color(palette.text_muted)
                                                    .child(if filtered {
                                                        "Nothing in this Project’s repository matches these filters."
                                                    } else {
                                                        "Pull requests opened from this Project’s branches appear here."
                                                    }),
                                            )
                                            .child(
                                                Button::new("prs-empty-new")
                                                    .primary()
                                                    .small()
                                                    .icon(LucideIcon::GitPullRequest)
                                                    .label("New pull request")
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.open_create(window, cx);
                                                    })),
                                            ),
                                    )
                                })
                                .into_any_element()
                        } else {
                            let total_rows = usize::from(outcome.is_some()) + visible_count;
                            if self.pr_list_synced_generation != self.pr_list_generation
                                || self.pr_list_state.item_count() != total_rows
                            {
                                self.pr_list_synced_generation = self.pr_list_generation;
                                self.pr_list_state
                                    .reset_with_uniform_height(total_rows, px(120.0));
                            }
                            let list_state = self.pr_list_state.clone();
                            let surface = cx.entity();
                            let surface_focused = self.focus_handle.is_focused(window);
                            let list_el = div()
                                .id("prs-list-scroll")
                                .relative()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .overflow_hidden()
                                .child(
                                    list(list_state.clone(), move |ix, window, cx| {
                                        surface.update(cx, |this, cx| {
                                            this.render_pr_list_row(
                                                ix,
                                                total_rows,
                                                surface_focused,
                                                window,
                                                cx,
                                            )
                                        })
                                    })
                                    .size_full(),
                                )
                                .child(Scrollbar::vertical(&list_state));
                            apply_refresh_opacity(
                                list_el,
                                self.loading,
                                ("prs-list-refresh-pulse", self.list_refresh_pulse_gen),
                                self.list_refresh_pulse_gen,
                            )
                        }
                    })
                    .into_any_element()
            }

            PrMode::Create => self.render_create(cx),

            PrMode::Detail(number) => self.render_detail(number, window, cx),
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

impl PullRequestsSurface {
    fn render_pr_list_row(
        &self,
        ix: usize,
        total_rows: usize,
        surface_focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let radius = cx.theme().radius;
        let mono_font = cx.theme().mono_font_family.clone();
        let pid = self.project_id;
        let has_outcome = self.outcome.is_some();
        let is_first = ix == 0;
        let is_last = ix + 1 >= total_rows;

        if has_outcome && ix == 0 {
            let Some((kind, num)) = self.outcome else {
                return div().id("pr-list-outcome-empty").into_any_element();
            };
            return div()
                .id("pr-list-outcome")
                .w_full()
                .px_3()
                .pt_3()
                .pb_2()
                .child(
                    div()
                        .px_2()
                        .pb_1()
                        .text_xs()
                        .text_color(palette.text_disabled)
                        .child(format!("#{num} {kind}")),
                )
                .into_any_element();
        }

        let pr_ix = ix - usize::from(has_outcome);
        let entries = self.visible_pr_entries();
        let Some(entry) = entries.get(pr_ix) else {
            return div().id(("pr-list-missing", ix)).into_any_element();
        };
        let (pr, merged_info) = match entry {
            PrListEntry::Open(pr) => (*pr, None),
            PrListEntry::Merged(merged) => (&merged.pr, Some((merged.merged_at, merged.duration))),
        };
        let is_merged = merged_info.is_some();
        let number = pr.number;
        let phase = if is_merged {
            PullRequestPhase::Merged
        } else if pr.draft {
            PullRequestPhase::Draft
        } else {
            PullRequestPhase::Open
        };
        let status = card_status::status_box(pr).filter(|_| !is_merged);
        let is_highlighted = crate::shared::is_keyboard_focus_visible(cx)
            && surface_focused
            && self.highlighted_pr == Some(number);
        let card_border = if is_highlighted {
            palette.focus_ring
        } else if is_merged {
            palette.tint(palette.hint, 0.35)
        } else {
            palette.border
        };
        let card_bg = if is_highlighted {
            palette.elevated
        } else {
            palette.surface
        };
        let badge_id = if is_merged {
            format!("pr-row-merged-badge-{number}")
        } else {
            format!("pr-row-{number}-state")
        };
        let badge = render_state_badge(badge_id.into(), phase, cx);

        // State, number, author and age, then the title, then the branches.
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
                    .child(badge)
                    .child(
                        div()
                            .id(SharedString::from(format!("pr-row-{number}-number")))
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
                            .child(render_avatar(&pr.author, 16.0, pid, cx))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(pr.author.clone()),
                            )
                            .when(!pr.created_at.is_empty(), |row| {
                                row.child(
                                    div()
                                        .flex_shrink_0()
                                        .child(format_relative_iso(&pr.created_at)),
                                )
                            }),
                    )
                    .when_some(status.as_ref(), |row, mb| {
                        row.child(card_status::glyph_strip(number, mb, &palette))
                    }),
            )
            .child(
                div()
                    .id(SharedString::from(format!("pr-row-{number}-title")))
                    .test_support()
                    .w_full()
                    .text_base()
                    .font_semibold()
                    .text_color(palette.text_bright)
                    .child(pr.title.clone()),
            )
            // Full names on one line, which scrolls sideways when it does not fit. A vertical
            // wheel over it still scrolls the list.
            .child(
                h_flex()
                    // Per Project, so one never inherits another's sideways scroll.
                    .id(SharedString::from(format!(
                        "pr-row-{number}-branches-{pid:?}"
                    )))
                    .w_full()
                    .min_w_0()
                    .h(px(CARD_ROW_HEIGHT))
                    .items_center()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .child(self.render_branch_pair(
                        &format!("pr-row-{number}"),
                        &pr.head,
                        &pr.base,
                        false,
                        window,
                        cx,
                    )),
            );

        div()
            .id(("pr-list-slot", number as usize))
            .w_full()
            .px_3()
            .when(is_first, |d| d.pt_3())
            .map(|d| if is_last { d.pb_3() } else { d.pb_2() })
            .child(
                v_flex()
                    .id(SharedString::from(format!("pr-row-{number}")))
                    .test_support()
                    .w_full()
                    .rounded(radius)
                    .border_1()
                    .border_color(card_border)
                    .bg(card_bg)
                    .overflow_hidden()
                    .cursor_pointer()
                    .when(!is_highlighted, |el| {
                        el.hover(|el| el.bg(palette.elevated).border_color(palette.element_border))
                    })
                    .active(|el| el.bg(palette.element_active))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_detail(number, cx);
                    }))
                    .draggable_github_link(DraggedGithubLink::pull_request(
                        number, &pr.title, &pr.url,
                    ))
                    .child(row_body)
                    .when_some(merged_info, |card, (merged_at, duration)| {
                        card.child(render_merged_countdown_bar(
                            number,
                            merged_at,
                            duration,
                            palette.tint(palette.hint, 0.16),
                            palette.hint,
                        ))
                    }),
            )
            .into_any_element()
    }

    fn render_create(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let draft = self.draft.clone();
        let heads = draft.as_ref().map(|d| d.heads.clone()).unwrap_or_default();
        let protected = draft.as_ref().is_some_and(|d| d.protected);
        let bases = self.base_branches.clone();
        let md_ctx = MarkdownContext {
            project_id: self.project_id,
            signed_images: &[],
            workspace_model: self.workspace_model.clone(),
            text_views: None,
        };
        let same_branch = !self.create_head.is_empty() && self.create_head == self.create_base;
        let no_diff = self.commits_beyond == Some(0);
        let can_create = !self.submitting
            && !self.create_title_input.read(cx).value().trim().is_empty()
            && !self.create_base.is_empty()
            && !self.create_head.is_empty()
            && !protected
            && !same_branch
            && !no_diff;

        let entity_preview = cx.entity();
        let entity_submit = cx.entity();

        v_flex()
            .id("prs-surface")
            .test_support()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_input_escape))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                let mods = &ev.keystroke.modifiers;
                let is_mod = crate::shared::is_mod_key(mods);
                if ev.keystroke.key == "enter" && is_mod && !mods.alt {
                    this.submit_create(cx);
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(Self::handle_create_key_down))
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
                        Button::new("pr-create-back")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowLeft)
                            .label("Pull requests")
                            .disabled(self.submitting)
                            .when(!self.submitting, |b| b.cursor_pointer())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.mode = PrMode::List;
                                this.focus_handle.focus(window, cx);
                                this.scroll_highlighted_into_view();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .id("pr-create-scroll")
                    .flex_1()
                    .min_h_0()
                    .p_3()
                    .gap_3()
                    .overflow_y_scrollbar()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child("New pull request"),
                    )
                    .when(!heads.is_empty() || !bases.is_empty(), |col| {
                        col.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .when(!heads.is_empty(), |row| {
                                    row.child(
                                        div().flex_1().min_w_0().child(
                                            Select::new(&self.head_select)
                                                .small()
                                                .placeholder("Head branch"),
                                        ),
                                    )
                                })
                                .child(
                                    Icon::new(LucideIcon::ArrowRight)
                                        .xsmall()
                                        .text_color(palette.text_disabled),
                                )
                                .when(!bases.is_empty(), |row| {
                                    row.child(
                                        div().flex_1().min_w_0().child(
                                            Select::new(&self.base_select)
                                                .small()
                                                .placeholder("Base branch"),
                                        ),
                                    )
                                }),
                        )
                    })
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child("Title"),
                            )
                            .child(Input::new(&self.create_title_input).id("pr-create-title").small()),
                    )
                    .child(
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
                                    id_prefix: "pr-create-md",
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
                            )),
                    )
                    .child(
                        Checkbox::new("pr-create-draft-toggle")
                            .checked(self.create_draft_flag)
                            .label("Create as draft")
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.create_draft_flag = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(if protected || same_branch || no_diff {
                                palette.warning
                            } else {
                                palette.text_muted
                            })
                            .child(if protected {
                                format!(
                                    "Create a feature branch to open a pull request: {} can’t be the head.",
                                    self.create_head
                                )
                            } else if same_branch {
                                "The head and the base are the same branch. Choose a different head or base."
                                    .to_string()
                            } else if no_diff {
                                format!(
                                    "No commits on {} beyond {}. Commit changes before creating a pull request.",
                                    self.create_head, self.create_base
                                )
                            } else {
                                format!(
                                    "{} will be pushed before the pull request is created.",
                                    self.create_head
                                )
                            }),
                    )
                    .when_some(self.error.clone(), |col, err| {
                        col.child(div().text_xs().text_color(palette.error).child(err))
                    })
                    .child(
                        Button::new("pr-create-submit")
                            .primary()
                            .small()
                            .w_full()
                            .disabled(!can_create)
                            .material_loading(
                                "pr-create-submit-spinner",
                                self.submitting,
                                Some(LucideIcon::GitPullRequest),
                                if self.submitting {
                                    "Creating…"
                                } else if self.create_draft_flag {
                                    "Create draft pull request"
                                } else {
                                    "Create pull request"
                                },
                                Size::Small,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.submit_create(cx))),
                    ),
            )
            .into_any_element()
    }

    /// State, author, title and branches: what stays in place while the tabs scroll.
    fn render_pr_header(
        &self,
        props: PrHeaderProps<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let PrHeaderProps {
            pid,
            phase,
            title,
            author,
            created_at,
            head,
            base,
            diff_stats,
        } = props;
        let mono_font = cx.theme().mono_font_family.clone();
        let palette = OxideTheme::read(cx).palette;
        v_flex()
            .id("pr-detail-header-meta")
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
                    .child(render_state_badge("pr-detail-state".into(), phase, cx))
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
                    .when_some(diff_stats, |row, (additions, deletions, changed_files)| {
                        row.child(
                            h_flex()
                                .flex_shrink_0()
                                .gap_1()
                                .items_center()
                                .text_xs()
                                .child(
                                    div()
                                        .font_family(mono_font.clone())
                                        .text_color(palette.success)
                                        .child(format!("+{additions}")),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font.clone())
                                        .text_color(palette.error)
                                        .child(format!("−{deletions}")),
                                )
                                .child(div().text_color(palette.text_disabled).child(format!(
                                    "in {changed_files} {}",
                                    if changed_files == 1 { "file" } else { "files" }
                                ))),
                        )
                    }),
            )
            .child(
                div()
                    .id("pr-detail-title")
                    .test_support()
                    .w_full()
                    .text_base()
                    .font_semibold()
                    .text_color(palette.text_bright)
                    .child(title.to_string()),
            )
            // Full names on one line, which scrolls sideways when it does not fit.
            .child(
                h_flex()
                    // Per pull request, so one never inherits another's sideways scroll.
                    .id(("pr-detail-branches", self.detail_scroll_generation))
                    .w_full()
                    .min_w_0()
                    .h(px(CARD_ROW_HEIGHT))
                    .items_center()
                    .overflow_x_scroll()
                    .child(self.render_branch_pair("pr-detail", head, base, true, window, cx)),
            )
            .into_any_element()
    }

    fn render_pr_detail_tabs(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let count = self
            .detail_cache
            .as_ref()
            .map_or(0, |c| c.conversation_count);
        let surface = cx.entity();
        let compact_surface = cx.entity();
        render_detail_tabs(
            DetailTabsProps {
                id: "pr-detail-tabs",
                tabs: PrDetailTab::ALL
                    .map(|tab| DetailTab {
                        id: tab.id(),
                        icon_id: tab.icon_id(),
                        icon: tab.icon(),
                        label: tab.label(),
                        count: (tab == PrDetailTab::Conversation)
                            .then_some(("pr-conversation-count", count)),
                    })
                    .into(),
                focus: self.detail_tabs_focus.clone(),
                surface_focus: self.focus_handle.clone(),
                selected: PrDetailTab::ALL
                    .iter()
                    .position(|&tab| tab == self.detail_tab)
                    .unwrap_or_default(),
                compact: self.detail_tabs_compact,
                on_select: Rc::new(move |ix, cx| {
                    if let Some(&tab) = PrDetailTab::ALL.get(ix) {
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
        // Strictly gate detail rendering so a previous PR's detail can never render here.
        let detail = self
            .detail
            .as_ref()
            .filter(|d| d.pull_request.number == number)
            .cloned();
        let summary = if detail.is_none() {
            self.prs.iter().find(|p| p.number == number).cloned()
        } else {
            None
        };
        let header_url = detail
            .as_ref()
            .map(|d| d.pull_request.url.clone())
            .or_else(|| summary.as_ref().map(|p| p.url.clone()))
            .filter(|u| !u.is_empty());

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
                Button::new("pr-detail-back")
                    .ghost()
                    .small()
                    // The button pads 8px; pull it back so the arrow sits on the 12px inset.
                    .ml_neg_2()
                    .icon(IconName::ArrowLeft)
                    .label("Pull requests")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.reset_to_list(cx);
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
                            Button::new("pr-copy-link")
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
                            Button::new("pr-open-github")
                                .ghost()
                                .xsmall()
                                .icon(LucideIcon::Github)
                                .tooltip("Open this pull request on GitHub")
                                .on_click(move |_, window, cx| {
                                    wm.update(cx, |m, cx| {
                                        m.open_external_link(&url_open, window, cx)
                                    });
                                }),
                        ),
                )
            });

        let header = if let Some(d) = &detail {
            Some(self.render_pr_header(
                PrHeaderProps {
                    pid,
                    phase: d.phase,
                    title: &d.pull_request.title,
                    author: &d.pull_request.author,
                    created_at: &d.pull_request.created_at,
                    head: &d.pull_request.head,
                    base: &d.pull_request.base,
                    diff_stats: Some((d.additions, d.deletions, d.changed_files)),
                },
                window,
                cx,
            ))
        } else {
            summary.as_ref().map(|pr| {
                let phase = if pr.draft {
                    PullRequestPhase::Draft
                } else {
                    PullRequestPhase::Open
                };
                self.render_pr_header(
                    PrHeaderProps {
                        pid,
                        phase,
                        title: &pr.title,
                        author: &pr.author,
                        created_at: &pr.created_at,
                        head: &pr.head,
                        base: &pr.base,
                        diff_stats: None,
                    },
                    window,
                    cx,
                )
            })
        };
        let has_header = header.is_some();
        if let Some(d) = &detail
            && self.detail_cache.is_none()
        {
            self.detail_cache = Some(PrDetailCache::from_detail(d));
        }
        // Also while loading under a known header, so the content does not shift when it arrives.
        let tabs = (detail.is_some() || (self.detail_loading && has_header))
            .then(|| self.render_pr_detail_tabs(window, cx));

        let body_and_footer = if let Some(d) = detail {
            self.sync_detail_slots();

            let verdict = self
                .detail_cache
                .as_ref()
                .and_then(|c| c.merge_box.as_ref().map(|m| m.verdict))
                .unwrap_or(Verdict::Ready);

            let callbacks = self.timeline_callbacks(cx);
            let list_state = self.detail_list_state.clone();
            let surface = cx.entity();

            let scroll_area = div()
                .id(("pr-detail-scroll", self.detail_scroll_generation))
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(
                    list(list_state.clone(), move |ix, window, cx| {
                        let callbacks = callbacks.clone();
                        surface.update(cx, |this, cx| {
                            div()
                                .w_full()
                                .when(ix == 0, |row| row.pt_3())
                                .child(
                                    this.render_pr_detail_slot(number, ix, &callbacks, window, cx),
                                )
                                .into_any_element()
                        })
                    })
                    .size_full(),
                )
                .child(Scrollbar::vertical(&list_state));

            // Sticky footer (.pr-merge)
            let footer = self.render_merge_footer(number, &d, verdict, window, cx);

            let detail_el = v_flex()
                .id("pr-detail-loaded")
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(scroll_area)
                .child(footer);
            apply_refresh_opacity(
                detail_el,
                self.detail_refreshing,
                ("pr-detail-refresh-pulse", self.detail_refresh_pulse_gen),
                self.detail_refresh_pulse_gen,
            )
        } else if self.detail_loading {
            v_flex()
                .flex_1()
                .min_h_0()
                .p_3()
                .gap_3()
                .overflow_y_scrollbar()
                .id(("pr-detail-scroll", self.detail_scroll_generation))
                .child(render_pr_detail_skeleton("pr", !has_header, cx))
                .into_any_element()
        } else {
            div().into_any_element()
        };

        v_flex()
            .id("prs-surface")
            .test_support()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_input_escape))
            .on_key_down(cx.listener(Self::handle_detail_key_down))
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

    fn render_pr_detail_slot(
        &mut self,
        number: u32,
        ix: usize,
        callbacks: &TimelineCallbacks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(&slot) = self.detail_slots.get(ix) else {
            return div().id(("pr-slot-missing", ix)).into_any_element();
        };
        let (Some(d), Some(cache)) = (self.detail.as_ref(), self.detail_cache.as_ref()) else {
            return div().id(("pr-slot-empty", ix)).into_any_element();
        };
        let pid = self.project_id;
        let pr = &d.pull_request;

        match slot {
            PrDetailSlot::DescriptionEmpty => div()
                .id("pr-desc-empty")
                .test_support()
                .w_full()
                .px_3()
                .pb_2()
                .text_xs()
                .italic()
                .text_color(cx.theme().muted_foreground)
                .child("No description provided.")
                .into_any_element(),

            PrDetailSlot::DescriptionBlock(block_idx) => {
                let Some(block) = cache.description_blocks.get(block_idx) else {
                    return div().id(("pr-slot-desc-blk", block_idx)).into_any_element();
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
                let block_id = SharedString::from(format!("pr-desc-md-{number}-{block_idx}"));
                let body = div()
                    .w_full()
                    .px_3()
                    .pb(pb)
                    .child(render_markdown_block(block_id, block, &md_ctx, cx));
                if block_idx == 0 {
                    body.id("pr-desc-body").test_support().into_any_element()
                } else {
                    body.into_any_element()
                }
            }

            PrDetailSlot::DescriptionReactions => div()
                .id("pr-desc-reactions")
                .test_support()
                .w_full()
                .px_3()
                .pb_3()
                .child(render_reaction_bar(
                    "pr-desc",
                    &d.node_id,
                    &d.reactions,
                    &callbacks.on_toggle_reaction,
                    cx,
                ))
                .into_any_element(),

            PrDetailSlot::MergeBox => match cache.merge_box.as_ref() {
                Some(mb) => self.render_merge_box_card(number, mb, cache, window, cx),
                None => div()
                    .id(("pr-slot-merge", number as usize))
                    .into_any_element(),
            },

            PrDetailSlot::People => {
                let live = matches!(d.phase, PullRequestPhase::Open | PullRequestPhase::Draft);
                let is_draft = d.phase == PullRequestPhase::Draft;
                let entity_rev = cx.entity();
                let entity_asg = cx.entity();
                let entity_lbl = cx.entity();
                let entity_draft = cx.entity();
                div()
                    .id("pr-overview-people")
                    .test_support()
                    .w_full()
                    .px_3()
                    .pb_3()
                    .child(render_people_card(
                        PeopleCardProps {
                            id_prefix: "pr-detail",
                            project_id: pid,
                            editable: live,
                            busy: self.submitting,
                            viewer: &d.viewer,
                            author: &pr.author,
                            assignees: &d.assignees,
                            labels: &d.labels,
                            reviewers: Some(&d.reviewers),
                            show_convert_to_draft: live && !is_draft,
                            candidates: self.candidates.as_ref(),
                            reviewer_filter: Some(&self.reviewer_filter_input),
                            assignee_filter: &self.assignee_filter_input,
                            label_filter: &self.label_filter_input,
                            on_toggle_reviewer: Some(Rc::new(move |user, add, cx| {
                                entity_rev.update(cx, |this, cx| {
                                    let mut edit = PullRequestEdit::default();
                                    if add {
                                        edit.add_reviewers.push(user);
                                    } else {
                                        edit.remove_reviewers.push(user);
                                    }
                                    this.edit_pr(number, edit, cx);
                                });
                            })),
                            on_toggle_assignee: Rc::new(move |user, add, cx| {
                                entity_asg.update(cx, |this, cx| {
                                    let mut edit = PullRequestEdit::default();
                                    if add {
                                        edit.add_assignees.push(user);
                                    } else {
                                        edit.remove_assignees.push(user);
                                    }
                                    this.edit_pr(number, edit, cx);
                                });
                            }),
                            on_toggle_label: Rc::new(move |lbl, add, cx| {
                                entity_lbl.update(cx, |this, cx| {
                                    let mut edit = PullRequestEdit::default();
                                    if add {
                                        edit.add_labels.push(lbl);
                                    } else {
                                        edit.remove_labels.push(lbl);
                                    }
                                    this.edit_pr(number, edit, cx);
                                });
                            }),
                            on_convert_to_draft: Some(Rc::new(move |cx| {
                                entity_draft.update(cx, |this, cx| {
                                    this.set_draft_flag(number, true, cx);
                                });
                            })),
                        },
                        cx,
                    ))
                    .into_any_element()
            }

            PrDetailSlot::Timeline(tl_idx) => {
                let Some(item) = d.timeline.get(tl_idx) else {
                    return div().id(("pr-slot-tl", tl_idx)).into_any_element();
                };
                let has_truncated_row = d.timeline_truncated && !pr.url.is_empty();
                let timeline_rows = d.timeline.len() + usize::from(has_truncated_row);
                let editing_ref = self
                    .editing_comment
                    .as_ref()
                    .map(|(id, input)| (id.as_str(), input, self.edit_comment_preview));
                let item_props = TimelineItemProps {
                    id_prefix: "pr-tl",
                    project_id: pid,
                    root_author: &pr.author,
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
                    .id(("pr-slot-tl", tl_idx))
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

            PrDetailSlot::TimelineTruncated => {
                let timeline_rows = d.timeline.len() + 1;
                div()
                    .id(("pr-slot-tl-trunc", number as usize))
                    .w_full()
                    .px_3()
                    .child(render_timeline_truncated_row(
                        "pr-tl",
                        d.timeline.len(),
                        timeline_rows,
                        &pr.url,
                        &self.workspace_model,
                        cx,
                    ))
                    .into_any_element()
            }

            PrDetailSlot::Composer => self.render_pr_detail_composer_slot(number, cx),
        }
    }

    fn render_pr_detail_composer_slot(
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
            .id(("pr-slot-composer", number as usize))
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
                            id_prefix: "pr-comment-md",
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
                        Button::new("pr-comment-submit")
                            .outline()
                            .small()
                            .disabled(self.submitting || !has_comment_draft)
                            .label("Comment")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.submit_comment(number, window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_check_row(
        &self,
        id: &str,
        chk: &oxide_core::PullRequestCheck,
        optional: bool,
        cx: &App,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let state_color = match chk.state {
            CheckState::Success => palette.success,
            CheckState::Failure => palette.error,
            CheckState::Pending => palette.warning,
            CheckState::Neutral => palette.text_muted,
            CheckState::Skipped => palette.text_disabled,
        };
        let url = chk.url.clone();
        let wm = self.workspace_model.clone();

        h_flex()
            .id(SharedString::from(id.to_string()))
            .test_support()
            .w_full()
            .min_h(px(36.0))
            .px_3()
            .gap_2p5()
            .items_center()
            .border_t_1()
            .border_color(palette.border)
            .when(chk.state == CheckState::Failure, |r| {
                r.bg(palette.tint(palette.error, 0.07))
            })
            .when_some(url, |r, u| {
                r.cursor_pointer()
                    .hover(|s| s.bg(palette.elevated))
                    .active(|s| s.bg(palette.element_active))
                    .on_click(move |_, window, cx| {
                        wm.update(cx, |m, cx| m.open_external_link(&u, window, cx));
                    })
            })
            .child(render_check_icon(id, chk.state, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .when(chk.state == CheckState::Failure, |d| {
                        d.font_semibold().text_color(palette.text_bright)
                    })
                    .when(chk.state != CheckState::Failure, |d| {
                        d.text_color(palette.text)
                    })
                    .child(chk.name.clone()),
            )
            .when(optional, |r| {
                r.child(
                    div()
                        .px_1p5()
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(palette.element)
                        .text_size(px(11.0))
                        .text_color(palette.text_muted)
                        .child("Not required"),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(state_color)
                    .child(check_state_word(chk.state)),
            )
            .when(chk.url.is_some(), |r| {
                r.child(
                    Icon::new(IconName::ExternalLink)
                        .size(px(12.0))
                        .text_color(palette.text_disabled),
                )
            })
            .into_any_element()
    }

    fn render_merge_box_card(
        &self,
        number: u32,
        mb: &MergeBox,
        cache: &PrDetailCache,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let radius_lg = cx.theme().radius_lg;
        let verdict_color = tone_color(mb.verdict.tone(), &palette);
        let verdict_icon = match mb.verdict {
            Verdict::Ready => LucideIcon::CircleCheck,
            Verdict::Waiting => LucideIcon::Clock,
            Verdict::Blocked => LucideIcon::CircleX,
            Verdict::Draft => LucideIcon::GitPullRequestDraft,
        };

        const JOB_ROW_HEIGHT: f32 = 36.0;
        let eased = {
            let t = self.checks_anim.clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let job_count = cache.deduped_checks.len();
        let list_height = JOB_ROW_HEIGHT * job_count as f32 * eased;

        let live = cache.live;
        let header = h_flex()
            .w_full()
            .px_3()
            .py_2()
            .gap_2p5()
            .items_center()
            .bg(palette.tint(verdict_color, 0.08))
            .child(
                Icon::new(verdict_icon)
                    .size(px(18.0))
                    .text_color(verdict_color)
                    .flex_shrink_0(),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .gap_x_2()
                    .gap_y_0p5()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(if mb.verdict == Verdict::Draft {
                                palette.text_bright
                            } else {
                                verdict_color
                            })
                            .child(mb.headline.clone()),
                    )
                    .when(!mb.summary.is_empty(), |c| {
                        c.child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child(mb.summary.clone()),
                        )
                    }),
            );

        let mut rows: Vec<AnyElement> = mb
            .rows
            .iter()
            .filter(|row| live || row.kind == MergeRowKind::Ci)
            .map(|row| {
                let color = tone_color(row.state.tone(), &palette);
                let category = match row.kind {
                    MergeRowKind::Ci => LucideIcon::ListChecks,
                    MergeRowKind::Conflicts => LucideIcon::GitMerge,
                    MergeRowKind::Review => LucideIcon::Eye,
                };
                let is_ci = row.kind == MergeRowKind::Ci;
                let expandable = is_ci && job_count > 0;
                let tinted = !matches!(row.state, RowState::NotApplicable);
                let row_id = match row.kind {
                    MergeRowKind::Ci => "pr-merge-row-ci",
                    MergeRowKind::Conflicts => "pr-merge-row-conflicts",
                    MergeRowKind::Review => "pr-merge-row-review",
                };
                let row_focus = expandable.then(|| {
                    window
                        .use_keyed_state(
                            SharedString::from(format!("{row_id}-focus")),
                            cx,
                            |_, cx| cx.focus_handle().tab_stop(true),
                        )
                        .read(cx)
                        .clone()
                });
                let row_focused = crate::shared::is_keyboard_focus_visible(cx)
                    && row_focus.as_ref().is_some_and(|fh| fh.is_focused(window));
                let show_detail = row.state != RowState::Done;
                let counts = is_ci.then(|| ci_bar_segments(&cache.deduped_checks, &palette));
                h_flex()
                    .id(row_id)
                    .test_support()
                    .group("pr-merge-row")
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .gap_2p5()
                    .items_start()
                    .border_t_1()
                    .border_color(palette.border)
                    .when(tinted, |r| r.bg(palette.tint(color, 0.06)))
                    .when_some(row_focus, |r, fh| {
                        r.track_focus(&fh).when(row_focused, |r| {
                            r.border_1().border_color(palette.focus_ring)
                        })
                    })
                    .when(expandable, |r| {
                        r.cursor_pointer()
                            .hover(|s| s.bg(palette.tint(color, 0.12)))
                            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                let m = &ev.keystroke.modifiers;
                                let plain = !m.control && !m.platform && !m.alt && !m.shift;
                                if plain && matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                    this.toggle_checks(window, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .on_click(cx.listener(|this, ev: &gpui_kit::ClickEvent, window, cx| {
                                if matches!(ev, gpui_kit::ClickEvent::Mouse(_)) {
                                    this.toggle_checks(window, cx);
                                    this.focus_handle.focus(window, cx);
                                }
                            }))
                    })
                    .child(
                        div()
                            .pt(px(1.0))
                            .child(Icon::new(category).size(px(16.0)).text_color(color)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(row.title.clone()),
                            )
                            .when_some(row.detail.as_ref().filter(|_| show_detail), |c, detail| {
                                c.child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(detail.clone()),
                                )
                            })
                            .when_some(counts.filter(|segs| !segs.is_empty()), |c, segs| {
                                c.child(
                                    h_flex()
                                        .w_full()
                                        .h(px(6.0))
                                        .mt_1()
                                        .rounded_full()
                                        .overflow_hidden()
                                        .bg(palette.element)
                                        .children(segs.into_iter().map(|(n, seg_color)| {
                                            div().h_full().flex_grow(n as f32).bg(seg_color)
                                        })),
                                )
                            })
                            .when(row.behind, |c| {
                                c.child(
                                    div().pt_1().child(
                                        Button::new("pr-update-branch")
                                            .outline()
                                            .xsmall()
                                            .disabled(self.submitting)
                                            .material_loading(
                                                "pr-update-branch-spinner",
                                                self.submitting,
                                                None,
                                                if self.submitting {
                                                    "Updating…"
                                                } else {
                                                    "Update branch"
                                                },
                                                Size::XSmall,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.update_branch(number, cx);
                                            })),
                                    ),
                                )
                            }),
                    )
                    .when(expandable, |r| {
                        r.child(
                            div()
                                .pt(px(2.0))
                                .opacity(0.0)
                                .group_hover("pr-merge-row", |s| s.opacity(1.0))
                                .child(
                                    Icon::new(if self.checks_open {
                                        IconName::ChevronUp
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .xsmall()
                                    .text_color(palette.text_muted),
                                ),
                        )
                    })
                    .child(render_row_glyph(row.kind, row.state, color))
                    .into_any_element()
            })
            .collect();

        let jobs = (list_height > 0.0).then(|| {
            v_flex()
                .w_full()
                .h(px(list_height))
                .overflow_hidden()
                .children(cache.deduped_checks.iter().enumerate().map(|(idx, chk)| {
                    div()
                        .h(px(JOB_ROW_HEIGHT))
                        .overflow_hidden()
                        .child(self.render_check_row(
                            &format!("pr-chk-{idx}"),
                            chk,
                            cache.has_required_checks && !chk.required,
                            cx,
                        ))
                }))
        });

        let mut card_rows: Vec<AnyElement> = Vec::with_capacity(4);
        // The job list opens right under the CI row (the first row).
        let rest = rows.split_off(1);
        card_rows.extend(rows);
        card_rows.extend(jobs.map(|j| j.into_any_element()));
        card_rows.extend(rest);

        div()
            .id(("pr-slot-merge", number as usize))
            .w_full()
            .px_3()
            .pb_3()
            .child(
                v_flex()
                    .w_full()
                    .rounded(radius_lg)
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.surface)
                    .overflow_hidden()
                    .when(live, |c| c.child(header))
                    .children(card_rows),
            )
            .into_any_element()
    }

    fn render_merge_footer(
        &self,
        number: u32,
        d: &PullRequestDetail,
        verdict: Verdict,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;

        if d.phase == PullRequestPhase::Merged || d.phase == PullRequestPhase::Closed {
            return v_flex()
                .w_full()
                .px_3()
                .py_2p5()
                .bg(palette.surface)
                .border_t_1()
                .border_color(palette.border)
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(palette.text_muted)
                        .child(if d.phase == PullRequestPhase::Merged {
                            "This pull request was merged."
                        } else {
                            "This pull request is closed."
                        }),
                )
                .into_any_element();
        }

        let can_close =
            d.viewer_can_merge || (!d.viewer.is_empty() && d.viewer == d.pull_request.author);

        let close_btn = Button::new("pr-close-btn")
            .outline()
            .h(px(32.0))
            .disabled(self.submitting)
            .icon(Icon::new(LucideIcon::GitPullRequestClosed).text_color(palette.error))
            .label("Close")
            .tooltip("Close without merging")
            .on_click(cx.listener(move |this, _, _, cx| {
                this.close_pr(number, cx);
            }));

        if !d.viewer_can_merge {
            return v_flex()
                .w_full()
                .px_3()
                .py_2p5()
                .gap_2()
                .bg(palette.surface)
                .border_t_1()
                .border_color(palette.border)
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("You don't have write access to merge this pull request."),
                )
                .when(can_close, |col| col.child(close_btn))
                .into_any_element();
        }

        if d.phase == PullRequestPhase::Draft {
            return v_flex()
                .w_full()
                .px_3()
                .py_2p5()
                .gap_2()
                .bg(palette.surface)
                .border_t_1()
                .border_color(palette.border)
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(close_btn)
                        .child(
                            Button::new("pr-ready-btn")
                                .primary()
                                .small()
                                .flex_1()
                                .h(px(32.0))
                                .disabled(self.submitting)
                                .material_loading(
                                    "pr-ready-btn-spinner",
                                    self.submitting,
                                    None,
                                    if self.submitting {
                                        "Marking ready…"
                                    } else {
                                        "Ready for review"
                                    },
                                    Size::Small,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_draft_flag(number, false, cx);
                                })),
                        ),
                )
                .into_any_element();
        }

        let Some(method) = self.selected_merge_method else {
            return v_flex()
                .w_full()
                .px_3()
                .py_2p5()
                .gap_2()
                .bg(palette.surface)
                .border_t_1()
                .border_color(palette.border)
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("This repository allows no merge method."),
                )
                .child(close_btn)
                .into_any_element();
        };

        let merge_blocked = matches!(
            d.merge_state,
            MergeState::Conflicting | MergeState::Blocked | MergeState::Behind
        );
        let can_merge = !self.submitting && !merge_blocked;
        let can_auto_merge = d.merge_state == MergeState::Blocked;
        let auto = self.auto_merge || (can_auto_merge && !self.manual_merge_chosen);
        let checks_running = count_deciding_checks(&d.checks).pending > 0;
        let waiting_for_checks = !auto && checks_running;
        let risky = verdict == Verdict::Blocked && !auto && !waiting_for_checks;

        let (main_label, main_icon): (SharedString, LucideIcon) =
            if let Some(in_flight) = self.merge_in_flight {
                let text = match in_flight {
                    MergeActionInFlight::Merging => "Merging…",
                    MergeActionInFlight::EnablingAutoMerge => "Enabling auto-merge…",
                    MergeActionInFlight::DisablingAutoMerge => "Disabling auto-merge…",
                };
                (text.into(), LucideIcon::GitMerge)
            } else if self.auto_merge {
                ("Disable auto-merge".into(), LucideIcon::GitMerge)
            } else if auto {
                ("Merge when ready".into(), LucideIcon::GitMerge)
            } else {
                (
                    merge_action_label(verdict, method).into(),
                    if verdict == Verdict::Waiting {
                        LucideIcon::Clock
                    } else {
                        LucideIcon::GitMerge
                    },
                )
            };

        let entity_merge = cx.entity();
        let entity_menu = cx.entity();
        let entity_menu_open = cx.entity();
        let methods = d.merge_methods.clone();
        let delete_branch = self.delete_branch_on_merge;
        let head_for_menu = d.pull_request.head.clone();
        let submitting = self.submitting;
        let auto_merge_on = self.auto_merge;
        let manual_merge_chosen = self.manual_merge_chosen;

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
                    .w_full()
                    .gap_2()
                    .items_stretch()
                    .child(close_btn)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(render_split_button(
                                SplitButtonProps {
                                    id_prefix: "pr-merge-split".into(),
                                    label: main_label,
                                    icon: Some(main_icon),
                                    disabled: submitting || (!auto && (checks_running || !can_merge)),
                                    loading: self.merge_in_flight.is_some(),
                                    menu_disabled: submitting,
                                    risky,
                                    menu_open: Some(self.merge_menu_open),
                                    on_menu_open_change: Some(Rc::new(move |open, _, cx| {
                                        entity_menu_open.update(cx, |this, cx| {
                                            this.merge_menu_open = open;
                                            cx.notify();
                                        });
                                    })),
                                    tooltip: if auto_merge_on {
                                        Some("Disable auto-merge for this pull request".into())
                                    } else if waiting_for_checks {
                                        Some("Waiting for checks to finish".into())
                                    } else {
                                        auto.then(|| {
                                            "Merge by itself once the required checks pass".into()
                                        })
                                    },
                                    on_click: Rc::new(move |_, cx| {
                                        entity_merge.update(cx, |this, cx| {
                                            if auto_merge_on {
                                                this.disable_auto_merge(number, cx);
                                            } else {
                                                this.merge_pr(number, method, auto, cx);
                                            }
                                        });
                                    }),
                                    menu_content: Rc::new(move |window, cx| {
                                        let mut col = v_flex().w_full().gap_1().child(
                                            div()
                                                .px_2()
                                                .text_xs()
                                                .font_semibold()
                                                .text_color(palette.text_muted)
                                                .child("Merge method"),
                                        );

                                        for (idx, &m) in methods.iter().enumerate() {
                                            let em = entity_menu.clone();
                                            col = col.child(render_split_menu_item(
                                                SharedString::from(format!("pr-method-opt-{idx}")),
                                                merge_method_label(m),
                                                merge_method_help(m),
                                                m == method && (manual_merge_chosen || !can_auto_merge),
                                                auto_merge_on,
                                                risky,
                                                Rc::new(move |_, cx| {
                                                    em.update(cx, |this, cx| {
                                                        this.selected_merge_method = Some(m);
                                                        this.manual_merge_chosen = true;
                                                        this.merge_menu_open = false;
                                                        cx.notify();
                                                    });
                                                }),
                                                window,
                                                cx,
                                            ));
                                        }

                                        if can_auto_merge && !auto_merge_on {
                                            let ea = entity_menu.clone();
                                            col = col.child(render_split_menu_item(
                                                "pr-method-auto",
                                                "Merge when ready",
                                                "GitHub merges it by itself once the required checks pass.",
                                                !manual_merge_chosen,
                                                false,
                                                false,
                                                Rc::new(move |_, cx| {
                                                    ea.update(cx, |this, cx| {
                                                        this.manual_merge_chosen = false;
                                                        this.merge_menu_open = false;
                                                        cx.notify();
                                                    });
                                                }),
                                                window,
                                                cx,
                                            ));
                                        }

                                        let esw = entity_menu.clone();
                                        col = col.child(
                                            h_flex()
                                                .w_full()
                                                .mt_1()
                                                .pt_2()
                                                .px_2()
                                                .gap_3()
                                                .items_center()
                                                .justify_between()
                                                .border_t_1()
                                                .border_color(palette.border)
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
                                                                .child("Delete branch"),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(palette.text_muted)
                                                                .child(format!(
                                                                    "Removes {head_for_menu} from GitHub after merging."
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    Switch::new("pr-delete-branch-switch")
                                                        .checked(delete_branch)
                                                        .on_change(move |next: &bool, _, cx| {
                                                            let val = *next;
                                                            esw.update(cx, |this, cx| {
                                                                this.delete_branch_on_merge = val;
                                                                cx.notify();
                                                            });
                                                        }),
                                                ),
                                        );

                                        col.into_any_element()
                                    }),
                                },
                                window,
                                cx,
                            )),
                    ),
            )
            .into_any_element()
    }
}

fn merged_countdown_remaining(elapsed: Duration, duration: Duration) -> f32 {
    if duration.is_zero() {
        return 0.0;
    }
    (1.0 - elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0)
}

fn render_merged_countdown_bar(
    number: u32,
    merged_at: std::time::Instant,
    duration: Duration,
    track_color: Hsla,
    fill_color: Hsla,
) -> AnyElement {
    div()
        .id(SharedString::from(format!(
            "pr-row-merged-progress-{number}"
        )))
        .test_support()
        .w_full()
        .h(px(3.0))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| {
                    window.paint_quad(fill(bounds, track_color));
                    let elapsed = cx
                        .background_executor()
                        .now()
                        .saturating_duration_since(merged_at);
                    let remaining = if cx.reduce_motion() {
                        1.0
                    } else {
                        merged_countdown_remaining(elapsed, duration)
                    };
                    let fill_width = bounds.size.width * remaining;
                    if fill_width > px(0.0) {
                        window.paint_quad(fill(
                            Bounds::new(bounds.origin, size(fill_width, bounds.size.height)),
                            fill_color,
                        ));
                    }
                    if !cx.reduce_motion() && elapsed < duration {
                        window.request_animation_frame();
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

impl PullRequestsSurface {
    #[allow(clippy::too_many_arguments)]
    fn render_branch_pair(
        &self,
        id_prefix: &str,
        head: &str,
        base: &str,
        copyable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        // Each pill keeps its full width; the caller scrolls the row sideways.
        let pill = |pill: AnyElement| div().flex_shrink_0().whitespace_nowrap().child(pill);
        h_flex()
            .flex_shrink_0()
            .gap_1()
            .items_center()
            .child(pill(self.render_branch_pill(
                SharedString::from(format!("{id_prefix}-head")),
                head,
                copyable,
                window,
                cx,
            )))
            .child(
                Icon::new(LucideIcon::ArrowRight)
                    .size(px(12.0))
                    .flex_shrink_0()
                    .text_color(palette.text_disabled),
            )
            .child(pill(self.render_branch_pill(
                SharedString::from(format!("{id_prefix}-base")),
                base,
                copyable,
                window,
                cx,
            )))
            .into_any_element()
    }

    fn render_branch_pill(
        &self,
        pill_id: SharedString,
        branch: &str,
        copyable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mono_font = cx.theme().mono_font_family.clone();
        let palette = OxideTheme::read(cx).palette;
        let is_copied = copyable && self.copied_branch.as_ref() == Some(&pill_id);
        let branch_owned = branch.to_string();
        let tip = if is_copied {
            "Copied branch name"
        } else {
            "Copy branch name"
        };
        let id_for_click = pill_id.clone();
        let id_for_key = pill_id.clone();
        let branch_for_key = branch_owned.clone();
        let pill_focus = copyable.then(|| {
            window
                .use_keyed_state(
                    SharedString::from(format!("{pill_id}-focus")),
                    cx,
                    |_, cx| cx.focus_handle().tab_stop(true),
                )
                .read(cx)
                .clone()
        });
        let pill_focused = crate::shared::is_keyboard_focus_visible(cx)
            && pill_focus.as_ref().is_some_and(|fh| fh.is_focused(window));

        div()
            .id(pill_id)
            .test_support()
            .px(px(5.0))
            .py(px(1.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(if pill_focused {
                palette.focus_ring
            } else if is_copied {
                palette.success
            } else {
                palette.border
            })
            .bg(palette.elevated)
            .font_family(mono_font)
            .text_size(px(11.5))
            .text_color(if is_copied {
                palette.success
            } else {
                palette.text_muted
            })
            .when_some(pill_focus, |el, fh| el.track_focus(&fh))
            .when(copyable, |el| {
                el.cursor_pointer()
                    .when(!is_copied, |el| {
                        el.hover(|el| {
                            el.border_color(palette.element_border)
                                .text_color(palette.text_bright)
                        })
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                        let m = &ev.keystroke.modifiers;
                        let plain = !m.control && !m.platform && !m.alt && !m.shift;
                        if plain && matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            this.copy_branch(id_for_key.clone(), &branch_for_key, cx);
                        }
                    }))
                    .on_click(
                        cx.listener(move |this, ev: &gpui_kit::ClickEvent, window, cx| {
                            if matches!(ev, gpui_kit::ClickEvent::Mouse(_)) {
                                cx.stop_propagation();
                                this.copy_branch(id_for_click.clone(), &branch_owned, cx);
                                this.focus_handle.focus(window, cx);
                            }
                        }),
                    )
                    .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
            })
            .child(branch.to_string())
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::github_link_drag::DraggedGithubLink;
    use crate::shared::github_link_drag::test_support::drag_onto_probe;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};
    use oxide_core::Core;

    fn sample_pr(number: u32, title: &str) -> PullRequest {
        PullRequest {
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

    fn sample_pr_detail(number: u32, title: &str, body: &str) -> PullRequestDetail {
        PullRequestDetail {
            pull_request: sample_pr(number, title),
            phase: PullRequestPhase::Open,
            body: body.to_string(),
            head_sha: format!("deadbeef{number}"),
            checks: vec![],
            merge_state: MergeState::Clean,
            review_decision: None,
            reviewers: vec![],
            assignees: vec![],
            labels: vec![],
            additions: 10,
            deletions: 2,
            viewer: "me".to_string(),
            merge_methods: vec![MergeMethod::Squash],
            default_merge_method: Some(MergeMethod::Squash),
            delete_branch_on_merge: false,
            viewer_can_merge: true,
            viewer_is_admin: false,
            changed_files: 1,
            node_id: format!("PR_node_{number}"),
            participants: vec![],
            timeline: vec![],
            timeline_truncated: false,
            reactions: vec![],
            signed_images: vec![],
        }
    }

    fn setup_surface(
        cx: &mut gpui_kit::TestAppContext,
    ) -> (
        tempfile::TempDir,
        gpui_kit::AnyWindowHandle,
        Entity<PullRequestsSurface>,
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
                    cx.new(|cx| PullRequestsSurface::new(model, window, cx))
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
    fn dragging_a_pull_request_row_carries_its_url_without_opening_it(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);

        cx.update_window(handle, |_, window, cx| {
            let mut pr = sample_pr(10, "PR Ten");
            pr.url = "https://github.com/org/repo/pull/10".to_string();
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
                    cache.put_prs_list(1, (false, String::new()), vec![pr]);
                });
            surface.update(cx, |s, cx| s.set_project(Some(1), cx));

            let dropped = drag_onto_probe(surface.clone(), "pr-row-10", window, cx);

            assert_eq!(
                dropped,
                Some(DraggedGithubLink::pull_request(
                    10,
                    "PR Ten",
                    "https://github.com/org/repo/pull/10"
                ))
            );
            assert!(window.try_find("pr-row-10").is_some());
        })
        .expect("update window");
    }

    #[gpui_kit::test]
    fn a_late_merge_or_change_leaves_the_pull_request_opened_since(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        cx.update_window(handle, |_, _, cx| {
            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(10, cx);
                s.open_detail(12, cx);
                s.finish_pr_merge(10, cx);
                assert_eq!(s.open_number(), Some(12));
                s.refetch_if_open(1, 10, cx);
                assert_eq!(s.open_number(), Some(12));
                s.finish_pr_merge(12, cx);
                assert_eq!(s.open_number(), None);
            });
        })
        .expect("update window");
    }

    #[gpui_kit::test]
    fn switching_from_loaded_pr_to_uncached_clears_stale_detail_and_renders_summary_skeleton(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        let d1 = sample_pr_detail(10, "PR Ten", "Body ten");
        let p1 = sample_pr(10, "PR Ten");
        let p2 = sample_pr(11, "PR Eleven");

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
                    cache.put_prs_list(1, (false, String::new()), vec![p1, p2]);
                    cache.put_pr_detail(1, 10, d1);
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(10, cx);
            });
            window.render_frame(cx);
            assert!(window.try_find("pr-detail-loaded").is_some());
            assert!(window.try_find("pr-detail-skeleton").is_none());

            let prev_scroll_gen = surface.read(cx).detail_scroll_generation;
            surface.update(cx, |s, cx| {
                s.open_detail(11, cx);
            });
            window.render_frame(cx);

            let state = surface.read(cx);
            assert_eq!(state.mode, PrMode::Detail(11));
            assert!(state.detail.is_none());
            assert!(state.detail_loading);
            assert_eq!(state.detail_scroll_generation, prev_scroll_gen + 1);
            assert!(window.try_find("pr-detail-loaded").is_none());
            assert!(window.try_find("pr-detail-title").is_some());
            assert!(window.try_find("pr-detail-header-meta").is_some());
            assert!(window.try_find("pr-tab-overview").is_some());
            assert!(window.try_find("pr-detail-skeleton").is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn late_out_of_order_response_for_previous_pr_does_not_overwrite_current_pr(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        let d1 = sample_pr_detail(10, "PR Ten", "Stale ten");
        let d2 = sample_pr_detail(11, "PR Eleven", "Fresh eleven");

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
                    cache.put_prs_list(
                        1,
                        (false, String::new()),
                        vec![sample_pr(10, "PR Ten"), sample_pr(11, "PR Eleven")],
                    );
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(10, cx);
            });
            let req_1 = surface.read(cx).detail_request_id;

            surface.update(cx, |s, cx| {
                s.open_detail(11, cx);
            });
            let req_2 = surface.read(cx).detail_request_id;

            surface.update(cx, |s, cx| {
                s.apply_detail_result(req_1, 1, 10, Ok((d1, None)), cx);
            });
            window.render_frame(cx);

            let state = surface.read(cx);
            assert_eq!(state.mode, PrMode::Detail(11));
            assert!(state.detail.is_none());
            assert!(state.detail_loading);
            assert!(window.try_find("pr-detail-loaded").is_none());

            surface.update(cx, |s, cx| {
                s.apply_detail_result(req_2, 1, 11, Ok((d2, None)), cx);
            });
            window.render_frame(cx);

            let state = surface.read(cx);
            assert_eq!(
                state.detail.as_ref().map(|d| d.pull_request.number),
                Some(11)
            );
            assert!(!state.detail_loading);
            assert!(window.try_find("pr-detail-loaded").is_some());
            assert!(window.try_find("pr-detail-skeleton").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn switching_to_cached_pr_renders_immediately_without_skeleton(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        let d1 = sample_pr_detail(10, "PR Ten", "Body ten");
        let d3 = sample_pr_detail(12, "PR Twelve", "Body twelve");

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
                    cache.put_prs_list(
                        1,
                        (false, String::new()),
                        vec![sample_pr(10, "PR Ten"), sample_pr(12, "PR Twelve")],
                    );
                    cache.put_pr_detail(1, 10, d1);
                    cache.put_pr_detail(1, 12, d3);
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(10, cx);
            });
            window.render_frame(cx);

            surface.update(cx, |s, cx| {
                s.open_detail(12, cx);
            });
            window.render_frame(cx);

            let state = surface.read(cx);
            assert_eq!(state.mode, PrMode::Detail(12));
            assert_eq!(
                state.detail.as_ref().map(|d| d.pull_request.number),
                Some(12)
            );
            assert!(!state.detail_loading);
            assert!(window.try_find("pr-detail-skeleton").is_none());
            assert!(window.try_find("pr-detail-loaded").is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn merge_split_button_shows_material_spinner_while_merging(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);
        let d1 = sample_pr_detail(10, "PR Ten", "Body ten");
        let pid = 999_999;

        cx.update_window(handle, |_, window, cx| {
            GithubProjectCache::try_entity(cx)
                .expect("cache global")
                .update(cx, |cache, _| {
                    cache.put_state(
                        pid,
                        IssuesState {
                            availability: GithubAvailability::Ready,
                            guidance: None,
                        },
                    );
                    cache.put_prs_list(pid, (false, String::new()), vec![sample_pr(10, "PR Ten")]);
                    cache.put_pr_detail(pid, 10, d1);
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(pid), cx);
                s.open_detail(10, cx);
            });
            window.render_frame(cx);
            assert!(window.try_find("pr-merge-split-loading").is_none());

            surface.update(cx, |s, cx| {
                s.submitting = true;
                s.merge_in_flight = Some(MergeActionInFlight::Merging);
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("pr-merge-split-loading").is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn merged_pr_lingers_as_purple_card_with_progress_bar_then_disappears(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        let d1 = sample_pr_detail(10, "PR Ten", "Body ten");
        let pid = 999_999;

        cx.update_window(handle, |_, window, cx| {
            GithubProjectCache::try_entity(cx)
                .expect("cache global")
                .update(cx, |cache, _| {
                    cache.put_state(
                        pid,
                        IssuesState {
                            availability: GithubAvailability::Ready,
                            guidance: None,
                        },
                    );
                    cache.put_prs_list(pid, (false, String::new()), vec![sample_pr(10, "PR Ten")]);
                    cache.put_pr_detail(pid, 10, d1);
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(pid), cx);
                s.open_detail(10, cx);
            });
            window.render_frame(cx);

            surface.update(cx, |s, cx| {
                s.finish_pr_merge(10, cx);
            });
            window.render_frame(cx);

            let state = surface.read(cx);
            assert_eq!(state.mode, PrMode::List);
            assert!(state.outcome.is_none());
            assert_eq!(state.visible_pr_count(), 1);
            assert!(window.try_find("pr-list-outcome").is_none());
            assert!(window.try_find("pr-row-10").is_some());
            assert!(window.try_find("pr-row-merged-badge-10").is_some());
            assert!(window.try_find("pr-row-merged-progress-10").is_some());

            // Stale GitHub list responses should not duplicate or resurrect the merged PR.
            surface.update(cx, |s, cx| {
                s.prs.push(sample_pr(10, "PR Ten"));
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).visible_pr_count(), 1);
        })
        .unwrap();

        // Advance past the default 5-second linger duration and verify the card disappears.
        cx.run_until_parked();
        cx.background_executor.advance_clock(
            Duration::from_secs(super::super::DEFAULT_MERGED_PR_LINGER_SECS)
                + Duration::from_millis(50),
        );
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let state = surface.read(cx);
            assert_eq!(state.visible_pr_count(), 0);
            assert!(window.try_find("pr-row-10").is_none());
            assert!(window.try_find("pr-row-merged-badge-10").is_none());
        })
        .unwrap();
    }

    #[test]
    fn merged_countdown_remaining_drains_from_right_to_left() {
        let dur = Duration::from_secs(5);
        assert!((merged_countdown_remaining(Duration::ZERO, dur) - 1.0).abs() < 1e-6);
        assert!((merged_countdown_remaining(Duration::from_millis(2500), dur) - 0.5).abs() < 1e-6);
        assert!(merged_countdown_remaining(dur, dur).abs() < 1e-6);
        assert!(merged_countdown_remaining(Duration::from_secs(9), dur).abs() < 1e-6);
        assert!(merged_countdown_remaining(Duration::from_secs(1), Duration::ZERO).abs() < 1e-6);
    }

    #[gpui_kit::test]
    fn merged_pr_lingers_for_configured_duration_and_respects_immediate_mode(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        let d1 = sample_pr_detail(10, "PR Ten", "Body ten");
        let d2 = sample_pr_detail(11, "PR Eleven", "Body eleven");

        cx.update_window(handle, |_, window, cx| {
            let storage = CoreGlobal::read(cx).storage.clone();
            super::super::set_merged_pr_linger_secs(&storage, 10);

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
                    cache.put_prs_list(
                        1,
                        (false, String::new()),
                        vec![sample_pr(10, "PR Ten"), sample_pr(11, "PR Eleven")],
                    );
                    cache.put_pr_detail(1, 10, d1);
                    cache.put_pr_detail(1, 11, d2);
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(10, cx);
                s.finish_pr_merge(10, cx);
            });
            window.render_frame(cx);
            assert!(window.try_find("pr-row-merged-badge-10").is_some());
        })
        .unwrap();

        // Still visible after 5 seconds when configured to 10 seconds.
        cx.background_executor.advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("pr-row-merged-badge-10").is_some());
        })
        .unwrap();

        // Disappears after the remaining 5+ seconds.
        cx.background_executor
            .advance_clock(Duration::from_secs(5) + Duration::from_millis(50));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("pr-row-10").is_none());

            // Immediate mode (0s) removes the merged PR right away.
            let storage = CoreGlobal::read(cx).storage.clone();
            super::super::set_merged_pr_linger_secs(&storage, 0);
            surface.update(cx, |s, cx| {
                s.open_detail(11, cx);
                s.finish_pr_merge(11, cx);
            });
            window.render_frame(cx);
            assert!(window.try_find("pr-row-11").is_none());
            assert!(window.try_find("pr-row-merged-badge-11").is_none());
        })
        .unwrap();
    }

    fn put_cached_list(prs: Vec<PullRequest>, cx: &mut App) {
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
                cache.put_prs_list(1, (false, String::new()), prs);
            });
    }

    #[gpui_kit::test]
    fn list_card_puts_state_and_number_above_the_title(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);
        let mut pr = sample_pr(1, &"A very long pull request title ".repeat(4));
        pr.head = "dependabot/cargo/a-very-long-head-branch-name-".repeat(3);

        cx.update_window(handle, |_, window, cx| {
            put_cached_list(vec![pr], cx);
            surface.update(cx, |s, cx| s.set_project(Some(1), cx));
            window.render_frame(cx);

            let card = window.find("pr-row-1").bounds();
            let state = window.find("pr-row-1-state").bounds();
            let title = window.find("pr-row-1-title").bounds();
            assert!(state.bottom() <= title.top(), "state sits above the title");
            let number = window.find("pr-row-1-number").bounds();
            assert!(number.left() >= state.right(), "number follows the state");
            assert!(
                number.top() < state.bottom() && number.bottom() > state.top(),
                "number shares the state row"
            );
            assert!(
                title.size.width > card.size.width - px(40.),
                "title uses the full card width"
            );
            let head = window.find("pr-row-1-head").bounds();
            let base = window.find("pr-row-1-base").bounds();
            assert_eq!(head.top(), base.top(), "branches stay on one line");
            assert!(head.size.width > card.size.width, "branch name is not cut");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn list_skeleton_shares_the_cards_inset(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);

        cx.update_window(handle, |_, window, cx| {
            put_cached_list(vec![sample_pr(1, "PR One")], cx);
            surface.update(cx, |s, cx| s.set_project(Some(1), cx));
            window.render_frame(cx);
            let card_left = window.find("pr-row-1").bounds().left();

            surface.update(cx, |s, cx| {
                s.prs.clear();
                s.loading = true;
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(window.find("prs-list-skeleton").bounds().left(), card_left);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn scrolling_over_list_branches_scrolls_the_list(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);
        let prs = (1..=20)
            .map(|number| {
                let mut pr = sample_pr(number, "PR");
                pr.head = "a-very-long-head-branch-name-".repeat(4);
                pr
            })
            .collect();

        cx.update_window(handle, |_, window, cx| {
            put_cached_list(prs, cx);
            surface.update(cx, |s, cx| s.set_project(Some(1), cx));
            window.render_frame(cx);

            let top = window.find("pr-row-1").bounds().top();
            let position =
                window.find("pr-row-1-head").bounds().origin + gpui_kit::point(px(10.), px(5.));
            window.dispatch_event(
                gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                    position,
                    delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-40.))),
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(window.find("pr-row-1").bounds().top(), top - px(40.));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn clicking_list_branch_pill_does_not_copy_and_opens_detail(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);
        let detail = sample_pr_detail(1, "PR One", "Body one");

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
                    cache.put_prs_list(1, (false, String::new()), vec![sample_pr(1, "PR One")]);
                    cache.put_pr_detail(1, 1, detail);
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
            });
            window.render_frame(cx);
            assert!(window.try_find("pr-row-1-head").is_some());
            assert!(window.try_find("pr-row-1-base").is_some());

            window.click("pr-row-1-head", cx);
            window.render_frame(cx);

            assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()), None);
            surface.read_with(cx, |s, _| {
                assert_eq!(s.copied_branch, None);
                assert_eq!(s.mode, PrMode::Detail(1));
                assert!(s.detail.is_some());
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn clicking_detail_branch_pill_copies_branch(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);
        let detail = sample_pr_detail(1, "PR One", "Body one");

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
                    cache.put_prs_list(1, (false, String::new()), vec![sample_pr(1, "PR One")]);
                    cache.put_pr_detail(1, 1, detail);
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(1, cx);
            });
            window.render_frame(cx);
            assert!(window.try_find("pr-detail-head").is_some());
            assert!(window.try_find("pr-detail-base").is_some());

            window.click("pr-detail-head", cx);
            window.render_frame(cx);

            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("feat/1".to_string())
            );
            surface.read_with(cx, |s, _| {
                assert_eq!(s.copied_branch, Some(SharedString::from("pr-detail-head")));
            });
        })
        .unwrap();

        cx.background_executor
            .advance_clock(Duration::from_millis(1500));
        cx.run_until_parked();
        cx.update_window(handle, |_, _, cx| {
            surface.read_with(cx, |s, _| {
                assert_eq!(s.copied_branch, None);
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn insert_created_pr_updates_list_and_cache_immediately(cx: &mut gpui_kit::TestAppContext) {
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
                    cache.put_prs_list(1, (false, String::new()), vec![sample_pr(1, "PR One")]);
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.insert_created_pr(1, &sample_pr(2, "PR Two"), cx);
            });
            window.render_frame(cx);

            assert!(window.try_find("pr-row-2").is_some());
            assert!(window.try_find("pr-row-1").is_some());

            let cache = GithubProjectCache::try_entity(cx).expect("cache global");
            let cached = cache
                .read(cx)
                .get_prs_list(1, &(false, String::new()))
                .expect("cached list")
                .0
                .clone();
            assert_eq!(
                cached.iter().map(|p| p.number).collect::<Vec<_>>(),
                vec![2, 1]
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn entering_cached_pr_dims_until_refresh_finishes_and_detail_updates_pulse(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        let d1 = sample_pr_detail(10, "PR Ten", "Body ten");
        let mut d1_updated = sample_pr_detail(10, "PR Ten", "Body ten");
        d1_updated.checks.push(oxide_core::PullRequestCheck {
            name: "ci/build".to_string(),
            state: CheckState::Success,
            url: None,
            required: true,
        });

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
                    cache.put_prs_list(1, (false, String::new()), vec![sample_pr(10, "PR Ten")]);
                    cache.put_pr_detail(1, 10, d1.clone());
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(10, cx);
            });
            window.render_frame(cx);

            let req_id = {
                let state = surface.read(cx);
                assert!(state.detail_refreshing);
                assert_eq!(state.detail_refresh_pulse_gen, 0);
                assert!(window.try_find("pr-detail-loaded").is_some());
                state.detail_request_id
            };

            // Identical refresh finishes: clears `detail_refreshing` without pulsing.
            surface.update(cx, |s, cx| {
                s.apply_detail_result(req_id, 1, 10, Ok((d1.clone(), None)), cx);
            });
            window.render_frame(cx);
            {
                let state = surface.read(cx);
                assert!(!state.detail_refreshing);
                assert_eq!(state.detail_refresh_pulse_gen, 0);
            }

            // Background poll delivers identical data: no pulse.
            surface.update(cx, |s, cx| {
                s.set_detail(d1.clone());
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).detail_refresh_pulse_gen, 0);

            // Background poll delivers updated checks: triggers a brief opacity pulse.
            surface.update(cx, |s, cx| {
                s.set_detail(d1_updated);
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).detail_refresh_pulse_gen, 1);
            assert!(window.try_find("pr-detail-loaded").is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn updating_pr_list_pulses_only_when_entries_change(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);
        let p1 = sample_pr(1, "PR One");
        let mut p1_updated = sample_pr(1, "PR One");
        p1_updated.title = "PR One (updated)".to_string();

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
                    cache.put_prs_list(1, (false, String::new()), vec![p1.clone()]);
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).list_refresh_pulse_gen, 0);

            let key = (Some(1), false, String::new());
            surface.update(cx, |s, cx| {
                s.replace_list(vec![p1.clone()], key.clone(), cx);
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).list_refresh_pulse_gen, 0);

            surface.update(cx, |s, cx| {
                s.replace_list(vec![p1_updated], key, cx);
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).list_refresh_pulse_gen, 1);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn collapsing_pr_comment_and_review_hides_body_and_resets_on_switch(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        let mut d1 = sample_pr_detail(1, "PR One", "PR body one");
        d1.timeline = vec![
            oxide_core::TimelineItem::Comment(oxide_core::TimelineComment {
                id: "IC_pr_comment_1".to_string(),
                author: "alice".to_string(),
                body: "PR comment body".to_string(),
                created_at: "2026-01-01T00:00:00Z".to_string(),
                reactions: None,
            }),
            oxide_core::TimelineItem::Review(oxide_core::TimelineReview {
                id: "PRR_pr_review_1".to_string(),
                author: "bob".to_string(),
                body: "Review body".to_string(),
                created_at: "2026-01-01T00:00:00Z".to_string(),
                state: oxide_core::ReviewState::Approved,
                reactions: None,
            }),
        ];
        let d2 = sample_pr_detail(2, "PR Two", "PR body two");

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
                    cache.put_prs_list(
                        1,
                        (false, String::new()),
                        vec![sample_pr(1, "PR One"), sample_pr(2, "PR Two")],
                    );
                    cache.put_pr_detail(1, 1, d1);
                    cache.put_pr_detail(1, 2, d2);
                });

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(1, cx);
            });
            window.render_frame(cx);
            window.click("pr-tab-conversation", cx);
            window.render_frame(cx);
            assert!(window.try_find("pr-tl-body-0").is_some());
            assert!(window.try_find("pr-tl-rev-body-1").is_some());

            // Collapse both comment and review.
            window.click("pr-tl-collapse-0", cx);
            window.click("pr-tl-rev-collapse-1", cx);
            window.render_frame(cx);
            assert!(
                surface
                    .read(cx)
                    .collapsed_comments
                    .contains("IC_pr_comment_1")
            );
            assert!(
                surface
                    .read(cx)
                    .collapsed_comments
                    .contains("PRR_pr_review_1")
            );
            assert!(window.try_find("pr-tl-body-0").is_none());
            assert!(window.try_find("pr-tl-rev-body-1").is_none());

            // Switch to PR 2 resets collapsed state.
            surface.update(cx, |s, cx| {
                s.open_detail(2, cx);
            });
            window.render_frame(cx);
            assert!(surface.read(cx).collapsed_comments.is_empty());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn pr_detail_opens_on_overview_and_tabs_split_the_content(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);
        let mut detail = sample_pr_detail(1, "PR One", "Body one");
        detail.timeline = vec![oxide_core::TimelineItem::Comment(
            oxide_core::TimelineComment {
                id: "IC_1".to_string(),
                author: "alice".to_string(),
                body: "A comment".to_string(),
                created_at: "2026-01-01T00:00:00Z".to_string(),
                reactions: None,
            },
        )];

        cx.update_window(handle, |_, window, cx| {
            open_cached_detail(&surface, detail, cx);
            window.render_frame(cx);
            assert!(window.try_find("pr-overview-people").is_some());
            assert!(window.try_find("pr-desc-body").is_none());
            assert!(window.try_find("pr-tl-body-0").is_none());
            assert!(window.try_find("pr-comment-submit").is_none());

            window.click("pr-tab-description", cx);
            window.render_frame(cx);
            assert!(window.try_find("pr-desc-body").is_some());
            assert!(window.try_find("pr-desc-empty").is_none());
            assert!(window.try_find("pr-overview-people").is_none());
            assert!(window.try_find("pr-tl-body-0").is_none());

            window.click("pr-tab-conversation", cx);
            window.render_frame(cx);
            assert!(window.try_find("pr-tl-body-0").is_some());
            assert!(window.try_find("pr-comment-submit").is_some());
            assert!(window.try_find("pr-conversation-count").is_some());
            assert!(window.try_find("pr-desc-body").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn pr_detail_tabs_drop_their_icons_when_the_panel_is_narrow(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);
        cx.update_window(handle, |_, window, cx| {
            open_cached_detail(&surface, sample_pr_detail(1, "PR One", "Body"), cx);
            window.render_frame(cx);
        })
        .unwrap();
        for (width, shown) in [(320., false), (480., true)] {
            cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(720.)));
            // No forced frame: the surface has to ask for the redraw itself.
            cx.run_until_parked();
            cx.update_window(handle, |_, window, _| {
                for id in [
                    "pr-tab-overview-icon",
                    "pr-tab-description-icon",
                    "pr-tab-conversation-icon",
                ] {
                    assert_eq!(window.try_find(id).is_some(), shown, "{id} at {width}px");
                }
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn reopening_a_pr_starts_on_overview_and_empty_description_says_so(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        let detail = sample_pr_detail(1, "PR One", "");

        cx.update_window(handle, |_, window, cx| {
            open_cached_detail(&surface, detail, cx);
            window.render_frame(cx);
            assert!(window.try_find("pr-conversation-count").is_none());

            window.click("pr-tab-description", cx);
            window.render_frame(cx);
            assert!(window.try_find("pr-desc-empty").is_some());
            assert!(window.try_find("pr-desc-reactions").is_some());

            surface.update(cx, |s, cx| {
                s.reset_to_list(cx);
                s.open_detail(1, cx);
            });
            window.render_frame(cx);
            assert!(window.try_find("pr-overview-people").is_some());
            assert!(window.try_find("pr-desc-empty").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn pr_header_stays_in_place_and_shows_the_whole_title_and_branches(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (_temp, handle, surface) = setup_surface(cx);
        let long_body = "Paragraph of description.\n\n".repeat(60);
        let short = sample_pr_detail(2, "Short", "Body");
        let mut long = sample_pr_detail(
            1,
            &"A very long pull request title that cannot fit on one line ".repeat(3),
            &long_body,
        );
        long.pull_request.head = "feat/a-very-long-head-branch-name-".repeat(3);

        cx.update_window(handle, |_, window, cx| {
            open_cached_detail(&surface, short, cx);
            window.render_frame(cx);
            let one_line = window.find("pr-detail-title").bounds().size.height;
            let pill_height = window.find("pr-detail-head").bounds().size.height;

            open_cached_detail(&surface, long, cx);
            window.render_frame(cx);
            assert!(window.find("pr-detail-title").bounds().size.height > one_line);
            let head = window.find("pr-detail-head").bounds();
            assert_eq!(head.size.height, pill_height, "branch name must not wrap");
            assert!(head.size.width > px(480.), "branch name must not be cut");

            window.click("pr-tab-description", cx);
            window.render_frame(cx);
            let header_top = window.find("pr-detail-header-meta").bounds().top();
            let scroll_pos = window.find("pr-detail-loaded").bounds().center();
            window.dispatch_event(
                gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                    position: scroll_pos,
                    delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-600.))),
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(
                window.find("pr-detail-header-meta").bounds().top(),
                header_top
            );
            assert!(window.try_find("pr-tab-overview").is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn add_reaction_button_is_a_26px_square(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);
        let detail = sample_pr_detail(1, "PR One", "Body");

        cx.update_window(handle, |_, window, cx| {
            open_cached_detail(&surface, detail, cx);
            window.render_frame(cx);
            window.click("pr-tab-description", cx);
            window.render_frame(cx);
            let add = window.find("pr-desc-react-add").bounds().size;
            assert_eq!((add.width, add.height), (px(26.0), px(26.0)));
        })
        .unwrap();
    }

    fn open_cached_detail(
        surface: &Entity<PullRequestsSurface>,
        detail: PullRequestDetail,
        cx: &mut App,
    ) {
        let number = detail.pull_request.number;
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
                cache.put_prs_list(1, (false, String::new()), vec![detail.pull_request.clone()]);
                cache.put_pr_detail(1, number, detail);
            });
        surface.update(cx, |s, cx| {
            s.set_project(Some(1), cx);
            s.open_detail(number, cx);
        });
    }

    #[gpui_kit::test]
    fn switching_projects_preserves_open_pr_per_project(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);
        let d1 = sample_pr_detail(10, "Project 1 PR", "Body 1");
        let d2 = sample_pr_detail(20, "Project 2 PR", "Body 2");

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
                    cache.put_prs_list(
                        1,
                        (false, String::new()),
                        vec![sample_pr(10, "Project 1 PR")],
                    );
                    cache.put_prs_list(
                        2,
                        (false, String::new()),
                        vec![sample_pr(20, "Project 2 PR")],
                    );
                    cache.put_pr_detail(1, 10, d1);
                    cache.put_pr_detail(2, 20, d2);
                });

            // Open PR #10 in project 1.
            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(10, cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, PrMode::Detail(10));

            // Switch to project 2 (starts on list) and open PR #20.
            surface.update(cx, |s, cx| {
                s.set_project(Some(2), cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, PrMode::List);

            surface.update(cx, |s, cx| {
                s.open_detail(20, cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, PrMode::Detail(20));

            // Switch back to project 1: PR #10 is still open.
            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, PrMode::Detail(10));
            assert_eq!(
                surface
                    .read(cx)
                    .detail
                    .as_ref()
                    .map(|d| d.pull_request.number),
                Some(10)
            );

            // Switch back to project 2: PR #20 is still open.
            surface.update(cx, |s, cx| {
                s.set_project(Some(2), cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, PrMode::Detail(20));

            // Go back to list on project 2, switch to project 1 and back: project 2 stays on list.
            surface.update(cx, |s, cx| {
                s.reset_to_list(cx);
                s.set_project(Some(1), cx);
                s.set_project(Some(2), cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, PrMode::List);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn trackpad_back_swipe_navigates_back_from_detail(cx: &mut gpui_kit::TestAppContext) {
        let (_temp, handle, surface) = setup_surface(cx);
        let detail = sample_pr_detail(10, "PR Ten", "Body ten");

        cx.update_window(handle, |_, window, cx| {
            GithubProjectCache::try_entity(cx)
                .expect("cache global")
                .update(cx, |cache, _| {
                    cache.put_pr_detail(1, 10, detail);
                });
            put_cached_list(vec![sample_pr(10, "PR Ten")], cx);

            surface.update(cx, |s, cx| {
                s.set_project(Some(1), cx);
                s.open_detail(10, cx);
            });
            window.render_frame(cx);
            assert_eq!(surface.read(cx).mode, PrMode::Detail(10));

            let pos = window.find("prs-surface").bounds().center();

            // Short swipe released before threshold stays in detail.
            for (phase, dx) in [
                (gpui_kit::TouchPhase::Started, 24.0),
                (gpui_kit::TouchPhase::Moved, 12.0),
            ] {
                window.dispatch_event(
                    gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                        position: pos,
                        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(dx), px(0.0))),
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
            assert_eq!(surface.read(cx).mode, PrMode::Detail(10));

            // Full rightward swipe past threshold navigates back to list.
            for (phase, dx) in [
                (gpui_kit::TouchPhase::Started, 24.0),
                (gpui_kit::TouchPhase::Moved, 90.0),
            ] {
                window.dispatch_event(
                    gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                        position: pos,
                        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(dx), px(0.0))),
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
            assert_eq!(surface.read(cx).mode, PrMode::List);
            assert!(window.try_find("back-swipe-indicator").is_none());
        })
        .unwrap();
    }
}
