//! The list of issues: loading it, its filters and its keyboard highlight.

use std::sync::Arc;

use gpui_kit::{Context, KeyDownEvent, Window, px};
use oxide_core::GithubAvailability;

use super::IssuesSurface;
use crate::github_cache::GithubProjectCache;
use crate::issues::model::IssuesMode;
use oxide_ui::bridge::run_core;

impl IssuesSurface {
    /// Scrolls the highlighted row into view.
    fn reveal_issue(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix == 0 {
            self.issues_list_state.scroll_to(gpui_kit::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.0),
            });
        } else if ix + 1 == self.model.list.issues.len() {
            self.issues_list_state.scroll_to_end();
        } else {
            self.issues_list_state.scroll_to_reveal_item(ix);
        }
        cx.notify();
    }

    pub(super) fn highlight_issue_at(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(ix) = self.model.list.highlight_at(ix) {
            self.reveal_issue(ix, cx);
        }
    }

    pub(super) fn move_issue_highlight(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(ix) = self.model.list.move_highlight(delta) {
            self.reveal_issue(ix, cx);
        }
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
        if key == "f" && oxide_ui::widgets::is_mod_key(m) && !m.alt && !m.shift {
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
                    if !self.model.list.issues.is_empty() {
                        self.highlight_issue_at(self.model.list.issues.len() - 1, cx);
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
                    if let Some(num) = self.model.list.highlighted_number {
                        self.model.issue_stack.clear();
                        self.open_detail(num, cx);
                        cx.stop_propagation();
                    }
                }
                "escape" if self.model.list.clear_highlight() => {
                    cx.notify();
                    cx.stop_propagation();
                }
                _ => {}
            }
        }
    }

    pub(super) fn list_cache_key(&self, cx: &gpui_kit::App) -> (bool, bool, String) {
        self.model
            .list
            .cache_key(&self.search_input.read(cx).value())
    }

    /// Hydrates state, list, candidates, and templates from [`GithubProjectCache`].
    /// Returns `(has_data, is_fresh, is_prefetching)`.
    pub(super) fn hydrate_from_cache(
        &mut self,
        target: &oxide_core::GithubTarget,
        cx: &gpui_kit::App,
    ) -> (bool, bool, bool) {
        let Some(cache_entity) = GithubProjectCache::try_entity(cx) else {
            return (false, false, false);
        };
        let key = self.list_cache_key(cx);
        let cache = cache_entity.read(cx);
        let prefetching = cache.is_prefetching_target(target);

        let mut has_data = false;
        let mut fresh = false;
        if let Some((st, st_at)) = cache.get_state_for_target(target) {
            self.model.list.state = Some(st.clone());
            if st.availability != GithubAvailability::Ready {
                has_data = true;
                fresh = GithubProjectCache::is_fresh(*st_at);
            } else if let Some((list, list_at)) = cache.get_issues_list_for_target(target, &key) {
                self.model.list.show(list.clone());
                has_data = true;
                fresh =
                    GithubProjectCache::is_fresh(*st_at) && GithubProjectCache::is_fresh(*list_at);
            }
        }
        if let Some((cands, _)) = cache.get_candidates_for_target(target) {
            self.model.candidates = Some(Arc::new(cands.clone()));
        }
        if let Some((tpls, _)) = cache.get_issue_templates_for_target(target) {
            let tpls = tpls.clone();
            if self.model.mode == IssuesMode::Create {
                self.model.compose.templates_loaded(tpls);
            } else {
                self.model.compose.templates = Some(tpls);
            }
        }
        if has_data && !prefetching {
            self.model.list.loading = false;
            self.model.list.awaiting_prefetch = false;
        } else if self.model.list.awaiting_prefetch && !prefetching {
            self.model.list.awaiting_prefetch = false;
            self.model.list.loading = false;
        }
        (has_data, fresh, prefetching)
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.model.target.clone() else {
            return;
        };
        self.model.list.loading = true;
        self.model.list.awaiting_prefetch = false;
        self.model.error = None;
        let req_id = self.model.list.next_request();
        cx.notify();

        let target_bg = target.clone();
        self._list_fetch_task = Some(run_core(
            cx,
            move |core| core.issues_state_for_target(&target_bg),
            move |this, result, cx| {
                if !this.model.list.is_current(req_id)
                    || this.model.target.as_ref() != Some(&target)
                {
                    return;
                }
                match result {
                    Ok(st) => {
                        let ready = st.availability == GithubAvailability::Ready;
                        if let Some(cache) = GithubProjectCache::try_entity(cx) {
                            cache.update(cx, |c, _| {
                                c.put_state_for_target(target.clone(), st.clone())
                            });
                        }
                        this.model.list.state = Some(st);
                        if ready {
                            this.load_list(cx);
                        } else {
                            this.model.list.loading = false;
                        }
                    }
                    Err(err) => {
                        this.model.list.loading = false;
                        this.model.error = Some(err.to_string());
                    }
                }
                cx.notify();
            },
        ));
    }

    pub fn load_list(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.model.target.clone() else {
            return;
        };
        let closed = self.model.list.closed_filter;
        let mine = self.model.list.mine_filter;
        let search = self.search_input.read(cx).value().trim().to_string();
        let key = (closed, mine, search.clone());
        let req_id = self.model.list.next_request();
        self._list_fetch_task = None;

        if let Some(cache) = GithubProjectCache::try_entity(cx)
            && let Some((cached, at)) = cache
                .read(cx)
                .get_issues_list_for_target(&target, &key)
                .cloned()
        {
            self.model.list.show(cached);
            self.model.list.loading = false;
            self.model.list.awaiting_prefetch = false;
            self.model.error = None;
            cx.notify();
            if GithubProjectCache::is_fresh(at) {
                return;
            }
        } else {
            self.model.list.loading = true;
            self.model.list.awaiting_prefetch = false;
            self.model.error = None;
            cx.notify();
        }

        let target_bg = target.clone();
        self._list_fetch_task = Some(run_core(
            cx,
            move |core| core.list_issues_for_target(&target_bg, closed, mine, &search),
            move |this, result, cx| {
                if let Ok(ref list) = result
                    && let Some(cache) = GithubProjectCache::try_entity(cx)
                {
                    cache.update(cx, |c, _| {
                        c.put_issues_list_for_target(target.clone(), key, list.clone())
                    });
                }
                if !this.model.list.is_current(req_id)
                    || this.model.target.as_ref() != Some(&target)
                {
                    return;
                }
                this.model.list.loading = false;
                match result {
                    Ok(list) => {
                        this.model.list.show(list);
                    }
                    Err(err) => this.model.error = Some(err.to_string()),
                }
                cx.notify();
            },
        ));
    }
}
