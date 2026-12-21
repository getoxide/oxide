//! The new pull request form: its branches, what it is ready for, and sending it.

use oxide_core::{PullRequestReadiness, UnsetPullRequestSetting};

use super::*;

/// The Terminal and repository a form was filled in for.
pub(in crate::pull_requests) type FormKey = (Option<u32>, GithubTarget);

/// The new pull request form, apart from the text its inputs hold.
#[derive(Default)]
pub(in crate::pull_requests) struct CreateForm {
    /// The branches and suggested text of the head; `None` until they were read once.
    pub(in crate::pull_requests) draft: Option<PullRequestDraft>,
    pub(in crate::pull_requests) bases: Vec<String>,
    pub(in crate::pull_requests) head: String,
    pub(in crate::pull_requests) base: String,
    pub(in crate::pull_requests) as_draft: bool,
    /// What the two branches allow; `None` while it is being looked up.
    pub(in crate::pull_requests) readiness: Option<PullRequestReadiness>,
    pub(in crate::pull_requests) reviewers: Vec<String>,
    pub(in crate::pull_requests) assignees: Vec<String>,
    pub(in crate::pull_requests) labels: Vec<String>,
    /// Why the branches could not be read.
    pub(in crate::pull_requests) load_error: Option<String>,
    /// What GitHub said when the pull request could not be created.
    pub(in crate::pull_requests) send_error: Option<String>,
    /// The title and description last suggested, which the user may have edited since.
    suggested: (String, String),
    /// The branches the form opened with.
    started_with: Option<(String, String)>,
    title_flagged: bool,
    /// The branches and text of another head are on their way.
    loading: bool,
    request: u64,
}

/// Why the pull request cannot be created now.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::pull_requests) enum Blocked {
    Failed(String),
    Loading,
    NoHead,
    SameBranch,
    MainBranch,
    Checking,
    AlreadyOpen(PullRequest),
    NoCommits,
}

/// Why a form was not sent.
#[derive(Debug, PartialEq)]
pub(in crate::pull_requests) enum NotSent {
    /// It cannot be created, or is already being sent.
    Blocked,
    MissingTitle,
}

/// What GitHub and Git say about the branches of a form.
pub(in crate::pull_requests) struct LoadedBranches {
    pub(in crate::pull_requests) draft: PullRequestDraft,
    pub(in crate::pull_requests) bases: Vec<String>,
    pub(in crate::pull_requests) base: String,
    pub(in crate::pull_requests) readiness: PullRequestReadiness,
}

/// The suggested text to put in the inputs; `None` keeps what the user wrote.
#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::pull_requests) struct Suggestion {
    pub(in crate::pull_requests) title: Option<String>,
    pub(in crate::pull_requests) body: Option<String>,
}

impl CreateForm {
    /// The first reason the pull request cannot be created. The button and its shortcut both
    /// follow it.
    pub(in crate::pull_requests) fn blocked(&self) -> Option<Blocked> {
        if let Some(reason) = &self.load_error {
            return Some(Blocked::Failed(reason.clone()));
        }
        let Some(draft) = self.draft.as_ref().filter(|_| !self.loading) else {
            return Some(Blocked::Loading);
        };
        if self.head.is_empty() || self.base.is_empty() {
            return Some(Blocked::NoHead);
        }
        if self.head == self.base {
            return Some(Blocked::SameBranch);
        }
        if draft.protected {
            return Some(Blocked::MainBranch);
        }
        let Some(readiness) = &self.readiness else {
            return Some(Blocked::Checking);
        };
        if let Some(open) = &readiness.open_pull_request {
            return Some(Blocked::AlreadyOpen(open.clone()));
        }
        (readiness.commits_beyond == Some(0)).then_some(Blocked::NoCommits)
    }

    /// Whether the user changed anything the form did not fill in by itself.
    pub(in crate::pull_requests) fn changed(&self, title: &str, body: &str) -> bool {
        let branches_moved = self
            .started_with
            .as_ref()
            .is_some_and(|(head, base)| *head != self.head || *base != self.base);
        title != self.suggested.0
            || body != self.suggested.1
            || branches_moved
            || self.as_draft
            || !self.reviewers.is_empty()
            || !self.assignees.is_empty()
            || !self.labels.is_empty()
    }

    /// Whether to say that the title is missing: it was when the user tried to send, and still is.
    pub(in crate::pull_requests) fn title_missing(&self, title: &str) -> bool {
        self.title_flagged && title.trim().is_empty()
    }
}

impl PullRequestsModel {
    /// The Terminal and repository of this dock's form.
    pub(in crate::pull_requests) fn form_key(&self) -> Option<FormKey> {
        Some((self.terminal_id, self.target.clone()?))
    }

    /// Shows the new pull request form, with what was filled in before; false outside a Project.
    pub(in crate::pull_requests) fn begin_create(&mut self, parked: Option<CreateForm>) -> bool {
        if self.target.is_none() {
            return false;
        }
        self.mode = PrMode::Create;
        self.stop_detail_fetch();
        self.list_refresh_pulse_gen = 0;
        self.error = None;
        self.create = Some(parked.unwrap_or_default());
        true
    }

    /// Starts reading the branches again. The answer to an earlier request is no longer wanted.
    /// Returns the request and the head to read; `None` lets Git say which one is checked out.
    pub(in crate::pull_requests) fn begin_branches(&mut self) -> Option<(u64, Option<String>)> {
        self.create_requests = self.create_requests.wrapping_add(1);
        let request = self.create_requests;
        let form = self.create.as_mut()?;
        form.request = request;
        form.loading = true;
        form.load_error = None;
        form.readiness = None;
        let head = Some(form.head.clone()).filter(|head| !head.is_empty());
        Some((request, head))
    }

    /// Chooses another head; its commits and suggested text are read next.
    pub(in crate::pull_requests) fn choose_head(&mut self, head: String) {
        if let Some(form) = &mut self.create {
            form.head = head;
            form.send_error = None;
        }
    }

    /// Chooses another base. Returns the request that looks up what it allows, or `None` when
    /// the branches have to be read again first.
    pub(in crate::pull_requests) fn choose_base(&mut self, base: String) -> Option<u64> {
        let form = self.create.as_mut()?;
        form.base = base;
        form.send_error = None;
        self.begin_readiness()
    }

    /// Starts looking up again what the two branches allow.
    pub(in crate::pull_requests) fn begin_readiness(&mut self) -> Option<u64> {
        let form = self.create.as_mut()?;
        if form.loading || form.load_error.is_some() || form.draft.is_none() {
            return None;
        }
        self.create_requests = self.create_requests.wrapping_add(1);
        form.request = self.create_requests;
        form.readiness = None;
        Some(form.request)
    }

    fn requested(&mut self, request: u64) -> Option<&mut CreateForm> {
        self.create.as_mut().filter(|form| form.request == request)
    }

    /// Takes in the branches read by `request`. Returns the text to suggest: a title or
    /// description is replaced only while it is still the one suggested before. `None` when
    /// the answer is no longer wanted.
    pub(in crate::pull_requests) fn branches_loaded(
        &mut self,
        request: u64,
        loaded: LoadedBranches,
        title: &str,
        body: &str,
    ) -> Option<Suggestion> {
        let form = self.requested(request)?;
        form.loading = false;
        form.head = loaded.draft.head.clone();
        form.base = loaded.base;
        form.bases = loaded.bases;
        form.readiness = Some(loaded.readiness);
        form.started_with
            .get_or_insert_with(|| (form.head.clone(), form.base.clone()));
        let suggested = (loaded.draft.title.clone(), loaded.draft.body.clone());
        let suggestion = Suggestion {
            title: (title == form.suggested.0 && title != suggested.0).then(|| suggested.0.clone()),
            body: (body == form.suggested.1 && body != suggested.1).then(|| suggested.1.clone()),
        };
        form.suggested = suggested;
        form.draft = Some(loaded.draft);
        Some(suggestion)
    }

    /// The branches could not be read. False when the answer is no longer wanted.
    pub(in crate::pull_requests) fn branches_failed(
        &mut self,
        request: u64,
        reason: String,
    ) -> bool {
        let Some(form) = self.requested(request) else {
            return false;
        };
        form.loading = false;
        form.load_error = Some(reason);
        true
    }

    /// Takes in what the two branches allow. False when the answer is no longer wanted.
    pub(in crate::pull_requests) fn readiness_loaded(
        &mut self,
        request: u64,
        readiness: PullRequestReadiness,
    ) -> bool {
        let Some(form) = self.requested(request) else {
            return false;
        };
        form.readiness = Some(readiness);
        true
    }

    /// Whether the form of this dock is being sent; it can't be sent again, left or discarded.
    pub(in crate::pull_requests) fn is_creating(&self) -> bool {
        self.form_key()
            .is_some_and(|form| self.creating.contains(&form))
    }

    /// Starts sending the form, or says why it can't be.
    pub(in crate::pull_requests) fn submit_create(
        &mut self,
        title: &str,
        body: &str,
    ) -> Result<(FormKey, PullRequestInput), NotSent> {
        if self.is_creating() {
            return Err(NotSent::Blocked);
        }
        let key = self.form_key().ok_or(NotSent::Blocked)?;
        let form = self.create.as_mut().ok_or(NotSent::Blocked)?;
        if form.blocked().is_some() {
            return Err(NotSent::Blocked);
        }
        let title = title.trim();
        if title.is_empty() {
            form.title_flagged = true;
            return Err(NotSent::MissingTitle);
        }
        form.send_error = None;
        let input = PullRequestInput {
            title: title.to_string(),
            body: body.to_string(),
            base: form.base.clone(),
            head: form.head.clone(),
            draft: form.as_draft,
            reviewers: form.reviewers.clone(),
            assignees: form.assignees.clone(),
            labels: form.labels.clone(),
        };
        self.creating.insert(key.clone());
        Ok((key, input))
    }

    /// The form's request ended. Whether that form still shows.
    pub(in crate::pull_requests) fn end_creating(&mut self, form: &FormKey) -> bool {
        self.creating.remove(form);
        self.mode == PrMode::Create && self.form_key().as_ref() == Some(form)
    }

    /// Takes in a pull request just opened from the form of `form`, with what GitHub did not
    /// set on it. Returns whether to open it now: not when the dock has moved on, and another
    /// Terminal or Project keeps it for later.
    pub(in crate::pull_requests) fn settle_created(
        &mut self,
        form: FormKey,
        number: u32,
        not_set: &[UnsetPullRequestSetting],
    ) -> bool {
        if !not_set.is_empty() {
            self.create_notices
                .insert((form.0, form.1.clone(), number), describe_not_set(not_set));
        }
        if self.form_key().as_ref() != Some(&form) {
            self.open_pr.insert(form, number);
            return false;
        }
        if self.mode != PrMode::Create {
            return false;
        }
        self.mode = PrMode::List;
        self.create = None;
        true
    }
}
