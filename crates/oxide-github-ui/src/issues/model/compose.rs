//! A new issue: the repository's templates, what the form holds besides its text inputs and
//! what it takes to send it.

use oxide_core::{
    FormAnswers, IssueTemplateSet, ParsedIssueTemplate, PullRequestCandidates, initial_answers,
    missing_required, render_form_body,
};

/// The new issue form, apart from the text its inputs hold.
#[derive(Default)]
pub(in crate::issues) struct Compose {
    pub(in crate::issues) templates: Option<IssueTemplateSet>,
    /// Why the templates could not be read; the blank form shows meanwhile.
    pub(in crate::issues) templates_error: Option<String>,
    pub(in crate::issues) templates_loading: bool,
    /// `None` until one is chosen; `Some(None)` is the blank form.
    pub(in crate::issues) chosen_template: Option<Option<ParsedIssueTemplate>>,
    /// The chooser shows over a form already started.
    changing_template: bool,
    pub(in crate::issues) labels: Vec<String>,
    pub(in crate::issues) assignees: Vec<String>,
    pub(in crate::issues) answers: FormAnswers,
    /// What the form held before the user touched it.
    start: Start,
    /// The fields found missing at the last attempt to send.
    flagged: Vec<IssueField>,
    /// What GitHub said when the issue could not be created.
    pub(in crate::issues) send_error: Option<String>,
}

#[derive(Default)]
struct Start {
    title: String,
    body: String,
    labels: Vec<String>,
    assignees: Vec<String>,
    answers: FormAnswers,
}

/// A field that must be filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::issues) enum IssueField {
    Title,
    /// The question of a form template, by its id.
    Answer(String),
}

/// What is sent to GitHub.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::issues) struct NewIssue {
    pub(in crate::issues) title: String,
    pub(in crate::issues) body: String,
    pub(in crate::issues) labels: Vec<String>,
    pub(in crate::issues) assignees: Vec<String>,
}

impl Compose {
    /// Empties the form; the templates last read stay until they are read again.
    pub(in crate::issues) fn restart(&mut self) {
        let templates = self.templates.take();
        *self = Self::default();
        if let Some(templates) = templates {
            self.templates_loaded(templates);
        }
    }

    /// Takes what was filled in, to be put back when the form opens again; `None` when no form
    /// was started.
    pub(in crate::issues) fn set_aside(&mut self) -> Option<Self> {
        self.chosen_template.as_ref()?;
        let templates = self.templates.clone();
        let mut aside = std::mem::take(self);
        aside.changing_template = false;
        self.templates = templates;
        Some(aside)
    }

    /// Whether the user picks a template now, rather than filling in the form.
    pub(in crate::issues) fn shows_chooser(&self) -> bool {
        self.chosen_template.is_none() || self.changing_template
    }

    /// Whether there is anything to choose from besides the blank form.
    pub(in crate::issues) fn has_choice(&self) -> bool {
        self.templates
            .as_ref()
            .is_some_and(|set| !set.templates.is_empty() || !set.contact_links.is_empty())
    }

    /// Takes the repository's templates; with nothing to choose from, the blank form shows.
    pub(in crate::issues) fn templates_loaded(&mut self, set: IssueTemplateSet) {
        self.templates_error = None;
        self.templates = Some(set);
        if !self.has_choice() && self.chosen_template.is_none() {
            self.chosen_template = Some(None);
        }
    }

    /// The templates could not be read: the blank form shows, and says so. The ones read before
    /// still do otherwise.
    pub(in crate::issues) fn templates_failed(&mut self, reason: String) {
        if self.templates.is_some() {
            return;
        }
        self.templates_error = Some(reason);
        if self.chosen_template.is_none() {
            self.chosen_template = Some(None);
        }
    }

    /// The templates were read after all: they are offered unless the user already wrote
    /// something in the blank form that stood in for them.
    pub(in crate::issues) fn templates_recovered(
        &mut self,
        set: IssueTemplateSet,
        title: &str,
        body: &str,
    ) {
        let untouched = self.chosen_template == Some(None) && !self.changed(title, body);
        if untouched {
            self.chosen_template = None;
        }
        self.templates_loaded(set);
    }

    /// Chooses a template, or the blank form, with the labels, assignees and answers it starts
    /// with. A label the repository no longer has is left out: what the form shows is created.
    pub(in crate::issues) fn choose(
        &mut self,
        template: Option<ParsedIssueTemplate>,
        candidates: Option<&PullRequestCandidates>,
    ) {
        self.start = match &template {
            Some(t) => Start {
                title: t.title.clone(),
                body: t.body.clone(),
                labels: t.labels.clone(),
                assignees: t.assignees.clone(),
                answers: t.form.as_deref().map(initial_answers).unwrap_or_default(),
            },
            None => Start::default(),
        };
        self.labels = self.start.labels.clone();
        self.assignees = self.start.assignees.clone();
        self.answers = self.start.answers.clone();
        self.chosen_template = Some(template);
        self.changing_template = false;
        self.flagged.clear();
        self.send_error = None;
        if let Some(candidates) = candidates {
            self.drop_unknown_labels(candidates);
        }
    }

    pub(in crate::issues) fn drop_unknown_labels(&mut self, candidates: &PullRequestCandidates) {
        for labels in [&mut self.labels, &mut self.start.labels] {
            labels.retain(|name| candidates.labels.iter().any(|label| &label.name == name));
        }
    }

    /// Shows the templates again; what was typed stays until another one is chosen.
    pub(in crate::issues) fn change_template(&mut self) {
        self.changing_template = true;
    }

    /// Goes back from the templates to the form already started; false when there is none.
    pub(in crate::issues) fn keep_template(&mut self) -> bool {
        let kept = self.changing_template && self.chosen_template.is_some();
        self.changing_template = false;
        kept
    }

    /// Whether the user changed anything since the form or its template was opened.
    pub(in crate::issues) fn changed(&self, title: &str, body: &str) -> bool {
        self.chosen_template.is_some()
            && (title != self.start.title
                || body != self.start.body
                || self.labels != self.start.labels
                || self.assignees != self.start.assignees
                || self.answers != self.start.answers)
    }

    fn form(&self) -> Option<&[oxide_core::FormElement]> {
        self.chosen_template.as_ref()?.as_ref()?.form.as_deref()
    }

    fn missing(&self, title: &str) -> Vec<IssueField> {
        let mut missing = Vec::new();
        if title.trim().is_empty() {
            missing.push(IssueField::Title);
        }
        if let Some(form) = self.form() {
            missing.extend(
                missing_required(form, &self.answers)
                    .into_iter()
                    .map(IssueField::Answer),
            );
        }
        missing
    }

    /// Whether to say that `field` is missing: it was when the user tried to send, and still is.
    pub(in crate::issues) fn is_flagged(&self, field: &IssueField, title: &str) -> bool {
        self.flagged.contains(field) && self.missing(title).contains(field)
    }

    /// The issue the form describes, or the first field to fill in. `body` is the free text,
    /// which a form template replaces with its answers.
    pub(in crate::issues) fn new_issue(
        &mut self,
        title: &str,
        body: &str,
    ) -> Result<NewIssue, IssueField> {
        self.flagged = self.missing(title);
        if let Some(first) = self.flagged.first() {
            return Err(first.clone());
        }
        Ok(NewIssue {
            title: title.trim().to_string(),
            body: match self.form() {
                Some(form) => render_form_body(form, &self.answers),
                None => body.trim().to_string(),
            },
            labels: self.labels.clone(),
            assignees: self.assignees.clone(),
        })
    }
}
