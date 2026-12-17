//! A new issue: its templates, its form and sending it.

use std::sync::Arc;

use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::{AppContext as _, Context, Window};
use oxide_core::{
    FormAnswer, FormElement, IssueTemplateSet, ParsedIssueTemplate, initial_answers,
    missing_required, parse_issue_templates, render_form_body,
};

use super::{IssuesMode, IssuesSurface, ParkedCreate};
use crate::bridge::run_core;
use crate::shared::github_cache::GithubProjectCache;

impl IssuesSurface {
    /// Sets a half-filled new issue form aside, to be there when it is opened again.
    pub(super) fn park_create(&mut self, cx: &gpui_kit::App) {
        let Some(pid) = self.project_id else {
            return;
        };
        let parked = ParkedCreate {
            title: self.create_title_input.read(cx).value().to_string(),
            body: self.create_body_input.read(cx).value().to_string(),
            templates: self.templates.clone(),
            chosen_template: self.chosen_template.clone(),
            labels: std::mem::take(&mut self.create_labels),
            assignees: std::mem::take(&mut self.create_assignees),
            answers: std::mem::take(&mut self.form_answers),
            inputs: std::mem::take(&mut self.form_inputs),
            textareas: std::mem::take(&mut self.form_textareas),
            subscriptions: std::mem::take(&mut self.form_subscriptions),
        };
        self.parked_create.insert((self.terminal_id, pid), parked);
    }

    pub(super) fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let parked = self.parked_create.remove(&(self.terminal_id, pid));
        self.mode = IssuesMode::Create;
        self.detail_loading = false;
        self.detail_request_id = self.detail_request_id.wrapping_add(1);
        self._detail_fetch_task = None;
        self.error = None;
        self.chosen_template = None;
        self.create_labels.clear();
        self.create_assignees.clear();
        self.create_body_preview = false;
        self.form_answers.clear();
        self.form_inputs.clear();
        self.form_textareas.clear();
        self.form_subscriptions.clear();
        self.create_title_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.create_body_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.pending_create_focus = true;
        cx.notify();

        if let Some(parked) = parked {
            self.create_title_input
                .update(cx, |s, cx| s.set_value(parked.title, window, cx));
            self.create_body_input
                .update(cx, |s, cx| s.set_value(parked.body, window, cx));
            self.templates = parked.templates;
            self.chosen_template = parked.chosen_template;
            self.create_labels = parked.labels;
            self.create_assignees = parked.assignees;
            self.form_answers = parked.answers;
            self.form_inputs = parked.inputs;
            self.form_textareas = parked.textareas;
            self.form_subscriptions = parked.subscriptions;
            // Templates still loading when the form was set aside are fetched again.
            if self.templates.is_some() {
                return;
            }
        }

        run_core(
            cx,
            move |core| {
                let files = core.issue_templates(pid)?;
                let candidates = core.pull_request_candidates(pid).ok();
                Ok::<_, oxide_core::Error>((files, candidates))
            },
            move |this, result, cx| {
                if this.project_id != Some(pid) || this.mode != IssuesMode::Create {
                    return;
                }
                match result {
                    Ok((files, candidates)) => {
                        let set = parse_issue_templates(&files);
                        let has_choices =
                            !set.templates.is_empty() || !set.contact_links.is_empty();
                        if !has_choices {
                            this.chosen_template = Some(None);
                        }
                        if let Some(cache) = GithubProjectCache::try_entity(cx) {
                            cache.update(cx, |c, _| {
                                c.put_issue_templates(pid, set.clone());
                                if let Some(ref cands) = candidates {
                                    c.put_candidates(pid, cands.clone());
                                }
                            });
                        }
                        this.templates = Some(set);
                        if let Some(cands) = candidates {
                            this.candidates = Some(Arc::new(cands));
                        }
                        this.pending_create_focus = true;
                    }
                    Err(_) => {
                        this.templates = Some(IssueTemplateSet {
                            blank_issues_enabled: true,
                            contact_links: Vec::new(),
                            templates: Vec::new(),
                        });
                        this.chosen_template = Some(None);
                        this.pending_create_focus = true;
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }

    pub(super) fn select_template(
        &mut self,
        tpl: Option<ParsedIssueTemplate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.form_answers.clear();
        self.form_inputs.clear();
        self.form_textareas.clear();
        self.form_subscriptions.clear();
        self.create_body_preview = false;

        if let Some(ref t) = tpl {
            let title = t.title.clone();
            let body = t.body.clone();
            self.create_title_input
                .update(cx, |s, cx| s.set_value(title, window, cx));
            self.create_body_input
                .update(cx, |s, cx| s.set_value(body, window, cx));
            self.create_labels = t.labels.clone();
            self.create_assignees = t.assignees.clone();
            if let Some(form) = &t.form {
                self.form_answers = initial_answers(form);
                for el in form {
                    match el {
                        FormElement::Input {
                            id,
                            placeholder,
                            value,
                            ..
                        } => {
                            let ph = placeholder.clone();
                            let val = value.clone();
                            let fid = id.clone();
                            let input = cx.new(|cx| {
                                let mut s = InputState::new(window, cx).placeholder(ph);
                                if !val.is_empty() {
                                    s.set_value(val, window, cx);
                                }
                                s
                            });
                            let sub = cx.subscribe(&input, move |this, st, ev: &InputEvent, cx| {
                                if matches!(ev, InputEvent::Change) {
                                    let v = st.read(cx).value().to_string();
                                    this.form_answers.insert(fid.clone(), FormAnswer::Text(v));
                                    cx.notify();
                                }
                            });
                            self.form_subscriptions.push(sub);
                            self.form_inputs.insert(id.clone(), input);
                        }
                        FormElement::Textarea {
                            id,
                            placeholder,
                            value,
                            ..
                        } => {
                            let ph = placeholder.clone();
                            let val = value.clone();
                            let fid = id.clone();
                            let ta = cx.new(|cx| {
                                let mut s = TextareaState::new(window, cx)
                                    .auto_grow(4, 12)
                                    .placeholder(ph);
                                if !val.is_empty() {
                                    s.set_value(val, window, cx);
                                }
                                s
                            });
                            let sub = cx.subscribe(&ta, move |this, st, ev: &InputEvent, cx| {
                                if matches!(ev, InputEvent::Change) {
                                    let v = st.read(cx).value().to_string();
                                    this.form_answers.insert(fid.clone(), FormAnswer::Text(v));
                                    cx.notify();
                                }
                            });
                            self.form_subscriptions.push(sub);
                            self.form_textareas.insert(id.clone(), ta);
                        }
                        _ => {}
                    }
                }
            }
        } else {
            self.create_title_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.create_body_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.create_labels.clear();
            self.create_assignees.clear();
        }
        self.chosen_template = Some(tpl);
        self.pending_create_focus = false;
        self.create_title_input
            .update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub(super) fn submit_create(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let title = self.create_title_input.read(cx).value().trim().to_string();
        if title.is_empty() {
            self.error = Some("Enter an issue title.".to_string());
            cx.notify();
            return;
        }
        let body = if let Some(Some(tpl)) = &self.chosen_template
            && let Some(form) = &tpl.form
        {
            let missing = missing_required(form, &self.form_answers);
            if !missing.is_empty() {
                self.error = Some(format!("Fill in required fields: {}", missing.join(", ")));
                cx.notify();
                return;
            }
            render_form_body(form, &self.form_answers)
        } else {
            self.create_body_input.read(cx).value().trim().to_string()
        };

        let labels: Vec<String> = if let Some(cand) = &self.candidates {
            self.create_labels
                .iter()
                .filter(|name| cand.labels.iter().any(|l| &l.name == *name))
                .cloned()
                .collect()
        } else {
            self.create_labels.clone()
        };
        let assignees = self.create_assignees.clone();
        self.submitting = true;
        self.error = None;
        cx.notify();
        let terminal_id = self.terminal_id;

        run_core(
            cx,
            move |core| core.create_issue(pid, &title, &body, &assignees, &labels),
            move |this, result, cx| {
                this.submitting = false;
                match result {
                    Ok(summary) => {
                        if let Some(cache) = GithubProjectCache::try_entity(cx) {
                            cache.update(cx, |c, _| c.invalidate_issues_lists(pid));
                        }
                        // A form set aside while it was being sent is done with.
                        this.parked_create.remove(&(terminal_id, pid));
                        if this.terminal_id != terminal_id || this.project_id != Some(pid) {
                            this.open_issues
                                .insert((terminal_id, pid), vec![summary.number]);
                        } else if this.mode == IssuesMode::Create {
                            this.issue_stack.clear();
                            this.open_detail(summary.number, cx);
                            this.pending_surface_focus = true;
                            this.load_list(cx);
                        }
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                        cx.notify();
                    }
                }
            },
        )
        .detach();
    }
}
