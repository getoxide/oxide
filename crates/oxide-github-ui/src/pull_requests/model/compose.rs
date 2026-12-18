//! The new pull request form: parking it, filling it from a draft and sending it.

use super::*;

/// A new pull request form the user was moved away from before sending it.
#[derive(Clone)]
pub(in crate::pull_requests) struct ParkedCreate {
    pub(in crate::pull_requests) title: String,
    pub(in crate::pull_requests) body: String,
    pub(in crate::pull_requests) head: String,
    pub(in crate::pull_requests) base: String,
    pub(in crate::pull_requests) draft: bool,
}

/// The new pull request form being opened.
pub(in crate::pull_requests) struct NewCreate {
    pub(in crate::pull_requests) target: GithubTarget,
    /// What was typed in it before, to bring back.
    pub(in crate::pull_requests) parked: Option<ParkedCreate>,
}

/// What the form's inputs and branch pickers show once its draft loaded.
pub(in crate::pull_requests) struct CreateFields {
    pub(in crate::pull_requests) title: String,
    pub(in crate::pull_requests) body: String,
    pub(in crate::pull_requests) heads: Vec<String>,
    pub(in crate::pull_requests) head_index: Option<usize>,
    pub(in crate::pull_requests) base_index: Option<usize>,
}

impl PullRequestsModel {
    /// Sets a half-filled new pull request form aside, to be there when it is opened again.
    pub(in crate::pull_requests) fn park_create(&mut self, parked: ParkedCreate) {
        if let Some(target) = self.target.clone() {
            self.parked_create
                .insert((self.terminal_id, target), parked);
        }
    }

    /// Switches to the new pull request form; `None` outside a Project.
    pub(in crate::pull_requests) fn begin_create(&mut self) -> Option<NewCreate> {
        let target = self.target.clone()?;
        self.mode = PrMode::Create;
        self.stop_detail_fetch();
        self.list_refresh_pulse_gen = 0;
        self.error = None;
        self.draft = None;
        let parked = self
            .parked_create
            .remove(&(self.terminal_id, target.clone()));
        self.create_draft_flag = parked.as_ref().is_some_and(|p| p.draft);
        Some(NewCreate { target, parked })
    }

    /// Fills the form from GitHub's draft, keeping what was typed or picked before.
    pub(in crate::pull_requests) fn load_draft(
        &mut self,
        draft: PullRequestDraft,
        bases: Vec<String>,
        parked: Option<&ParkedCreate>,
    ) -> CreateFields {
        self.create_head = draft.head.clone();
        self.create_base = parked
            .map(|p| p.base.clone())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| draft.base.clone());
        self.commits_beyond = draft.commits_beyond;
        // A form set aside before its draft loaded has nothing to restore.
        let (title, body) = match parked {
            Some(p) if !p.title.is_empty() || !p.body.is_empty() => {
                (p.title.clone(), p.body.clone())
            }
            _ => (draft.title.clone(), draft.body.clone()),
        };
        self.base_branches = if bases.is_empty() {
            vec![draft.base.clone()]
        } else {
            bases
        };
        let heads = draft.heads.clone();
        let head_index = heads.iter().position(|h| h == &draft.head);
        let base_index = self
            .base_branches
            .iter()
            .position(|b| b == &self.create_base);
        self.draft = Some(draft);
        CreateFields {
            title,
            body,
            heads,
            head_index,
            base_index,
        }
    }

    /// What to send to open the pull request; `None`, saying why, without a title.
    pub(in crate::pull_requests) fn submit_create(
        &mut self,
        title: &str,
        body: &str,
    ) -> Option<PullRequestInput> {
        let title = title.trim();
        if title.is_empty() {
            self.error = Some("Enter a pull request title.".to_string());
            return None;
        }
        self.begin_action();
        Some(PullRequestInput {
            title: title.to_string(),
            body: body.to_string(),
            base: self.create_base.clone(),
            head: self.create_head.clone(),
            draft: self.create_draft_flag,
        })
    }

    /// Takes in a pull request just opened from `terminal_id`'s form in project `pid`. Returns
    /// whether to open it now: not when the dock has moved on, and another Terminal or Project
    /// keeps it for later.
    pub(in crate::pull_requests) fn settle_created(
        &mut self,
        terminal_id: Option<u32>,
        target: GithubTarget,
        number: u32,
    ) -> bool {
        // A form set aside while it was being sent is done with.
        self.parked_create.remove(&(terminal_id, target.clone()));
        if self.terminal_id != terminal_id || self.target.as_ref() != Some(&target) {
            self.open_pr.insert((terminal_id, target), number);
            return false;
        }
        self.mode == PrMode::Create
    }
}
