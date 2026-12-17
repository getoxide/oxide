//! The list of issues: what GitHub answered, the filters and the keyboard highlight.

use oxide_core::{IssueSummary, IssuesState};

/// The list of one Project's issues.
#[derive(Default)]
pub(in crate::issues) struct IssueList {
    /// Whether GitHub can be read for this Project, once asked.
    pub(in crate::issues) state: Option<IssuesState>,
    pub(in crate::issues) issues: Vec<IssueSummary>,
    pub(in crate::issues) closed_filter: bool,
    pub(in crate::issues) mine_filter: bool,
    pub(in crate::issues) loading: bool,
    pub(in crate::issues) awaiting_prefetch: bool,
    request_id: u64,
    /// Changes when the rows are replaced, so the view measures them again.
    pub(in crate::issues) generation: u64,
    pub(in crate::issues) highlighted_ix: Option<usize>,
    pub(in crate::issues) highlighted_number: Option<u32>,
}

impl IssueList {
    /// Shows a new set of rows.
    pub(in crate::issues) fn show(&mut self, issues: Vec<IssueSummary>) {
        self.issues = issues;
        self.sync_highlight();
        self.generation = self.generation.wrapping_add(1);
    }

    /// Empties the list for another Project and drops the answers still on their way.
    pub(in crate::issues) fn reset(&mut self) {
        self.state = None;
        self.issues.clear();
        self.generation = self.generation.wrapping_add(1);
        self.next_request();
        self.awaiting_prefetch = false;
    }

    /// Starts a new request, which makes the earlier ones out of date.
    pub(in crate::issues) fn next_request(&mut self) -> u64 {
        self.request_id = self.request_id.wrapping_add(1);
        self.request_id
    }

    pub(in crate::issues) fn is_current(&self, request_id: u64) -> bool {
        self.request_id == request_id
    }

    /// What the list of the current filters and `search` is cached under.
    pub(in crate::issues) fn cache_key(&self, search: &str) -> (bool, bool, String) {
        (
            self.closed_filter,
            self.mine_filter,
            search.trim().to_string(),
        )
    }

    /// Whether the rows are narrowed by a search or a filter.
    pub(in crate::issues) fn is_filtered(&self, search: &str) -> bool {
        !search.trim().is_empty() || self.closed_filter || self.mine_filter
    }

    /// Keeps the highlight on its issue, or on its row when the issue is gone.
    pub(in crate::issues) fn sync_highlight(&mut self) {
        if self.issues.is_empty() {
            self.highlighted_ix = None;
            self.highlighted_number = None;
            return;
        }
        if let Some(num) = self.highlighted_number
            && let Some(pos) = self.issues.iter().position(|i| i.number == num)
        {
            self.highlighted_ix = Some(pos);
            return;
        }
        if let Some(ix) = self.highlighted_ix {
            self.highlight_at(ix);
        }
    }

    /// Highlights the row at `ix`, or the last one past the end; returns the row highlighted.
    pub(in crate::issues) fn highlight_at(&mut self, ix: usize) -> Option<usize> {
        if self.issues.is_empty() {
            self.highlighted_ix = None;
            self.highlighted_number = None;
            return None;
        }
        let clamped = ix.min(self.issues.len() - 1);
        self.highlighted_ix = Some(clamped);
        self.highlighted_number = Some(self.issues[clamped].number);
        Some(clamped)
    }

    /// Moves the highlight by `delta` rows, starting at the first; returns the row highlighted.
    pub(in crate::issues) fn move_highlight(&mut self, delta: isize) -> Option<usize> {
        if self.issues.is_empty() {
            return None;
        }
        let next = match self.highlighted_ix {
            Some(cur) => oxide_ui::widgets::step_list_index(cur, self.issues.len(), delta)?,
            None => 0,
        };
        self.highlight_at(next)
    }

    /// Drops one step of the highlight, the row first and then the issue it was on; false when
    /// there was nothing to drop.
    pub(in crate::issues) fn clear_highlight(&mut self) -> bool {
        self.highlighted_ix.take().is_some() || self.highlighted_number.take().is_some()
    }
}
