//! Creating and editing a pull request.

use gpui_kit::component::searchable_list::SearchableListItem;

use super::*;

type BranchSelect = Entity<SelectState<SearchableVec<BranchName>>>;

/// A branch in a list, whose name is read in full on hover when the row cuts it.
#[derive(Clone)]
pub(super) struct BranchName(String);

impl SearchableListItem for BranchName {
    type Value = String;

    fn title(&self) -> SharedString {
        self.0.clone().into()
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let name = self.title();
        div()
            .id(name.clone())
            .min_w_0()
            .truncate()
            .child(name.clone())
            .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
    }

    fn value(&self) -> &String {
        &self.0
    }
}

/// What the user types or picks in the form, with the undo history of each input.
pub(super) struct CreateInputs {
    pub(super) title: Entity<TextareaState>,
    pub(super) body: Entity<TextareaState>,
    pub(super) preview: bool,
    pub(super) head: BranchSelect,
    pub(super) base: BranchSelect,
    _subscriptions: Vec<Subscription>,
}

/// A new pull request form left before sending it.
pub(super) struct ParkedCreate {
    form: CreateForm,
    inputs: CreateInputs,
}

impl CreateInputs {
    fn new(window: &mut Window, cx: &mut Context<PullRequestsSurface>) -> Self {
        let title = new_title_state(window, cx);
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(6, 16)
                .placeholder("What changed and how you tested it")
        });
        let mut branches = || {
            cx.new(|cx| {
                SelectState::new(
                    SearchableVec::new(Vec::<BranchName>::new()),
                    None,
                    window,
                    cx,
                )
                .searchable(true)
            })
        };
        let (head, base) = (branches(), branches());
        let subscriptions = vec![
            cx.subscribe_in(&title, window, |_, title, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::Change) {
                    keep_on_one_line(title, window, cx);
                    cx.notify();
                }
            }),
            cx.subscribe_in(
                &head,
                window,
                |this, _, ev: &SelectEvent<SearchableVec<BranchName>>, window, cx| {
                    if let SelectEvent::Confirm(Some(head)) = ev {
                        this.select_head_branch(head.clone(), window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &base,
                window,
                |this, _, ev: &SelectEvent<SearchableVec<BranchName>>, window, cx| {
                    if let SelectEvent::Confirm(Some(base)) = ev {
                        this.select_base_branch(base.clone(), window, cx);
                    }
                },
            ),
        ];
        Self {
            title,
            body,
            preview: false,
            head,
            base,
            _subscriptions: subscriptions,
        }
    }

    fn text(&self, cx: &App) -> (String, String) {
        (
            self.title.read(cx).value().to_string(),
            self.body.read(cx).value().to_string(),
        )
    }

    fn is_text_focused(&self, window: &Window, cx: &App) -> bool {
        [&self.title, &self.body]
            .iter()
            .any(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }
}

fn show_branches(
    select: &BranchSelect,
    names: &[String],
    chosen: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let row = names.iter().position(|name| name == chosen);
    select.update(cx, |s, cx| {
        s.set_items(
            SearchableVec::new(names.iter().cloned().map(BranchName).collect::<Vec<_>>()),
            window,
            cx,
        );
        s.set_selected_index(row.map(IndexPath::new), window, cx);
    });
}

impl PullRequestsSurface {
    pub fn start_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_create(window, cx);
    }

    pub fn is_create_title_focused(&self, window: &Window, cx: &App) -> bool {
        self.create
            .as_ref()
            .is_some_and(|form| form.title.read(cx).focus_handle(cx).is_focused(window))
    }

    pub fn create_title(&self, cx: &App) -> String {
        self.create
            .as_ref()
            .map(|form| form.title.read(cx).value().to_string())
            .unwrap_or_default()
    }

    pub fn focus_create_title(&self, window: &mut Window, cx: &mut App) {
        if let Some(form) = &self.create {
            form.title.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    /// Whether the form shows and is being sent, so nothing may take its place.
    pub(super) fn is_sending_create(&self) -> bool {
        self.model.mode == PrMode::Create && self.model.is_creating()
    }

    /// Whether the user types in a field of the form itself, not in a picker's filter.
    pub(super) fn is_create_text_focused(&self, window: &Window, cx: &App) -> bool {
        self.create
            .as_ref()
            .is_some_and(|form| form.is_text_focused(window, cx))
    }

    pub(super) fn is_parked_text_focused(&self, window: &Window, cx: &App) -> bool {
        self.parked_create
            .values()
            .any(|parked| parked.inputs.is_text_focused(window, cx))
    }

    /// Sets the form aside, if one is open, to be there when it is opened again. One nobody
    /// touched is dropped, so the next starts from the branch checked out by then.
    pub(super) fn park_create(&mut self, cx: &App) {
        let keep = self.model.is_creating() || self.create_changed(cx);
        if let (Some(key), Some(form), Some(inputs)) = (
            self.model.form_key(),
            self.model.create.take(),
            self.create.take(),
        ) && keep
        {
            self.parked_create
                .insert(key, ParkedCreate { form, inputs });
        }
        self.create_menu_open = false;
    }

    /// Whether the open form holds something the user entered.
    fn create_changed(&self, cx: &App) -> bool {
        self.create.as_ref().is_some_and(|inputs| {
            let (title, body) = inputs.text(cx);
            self.model
                .create
                .as_ref()
                .is_some_and(|form| form.changed(&title, &body))
        })
    }

    /// Goes back to the list, keeping what was entered.
    pub(super) fn leave_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.is_creating() {
            return;
        }
        self.park_create(cx);
        self.model.mode = PrMode::List;
        self.focus_handle.focus(window, cx);
        self.scroll_highlighted_into_view();
        cx.notify();
    }

    /// Empties the form and goes back to the list, asking first when that loses something.
    pub(super) fn discard_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.is_creating() {
            return;
        }
        let Some(key) = self.model.form_key() else {
            return;
        };
        if !self.create_changed(cx) {
            self.forget_create(&key, cx);
            return;
        }
        let surface = cx.entity();
        confirm_text_loss(
            "Discard this new pull request?",
            "The title, description and everything else you entered will be lost.",
            "Discard",
            move |_, cx| surface.update(cx, |this, cx| this.forget_create(&key, cx)),
            window,
            cx,
        );
    }

    /// Drops the form of `key`, which may have been set aside while the user was asked.
    fn forget_create(&mut self, key: &FormKey, cx: &mut Context<Self>) {
        self.parked_create.remove(key);
        if self.model.mode != PrMode::Create || self.model.form_key().as_ref() != Some(key) {
            return;
        }
        self.create = None;
        self.model.create = None;
        self.model.mode = PrMode::List;
        self.pending_surface_focus = Some(SurfaceFocus::Take);
        cx.notify();
    }

    pub(super) fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.mode == PrMode::Create {
            self.focus_create_title(window, cx);
            return;
        }
        let Some(key) = self.model.form_key() else {
            return;
        };
        let (form, inputs) = match self.parked_create.remove(&key) {
            Some(parked) => (Some(parked.form), parked.inputs),
            None => (None, CreateInputs::new(window, cx)),
        };
        if !self.model.begin_create(form) {
            return;
        }
        self._detail_fetch_task = None;
        self.create = Some(inputs);
        self.create_scroll = ScrollHandle::new();
        self.focus_create_title(window, cx);
        self.load_branches(window, cx);
        self.load_create_candidates(cx);
        cx.notify();
    }

    fn load_create_candidates(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.model.target.clone() else {
            return;
        };
        let target_bg = target.clone();
        run_core(
            cx,
            move |core| core.pull_request_candidates_for_target(&target_bg),
            move |this, result, cx| {
                let Ok(candidates) = result else {
                    return;
                };
                if let Some(cache) = GithubProjectCache::try_entity(cx) {
                    cache.update(cx, |c, _| {
                        c.put_candidates_for_target(target.clone(), candidates.clone());
                    });
                }
                if this.model.target.as_ref() == Some(&target) {
                    this.model.candidates = Some(Arc::new(candidates));
                    cx.notify();
                }
            },
        )
        .detach();
    }

    /// Reads the branches, the suggested text and what the chosen branches allow.
    pub(super) fn load_branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.model.target.clone() else {
            return;
        };
        let Some((request, head)) = self.model.begin_branches() else {
            return;
        };
        let base = self.model.create.as_ref().map(|form| form.base.clone());
        let window_handle = window.window_handle();
        cx.notify();
        run_core(
            cx,
            move |core| {
                let draft = match core.pull_request_draft_for_target(&target, head.as_deref()) {
                    // A head chosen before may be gone, or no longer one to propose.
                    Err(err) if head.is_some() => core
                        .pull_request_draft_for_target(&target, None)
                        .ok()
                        .filter(|draft| !draft.heads.iter().any(|h| Some(h) == head.as_ref()))
                        .ok_or(err)?,
                    draft => draft?,
                };
                let mut bases = core.pull_request_base_branches_for_target(&target)?;
                if !bases.contains(&draft.base) {
                    bases.insert(0, draft.base.clone());
                }
                // A base chosen before stays unless it is gone.
                let base = base
                    .filter(|base| bases.contains(base))
                    .unwrap_or_else(|| draft.base.clone());
                let readiness = if base == draft.base {
                    draft.readiness.clone()
                } else {
                    core.pull_request_readiness_for_target(&target, &draft.head, &base)?
                };
                Ok::<_, oxide_core::Error>(LoadedBranches {
                    draft,
                    bases,
                    base,
                    readiness,
                })
            },
            move |this, result, cx| {
                match result {
                    Ok(loaded) => {
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            this.show_branches_loaded(request, loaded, window, cx);
                        });
                    }
                    Err(err) => {
                        this.model.branches_failed(request, err.to_string());
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn show_branches_loaded(
        &mut self,
        request: u64,
        loaded: LoadedBranches,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(inputs) = &self.create else {
            return;
        };
        let (title, body) = inputs.text(cx);
        let Some(Suggestion {
            title: new_title,
            body: new_body,
        }) = self.model.branches_loaded(request, loaded, &title, &body)
        else {
            return;
        };
        if let Some(title) = new_title {
            fill_input(&inputs.title, title, window, cx);
        }
        if let Some(body) = new_body {
            fill_input(&inputs.body, body, window, cx);
        }
        if let Some(form) = &self.model.create {
            let heads = form.draft.as_ref().map(|d| d.heads.clone());
            let heads = heads.unwrap_or_default();
            show_branches(&inputs.head, &heads, &form.head, window, cx);
            show_branches(&inputs.base, &form.bases, &form.base, window, cx);
        }
    }

    pub(super) fn select_head_branch(
        &mut self,
        head: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.choose_head(head);
        self.load_branches(window, cx);
    }

    pub(super) fn select_base_branch(
        &mut self,
        base: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.model.choose_base(base) {
            Some(request) => self.load_readiness(Some(request), cx),
            // An answer on its way is for the base chosen before.
            None => self.load_branches(window, cx),
        }
        cx.notify();
    }

    fn load_readiness(&mut self, request: Option<u64>, cx: &mut Context<Self>) {
        let (Some(request), Some(target), Some(form)) =
            (request, self.model.target.clone(), &self.model.create)
        else {
            return;
        };
        let (head, base) = (form.head.clone(), form.base.clone());
        run_core(
            cx,
            move |core| core.pull_request_readiness_for_target(&target, &head, &base),
            move |this, result, cx| {
                match result {
                    Ok(readiness) => {
                        this.model.readiness_loaded(request, readiness);
                    }
                    Err(err) => {
                        this.model.branches_failed(request, err.to_string());
                    }
                }
                cx.notify();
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
                for filter in FILTERS.into_iter().filter(|filter| keeps_created(*filter)) {
                    let key = (filter, String::new());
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

    pub(super) fn submit_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inputs) = &self.create else {
            return;
        };
        let (title, body) = inputs.text(cx);
        let (key, input) = match self.model.submit_create(&title, &body) {
            Ok(sent) => sent,
            Err(NotSent::MissingTitle) => {
                self.focus_create_title(window, cx);
                cx.notify();
                return;
            }
            Err(NotSent::Blocked) => return,
        };
        self.create_menu_open = false;
        cx.notify();
        let target_bg = key.1.clone();

        run_core(
            cx,
            move |core| core.create_pull_request_for_target(&target_bg, &input),
            move |this, result, cx| {
                let shows = this.model.end_creating(&key);
                match result {
                    Ok(created) => {
                        let pr = created.pull_request;
                        if this.model.target.as_ref() == Some(&key.1) {
                            this.insert_created_pr(&key.1, &pr, cx);
                        } else if let Some(cache) = GithubProjectCache::try_entity(cx) {
                            cache.update(cx, |c, _| c.invalidate_prs_lists_for_target(&key.1));
                        }
                        // A form set aside while it was being sent is done with.
                        this.parked_create.remove(&key);
                        if this.model.settle_created(key, pr.number, &created.not_set) {
                            this.create = None;
                            this.open_detail(pr.number, cx);
                            this.pending_surface_focus = Some(SurfaceFocus::KeepInside);
                        }
                    }
                    Err(err) => {
                        let error = Some(format_create_pr_error(&err.to_string()));
                        if shows {
                            if let Some(form) = &mut this.model.create {
                                form.send_error = error;
                            }
                            // The branch may be pushed, or its pull request open, by now.
                            let request = this.model.begin_readiness();
                            this.load_readiness(request, cx);
                        } else if let Some(parked) = this.parked_create.get_mut(&key) {
                            parked.form.send_error = error;
                        }
                    }
                }
                cx.notify();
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
