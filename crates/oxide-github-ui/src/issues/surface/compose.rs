//! A new issue: its templates, its form and sending it.

use std::sync::Arc;

use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::{AppContext as _, Context, Window};
use oxide_core::{FormAnswer, FormElement, ParsedIssueTemplate, parse_issue_templates};

use super::{IssuesSurface, ParkedCreate};
use crate::github_cache::GithubProjectCache;
use crate::issues::model::IssuesMode;
use oxide_ui::bridge::run_core;

impl IssuesSurface {
    /// Sets a half-filled new issue form aside, to be there when it is opened again.
    pub(super) fn park_create(&mut self, cx: &gpui_kit::App) {
        let Some(target) = self.model.target.clone() else {
            return;
        };
        let parked = ParkedCreate {
            title: self.create_title_input.read(cx).value().to_string(),
            body: self.create_body_input.read(cx).value().to_string(),
            compose: self.model.compose.set_aside(),
            inputs: std::mem::take(&mut self.form_inputs),
            textareas: std::mem::take(&mut self.form_textareas),
            subscriptions: std::mem::take(&mut self.form_subscriptions),
        };
        self.parked_create
            .insert((self.model.terminal_id, target), parked);
    }

    pub(super) fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.model.target.clone() else {
            return;
        };
        let parked = self
            .parked_create
            .remove(&(self.model.terminal_id, target.clone()));
        self.model.mode = IssuesMode::Create;
        self.model.open.loading = false;
        self.model.open.next_request();
        self._detail_fetch_task = None;
        self.model.error = None;
        self.model.compose.restart();
        self.create_body_preview = false;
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
            self.model.compose = parked.compose;
            self.form_inputs = parked.inputs;
            self.form_textareas = parked.textareas;
            self.form_subscriptions = parked.subscriptions;
            // Templates still loading when the form was set aside are fetched again.
            if self.model.compose.templates.is_some() {
                return;
            }
        }

        let target_bg = target.clone();
        run_core(
            cx,
            move |core| {
                let files = core.issue_templates_for_target(&target_bg)?;
                let candidates = core.pull_request_candidates_for_target(&target_bg).ok();
                Ok::<_, oxide_core::Error>((files, candidates))
            },
            move |this, result, cx| {
                if this.model.target.as_ref() != Some(&target)
                    || this.model.mode != IssuesMode::Create
                {
                    return;
                }
                match result {
                    Ok((files, candidates)) => {
                        let set = parse_issue_templates(&files);
                        if let Some(cache) = GithubProjectCache::try_entity(cx) {
                            cache.update(cx, |c, _| {
                                c.put_issue_templates_for_target(target.clone(), set.clone());
                                if let Some(ref cands) = candidates {
                                    c.put_candidates_for_target(target.clone(), cands.clone());
                                }
                            });
                        }
                        this.model.compose.templates_loaded(set);
                        if let Some(cands) = candidates {
                            this.model.candidates = Some(Arc::new(cands));
                        }
                        this.pending_create_focus = true;
                    }
                    Err(_) => {
                        this.model.compose.templates_failed();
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
            if let Some(form) = &t.form {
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
                                    this.model
                                        .compose
                                        .answers
                                        .insert(fid.clone(), FormAnswer::Text(v));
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
                                    this.model
                                        .compose
                                        .answers
                                        .insert(fid.clone(), FormAnswer::Text(v));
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
        }
        self.model.compose.choose(tpl);
        self.pending_create_focus = false;
        self.create_title_input
            .update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub(super) fn submit_create(&mut self, cx: &mut Context<Self>) {
        if self.model.submitting {
            return;
        }
        let Some(target) = self.model.target.clone() else {
            return;
        };
        let issue = match self.model.compose.new_issue(
            &self.create_title_input.read(cx).value(),
            &self.create_body_input.read(cx).value(),
            self.model.candidates.as_deref(),
        ) {
            Ok(issue) => issue,
            Err(message) => {
                self.model.error = Some(message);
                cx.notify();
                return;
            }
        };
        self.model.submitting = true;
        self.model.error = None;
        cx.notify();
        let terminal_id = self.model.terminal_id;
        let target_bg = target.clone();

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
                this.model.submitting = false;
                match result {
                    Ok(summary) => {
                        if let Some(cache) = GithubProjectCache::try_entity(cx) {
                            cache.update(cx, |c, _| c.invalidate_issues_lists_for_target(&target));
                        }
                        // A form set aside while it was being sent is done with.
                        this.parked_create.remove(&(terminal_id, target.clone()));
                        if this.model.created(terminal_id, target, summary.number) {
                            this.open_detail(summary.number, cx);
                            this.pending_surface_focus = true;
                            this.load_list(cx);
                        }
                    }
                    Err(err) => {
                        this.model.error = Some(err.to_string());
                        cx.notify();
                    }
                }
            },
        )
        .detach();
    }
}
