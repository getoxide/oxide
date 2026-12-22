//! A new issue: its templates, its form and sending it.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::component::IndexPath;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::searchable_list::SearchableVec;
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, Subscription, Window,
};
use oxide_core::{
    FormAnswer, FormElement, GithubTarget, ParsedIssueTemplate, parse_issue_templates,
};

use super::{IssuesSurface, ParkedCreate};
use crate::github_cache::GithubProjectCache;
use crate::issues::model::IssuesMode;
use crate::issues::model::compose::IssueField;
use crate::widgets::create_form::{
    SurfaceFocus, confirm_text_loss, fill, keep_on_one_line, new_title_state,
};
use oxide_ui::bridge::run_core;

/// What the user types or picks in the form, with the undo history of each input.
pub(super) struct CreateInputs {
    pub(super) title: Entity<TextareaState>,
    pub(super) body: Entity<TextareaState>,
    pub(super) preview: bool,
    /// The questions of a form template, by id.
    pub(super) answers: HashMap<String, AnswerInput>,
    subscriptions: Vec<Subscription>,
}

#[derive(Clone)]
pub(super) enum AnswerInput {
    Line(Entity<InputState>),
    Text(Entity<TextareaState>),
    Choice(Entity<SelectState<SearchableVec<String>>>),
    /// A group of checkboxes: focus passes from the group to its first box once that is drawn.
    Group(FocusHandle),
}

impl AnswerInput {
    fn focus(&self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Line(input) => input.update(cx, |s, cx| s.focus(window, cx)),
            Self::Text(input) => input.update(cx, |s, cx| s.focus(window, cx)),
            Self::Choice(select) => select.update(cx, |s, cx| s.focus(window, cx)),
            Self::Group(handle) => {
                handle.focus(window, cx);
            }
        }
    }

    fn is_text_focused(&self, window: &Window, cx: &App) -> bool {
        match self {
            Self::Line(input) => input.read(cx).focus_handle(cx).is_focused(window),
            Self::Text(input) => input.read(cx).focus_handle(cx).is_focused(window),
            Self::Choice(_) | Self::Group(_) => false,
        }
    }
}

impl CreateInputs {
    fn new(
        template: Option<&ParsedIssueTemplate>,
        window: &mut Window,
        cx: &mut Context<IssuesSurface>,
    ) -> Self {
        let title = new_title_state(window, cx);
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(6, 16)
                .placeholder("Add a description")
        });
        let mut inputs = Self {
            subscriptions: vec![cx.subscribe_in(
                &title,
                window,
                |_, title, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        keep_on_one_line(title, window, cx);
                        cx.notify();
                    }
                },
            )],
            title,
            body,
            preview: false,
            answers: HashMap::new(),
        };
        if let Some(template) = template {
            fill(&inputs.title, template.title.clone(), window, cx);
            fill(&inputs.body, template.body.clone(), window, cx);
            for question in template.form.iter().flatten() {
                inputs.add_question(question, window, cx);
            }
        }
        inputs
    }

    fn add_question(
        &mut self,
        question: &FormElement,
        window: &mut Window,
        cx: &mut Context<IssuesSurface>,
    ) {
        match question {
            FormElement::Markdown { .. } => {}
            FormElement::Input {
                id,
                placeholder,
                value,
                ..
            } => {
                let (placeholder, value) = (placeholder.clone(), value.clone());
                let input = cx.new(|cx| {
                    let mut state = InputState::new(window, cx).placeholder(placeholder);
                    state.set_value(value, window, cx);
                    state
                });
                let question = id.clone();
                self.subscriptions.push(cx.subscribe(
                    &input,
                    move |this, input, ev: &InputEvent, cx| {
                        if matches!(ev, InputEvent::Change) {
                            let text = input.read(cx).value().to_string();
                            this.answer(&question, FormAnswer::Text(text), cx);
                        }
                    },
                ));
                self.answers.insert(id.clone(), AnswerInput::Line(input));
            }
            FormElement::Textarea {
                id,
                placeholder,
                value,
                ..
            } => {
                let (placeholder, value) = (placeholder.clone(), value.clone());
                let input = cx.new(|cx| {
                    let mut state = TextareaState::new(window, cx)
                        .auto_grow(4, 12)
                        .placeholder(placeholder);
                    state.set_value(value, window, cx);
                    state
                });
                let question = id.clone();
                self.subscriptions.push(cx.subscribe(
                    &input,
                    move |this, input, ev: &InputEvent, cx| {
                        if matches!(ev, InputEvent::Change) {
                            let text = input.read(cx).value().to_string();
                            this.answer(&question, FormAnswer::Text(text), cx);
                        }
                    },
                ));
                self.answers.insert(id.clone(), AnswerInput::Text(input));
            }
            FormElement::Dropdown {
                id,
                options,
                default_index,
                multiple: false,
                ..
            } => {
                let (options, chosen) = (options.clone(), default_index.map(IndexPath::new));
                let select =
                    cx.new(|cx| SelectState::new(SearchableVec::new(options), chosen, window, cx));
                let question = id.clone();
                self.subscriptions.push(cx.subscribe(
                    &select,
                    move |this, _, ev: &SelectEvent<SearchableVec<String>>, cx| {
                        let SelectEvent::Confirm(choice) = ev;
                        let choice = choice.clone().unwrap_or_default();
                        this.answer(&question, FormAnswer::Text(choice), cx);
                    },
                ));
                self.answers.insert(id.clone(), AnswerInput::Choice(select));
            }
            FormElement::Dropdown { id, .. } | FormElement::Checkboxes { id, .. } => {
                self.answers.insert(
                    id.clone(),
                    AnswerInput::Group(cx.focus_handle().tab_stop(false)),
                );
            }
        }
    }

    fn text(&self, cx: &App) -> (String, String) {
        (
            self.title.read(cx).value().to_string(),
            self.body.read(cx).value().to_string(),
        )
    }
}

impl IssuesSurface {
    pub(super) fn answer(&mut self, question: &str, answer: FormAnswer, cx: &mut Context<Self>) {
        self.model
            .compose
            .answers
            .insert(question.to_string(), answer);
        cx.notify();
    }

    /// Whether the user types in a field of the form itself, not in a picker's filter.
    pub(super) fn is_create_text_focused(&self, window: &Window, cx: &App) -> bool {
        self.create.as_ref().is_some_and(|form| {
            [&form.title, &form.body]
                .iter()
                .any(|input| input.read(cx).focus_handle(cx).is_focused(window))
                || form
                    .answers
                    .values()
                    .any(|input| input.is_text_focused(window, cx))
        })
    }

    /// Sets the form aside, to be there when it is opened again.
    pub(super) fn park_create(&mut self) {
        let (Some(target), Some(inputs)) = (self.model.target.clone(), self.create.take()) else {
            return;
        };
        if let Some(compose) = self.model.compose.set_aside() {
            self.parked_create.insert(
                (self.model.terminal_id, target),
                ParkedCreate { compose, inputs },
            );
        }
    }

    /// Goes back to the list, keeping what was entered.
    pub(super) fn leave_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.is_creating() {
            return;
        }
        self.park_create();
        self.model.mode = IssuesMode::List;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// What Escape does once no menu is open: back to the form from its templates, else away.
    pub(super) fn escape_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.compose.keep_template() {
            self.focus_create_title(window, cx);
            cx.notify();
        } else {
            self.leave_create(window, cx);
        }
    }

    pub(super) fn focus_create_title(&self, window: &mut Window, cx: &mut App) {
        if let Some(form) = &self.create {
            form.title.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    fn create_changed(&self, cx: &App) -> bool {
        self.create.as_ref().is_some_and(|form| {
            let (title, body) = form.text(cx);
            self.model.compose.changed(&title, &body)
        })
    }

    /// Empties the form and goes back to the list, asking first when that loses something.
    pub(super) fn discard_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.is_creating() {
            return;
        }
        let Some(target) = self.model.target.clone() else {
            return;
        };
        let key = (self.model.terminal_id, target);
        if !self.create_changed(cx) {
            self.forget_create(&key, cx);
            return;
        }
        let surface = cx.entity();
        confirm_text_loss(
            "Discard this new issue?",
            "The title, description and everything else you entered will be lost.",
            "Discard",
            move |_, cx| surface.update(cx, |this, cx| this.forget_create(&key, cx)),
            window,
            cx,
        );
    }

    /// Drops the form of `key`, which may have been set aside while the user was asked.
    fn forget_create(&mut self, key: &(Option<u32>, GithubTarget), cx: &mut Context<Self>) {
        self.parked_create.remove(key);
        if self.model.mode != IssuesMode::Create
            || self.model.terminal_id != key.0
            || self.model.target.as_ref() != Some(&key.1)
        {
            return;
        }
        self.create = None;
        self.model.compose.restart();
        self.model.mode = IssuesMode::List;
        self.pending_surface_focus = Some(SurfaceFocus::Take);
        cx.notify();
    }

    pub(super) fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.model.target.clone() else {
            return;
        };
        if self.model.mode == IssuesMode::Create {
            self.pending_create_focus = Some(SurfaceFocus::Take);
            cx.notify();
            return;
        }
        if matches!(self.model.mode, IssuesMode::Detail(_)) {
            self.park_edits(cx);
        }
        self.model.mode = IssuesMode::Create;
        self.model.open.loading = false;
        self.model.open.next_request();
        self._detail_fetch_task = None;
        self.model.error = None;
        self.create_scroll = gpui_kit::ScrollHandle::new();
        // Keeps the keyboard here until the templates are read.
        self.focus_handle.focus(window, cx);
        self.pending_create_focus = Some(SurfaceFocus::KeepInside);
        cx.notify();

        match self
            .parked_create
            .remove(&(self.model.terminal_id, target.clone()))
        {
            Some(parked) => {
                self.model.compose = parked.compose;
                self.create = Some(parked.inputs);
            }
            None => {
                self.model.compose.restart();
                self.create = Some(CreateInputs::new(None, window, cx));
            }
        }
        self.load_templates(&target, cx);
        self.load_create_candidates(&target, cx);
    }

    fn form_shows(&self, target: &GithubTarget) -> bool {
        self.model.mode == IssuesMode::Create && self.model.target.as_ref() == Some(target)
    }

    pub(super) fn retry_templates(&mut self, cx: &mut Context<Self>) {
        if let Some(target) = self.model.target.clone() {
            self.load_templates(&target, cx);
        }
    }

    fn load_templates(&mut self, target: &GithubTarget, cx: &mut Context<Self>) {
        self.model.compose.templates_loading = true;
        cx.notify();
        let target = target.clone();
        let target_bg = target.clone();
        run_core(
            cx,
            move |core| core.issue_templates_for_target(&target_bg),
            move |this, result, cx| {
                let result = result.map(|files| parse_issue_templates(&files));
                if let (Ok(set), Some(cache)) = (&result, GithubProjectCache::try_entity(cx)) {
                    cache.update(cx, |c, _| {
                        c.put_issue_templates_for_target(target.clone(), set.clone());
                    });
                }
                if !this.form_shows(&target) {
                    return;
                }
                let had_chooser = this.model.compose.shows_chooser();
                this.model.compose.templates_loading = false;
                match result {
                    Ok(set) if this.model.compose.templates_error.is_some() => {
                        let (title, body) =
                            this.create.as_ref().map(|f| f.text(cx)).unwrap_or_default();
                        this.model.compose.templates_recovered(set, &title, &body);
                    }
                    Ok(set) => this.model.compose.templates_loaded(set),
                    Err(err) => this.model.compose.templates_failed(err.to_string()),
                }
                if this.model.compose.shows_chooser() != had_chooser {
                    this.pending_create_focus = Some(SurfaceFocus::KeepInside);
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn load_create_candidates(&mut self, target: &GithubTarget, cx: &mut Context<Self>) {
        let target = target.clone();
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
                if !this.form_shows(&target) {
                    return;
                }
                this.model.compose.drop_unknown_labels(&candidates);
                this.model.candidates = Some(Arc::new(candidates));
                cx.notify();
            },
        )
        .detach();
    }

    /// Starts the form from a template, or blank. Asks first when another form was edited.
    pub(super) fn select_template(
        &mut self,
        template: Option<ParsedIssueTemplate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.compose.chosen_template.as_ref() == Some(&template) {
            self.model.compose.keep_template();
            self.focus_create_title(window, cx);
            cx.notify();
            return;
        }
        if !self.create_changed(cx) {
            self.use_template(template, window, cx);
            return;
        }
        let name = template_name(template.as_ref()).to_string();
        let surface = cx.entity();
        confirm_text_loss(
            format!("Switch to “{name}”?"),
            "The title, description and everything else you entered will be replaced.",
            "Replace",
            move |window, cx| {
                surface.update(cx, |this, cx| {
                    this.use_template(template.clone(), window, cx);
                });
            },
            window,
            cx,
        );
    }

    fn use_template(
        &mut self,
        template: Option<ParsedIssueTemplate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.create = Some(CreateInputs::new(template.as_ref(), window, cx));
        let candidates = self.model.candidates.clone();
        self.model.compose.choose(template, candidates.as_deref());
        self.create_scroll = gpui_kit::ScrollHandle::new();
        self.pending_create_focus = Some(SurfaceFocus::Take);
        cx.notify();
    }

    /// How many blocks the form shows before its first question.
    pub(super) fn blocks_before_questions(&self) -> usize {
        usize::from(self.model.compose.templates_error.is_some())
    }

    fn focus_field(&self, field: &IssueField, window: &mut Window, cx: &mut App) {
        let IssueField::Answer(id) = field else {
            self.focus_create_title(window, cx);
            return;
        };
        let form = self.model.compose.chosen_template.as_ref();
        let questions = form.and_then(|t| t.as_ref()?.form.as_deref());
        if let Some(position) = questions
            .into_iter()
            .flatten()
            .position(|question| question_id(question) == Some(id))
        {
            // To the top, so the message about to show under the field is in view too.
            self.create_scroll
                .scroll_to_top_of_item(self.blocks_before_questions() + position);
        }
        if let Some(input) = self.create.as_ref().and_then(|f| f.answers.get(id)) {
            input.focus(window, cx);
        }
    }

    pub(super) fn submit_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.is_creating() || self.model.compose.shows_chooser() {
            return;
        }
        let Some(form) = &self.create else {
            return;
        };
        let (title, body) = form.text(cx);
        let issue = match self.model.compose.new_issue(&title, &body) {
            Ok(issue) => issue,
            Err(missing) => {
                self.focus_field(&missing, window, cx);
                cx.notify();
                return;
            }
        };
        let Some(sent) = self.model.begin_creating() else {
            return;
        };
        self.model.compose.send_error = None;
        cx.notify();
        let target_bg = sent.1.clone();

        run_core(
            cx,
            move |core| {
                core.create_issue_for_target(
                    &target_bg,
                    &issue.title,
                    &issue.body,
                    &issue.assignees,
                    &issue.labels,
                )
            },
            move |this, result, cx| {
                let shows = this.model.end_creating(&sent);
                match result {
                    Ok(summary) => {
                        if let Some(cache) = GithubProjectCache::try_entity(cx) {
                            cache.update(cx, |c, _| c.invalidate_issues_lists_for_target(&sent.1));
                        }
                        // A form set aside while it was being sent is done with.
                        this.parked_create.remove(&sent);
                        let (terminal_id, target) = sent;
                        let same_list = this.model.target.as_ref() == Some(&target);
                        if this.model.created(terminal_id, target, summary.number) {
                            this.create = None;
                            this.open_detail(summary.number, cx);
                            this.pending_surface_focus = Some(SurfaceFocus::KeepInside);
                        }
                        if same_list {
                            this.load_list(cx);
                        }
                    }
                    Err(err) => {
                        let error = Some(err.to_string());
                        if shows {
                            this.model.compose.send_error = error;
                        } else if let Some(parked) = this.parked_create.get_mut(&sent) {
                            parked.compose.send_error = error;
                        }
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }
}

fn question_id(question: &FormElement) -> Option<&String> {
    match question {
        FormElement::Markdown { .. } => None,
        FormElement::Input { id, .. }
        | FormElement::Textarea { id, .. }
        | FormElement::Dropdown { id, .. }
        | FormElement::Checkboxes { id, .. } => Some(id),
    }
}

pub(super) fn template_name(template: Option<&ParsedIssueTemplate>) -> &str {
    template.map_or("Blank issue", |t| t.name.as_str())
}
