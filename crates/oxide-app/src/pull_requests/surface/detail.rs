//! The pull request detail: fetching, tabs and rows, comments, reactions, copying and keys.

use super::*;

/// The tabs under the header of the pull request detail, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PrDetailTab {
    Overview,
    Description,
    Conversation,
}

impl PrDetailTab {
    pub(super) const ALL: [Self; 3] = [Self::Overview, Self::Description, Self::Conversation];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Description => "Description",
            Self::Conversation => "Conversation",
        }
    }

    pub(super) fn icon(self) -> LucideIcon {
        match self {
            Self::Overview => LucideIcon::ListChecks,
            Self::Description => LucideIcon::BookMarked,
            Self::Conversation => LucideIcon::MessageSquare,
        }
    }

    pub(super) fn icon_id(self) -> &'static str {
        match self {
            Self::Overview => "pr-tab-overview-icon",
            Self::Description => "pr-tab-description-icon",
            Self::Conversation => "pr-tab-conversation-icon",
        }
    }

    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Overview => "pr-tab-overview",
            Self::Description => "pr-tab-description",
            Self::Conversation => "pr-tab-conversation",
        }
    }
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

pub(super) struct PrDetailCache {
    pub(super) description_blocks: Arc<[MarkdownBlock]>,
    /// One entry per job, failed first, then running, passed and skipped.
    pub(super) deduped_checks: Vec<oxide_core::PullRequestCheck>,
    pub(super) has_required_checks: bool,
    /// Only for live (open or draft) pull requests.
    pub(super) merge_box: Option<MergeBox>,
    /// Open or draft; finished pull requests show the CI row and its jobs only.
    pub(super) live: bool,
    pub(super) conversation_count: usize,
}

impl PrDetailCache {
    pub(super) fn from_detail(d: &PullRequestDetail) -> Self {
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
pub(super) struct UnsentText {
    pub(super) comment: String,
    /// The comment being edited and its new text.
    pub(super) editing: Option<(String, String)>,
}

impl PullRequestsSurface {
    pub fn comment_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.comment_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    pub fn comment_text(&self, cx: &App) -> String {
        self.comment_input.read(cx).value().to_string()
    }

    pub fn focus_comment(&self, window: &mut Window, cx: &mut App) {
        self.comment_input
            .update(cx, |input, cx| input.focus(window, cx));
    }

    /// Gives the comment inputs the text typed on the open pull request, setting aside what was
    /// typed on the one they held before.
    pub(super) fn sync_unsent_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pid), PrMode::Detail(number)) = (self.model.project_id, self.mode) else {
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

    pub fn open_detail(&mut self, number: u32, cx: &mut Context<Self>) {
        self.model.highlighted_pr = Some(number);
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
    pub(super) fn refetch_if_open(&mut self, project_id: u32, number: u32, cx: &mut Context<Self>) {
        if self.model.project_id == Some(project_id) && self.mode == PrMode::Detail(number) {
            self.fetch_detail(number, cx);
        }
    }

    pub(super) fn fetch_detail(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.model.project_id else {
            return;
        };
        let switching_pr = self.mode != PrMode::Detail(number);
        self.mode = PrMode::Detail(number);
        self.model.list_refresh_pulse_gen = 0;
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
            .model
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

    pub(super) fn apply_detail_result(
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
            || self.model.project_id != Some(pid)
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
                    .model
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

    pub(super) fn copy_link(&mut self, url: &str, cx: &mut Context<Self>) {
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

    pub(super) fn copy_branch(
        &mut self,
        pill_id: SharedString,
        branch: &str,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn any_detail_input_focused(&self, window: &Window, cx: &App) -> bool {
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

    pub(super) fn focus_comment_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn handle_detail_key_down(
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

    pub(super) fn submit_comment(
        &mut self,
        number: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.model.project_id else {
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

    pub(super) fn toggle_reaction(
        &mut self,
        subject_id: String,
        content: ReactionContent,
        add: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.model.project_id else {
            return;
        };
        let PrMode::Detail(number) = self.mode else {
            return;
        };
        if let Some(detail_arc) = self.model.detail.as_mut() {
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

    pub(super) fn set_detail(&mut self, detail: PullRequestDetail) {
        let same_pr_changed = self.model.detail.as_ref().is_some_and(|prev| {
            prev.pull_request.number == detail.pull_request.number && **prev != detail
        });
        if same_pr_changed && !self.detail_refreshing {
            self.detail_refresh_pulse_gen = self.detail_refresh_pulse_gen.wrapping_add(1);
        }
        let arc = Arc::new(detail);
        self.detail_cache = Some(PrDetailCache::from_detail(&arc));
        self.model.detail = Some(arc);
        self.sync_detail_slots();
    }

    pub(super) fn clear_detail(&mut self) {
        self.model.detail = None;
        self.detail_cache = None;
        self.detail_slots.clear();
        self.detail_list_state.reset(0);
        self.collapsed_comments.clear();
    }

    pub(super) fn refresh_detail_cache(&mut self) {
        if let Some(d) = &self.model.detail {
            self.detail_cache = Some(PrDetailCache::from_detail(d));
            self.sync_detail_slots();
        }
    }

    /// Opens or closes the job list with a smooth, monitor-refresh-rate height transition.
    pub(super) fn toggle_checks(&mut self, window: &Window, cx: &mut Context<Self>) {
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

    pub(super) fn schedule_checks_anim_frame(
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

    pub(super) fn remeasure_slot(&mut self, slot: PrDetailSlot) {
        if let Some(ix) = self.detail_slots.iter().position(|&s| s == slot) {
            self.detail_list_state.remeasure_items(ix..ix + 1);
        }
    }

    pub(super) fn remeasure_editing_comment_slot(&mut self, comment_id: &str) {
        let Some(d) = &self.model.detail else {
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

    pub(super) fn build_detail_slots(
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
    pub(super) fn set_detail_tab(&mut self, tab: PrDetailTab, cx: &mut Context<Self>) {
        if self.detail_tab == tab {
            return;
        }
        self.detail_tab = tab;
        if let (Some(d), Some(cache)) = (&self.model.detail, &self.detail_cache) {
            self.detail_slots = self.build_detail_slots(d, cache);
            self.detail_list_state
                .reset_with_uniform_height(self.detail_slots.len(), px(48.0));
        }
        cx.notify();
    }

    pub(super) fn sync_detail_slots(&mut self) {
        let (Some(d), Some(cache)) = (&self.model.detail, &self.detail_cache) else {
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

    pub(super) fn timeline_callbacks(&self, cx: &mut Context<Self>) -> TimelineCallbacks {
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
                    let Some(pid) = this.model.project_id else {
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
                    let Some(pid) = this.model.project_id else {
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
