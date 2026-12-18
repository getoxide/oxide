//! The open issue: what GitHub answered, which tab and sections are open, what is being edited
//! and the rows the open tab draws.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use oxide_core::{IssueDetail, ReactionContent, TimelineItem};

use crate::widgets::reactions::toggle_reaction_groups;
use oxide_ui::widgets::markdown::{
    MarkdownBlock, cached_markdown_blocks_for_repo, github_repo_slug_from_url,
};

/// The tabs under the header of the issue detail, in display order.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(in crate::issues) enum IssueDetailTab {
    #[default]
    Details,
    Description,
    Conversation,
}

impl IssueDetailTab {
    pub(in crate::issues) const ALL: [Self; 3] =
        [Self::Details, Self::Description, Self::Conversation];
}

/// One row of the virtualized content of the open tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::issues) enum IssueDetailSlot {
    DescriptionEditor,
    DescriptionEmpty,
    DescriptionBlock(usize),
    DescriptionFooter,
    SubIssues,
    BlockedBy,
    Blocking,
    People,
    Timeline(usize),
    TimelineTruncated,
    Composer,
}

/// What the view does to its list of rows after they changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::issues) enum SlotChange {
    Unchanged,
    /// Measure this many rows from the top.
    Reset(usize),
    /// Replace these rows with that many new ones.
    Splice(Range<usize>, usize),
}

/// What is worked out from a detail once, when it arrives.
pub(in crate::issues) struct IssueDetailCache {
    pub(in crate::issues) description_blocks: Arc<[MarkdownBlock]>,
    pub(in crate::issues) conversation_count: usize,
}

impl IssueDetailCache {
    pub(in crate::issues) fn from_detail(d: &IssueDetail) -> Self {
        let repo_slug = github_repo_slug_from_url(&d.url);
        let description_blocks = cached_markdown_blocks_for_repo(&d.body, repo_slug);
        let conversation_count = d
            .timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::Comment(_) | TimelineItem::Review(_)))
            .count();
        Self {
            description_blocks,
            conversation_count,
        }
    }
}

pub(in crate::issues) struct OpenIssue {
    pub(in crate::issues) detail: Option<Arc<IssueDetail>>,
    pub(in crate::issues) cache: Option<IssueDetailCache>,
    pub(in crate::issues) loading: bool,
    pub(in crate::issues) request_id: u64,
    /// Changes when another issue is shown, whose rows then start from the top.
    pub(in crate::issues) scroll_generation: u64,
    /// The `scroll_generation` the rows were last built for.
    slots_generation: u64,
    pub(in crate::issues) slots: Vec<IssueDetailSlot>,
    pub(in crate::issues) tab: IssueDetailTab,
    pub(in crate::issues) editing_title: bool,
    pub(in crate::issues) editing_body: bool,
    /// The id of the comment being edited.
    pub(in crate::issues) editing_comment: Option<String>,
    pub(in crate::issues) collapsed_comments: HashSet<String>,
    pub(in crate::issues) sub_issues_open: bool,
    pub(in crate::issues) blocked_by_open: bool,
    pub(in crate::issues) blocking_open: bool,
}

impl Default for OpenIssue {
    fn default() -> Self {
        Self {
            detail: None,
            cache: None,
            loading: false,
            request_id: 0,
            scroll_generation: 0,
            slots_generation: 0,
            slots: Vec::new(),
            tab: IssueDetailTab::default(),
            editing_title: false,
            editing_body: false,
            editing_comment: None,
            collapsed_comments: HashSet::new(),
            sub_issues_open: true,
            blocked_by_open: true,
            blocking_open: true,
        }
    }
}

impl OpenIssue {
    /// Puts the tab and the sections back as an issue opens, before another one is shown.
    pub(in crate::issues) fn show_another(&mut self) {
        self.scroll_generation = self.scroll_generation.wrapping_add(1);
        self.sub_issues_open = true;
        self.blocked_by_open = true;
        self.blocking_open = true;
        self.tab = IssueDetailTab::default();
        self.collapsed_comments.clear();
    }

    /// Shows `detail`, given how many rows the view has now.
    pub(in crate::issues) fn show(&mut self, detail: IssueDetail, drawn: usize) -> SlotChange {
        self.cache = Some(IssueDetailCache::from_detail(&detail));
        self.detail = Some(Arc::new(detail));
        self.sync_slots(drawn)
    }

    /// Empties the content. The view empties its rows with it.
    pub(in crate::issues) fn clear(&mut self) {
        self.detail = None;
        self.cache = None;
        self.slots.clear();
        self.collapsed_comments.clear();
    }

    /// Leaves the issue: empties it and drops the answers still on their way.
    pub(in crate::issues) fn close(&mut self) {
        self.clear();
        self.loading = false;
        self.next_request();
    }

    /// Starts a new request, which makes the earlier ones out of date.
    pub(in crate::issues) fn next_request(&mut self) -> u64 {
        self.request_id = self.request_id.wrapping_add(1);
        self.request_id
    }

    pub(in crate::issues) fn is_current(&self, request_id: u64) -> bool {
        self.request_id == request_id
    }

    fn build_slots(&self) -> Option<Vec<IssueDetailSlot>> {
        let (d, cache) = (self.detail.as_ref()?, self.cache.as_ref()?);
        let mut slots = Vec::new();
        match self.tab {
            IssueDetailTab::Description => {
                if self.editing_body {
                    slots.push(IssueDetailSlot::DescriptionEditor);
                } else {
                    if d.body.trim().is_empty() || cache.description_blocks.is_empty() {
                        slots.push(IssueDetailSlot::DescriptionEmpty);
                    } else {
                        slots.extend(
                            (0..cache.description_blocks.len())
                                .map(IssueDetailSlot::DescriptionBlock),
                        );
                    }
                    slots.push(IssueDetailSlot::DescriptionFooter);
                }
            }
            IssueDetailTab::Conversation => {
                slots.extend((0..d.timeline.len()).map(IssueDetailSlot::Timeline));
                if d.timeline_truncated && !d.url.is_empty() {
                    slots.push(IssueDetailSlot::TimelineTruncated);
                }
                slots.push(IssueDetailSlot::Composer);
            }
            IssueDetailTab::Details => {
                slots.push(IssueDetailSlot::People);
                if d.sub_issues_total > 0 || !d.sub_issues.is_empty() {
                    slots.push(IssueDetailSlot::SubIssues);
                }
                if !d.blocked_by.is_empty() {
                    slots.push(IssueDetailSlot::BlockedBy);
                }
                if !d.blocking.is_empty() {
                    slots.push(IssueDetailSlot::Blocking);
                }
            }
        }
        Some(slots)
    }

    /// Opens a tab at its top; the number of rows to measure, or `None` when nothing is drawn
    /// anew.
    pub(in crate::issues) fn set_tab(&mut self, tab: IssueDetailTab) -> Option<usize> {
        if self.tab == tab {
            return None;
        }
        self.tab = tab;
        self.slots = self.build_slots()?;
        Some(self.slots.len())
    }

    /// Rebuilds the rows, keeping those at both ends that did not change.
    pub(in crate::issues) fn sync_slots(&mut self, drawn: usize) -> SlotChange {
        let Some(new_slots) = self.build_slots() else {
            return SlotChange::Unchanged;
        };
        if self.slots_generation != self.scroll_generation {
            self.slots_generation = self.scroll_generation;
            self.slots = new_slots;
            return SlotChange::Reset(self.slots.len());
        }
        if self.slots == new_slots {
            return SlotChange::Unchanged;
        }
        if drawn != self.slots.len() {
            self.slots = new_slots;
            return SlotChange::Reset(self.slots.len());
        }
        let old_len = self.slots.len();
        let new_len = new_slots.len();
        let mut prefix = 0usize;
        while prefix < old_len && prefix < new_len && self.slots[prefix] == new_slots[prefix] {
            prefix += 1;
        }
        let mut suffix = 0usize;
        while suffix < (old_len - prefix)
            && suffix < (new_len - prefix)
            && self.slots[old_len - 1 - suffix] == new_slots[new_len - 1 - suffix]
        {
            suffix += 1;
        }
        self.slots = new_slots;
        SlotChange::Splice(prefix..old_len - suffix, new_len - prefix - suffix)
    }

    /// The row `slot` is drawn on.
    pub(in crate::issues) fn row(&self, slot: IssueDetailSlot) -> Option<usize> {
        self.slots.iter().position(|&s| s == slot)
    }

    /// The row of the comment or review with this id.
    pub(in crate::issues) fn comment_row(&self, comment_id: &str) -> Option<usize> {
        let timeline = &self.detail.as_ref()?.timeline;
        let ix = timeline.iter().position(|item| match item {
            TimelineItem::Comment(c) => c.id == comment_id,
            TimelineItem::Review(r) => r.id == comment_id,
            _ => false,
        })?;
        self.row(IssueDetailSlot::Timeline(ix))
    }

    pub(in crate::issues) fn toggle_collapsed(&mut self, key: &str) {
        if !self.collapsed_comments.remove(key) {
            self.collapsed_comments.insert(key.to_string());
        }
    }

    /// Adds or removes the viewer's reaction on the description or a comment, ahead of GitHub's
    /// answer. False when no issue is shown. The caller rebuilds the rows.
    pub(in crate::issues) fn toggle_reaction(
        &mut self,
        subject_id: &str,
        content: ReactionContent,
        add: bool,
    ) -> bool {
        let Some(detail) = self.detail.as_mut() else {
            return false;
        };
        let d = Arc::make_mut(detail);
        if d.node_id == subject_id {
            d.reactions = toggle_reaction_groups(&d.reactions, content, add);
        } else {
            for item in &mut d.timeline {
                if let TimelineItem::Comment(c) = item
                    && c.id == subject_id
                    && let Some(r) = c.reactions.as_mut()
                {
                    *r = toggle_reaction_groups(r, content, add);
                }
            }
        }
        self.cache = Some(IssueDetailCache::from_detail(d));
        true
    }
}
