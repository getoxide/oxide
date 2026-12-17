//! The Issues Surface's model: the state of the list, the open issue and the new issue form, and
//! the rules that change it, with no window. The view owns it; input, focus, scrolling, popovers,
//! background work and drawing stay in the view (ADR-0036).

pub(super) mod compose;
pub(super) mod detail;
pub(super) mod list;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::Arc;

use oxide_core::PullRequestCandidates;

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
    pub(super) project_id: Option<u32>,
    pub(super) mode: IssuesMode,
    /// The issues opened one from another, the shown one last.
    pub(super) issue_stack: Vec<u32>,
    /// The issues each Terminal has open, per Project, the shown one last.
    open_issues: HashMap<(Option<u32>, u32), Vec<u32>>,
    /// The issue the comment inputs hold text for, and the text set aside for others.
    inputs_for: Option<(u32, u32)>,
    unsent: HashMap<(u32, u32), UnsentText>,
    /// Per Terminal, Project and issue.
    unsaved_edits: HashMap<(Option<u32>, u32, u32), UnsavedEdits>,
    pub(super) error: Option<String>,
    pub(super) submitting: bool,
    /// The repository's users and labels.
    pub(super) candidates: Option<Arc<PullRequestCandidates>>,
    pub(super) list: IssueList,
    pub(super) open: OpenIssue,
    pub(super) compose: Compose,
}

impl IssuesModel {
    /// Shows the dock of `terminal_id` in `project_id`, remembering what was open in the one
    /// left. The view parks what was typed first.
    pub(super) fn switch_context(
        &mut self,
        terminal_id: Option<u32>,
        project_id: Option<u32>,
    ) -> ContextSwitch {
        if self.terminal_id == terminal_id && self.project_id == project_id {
            return ContextSwitch::Unchanged;
        }
        if let Some(previous) = self.project_id {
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
        let saved = project_id
            .and_then(|pid| self.open_issues.get(&(terminal_id, pid)).cloned())
            .unwrap_or_default();
        let reopen = saved.last().copied();
        if self.project_id == project_id {
            self.issue_stack = saved;
            return ContextSwitch::SameProject { reopen };
        }
        self.project_id = project_id;
        self.mode = IssuesMode::List;
        self.issue_stack = saved;
        self.list.reset();
        self.open.close();
        self.open.scroll_generation = self.open.scroll_generation.wrapping_add(1);
        self.candidates = None;
        self.compose.templates = None;
        self.compose.chosen_template = None;
        self.error = None;
        ContextSwitch::OtherProject { reopen }
    }

    /// Forgets what the dock had open. False when the list already shows.
    pub(super) fn reset_to_list(&mut self) -> bool {
        if let Some(pid) = self.project_id {
            self.open_issues.remove(&(self.terminal_id, pid));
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
    pub(super) fn shows(&self, project_id: u32, number: u32) -> bool {
        self.project_id == Some(project_id) && self.mode == IssuesMode::Detail(number)
    }

    /// Keeps a title or body edit in progress on the open issue.
    pub(super) fn park_edits(&mut self, title: String, body: String) {
        let (Some(pid), IssuesMode::Detail(number)) = (self.project_id, self.mode) else {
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
            .insert((self.terminal_id, pid, number), edits);
    }

    /// Takes back the edits kept for the open issue, for the view to put in its inputs.
    pub(super) fn restore_edits(&mut self) -> Option<UnsavedEdits> {
        let (Some(pid), IssuesMode::Detail(number)) = (self.project_id, self.mode) else {
            return None;
        };
        let edits = self
            .unsaved_edits
            .remove(&(self.terminal_id, pid, number))?;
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
        let (Some(pid), IssuesMode::Detail(number)) = (self.project_id, self.mode) else {
            return None;
        };
        let key = (pid, number);
        if self.inputs_for == Some(key) {
            return None;
        }
        if let Some(previous) = self.inputs_for.replace(key) {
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

    /// Takes in the issue GitHub created from the form of `terminal_id`'s dock. True when that
    /// form still shows, so the view opens the issue; a dock left meanwhile opens it on return.
    pub(super) fn created(
        &mut self,
        terminal_id: Option<u32>,
        project_id: u32,
        number: u32,
    ) -> bool {
        if self.terminal_id != terminal_id || self.project_id != Some(project_id) {
            self.open_issues
                .insert((terminal_id, project_id), vec![number]);
            return false;
        }
        if self.mode != IssuesMode::Create {
            return false;
        }
        self.issue_stack.clear();
        true
    }
}
