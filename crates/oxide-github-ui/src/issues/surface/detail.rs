//! The open issue: fetching it, moving back from it and the rows of its tabs.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{ClipboardItem, Context, KeyDownEvent, Window, px};
use oxide_core::{IssueDetail, LinkedIssue, PullRequestCandidates};

use super::IssuesSurface;
use crate::issues::model::{Back, IssuesMode};
use oxide_ui::bridge::run_core;

use crate::github_cache::GithubProjectCache;
use crate::issues::model::detail::SlotChange;
use crate::issues::model::detail::{IssueDetailSlot, IssueDetailTab};
use oxide_ui::links::open_external_link;

impl IssuesSurface {
    pub(super) fn handle_detail_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let m = &ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();

        if key == "escape" && !m.control && !m.platform && !m.alt && !m.shift {
            if self.model.open.editing_title {
                self.model.open.editing_title = false;
                self.focus_handle.focus(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.model.open.editing_body {
                self.model.open.editing_body = false;
                self.focus_handle.focus(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.model.open.editing_comment.is_some() {
                self.model.open.editing_comment = None;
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
                        .model
                        .open
                        .slots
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

    pub(super) fn leave_to_list(&mut self, cx: &mut Context<Self>) {
        if self.model.leave_to_list() {
            self.drop_detail_view();
            self.load_list(cx);
            cx.notify();
        }
    }

    pub(super) fn park_edits(&mut self, cx: &gpui_kit::App) {
        self.model.park_edits(
            self.edit_title_input.read(cx).value().to_string(),
            self.edit_body_input.read(cx).value().to_string(),
        );
    }

    pub(super) fn restore_edits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edits) = self.model.restore_edits() else {
            return;
        };
        if let Some(title) = edits.title {
            self.edit_title_input
                .update(cx, |s, cx| s.set_value(title, window, cx));
        }
        if let Some(body) = edits.body {
            self.edit_body_input
                .update(cx, |s, cx| s.set_value(body, window, cx));
        }
    }

    /// Gives the comment inputs the text typed on the open issue, setting aside what was typed on
    /// the one they held before.
    pub(super) fn sync_unsent_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.model.swap_unsent(|| {
            (
                self.comment_input.read(cx).value().to_string(),
                self.edit_comment_input.read(cx).value().to_string(),
            )
        }) else {
            return;
        };
        self.comment_preview = false;
        self.comment_input
            .update(cx, |s, cx| s.set_value(text.comment, window, cx));
        if let Some((_, body)) = text.editing {
            self.edit_comment_input
                .update(cx, |s, cx| s.set_value(body, window, cx));
        }
    }

    /// Opens an issue. A form being filled in is there when it opens again.
    pub fn open_detail(&mut self, number: u32, cx: &mut Context<Self>) {
        if self.model.mode == IssuesMode::Create {
            if self.model.is_creating() {
                return;
            }
            self.park_create(cx);
        }
        self.model.open(number);
        self.fetch_detail(number, cx);
    }

    pub(super) fn navigate_back_from_detail(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        match self.model.back() {
            Back::Issue(previous) => self.fetch_detail(previous, cx),
            Back::List => {
                self.drop_detail_view();
                self.load_list(cx);
                if let Some(window) = window {
                    self.focus_handle.focus(window, cx);
                }
                cx.notify();
            }
        }
    }

    /// Reads an item again after a change to it, unless the dock has moved on since.
    pub(super) fn refetch_if_open(
        &mut self,
        target: &oxide_core::GithubTarget,
        number: u32,
        cx: &mut Context<Self>,
    ) {
        if self.model.shows(target, number) {
            self.fetch_detail(number, cx);
        }
    }

    pub(super) fn fetch_detail(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(target) = self.model.target.clone() else {
            return;
        };
        let request = self.model.begin_detail(number);
        if request.switched {
            self.markdown_views.borrow_mut().clear();
            self.copied_link = false;
            self._copy_reset_task = None;
            self.status_menu_open = false;
            self.duplicate_prompt_open = false;
        }
        let req_id = request.id;

        let cached_detail = GithubProjectCache::try_entity(cx).and_then(|c| {
            c.read(cx)
                .get_issue_detail_for_target(&target, number)
                .cloned()
        });
        if let Some((detail, _)) = cached_detail {
            self.set_detail(detail);
            self.model.open.loading = false;
        } else if self
            .model
            .open
            .detail
            .as_ref()
            .is_some_and(|d| d.number == number)
        {
            // Already showing this exact issue; silently refresh without blanking.
            self.model.open.loading = false;
        } else {
            self.clear_detail();
            self.model.open.loading = true;
        }
        cx.notify();

        let target_bg = target.clone();
        self._detail_fetch_task = Some(run_core(
            cx,
            move |core| {
                let detail = core.issue_detail_for_target(&target_bg, number)?;
                let candidates = core.pull_request_candidates_for_target(&target_bg).ok();
                Ok::<_, oxide_core::Error>((detail, candidates))
            },
            move |this, result, cx| {
                this.apply_detail_result(req_id, &target, number, result, cx);
            },
        ));
    }

    pub(super) fn apply_detail_result(
        &mut self,
        req_id: u64,
        target: &oxide_core::GithubTarget,
        number: u32,
        result: oxide_core::Result<(IssueDetail, Option<PullRequestCandidates>)>,
        cx: &mut Context<Self>,
    ) {
        if let Ok((ref detail, ref candidates)) = result
            && let Some(cache) = GithubProjectCache::try_entity(cx)
        {
            cache.update(cx, |c, _| {
                c.put_issue_detail_for_target(target.clone(), number, detail.clone());
                if let Some(cands) = candidates {
                    c.put_candidates_for_target(target.clone(), cands.clone());
                }
            });
        }
        if !self.model.open.is_current(req_id) || !self.model.shows(target, number) {
            return;
        }
        self.model.open.loading = false;
        match result {
            Ok((detail, candidates)) => {
                self.set_detail(detail);
                if let Some(cands) = candidates {
                    self.model.candidates = Some(Arc::new(cands));
                }
            }
            Err(err) => {
                if self
                    .model
                    .open
                    .detail
                    .as_ref()
                    .is_none_or(|d| d.number != number)
                {
                    self.model.error = Some(err.to_string());
                }
            }
        }
        cx.notify();
    }

    pub(super) fn open_linked_issue(
        &mut self,
        linked: &LinkedIssue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !linked.cross_repository && linked.number > 0 {
            self.open_detail(linked.number, cx);
        } else if !linked.url.is_empty() {
            let url = linked.url.clone();
            open_external_link(&url, window, cx);
        }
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

    pub(super) fn set_detail(&mut self, detail: IssueDetail) {
        let change = self
            .model
            .open
            .show(detail, self.detail_list_state.item_count());
        self.apply_slot_change(change);
    }

    pub(super) fn clear_detail(&mut self) {
        self.model.open.clear();
        self.detail_list_state.reset(0);
    }

    /// Empties the view of the issue the model has closed.
    pub(super) fn drop_detail_view(&mut self) {
        self.detail_list_state.reset(0);
        self._detail_fetch_task = None;
    }

    fn apply_slot_change(&mut self, change: SlotChange) {
        match change {
            SlotChange::Unchanged => {}
            SlotChange::Reset(rows) => self
                .detail_list_state
                .reset_with_uniform_height(rows, px(48.0)),
            SlotChange::Splice(old, new) => self.detail_list_state.splice(old, new),
        }
    }

    pub(super) fn sync_detail_slots(&mut self) {
        let change = self
            .model
            .open
            .sync_slots(self.detail_list_state.item_count());
        self.apply_slot_change(change);
    }

    pub(super) fn remeasure_slot(&mut self, slot: IssueDetailSlot) {
        if let Some(ix) = self.model.open.row(slot) {
            self.detail_list_state.remeasure_items(ix..ix + 1);
        }
    }

    pub(super) fn remeasure_editing_comment_slot(&mut self, comment_id: &str) {
        if let Some(ix) = self.model.open.comment_row(comment_id) {
            self.detail_list_state.remeasure_items(ix..ix + 1);
        }
    }

    /// Opens a tab of the detail at its top.
    pub(super) fn set_detail_tab(&mut self, tab: IssueDetailTab, cx: &mut Context<Self>) {
        if self.model.open.tab == tab {
            return;
        }
        if let Some(rows) = self.model.open.set_tab(tab) {
            self.apply_slot_change(SlotChange::Reset(rows));
        }
        cx.notify();
    }
}
