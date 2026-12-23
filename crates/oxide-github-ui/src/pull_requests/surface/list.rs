//! The pull request list: loading, cache hydration, conflict recomputation, highlight and keys.

use super::*;

impl PullRequestsSurface {
    pub(super) fn list_cache_key(&self, cx: &App) -> PrListKey {
        (
            self.model.filter,
            self.search_input.read(cx).value().trim().to_string(),
        )
    }

    /// Hydrates state, PR list, and candidates from [`GithubProjectCache`].
    /// Returns `(has_data, is_fresh, is_prefetching)`.
    pub(super) fn hydrate_from_cache(
        &mut self,
        target: &oxide_core::GithubTarget,
        cx: &App,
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
            self.model.state = Some(st.clone());
            if st.availability != GithubAvailability::Ready {
                has_data = true;
                fresh = GithubProjectCache::is_fresh(*st_at);
            } else if let Some((list, list_at)) = cache.get_prs_list_for_target(target, &key) {
                self.model.hydrate_list(list.clone());
                has_data = true;
                fresh =
                    GithubProjectCache::is_fresh(*st_at) && GithubProjectCache::is_fresh(*list_at);
            }
        }
        if let Some((cands, _)) = cache.get_candidates_for_target(target) {
            self.model.candidates = Some(Arc::new(cands.clone()));
        }
        if has_data && !prefetching {
            self.model.loading = false;
            self.model.awaiting_prefetch = false;
        } else if self.model.awaiting_prefetch && !prefetching {
            self.model.awaiting_prefetch = false;
            self.model.loading = false;
        }
        (has_data, fresh, prefetching)
    }

    pub(super) fn fast_poll_conflicts(&mut self, cx: &mut Context<Self>) {
        match self.model.conflicts_tick(cx.background_executor().now()) {
            ConflictsTick::Idle => {}
            ConflictsTick::Poll => self.silent_poll(cx),
            ConflictsTick::GaveUp => cx.notify(),
        }
    }

    pub(super) fn set_filter(&mut self, filter: PullRequestFilter, cx: &mut Context<Self>) {
        if self.model.filter != filter {
            self.model.filter = filter;
            self.load_list(cx);
        }
    }

    pub fn load_list(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.model.target.clone() else {
            return;
        };
        let filter = self.model.filter;
        let search = self.search_input.read(cx).value().trim().to_string();
        let key = (filter, search.clone());
        let list_key = (Some(target.clone()), filter, search.clone());
        self.model.list_request_id = self.model.list_request_id.wrapping_add(1);
        let req_id = self.model.list_request_id;
        self._list_fetch_task = None;

        if let Some(cache) = GithubProjectCache::try_entity(cx)
            && let Some((cached, at)) = cache
                .read(cx)
                .get_prs_list_for_target(&target, &key)
                .cloned()
        {
            self.model.prs = cached;
            self.model.list_key = Some(list_key.clone());
            self.model.pr_list_generation = self.model.pr_list_generation.wrapping_add(1);
            self.model.loading = false;
            self.model.awaiting_prefetch = false;
            self.model.error = None;
            cx.notify();
            if GithubProjectCache::is_fresh(at) {
                return;
            }
        } else {
            self.model.loading = true;
            self.model.awaiting_prefetch = false;
            self.model.error = None;
            cx.notify();
        }

        let target_bg = target.clone();
        self._list_fetch_task = Some(run_core(
            cx,
            move |core| core.list_pull_requests_for_target(&target_bg, filter, &search),
            move |this, result, cx| {
                let result = result.map(|mut list| {
                    list.retain(|pr| !this.model.is_recently_merged(pr.number));
                    list
                });
                if let Ok(ref list) = result
                    && let Some(cache) = GithubProjectCache::try_entity(cx)
                {
                    cache.update(cx, |c, _| {
                        c.put_prs_list_for_target(target.clone(), key, list.clone())
                    });
                }
                if req_id != this.model.list_request_id
                    || this.model.target.as_ref() != Some(&target)
                {
                    return;
                }
                let was_loading = this.model.loading;
                this.model.loading = false;
                match result {
                    Ok(list) => {
                        let now = cx.background_executor().now();
                        this.model.replace_list(list, list_key, now);
                        if was_loading {
                            // Clear any stale pulse so returning from `loading` doesn't double-dip.
                            this.model.list_refresh_pulse_gen = 0;
                        }
                    }
                    Err(err) => this.model.error = Some(err.to_string()),
                }
                cx.notify();
            },
        ));
    }

    pub(super) fn scroll_highlighted_into_view(&self) {
        if let Some(row) = self.model.highlighted_row() {
            self.pr_list_state.scroll_to_reveal_item(row);
        }
    }

    pub(super) fn move_highlight(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.move_highlight(delta) {
            self.reveal_highlight(window, cx);
        }
    }

    pub(super) fn highlight_edge(
        &mut self,
        end: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.highlight_edge(end) {
            self.reveal_highlight(window, cx);
        }
    }

    fn reveal_highlight(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.scroll_highlighted_into_view();
        if !self.focus_handle.is_focused(window) {
            self.focus_handle.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn any_list_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    pub(super) fn handle_list_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.any_list_input_focused(window, cx) {
            return;
        }
        let mods = &ev.keystroke.modifiers;
        let is_mod = oxide_ui::widgets::is_mod_key(mods);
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
                if let Some(number) = self.model.ensure_highlighted_pr() {
                    self.open_detail(number, cx);
                    cx.stop_propagation();
                }
            }
            "escape"
                if self.focus_handle.is_focused(window)
                    && self.model.highlighted_pr.take().is_some() =>
            {
                cx.notify();
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}
