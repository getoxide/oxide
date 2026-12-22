//! The Issues Surface's model: the state of the list, the open issue and the new issue form, and
//! the rules that change it, with no window. The view owns it; input, focus, scrolling, popovers,
//! background work and drawing stay in the view (ADR-0036).

pub(super) mod compose;
pub(super) mod detail;
pub(super) mod list;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::GithubContext;
use oxide_core::{GithubTarget, PullRequestCandidates};

use self::compose::Compose;
use self::detail::OpenIssue;
use self::list::IssueList;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum IssuesMode {
    #[default]
    List,
    Detail(u32),
    Create,
}

/// The text typed on one issue and not sent yet.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct UnsentText {
    pub(super) comment: String,
    /// The comment being edited and its new text.
    pub(super) editing: Option<(String, String)>,
}

/// An issue's title and body edits that were not saved.
pub(super) struct UnsavedEdits {
    pub(super) title: Option<String>,
    pub(super) body: Option<String>,
}

/// Where moving back from an issue leads.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Back {
    Issue(u32),
    List,
}

/// What a change of Terminal or Project asks of the view.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ContextSwitch {
    Unchanged,
    /// Same repository: the list stays, only what is open changes.
    SameProject {
        reopen: Option<u32>,
    },
    /// Everything read for the previous Project is gone.
    OtherProject {
        reopen: Option<u32>,
    },
}

/// A request for an issue's detail.
pub(super) struct DetailRequest {
    pub(super) id: u64,
    /// Another issue than the one shown until now.
    pub(super) switched: bool,
}

#[derive(Default)]
pub(super) struct IssuesModel {
    /// The Terminal whose dock the surface shows.
    pub(super) terminal_id: Option<u32>,
    pub(super) target: Option<GithubTarget>,
    pub(super) remote_unlinked: bool,
    pub(super) mode: IssuesMode,
    /// The issues opened one from another, the shown one last.
    pub(super) issue_stack: Vec<u32>,
    /// The issues each Terminal has open, per repository target, the shown one last.
    open_issues: HashMap<(Option<u32>, GithubTarget), Vec<u32>>,
    /// The issue the comment inputs hold text for, and the text set aside for others.
    inputs_for: Option<(GithubTarget, u32)>,
    unsent: HashMap<(GithubTarget, u32), UnsentText>,
    /// Per Terminal, target and issue.
    unsaved_edits: HashMap<(Option<u32>, GithubTarget, u32), UnsavedEdits>,
    pub(super) error: Option<String>,
    pub(super) submitting: bool,
    pub(super) assigning_self: bool,
    /// The forms being sent, by the Terminal and repository they were filled in for.
    creating: HashSet<(Option<u32>, GithubTarget)>,
    /// The repository's users and labels.
    pub(super) candidates: Option<Arc<PullRequestCandidates>>,
    pub(super) list: IssueList,
    pub(super) open: OpenIssue,
    pub(super) compose: Compose,
}

impl IssuesModel {
    /// Shows the dock of `terminal_id` in `project_id`, remembering what was open in the one
    /// left. The view parks what was typed first.
    #[cfg(test)]
    pub(super) fn switch_context(
        &mut self,
        terminal_id: Option<u32>,
        project_id: Option<u32>,
    ) -> ContextSwitch {
        let context = match project_id {
            Some(pid) => GithubContext::Project(pid),
            None => GithubContext::None,
        };
        self.switch_github_context(terminal_id, &context)
    }

    pub(super) fn switch_github_context(
        &mut self,
        terminal_id: Option<u32>,
        context: &GithubContext,
    ) -> ContextSwitch {
        let next_target = context.target();
        let next_unlinked = context.is_remote_unlinked();
        if self.terminal_id == terminal_id
            && self.target == next_target
            && self.remote_unlinked == next_unlinked
        {
            return ContextSwitch::Unchanged;
        }
        if let Some(previous) = self.target.clone() {
            let key = (self.terminal_id, previous);
            match self.mode {
                IssuesMode::Detail(number) => {
                    let mut stack = std::mem::take(&mut self.issue_stack);
                    if stack.last().copied() != Some(number) {
                        stack.push(number);
                    }
                    self.open_issues.insert(key, stack);
                }
                IssuesMode::List | IssuesMode::Create => {
                    self.open_issues.remove(&key);
                }
            }
        }
        self.terminal_id = terminal_id;
        self.remote_unlinked = next_unlinked;
        let saved = next_target
            .as_ref()
            .and_then(|t| self.open_issues.get(&(terminal_id, t.clone())).cloned())
            .unwrap_or_default();
        let reopen = saved.last().copied();
        if self.target == next_target {
            self.issue_stack = saved;
            return ContextSwitch::SameProject { reopen };
        }
        self.target = next_target;
        self.mode = IssuesMode::List;
        self.issue_stack = saved;
        self.list.reset();
        self.open.close();
        self.open.scroll_generation = self.open.scroll_generation.wrapping_add(1);
        self.candidates = None;
        self.compose = Compose::default();
        self.error = None;
        ContextSwitch::OtherProject { reopen }
    }

    /// Forgets what the dock had open. False when the list already shows.
    pub(super) fn reset_to_list(&mut self) -> bool {
        if let Some(target) = self.target.clone() {
            self.open_issues.remove(&(self.terminal_id, target));
        }
        if self.mode == IssuesMode::List {
            return false;
        }
        self.mode = IssuesMode::List;
        self.issue_stack.clear();
        self.open.close();
        self.open.editing_title = false;
        self.open.editing_body = false;
        self.open.editing_comment = None;
        true
    }

    /// Shows the list where an issue or the form showed. False when it already shows.
    pub(super) fn leave_to_list(&mut self) -> bool {
        if self.mode == IssuesMode::List {
            return false;
        }
        self.mode = IssuesMode::List;
        self.open.close();
        self.open.editing_title = false;
        self.open.editing_body = false;
        self.error = None;
        true
    }

    /// Puts an issue on top of the opened ones.
    pub(super) fn open(&mut self, number: u32) {
        if self.issue_stack.last().copied() != Some(number) {
            self.issue_stack.push(number);
        }
    }

    /// Moves back to the issue opened before, or to the list with the one left highlighted.
    pub(super) fn back(&mut self) -> Back {
        let popped = self.issue_stack.pop();
        self.open.editing_title = false;
        self.open.editing_body = false;
        self.open.editing_comment = None;
        if let Some(&previous) = self.issue_stack.last() {
            return Back::Issue(previous);
        }
        self.mode = IssuesMode::List;
        if let Some(number) = popped {
            self.list.highlighted_number = Some(number);
            self.list.sync_highlight();
        }
        self.open.close();
        Back::List
    }

    /// Shows an issue and starts a request for its detail.
    pub(super) fn begin_detail(&mut self, number: u32) -> DetailRequest {
        let switched = self.mode != IssuesMode::Detail(number);
        self.mode = IssuesMode::Detail(number);
        if switched {
            self.open.show_another();
        }
        self.open.editing_title = false;
        self.open.editing_body = false;
        // On a switch the comment edit in progress stays for `swap_unsent` to set aside.
        if !switched {
            self.open.editing_comment = None;
        }
        self.error = None;
        DetailRequest {
            id: self.open.next_request(),
            switched,
        }
    }

    /// Whether the dock still shows this issue.
    pub(super) fn shows(&self, target: &GithubTarget, number: u32) -> bool {
        self.target.as_ref() == Some(target) && self.mode == IssuesMode::Detail(number)
    }

    /// Keeps a title or body edit in progress on the open issue.
    pub(super) fn park_edits(&mut self, title: String, body: String) {
        let (Some(target), IssuesMode::Detail(number)) = (self.target.clone(), self.mode) else {
            return;
        };
        if !self.open.editing_title && !self.open.editing_body {
            return;
        }
        let edits = UnsavedEdits {
            title: self.open.editing_title.then_some(title),
            body: self.open.editing_body.then_some(body),
        };
        self.unsaved_edits
            .insert((self.terminal_id, target, number), edits);
    }

    /// Takes back the edits kept for the open issue, for the view to put in its inputs.
    pub(super) fn restore_edits(&mut self) -> Option<UnsavedEdits> {
        let (Some(target), IssuesMode::Detail(number)) = (self.target.clone(), self.mode) else {
            return None;
        };
        let edits = self
            .unsaved_edits
            .remove(&(self.terminal_id, target, number))?;
        self.open.editing_title |= edits.title.is_some();
        self.open.editing_body |= edits.body.is_some();
        Some(edits)
    }

    /// When the comment inputs hold another issue's text, sets it aside and returns what was
    /// typed on the open one. `typed` reads the comment input and the comment edit input.
    pub(super) fn swap_unsent(
        &mut self,
        typed: impl FnOnce() -> (String, String),
    ) -> Option<UnsentText> {
        let (Some(target), IssuesMode::Detail(number)) = (self.target.clone(), self.mode) else {
            return None;
        };
        let key = (target, number);
        if self.inputs_for.as_ref() == Some(&key) {
            return None;
        }
        if let Some(previous) = self.inputs_for.replace(key.clone()) {
            let (comment, edited) = typed();
            let text = UnsentText {
                comment,
                editing: self.open.editing_comment.take().map(|id| (id, edited)),
            };
            self.unsent.insert(previous, text);
        }
        let text = self.unsent.remove(&key).unwrap_or_default();
        if let Some((id, _)) = &text.editing {
            self.open.editing_comment = Some(id.clone());
        }
        Some(text)
    }

    /// Whether the form of this dock is being sent; it can't be sent again, left or discarded.
    pub(super) fn is_creating(&self) -> bool {
        self.target
            .as_ref()
            .is_some_and(|target| self.creating.contains(&(self.terminal_id, target.clone())))
    }

    /// Starts sending the form of this dock. `None` when it already is.
    pub(super) fn begin_creating(&mut self) -> Option<(Option<u32>, GithubTarget)> {
        let form = (self.terminal_id, self.target.clone()?);
        self.creating.insert(form.clone()).then_some(form)
    }

    /// The form's request ended. Whether that form still shows.
    pub(super) fn end_creating(&mut self, form: &(Option<u32>, GithubTarget)) -> bool {
        self.creating.remove(form);
        self.mode == IssuesMode::Create
            && self.terminal_id == form.0
            && self.target.as_ref() == Some(&form.1)
    }

    /// Takes in the issue GitHub created from the form of `terminal_id`'s dock. True when that
    /// form still shows, so the view opens the issue; a dock left meanwhile opens it on return.
    pub(super) fn created(
        &mut self,
        terminal_id: Option<u32>,
        target: GithubTarget,
        number: u32,
    ) -> bool {
        if self.terminal_id != terminal_id || self.target.as_ref() != Some(&target) {
            self.open_issues.insert((terminal_id, target), vec![number]);
            return false;
        }
        if self.mode != IssuesMode::Create {
            return false;
        }
        self.mode = IssuesMode::List;
        self.compose.restart();
        self.issue_stack.clear();
        true
    }
}
