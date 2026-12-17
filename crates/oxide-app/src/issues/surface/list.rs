//! The list of issues: loading it, its filters and its keyboard highlight.

use std::sync::Arc;

use gpui_kit::{Context, KeyDownEvent, Window, px};
use oxide_core::GithubAvailability;

use super::IssuesSurface;
use crate::bridge::run_core;
use crate::shared::github_cache::GithubProjectCache;

impl IssuesSurface {
    pub(super) fn sync_highlighted_issue(&mut self) {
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

    pub(super) fn highlight_issue_at(&mut self, ix: usize, cx: &mut Context<Self>) {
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

    pub(super) fn move_issue_highlight(&mut self, delta: isize, cx: &mut Context<Self>) {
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

    pub(super) fn handle_list_key_down(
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

    pub(super) fn list_cache_key(&self, cx: &gpui_kit::App) -> (bool, bool, String) {
        (
            self.closed_filter,
            self.mine_filter,
            self.search_input.read(cx).value().trim().to_string(),
        )
    }

    /// Hydrates state, list, candidates, and templates from [`GithubProjectCache`].
    /// Returns `(has_data, is_fresh, is_prefetching)`.
    pub(super) fn hydrate_from_cache(
        &mut self,
        pid: u32,
        cx: &gpui_kit::App,
    ) -> (bool, bool, bool) {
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
}
