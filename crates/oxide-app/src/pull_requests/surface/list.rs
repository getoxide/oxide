//! The pull request list: loading, cache hydration, conflict recomputation, highlight and keys.

use super::*;

/// How long the list keeps polling quickly for conflicts GitHub is still computing.
pub(super) const CONFLICTS_RECOMPUTE_WINDOW_SECS: u64 = 60;

pub(super) enum PrListEntry<'a> {
    Open(&'a PullRequest),
    Merged(&'a RecentlyMergedPr),
}

impl PullRequestsSurface {
    pub(super) fn list_cache_key(&self, cx: &App) -> (bool, String) {
        (
            self.mine_filter,
            self.search_input.read(cx).value().trim().to_string(),
        )
    }

    /// Hydrates state, PR list, and candidates from [`GithubProjectCache`].
    /// Returns `(has_data, is_fresh, is_prefetching)`.
    pub(super) fn hydrate_from_cache(&mut self, pid: u32, cx: &App) -> (bool, bool, bool) {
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

    /// Swaps in a fresh list. When a pull request left it, the others are being compared with a
    /// new base, so their conflicts show as being recomputed until GitHub answers.
    pub(super) fn replace_list(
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

    pub(super) fn track_conflicts(&mut self, left: bool, cx: &mut Context<Self>) {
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
    pub(super) fn fast_poll_conflicts(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn is_recently_merged(&self, number: u32) -> bool {
        self.recently_merged.iter().any(|m| m.pr.number == number)
    }

    pub(super) fn visible_pr_entries(&self) -> Vec<PrListEntry<'_>> {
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

    pub(super) fn visible_pr_count(&self) -> usize {
        self.prs
            .iter()
            .filter(|pr| !self.is_recently_merged(pr.number))
            .count()
            + self.recently_merged.len()
    }

    pub(super) fn visible_pr_numbers(&self) -> Vec<u32> {
        self.visible_pr_entries()
            .into_iter()
            .map(|entry| match entry {
                PrListEntry::Open(pr) => pr.number,
                PrListEntry::Merged(merged) => merged.pr.number,
            })
            .collect()
    }

    pub(super) fn sync_highlighted_pr(&mut self) {
        let Some(cur) = self.highlighted_pr else {
            return;
        };
        let numbers = self.visible_pr_numbers();
        if !numbers.contains(&cur) {
            self.highlighted_pr = numbers.first().copied();
        }
    }

    pub(super) fn ensure_highlighted_pr(&mut self) -> Option<u32> {
        let numbers = self.visible_pr_numbers();
        if let Some(cur) = self.highlighted_pr
            && numbers.contains(&cur)
        {
            return Some(cur);
        }
        self.highlighted_pr = numbers.first().copied();
        self.highlighted_pr
    }

    pub(super) fn scroll_highlighted_into_view(&self) {
        let Some(target) = self.highlighted_pr else {
            return;
        };
        let numbers = self.visible_pr_numbers();
        if let Some(pr_ix) = numbers.iter().position(|&n| n == target) {
            let row_ix = pr_ix + usize::from(self.outcome.is_some());
            self.pr_list_state.scroll_to_reveal_item(row_ix);
        }
    }

    pub(super) fn move_highlight(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn highlight_edge(
        &mut self,
        end: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
}
