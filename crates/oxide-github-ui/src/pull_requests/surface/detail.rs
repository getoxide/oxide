//! The pull request detail: fetching, tabs and rows, comments, reactions, copying and keys.

use super::*;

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
        let comment_input = self.comment_input.clone();
        let editing_comment = &mut self.editing_comment;
        let Some(text) = self.model.hold_unsent(|| UnsentText {
            comment: comment_input.read(cx).value().to_string(),
            editing: editing_comment
                .take()
                .map(|(id, input)| (id, input.read(cx).value().to_string())),
        }) else {
            return;
        };
        self.comment_preview = false;
        self.comment_input
            .update(cx, |s, cx| s.set_value(text.comment, window, cx));
        if let Some((id, body)) = text.editing {
            self.edit_comment_input
                .update(cx, |s, cx| s.set_value(body, window, cx));
            self.editing_comment = Some((id, self.edit_comment_input.clone()));
        }
    }

    /// Closes the parts of the detail that only the view keeps.
    fn reset_detail_disclosures(&mut self) {
        self.checks_open = false;
        self.checks_anim = 0.0;
        self.checks_anim_gen = self.checks_anim_gen.wrapping_add(1);
        self.merge_menu_open = false;
    }

    /// Opens a pull request. A form being filled in is there when it opens again.
    pub fn open_detail(&mut self, number: u32, cx: &mut Context<Self>) {
        if self.is_sending_create() {
            return;
        }
        self.park_create(cx);
        self.model.highlighted_pr = Some(number);
        self.model.reset_detail_choices();
        self.reset_detail_disclosures();
        self.fetch_detail(number, cx);
    }

    /// Reads an item again after a change to it, unless the dock has moved on since.
    pub(super) fn refetch_if_open(
        &mut self,
        target: &oxide_core::GithubTarget,
        number: u32,
        cx: &mut Context<Self>,
    ) {
        if self.model.target.as_ref() == Some(target) && self.model.mode == PrMode::Detail(number) {
            self.fetch_detail(number, cx);
        }
    }

    pub(super) fn fetch_detail(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        let fetch = self.model.begin_detail_fetch(number);
        if fetch.switching {
            self.markdown_views.borrow_mut().clear();
            self.reset_detail_disclosures();
            self.copied_link = false;
            self._copy_reset_task = None;
        } else {
            // On a switch the edit in progress stays for `sync_unsent_text` to set aside.
            self.editing_comment = None;
        }

        let cached = GithubProjectCache::try_entity(cx)
            .and_then(|c| c.read(cx).get_pr_detail_for_target(&pid, number).cloned())
            .map(|(detail, _)| detail);
        self.model.show_while_fetching(number, cached);
        if self.model.detail.is_none() {
            self.reset_detail_rows();
        } else {
            self.sync_detail_slots();
        }
        cx.notify();

        let request_id = fetch.request_id;
        let pid_bg = pid.clone();
        self._detail_fetch_task = Some(run_core(
            cx,
            move |core| {
                let detail = core.pull_request_detail_for_target(&pid_bg, number)?;
                let candidates = core.pull_request_candidates_for_target(&pid_bg).ok();
                Ok::<_, oxide_core::Error>((detail, candidates))
            },
            move |this, result, cx| {
                this.apply_detail_result(request_id, &pid, number, result, cx);
            },
        ));
    }

    pub(super) fn apply_detail_result(
        &mut self,
        request_id: u64,
        pid: &oxide_core::GithubTarget,
        number: u32,
        result: oxide_core::Result<(PullRequestDetail, Option<PullRequestCandidates>)>,
        cx: &mut Context<Self>,
    ) {
        if let Ok((ref detail, ref candidates)) = result
            && let Some(cache) = GithubProjectCache::try_entity(cx)
        {
            cache.update(cx, |c, _| {
                c.put_pr_detail_for_target(pid.clone(), number, detail.clone());
                if let Some(cands) = candidates {
                    c.put_candidates_for_target(pid.clone(), cands.clone());
                }
            });
        }
        if !self.model.is_current_fetch(request_id, pid, number) {
            return;
        }
        self.model
            .finish_detail_fetch(number, result.map_err(|err| err.to_string()));
        self.sync_detail_slots();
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
            || (self.model.editing_body
                && self
                    .edit_body_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window))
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
        if self.model.submitting {
            return;
        }
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        let body = self.comment_input.read(cx).value().trim().to_string();
        if body.is_empty() {
            return;
        }
        self.model.begin_action_kind(PendingPrAction::Comment);
        self.comment_preview = false;
        let window_handle = window.window_handle();
        cx.notify();

        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| core.comment_pull_request_for_target(&pid_bg, number, &body),
            move |this, result, cx| {
                this.model.end_action();
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    cx.notify();
                } else {
                    crate::clear_textarea_in_window(window_handle, &this.comment_input, cx);
                    this.refetch_if_open(&pid, number, cx);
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
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        let PrMode::Detail(number) = self.model.mode else {
            return;
        };
        if self.model.toggle_reaction(&subject_id, content, add) {
            self.sync_detail_slots();
            cx.notify();
        }
        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| core.toggle_reaction_for_target(&pid_bg, &subject_id, content, add),
            move |this, result, cx| {
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    this.refetch_if_open(&pid, number, cx);
                }
            },
        )
        .detach();
    }

    pub(super) fn save_body_edit(&mut self, number: u32, cx: &mut Context<Self>) {
        if self.model.submitting {
            return;
        }
        let Some(target) = self.model.target.clone() else {
            return;
        };
        let target_for_core = target.clone();
        let next = self.edit_body_input.read(cx).value().to_string();
        self.model.begin_action_kind(PendingPrAction::SaveBody);
        cx.notify();
        run_core(
            cx,
            move |core| core.edit_pull_request_body_for_target(&target_for_core, number, &next),
            move |this, result, cx| {
                this.model.end_action();
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    this.sync_detail_slots();
                    cx.notify();
                } else {
                    this.model.editing_body = false;
                    this.refetch_if_open(&target, number, cx);
                }
            },
        )
        .detach();
    }

    pub(super) fn set_detail(&mut self, detail: PullRequestDetail) {
        self.model.set_detail(detail);
        self.sync_detail_slots();
    }

    /// Drops the rows of a detail that is no longer shown.
    pub(super) fn reset_detail_rows(&mut self) {
        self.detail_slots.clear();
        self.detail_list_state.reset(0);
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

    /// Opens a tab of the detail at its top.
    pub(super) fn set_detail_tab(&mut self, tab: PrDetailTab, cx: &mut Context<Self>) {
        if self.model.detail_tab == tab {
            return;
        }
        self.model.detail_tab = tab;
        if let Some(slots) = self.model.detail_slots() {
            self.detail_slots = slots;
            self.detail_list_state
                .reset_with_uniform_height(self.detail_slots.len(), px(48.0));
        }
        cx.notify();
    }

    pub(super) fn sync_detail_slots(&mut self) {
        let Some(new_slots) = self.model.detail_slots() else {
            return;
        };
        if self.detail_list_generation != self.model.detail_scroll_generation {
            self.detail_list_generation = self.model.detail_scroll_generation;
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
                    this.model.collapsed_comments.remove(&id);
                    this.remeasure_editing_comment_slot(&id);
                    this.editing_comment = Some((id, this.edit_comment_input.clone()));
                    cx.notify();
                });
            }),
            on_save_edit_comment: Arc::new(move |id, body, cx| {
                let _updated = weak_save.update(cx, |this, cx| {
                    if this.model.submitting {
                        return;
                    }
                    let Some(pid) = this.model.target.clone() else {
                        return;
                    };
                    let PrMode::Detail(number) = this.model.mode else {
                        return;
                    };
                    this.model.begin_action();
                    cx.notify();
                    let pid_bg = pid.clone();
                    run_core(
                        cx,
                        move |core| core.edit_comment_for_target(&pid_bg, &id, &body),
                        move |this, res, cx| {
                            this.model.end_action();
                            if let Err(e) = res {
                                this.model.error = Some(e.to_string());
                                cx.notify();
                            } else {
                                if let Some((cid, _)) = this.editing_comment.take() {
                                    this.remeasure_editing_comment_slot(&cid);
                                }
                                this.refetch_if_open(&pid, number, cx);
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
                    let Some(pid) = this.model.target.clone() else {
                        return;
                    };
                    let PrMode::Detail(number) = this.model.mode else {
                        return;
                    };
                    let pid_bg = pid.clone();
                    run_core(
                        cx,
                        move |core| core.delete_comment_for_target(&pid_bg, &id),
                        move |this, res, cx| {
                            if let Err(e) = res {
                                this.model.error = Some(e.to_string());
                                cx.notify();
                            } else {
                                this.refetch_if_open(&pid, number, cx);
                            }
                        },
                    )
                    .detach();
                });
            }),
            on_toggle_comment_collapse: Arc::new(move |key, idx, cx| {
                let _updated = weak_collapse.update(cx, |this, cx| {
                    if !this.model.collapsed_comments.remove(&key) {
                        this.model.collapsed_comments.insert(key);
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
                    // A form being sent stays open until GitHub answers.
                    if this.model.mode == PrMode::Create && this.model.is_creating() {
                        return;
                    }
                    if is_pr || this.model.prs.iter().any(|pr| pr.number == num) {
                        this.open_detail(num, cx);
                    } else if let Some(cb) = &this.on_open_issue {
                        cb(num, cx);
                    }
                });
            }),
        }
    }
}
