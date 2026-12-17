//! The open issue: fetching it, moving back from it and the rows of its tabs.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{ClipboardItem, Context, KeyDownEvent, Window, px};
use oxide_core::{IssueDetail, LinkedIssue, PullRequestCandidates};

use super::{
    IssueDetailCache, IssueDetailSlot, IssueDetailTab, IssuesMode, IssuesSurface, UnsavedEdits,
    UnsentText,
};
use crate::bridge::run_core;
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

    pub(super) fn leave_to_list(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn park_edits(&mut self, cx: &gpui_kit::App) {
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
            self.editing_title = true;
        }
        if let Some(body) = edits.body {
            self.edit_body_input
                .update(cx, |s, cx| s.set_value(body, window, cx));
            self.editing_body = true;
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

    pub(super) fn navigate_back_from_detail(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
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
        let arc = Arc::new(detail);
        self.detail_cache = Some(IssueDetailCache::from_detail(&arc));
        self.detail = Some(arc);
        self.sync_detail_slots();
    }

    pub(super) fn clear_detail(&mut self) {
        self.detail = None;
        self.detail_cache = None;
        self.detail_slots.clear();
        self.detail_list_state.reset(0);
        self.collapsed_comments.clear();
    }

    pub(super) fn refresh_detail_cache(&mut self) {
        if let Some(d) = &self.detail {
            self.detail_cache = Some(IssueDetailCache::from_detail(d));
            self.sync_detail_slots();
        }
    }

    pub(super) fn remeasure_slot(&mut self, slot: IssueDetailSlot) {
        if let Some(ix) = self.detail_slots.iter().position(|&s| s == slot) {
            self.detail_list_state.remeasure_items(ix..ix + 1);
        }
    }

    pub(super) fn remeasure_editing_comment_slot(&mut self, comment_id: &str) {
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

    pub(super) fn build_detail_slots(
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
    pub(super) fn set_detail_tab(&mut self, tab: IssueDetailTab, cx: &mut Context<Self>) {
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

    pub(super) fn sync_detail_slots(&mut self) {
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
}
