//! Creating and editing a pull request.

use super::*;

/// A new pull request form the user was moved away from before sending it.
#[derive(Clone)]
pub(super) struct ParkedCreate {
    pub(super) title: String,
    pub(super) body: String,
    pub(super) head: String,
    pub(super) base: String,
    pub(super) draft: bool,
}

impl PullRequestsSurface {
    pub fn start_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_create(window, cx);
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

    pub fn create_title(&self, cx: &App) -> String {
        self.create_title_input.read(cx).value().to_string()
    }

    pub fn focus_create_title(&self, window: &mut Window, cx: &mut App) {
        self.create_title_input
            .update(cx, |input, cx| input.focus(window, cx));
    }

    /// Sets a half-filled new pull request form aside, to be there when it is opened again.
    pub(super) fn park_create(&mut self, cx: &App) {
        if self.mode != PrMode::Create {
            return;
        }
        let Some(pid) = self.model.project_id else {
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

    pub(super) fn handle_create_key_down(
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

    pub(super) fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pid) = self.model.project_id else {
            return;
        };
        self.mode = PrMode::Create;
        self.detail_loading = false;
        self.detail_refreshing = false;
        self.detail_refresh_pulse_gen = 0;
        self.model.list_refresh_pulse_gen = 0;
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
                if this.model.project_id != Some(pid) || this.mode != PrMode::Create {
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

    pub(super) fn select_head_branch(
        &mut self,
        head: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.model.project_id else {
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

    pub(super) fn select_base_branch(&mut self, base: String, cx: &mut Context<Self>) {
        let Some(pid) = self.model.project_id else {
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

    pub(super) fn insert_created_pr(&mut self, pid: u32, pr: &PullRequest, cx: &mut Context<Self>) {
        let search_empty = self.search_input.read(cx).value().trim().is_empty();
        if self.model.project_id == Some(pid)
            && search_empty
            && !self
                .model
                .prs
                .iter()
                .any(|existing| existing.number == pr.number)
        {
            self.model.prs.insert(0, pr.clone());
            self.model.pr_list_generation = self.model.pr_list_generation.wrapping_add(1);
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

    pub(super) fn submit_create(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.model.project_id else {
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
                        let here =
                            this.terminal_id == terminal_id && this.model.project_id == Some(pid);
                        if this.model.project_id == Some(pid) {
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

    pub(super) fn edit_pr(&mut self, number: u32, edit: PullRequestEdit, cx: &mut Context<Self>) {
        let Some(pid) = self.model.project_id else {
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
}
