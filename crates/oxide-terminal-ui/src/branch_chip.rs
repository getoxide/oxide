//! Branch status classification and chip presentation for the Terminal header.

use oxide_core::{BranchChoice, GitOperation, TerminalBranch};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchTone {
    Operation,
    Dirty,
    Gone,
    Behind,
    Ahead,
    Remote,
    Local,
    Elsewhere,
    Clean,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchState {
    pub tone: BranchTone,
    pub text: String,
    pub blocked: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchBadgeKind {
    Operation,
    Added,
    Removed,
    Ahead,
    Behind,
    Gone,
    BehindDefault,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchBadge {
    pub kind: BranchBadgeKind,
    pub text: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchChipView {
    pub label: String,
    pub detached: bool,
    pub state: BranchState,
    pub badges: Vec<BranchBadge>,
    pub summary: String,
}

fn operation_label(op: GitOperation) -> &'static str {
    match op {
        GitOperation::Merge => "Merging",
        GitOperation::Rebase => "Rebasing",
        GitOperation::CherryPick => "Cherry-picking",
        GitOperation::Revert => "Reverting",
        GitOperation::Bisect => "Bisecting",
    }
}

fn commits(n: u32) -> String {
    if n == 1 {
        "1 commit".to_string()
    } else {
        format!("{n} commits")
    }
}

fn lines(n: u32) -> String {
    if n == 1 {
        "1 line".to_string()
    } else {
        format!("{n} lines")
    }
}

fn standing(upstream: Option<&str>, upstream_gone: bool, ahead: u32, behind: u32) -> BranchState {
    if upstream_gone {
        return BranchState {
            tone: BranchTone::Gone,
            text: "Deleted on origin".to_string(),
            blocked: None,
        };
    }
    if behind > 0 && ahead > 0 {
        return BranchState {
            tone: BranchTone::Behind,
            text: format!("↓{behind} to pull, ↑{ahead} to push"),
            blocked: None,
        };
    }
    if behind > 0 {
        return BranchState {
            tone: BranchTone::Behind,
            text: format!("↓{behind} to pull"),
            blocked: None,
        };
    }
    if ahead > 0 {
        return BranchState {
            tone: BranchTone::Ahead,
            text: format!("↑{ahead} to push"),
            blocked: None,
        };
    }
    if upstream.is_none() {
        return BranchState {
            tone: BranchTone::Local,
            text: "Not on origin".to_string(),
            blocked: None,
        };
    }
    BranchState {
        tone: BranchTone::Clean,
        text: "Up to date".to_string(),
        blocked: None,
    }
}

pub fn current_state(branch: &TerminalBranch) -> BranchState {
    if let Some(op) = branch.operation {
        return BranchState {
            tone: BranchTone::Operation,
            text: format!("{}, waiting for you", operation_label(op)),
            blocked: None,
        };
    }
    if branch.dirty {
        let mut counts = Vec::new();
        if branch.added > 0 {
            counts.push(format!("+{}", branch.added));
        }
        if branch.removed > 0 {
            counts.push(format!("−{}", branch.removed));
        }
        let text = if counts.is_empty() {
            "Uncommitted changes".to_string()
        } else {
            format!("{} uncommitted", counts.join(" "))
        };
        return BranchState {
            tone: BranchTone::Dirty,
            text,
            blocked: None,
        };
    }
    if branch.name.is_none() {
        return BranchState {
            tone: BranchTone::Clean,
            text: "Detached".to_string(),
            blocked: None,
        };
    }
    standing(
        branch.upstream.as_deref(),
        branch.upstream_gone,
        branch.ahead,
        branch.behind,
    )
}

pub fn choice_state(choice: &BranchChoice, current: Option<&TerminalBranch>) -> BranchState {
    if let Some(cur) = current
        && cur.name.as_deref() == Some(choice.name.as_str())
    {
        return current_state(cur);
    }
    if let Some(where_at) = &choice.checked_out_at {
        return BranchState {
            tone: BranchTone::Elsewhere,
            text: "Open in another folder".to_string(),
            blocked: Some(format!("Checked out in {where_at}")),
        };
    }
    if choice.remote_only {
        return BranchState {
            tone: BranchTone::Remote,
            text: "Only on origin".to_string(),
            blocked: None,
        };
    }
    standing(
        choice.upstream.as_deref(),
        choice.upstream_gone,
        choice.ahead,
        choice.behind,
    )
}

pub fn branch_chip_view(branch: Option<&TerminalBranch>) -> Option<BranchChipView> {
    let branch = branch?;
    let detached = branch.name.is_none();
    let label = branch
        .name
        .clone()
        .or_else(|| branch.commit.clone())
        .unwrap_or_else(|| "no commits".to_string());
    let mut badges = Vec::new();

    if let Some(op) = branch.operation {
        let text = operation_label(op);
        badges.push(BranchBadge {
            kind: BranchBadgeKind::Operation,
            text: text.to_string(),
            label: format!("{text}: waiting for you to continue or abort"),
        });
    }
    if branch.dirty && branch.added > 0 {
        badges.push(BranchBadge {
            kind: BranchBadgeKind::Added,
            text: format!("+{}", branch.added),
            label: format!("{} added", lines(branch.added)),
        });
    }
    if branch.dirty && branch.removed > 0 {
        badges.push(BranchBadge {
            kind: BranchBadgeKind::Removed,
            text: format!("−{}", branch.removed),
            label: format!("{} removed", lines(branch.removed)),
        });
    }
    if branch.upstream_gone {
        badges.push(BranchBadge {
            kind: BranchBadgeKind::Gone,
            text: "gone".to_string(),
            label: format!(
                "{} was deleted on the remote",
                branch.upstream.as_deref().unwrap_or("The upstream")
            ),
        });
    } else {
        if branch.ahead > 0 {
            badges.push(BranchBadge {
                kind: BranchBadgeKind::Ahead,
                text: format!("↑{}", branch.ahead),
                label: format!("{} to push", commits(branch.ahead)),
            });
        }
        if branch.behind > 0 {
            badges.push(BranchBadge {
                kind: BranchBadgeKind::Behind,
                text: format!("↓{}", branch.behind),
                label: format!("{} to pull", commits(branch.behind)),
            });
        }
    }
    if branch.behind_default > 0
        && let Some(default_branch) = &branch.default_branch
    {
        badges.push(BranchBadge {
            kind: BranchBadgeKind::BehindDefault,
            text: format!("{default_branch} +{}", branch.behind_default),
            label: format!(
                "{} on origin/{default_branch} not in this branch",
                commits(branch.behind_default)
            ),
        });
    }

    let head = if detached {
        format!("Detached at {label}")
    } else {
        format!("On branch {label}")
    };
    let tracking = match (&branch.upstream, branch.upstream_gone) {
        (Some(up), false) => format!(", tracking {up}"),
        _ => String::new(),
    };
    let summary = format!("{head}{tracking}");
    Some(BranchChipView {
        label,
        detached,
        state: current_state(branch),
        badges,
        summary,
    })
}

pub fn checks_remote(branch: Option<&TerminalBranch>) -> bool {
    let Some(branch) = branch else {
        return false;
    };
    branch
        .upstream
        .as_deref()
        .is_some_and(|u| u.starts_with("origin/"))
        || branch.default_branch.is_some()
}
