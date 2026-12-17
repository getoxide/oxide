//! The open issue: fetching it, moving back from it and the rows of its tabs.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{ClipboardItem, Context, KeyDownEvent, Window, px};
use oxide_core::{IssueDetail, LinkedIssue, PullRequestCandidates};

use super::{IssuesMode, IssuesSurface, UnsavedEdits, UnsentText};
use crate::bridge::run_core;
use crate::issues::model::detail::SlotChange;
use crate::issues::model::detail::{IssueDetailSlot, IssueDetailTab};
use crate::shared::github_cache::GithubProjectCache;
use crate::shared::links::open_external_link;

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
            if self.open.editing_title {
                self.open.editing_title = false;
                self.focus_handle.focus(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.open.editing_body {
                self.open.editing_body = false;
                self.focus_handle.focus(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.open.editing_comment.is_some() {
                self.open.editing_comment = None;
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
        if self.mode == IssuesMode::List {
            return;
        }
        self.mode = IssuesMode::List;
        self.close_detail();
        self.open.editing_title = false;
        self.open.editing_body = false;
        self.error = None;
        self.load_list(cx);
        cx.notify();
    }

    pub(super) fn park_edits(&mut self, cx: &gpui_kit::App) {
        let (Some(pid), IssuesMode::Detail(number)) = (self.project_id, self.mode) else {
            return;
        };
        if !self.open.editing_title && !self.open.editing_body {
            return;
        }
        let edits = UnsavedEdits {
            title: self
                .open
                .editing_title
                .then(|| self.edit_title_input.read(cx).value().to_string()),
            body: self
                .open
                .editing_body
                .then(|| self.edit_body_input.read(cx).value().to_string()),
        };
        self.unsaved_edits
            .insert((self.terminal_id, pid, number), edits);
    }

    pub(super) fn restore_edits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pid), IssuesMode::Detail(number)) = (self.project_id, self.mode) else {
            return;
        };
        let Some(edits) = self.unsaved_edits.remove(&(self.terminal_id, pid, number)) else {
            return;
        };
        if let Some(title) = edits.title {
            self.edit_title_input
                .update(cx, |s, cx| s.set_value(title, window, cx));
            self.open.editing_title = true;
        }
        if let Some(body) = edits.body {
            self.edit_body_input
                .update(cx, |s, cx| s.set_value(body, window, cx));
            self.open.editing_body = true;
        }
    }

    /// Gives the comment inputs the text typed on the open issue, setting aside what was typed on
    /// the one they held before.
    pub(super) fn sync_unsent_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                    .open
                    .editing_comment
                    .take()
                    .map(|id| (id, self.edit_comment_input.read(cx).value().to_string())),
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
            self.open.editing_comment = Some(id);
        }
    }

    pub fn open_detail(&mut self, number: u32, cx: &mut Context<Self>) {
        if self.issue_stack.last().copied() != Some(number) {
            self.issue_stack.push(number);
        }
        self.fetch_detail(number, cx);
    }

    pub(super) fn navigate_back_from_detail(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let popped = self.issue_stack.pop();
        self.open.editing_title = false;
        self.open.editing_body = false;
        self.open.editing_comment = None;
        if let Some(&prev) = self.issue_stack.last() {
            self.fetch_detail(prev, cx);
        } else {
            self.mode = IssuesMode::List;
            if let Some(num) = popped {
                self.list.highlighted_number = Some(num);
                self.list.sync_highlight();
            }
            self.close_detail();
            self.load_list(cx);
            if let Some(window) = window {
                self.focus_handle.focus(window, cx);
            }
            cx.notify();
        }
    }

    /// Reads an item again after a change to it, unless the dock has moved on since.
    pub(super) fn refetch_if_open(&mut self, project_id: u32, number: u32, cx: &mut Context<Self>) {
        if self.project_id == Some(project_id) && self.mode == IssuesMode::Detail(number) {
            self.fetch_detail(number, cx);
        }
    }

    pub(super) fn fetch_detail(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let switching_issue = self.mode != IssuesMode::Detail(number);
        self.mode = IssuesMode::Detail(number);
        if switching_issue {
            self.open.show_another();
            self.markdown_views.borrow_mut().clear();
            self.copied_link = false;
            self._copy_reset_task = None;
            self.status_menu_open = false;
            self.duplicate_prompt_open = false;
        }
        self.open.editing_title = false;
        self.open.editing_body = false;
        // On a switch the edit in progress stays for `sync_unsent_text` to set aside.
        if !switching_issue {
            self.open.editing_comment = None;
        }
        self.error = None;

        let req_id = self.open.next_request();

        let cached_detail = GithubProjectCache::try_entity(cx)
            .and_then(|c| c.read(cx).get_issue_detail(pid, number).cloned());
        if let Some((detail, _)) = cached_detail {
            self.set_detail(detail);
            self.open.loading = false;
        } else if self
            .open
            .detail
            .as_ref()
            .is_some_and(|d| d.number == number)
        {
            // Already showing this exact issue; silently refresh without blanking.
            self.open.loading = false;
        } else {
            self.clear_detail();
            self.open.loading = true;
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

    pub(super) fn apply_detail_result(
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
        if !self.open.is_current(req_id)
            || self.project_id != Some(pid)
            || self.mode != IssuesMode::Detail(number)
        {
            return;
        }
        self.open.loading = false;
        match result {
            Ok((detail, candidates)) => {
                self.set_detail(detail);
                if let Some(cands) = candidates {
                    self.candidates = Some(Arc::new(cands));
                }
            }
            Err(err) => {
                if self.open.detail.as_ref().is_none_or(|d| d.number != number) {
                    self.error = Some(err.to_string());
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
        let change = self.open.show(detail, self.detail_list_state.item_count());
        self.apply_slot_change(change);
    }

    pub(super) fn clear_detail(&mut self) {
        self.open.clear();
        self.detail_list_state.reset(0);
    }

    /// Leaves the open issue, dropping what is still being read for it.
    pub(super) fn close_detail(&mut self) {
        self.open.close();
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
        let change = self.open.sync_slots(self.detail_list_state.item_count());
        self.apply_slot_change(change);
    }

    pub(super) fn remeasure_slot(&mut self, slot: IssueDetailSlot) {
        if let Some(ix) = self.open.row(slot) {
            self.detail_list_state.remeasure_items(ix..ix + 1);
        }
    }

    pub(super) fn remeasure_editing_comment_slot(&mut self, comment_id: &str) {
        if let Some(ix) = self.open.comment_row(comment_id) {
            self.detail_list_state.remeasure_items(ix..ix + 1);
        }
    }

    /// Opens a tab of the detail at its top.
    pub(super) fn set_detail_tab(&mut self, tab: IssueDetailTab, cx: &mut Context<Self>) {
        if self.open.tab == tab {
            return;
        }
        if let Some(rows) = self.open.set_tab(tab) {
            self.apply_slot_change(SlotChange::Reset(rows));
        }
        cx.notify();
    }
}
