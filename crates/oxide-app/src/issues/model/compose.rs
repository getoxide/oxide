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
    /// `None` while the template chooser shows; `Some(None)` is the blank form.
    pub(in crate::issues) chosen_template: Option<Option<ParsedIssueTemplate>>,
    pub(in crate::issues) labels: Vec<String>,
    pub(in crate::issues) assignees: Vec<String>,
    pub(in crate::issues) answers: FormAnswers,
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
        self.chosen_template = None;
        self.labels.clear();
        self.assignees.clear();
        self.answers.clear();
    }

    /// Takes what was filled in, to be put back when the form opens again.
    pub(in crate::issues) fn set_aside(&mut self) -> Self {
        Self {
            templates: self.templates.clone(),
            chosen_template: self.chosen_template.clone(),
            labels: std::mem::take(&mut self.labels),
            assignees: std::mem::take(&mut self.assignees),
            answers: std::mem::take(&mut self.answers),
        }
    }

    /// Takes the repository's templates; with nothing to choose from, the blank form shows.
    pub(in crate::issues) fn templates_loaded(&mut self, set: IssueTemplateSet) {
        if set.templates.is_empty() && set.contact_links.is_empty() {
            self.chosen_template = Some(None);
        }
        self.templates = Some(set);
    }

    /// The templates could not be read: the blank form shows.
    pub(in crate::issues) fn templates_failed(&mut self) {
        self.templates = Some(IssueTemplateSet {
            blank_issues_enabled: true,
            contact_links: Vec::new(),
            templates: Vec::new(),
        });
        self.chosen_template = Some(None);
    }

    /// Chooses a template, or the blank form, with the labels, assignees and answers it starts
    /// with.
    pub(in crate::issues) fn choose(&mut self, template: Option<ParsedIssueTemplate>) {
        self.answers.clear();
        match &template {
            Some(t) => {
                self.labels = t.labels.clone();
                self.assignees = t.assignees.clone();
                if let Some(form) = &t.form {
                    self.answers = initial_answers(form);
                }
            }
            None => {
                self.labels.clear();
                self.assignees.clear();
            }
        }
        self.chosen_template = Some(template);
    }

    /// Goes back from a form to the templates it was chosen from; false when there are none.
    pub(in crate::issues) fn back_to_chooser(&mut self) -> bool {
        let has_templates = self
            .templates
            .as_ref()
            .is_some_and(|t| !t.templates.is_empty());
        if !has_templates || self.chosen_template.is_none() {
            return false;
        }
        self.chosen_template = None;
        true
    }

    /// The issue the form describes, or what to tell the user. `body` is the free text, which a
    /// form template replaces with its answers; a label the repository no longer has is left out.
    pub(in crate::issues) fn new_issue(
        &self,
        title: &str,
        body: &str,
        candidates: Option<&PullRequestCandidates>,
    ) -> Result<NewIssue, String> {
        let title = title.trim();
        if title.is_empty() {
            return Err("Enter an issue title.".to_string());
        }
        let form = self
            .chosen_template
            .as_ref()
            .and_then(|chosen| chosen.as_ref()?.form.as_ref());
        let body = match form {
            Some(form) => {
                let missing = missing_required(form, &self.answers);
                if !missing.is_empty() {
                    return Err(format!("Fill in required fields: {}", missing.join(", ")));
                }
                render_form_body(form, &self.answers)
            }
            None => body.trim().to_string(),
        };
        let labels = match candidates {
            Some(cand) => self
                .labels
                .iter()
                .filter(|name| cand.labels.iter().any(|l| &l.name == *name))
                .cloned()
                .collect(),
            None => self.labels.clone(),
        };
        Ok(NewIssue {
            title: title.to_string(),
            body,
            labels,
            assignees: self.assignees.clone(),
        })
    }
}
