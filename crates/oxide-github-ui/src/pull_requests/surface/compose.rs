//! Creating and editing a pull request.

use super::*;

impl PullRequestsSurface {
    pub fn start_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_create(window, cx);
    }

    pub fn create_first_field_focused(&self, window: &Window, cx: &App) -> bool {
        let has_heads = self
            .model
            .draft
            .as_ref()
            .is_some_and(|d| !d.heads.is_empty());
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

    /// The new pull request form as typed, when it is shown.
    pub(super) fn typed_create(&self, cx: &App) -> Option<ParkedCreate> {
        (self.model.mode == PrMode::Create).then(|| ParkedCreate {
            title: self.create_title_input.read(cx).value().to_string(),
            body: self.create_body_input.read(cx).value().to_string(),
            head: self.model.create_head.clone(),
            base: self.model.create_base.clone(),
            draft: self.model.create_draft_flag,
        })
    }

    pub(super) fn handle_create_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mods = &ev.keystroke.modifiers;
        let is_mod = oxide_ui::widgets::is_mod_key(mods);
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
        let Some(NewCreate {
            target: pid,
            parked,
        }) = self.model.begin_create()
        else {
            return;
        };
        self._detail_fetch_task = None;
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
        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| {
                let draft = core.pull_request_draft_for_target(&pid_bg, head.as_deref())?;
                let bases = core
                    .pull_request_base_branches_for_target(&pid_bg)
                    .unwrap_or_default();
                Ok::<_, oxide_core::Error>((draft, bases))
            },
            move |this, result, cx| {
                if this.model.target.as_ref() != Some(&pid) || this.model.mode != PrMode::Create {
                    return;
                }
                match result {
                    Ok((draft, bases)) => {
                        let fields = this.model.load_draft(draft, bases, parked.as_ref());
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            this.show_create_fields(fields, window, cx);
                        });
                    }
                    Err(err) => this.model.error = Some(err.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
    }

    /// Fills the branch pickers and inputs of the form and focuses its first field.
    fn show_create_fields(&mut self, fields: CreateFields, window: &mut Window, cx: &mut App) {
        let CreateFields {
            title,
            body,
            heads,
            head_index,
            base_index,
        } = fields;
        let has_heads = !heads.is_empty();
        self.head_select.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(heads), window, cx);
            s.set_selected_index(head_index.map(|i| IndexPath::default().row(i)), window, cx);
        });
        let bases = self.model.base_branches.clone();
        self.base_select.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(bases), window, cx);
            s.set_selected_index(base_index.map(|i| IndexPath::default().row(i)), window, cx);
        });
        self.create_title_input.update(cx, |s, cx| {
            s.set_value(title, window, cx);
        });
        self.create_body_input.update(cx, |s, cx| {
            s.set_value(body, window, cx);
        });
        if has_heads {
            self.head_select.read(cx).focus_handle(cx).focus(window, cx);
        } else {
            self.create_title_input
                .update(cx, |s, cx| s.focus(window, cx));
        }
    }

    pub(super) fn select_head_branch(
        &mut self,
        head: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        self.model.create_head = head.clone();
        let window_handle = window.window_handle();
        run_core(
            cx,
            move |core| core.pull_request_draft_for_target(&pid, Some(&head)),
            move |this, result, cx| {
                if let Ok(draft) = result {
                    this.model.commits_beyond = draft.commits_beyond;
                    let title = draft.title.clone();
                    let body = draft.body.clone();
                    this.model.draft = Some(draft);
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
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        self.model.create_base = base.clone();
        let head = self.model.create_head.clone();
        run_core(
            cx,
            move |core| core.pull_request_commits_beyond_for_target(&pid, &head, &base),
            |this, result, cx| {
                if let Ok(beyond) = result {
                    this.model.commits_beyond = beyond;
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub(super) fn insert_created_pr(
        &mut self,
        pid: &oxide_core::GithubTarget,
        pr: &PullRequest,
        cx: &mut Context<Self>,
    ) {
        let search_empty = self.search_input.read(cx).value().trim().is_empty();
        self.model.insert_created(pid, pr, search_empty);
        if let Some(cache) = GithubProjectCache::try_entity(cx) {
            cache.update(cx, |c, _| {
                let mut updated_lists = Vec::new();
                for mine in [false, true] {
                    let key = (mine, String::new());
                    if let Some((list, _)) = c.get_prs_list_for_target(pid, &key) {
                        let mut next = list.clone();
                        if !next.iter().any(|existing| existing.number == pr.number) {
                            next.insert(0, pr.clone());
                        }
                        updated_lists.push((key, next));
                    }
                }
                c.invalidate_prs_lists_for_target(pid);
                for (key, next) in updated_lists {
                    c.put_prs_list_for_target(pid.clone(), key, next);
                }
            });
        }
    }

    pub(super) fn submit_create(&mut self, cx: &mut Context<Self>) {
        if self.model.submitting {
            return;
        }
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        let title = self.create_title_input.read(cx).value();
        let body = self.create_body_input.read(cx).value();
        let input = self.model.submit_create(&title, &body);
        cx.notify();
        let Some(input) = input else {
            return;
        };
        let terminal_id = self.model.terminal_id;
        let pid_bg = pid.clone();

        run_core(
            cx,
            move |core| core.create_pull_request_for_target(&pid_bg, &input),
            move |this, result, cx| {
                this.model.end_action();
                match result {
                    Ok(pr) => {
                        if this.model.target.as_ref() == Some(&pid) {
                            this.insert_created_pr(&pid, &pr, cx);
                        } else if let Some(cache) = GithubProjectCache::try_entity(cx) {
                            cache.update(cx, |c, _| c.invalidate_prs_lists_for_target(&pid));
                        }
                        if this.model.settle_created(terminal_id, pid, pr.number) {
                            this.open_detail(pr.number, cx);
                        }
                    }
                    Err(err) => {
                        this.model.error = Some(format_create_pr_error(&err.to_string()));
                        cx.notify();
                    }
                }
            },
        )
        .detach();
    }

    pub(super) fn edit_pr(&mut self, number: u32, edit: PullRequestEdit, cx: &mut Context<Self>) {
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        let is_assign_self = self.model.detail.as_ref().is_some_and(|d| {
            !d.viewer.is_empty()
                && edit.add_assignees.len() == 1
                && edit.add_assignees[0] == d.viewer
                && edit.remove_assignees.is_empty()
                && edit.add_reviewers.is_empty()
                && edit.remove_reviewers.is_empty()
                && edit.add_labels.is_empty()
                && edit.remove_labels.is_empty()
        });
        if is_assign_self {
            self.model.begin_action_kind(PendingPrAction::AssignSelf);
            cx.notify();
        }
        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| core.edit_pull_request_for_target(&pid_bg, number, &edit),
            move |this, result, cx| {
                if is_assign_self {
                    this.model.end_action();
                }
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.refetch_if_open(&pid, number, cx);
                }
            },
        )
        .detach();
    }
}
