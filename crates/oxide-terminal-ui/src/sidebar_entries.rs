//! Sidebar Terminals view grouping by Project in creation order (ADR-0023).

use std::collections::{BTreeMap, BTreeSet};

use oxide_core::{ProjectSummary, TerminalSshHost};

use crate::tab::TerminalTab;

/// Computes a deterministic 64-bit group key for an SSH host's `connection_key`,
/// tagged in bit 62 so [`SidebarTopKey::element_key`] never collides with Project or Terminal IDs.
pub fn ssh_host_key(connection_key: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in connection_key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    (1u64 << 62) | (hash & !(3u64 << 62))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SidebarTopKey {
    Project(u32),
    SshHost(u64),
    Terminal(u32),
}

impl SidebarTopKey {
    /// Stable domain-derived key for `ElementId`s across top-level sidebar entries.
    pub fn element_key(self) -> u64 {
        match self {
            Self::Project(id) => u64::from(id),
            Self::SshHost(key) => (1u64 << 62) | (key & !(3u64 << 62)),
            Self::Terminal(id) => (1u64 << 32) | u64::from(id),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::large_enum_variant,
    reason = "Terminal variant carries one inline TerminalTab; boxing would churn every sidebar caller"
)]
pub enum SidebarEntry {
    Terminal {
        tab: TerminalTab,
        project: Option<ProjectSummary>,
    },
    Group {
        project: ProjectSummary,
        tabs: Vec<TerminalTab>,
    },
    SshGroup {
        ssh: TerminalSshHost,
        tabs: Vec<TerminalTab>,
    },
}

impl SidebarEntry {
    pub fn top_key(&self) -> SidebarTopKey {
        match self {
            Self::Group { project, .. } => SidebarTopKey::Project(project.id),
            Self::SshGroup { ssh, .. } => SidebarTopKey::SshHost(ssh_host_key(&ssh.connection_key)),
            Self::Terminal {
                project: Some(project),
                ..
            } => SidebarTopKey::Project(project.id),
            Self::Terminal { tab, project: None } => {
                if let Some(ssh) = &tab.ssh {
                    SidebarTopKey::SshHost(ssh_host_key(&ssh.connection_key))
                } else {
                    SidebarTopKey::Terminal(tab.id)
                }
            }
        }
    }
}

/// Vertical span of a single rest-layout row or group in container-local coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlotSpan {
    pub top: f32,
    pub bottom: f32,
}

impl SlotSpan {
    pub fn mid(self) -> f32 {
        (self.top + self.bottom) * 0.5
    }
}

/// Computes the insertion slot `0..=spans.len()` for a pointer at `local_y`,
/// returning `None` when hovering the dragged item's own no-op slots (`source_ix` or `source_ix + 1`).
pub fn compute_drop_slot(spans: &[SlotSpan], local_y: f32, source_ix: usize) -> Option<usize> {
    if spans.len() < 2 || source_ix >= spans.len() {
        return None;
    }
    let slot = spans.iter().take_while(|span| local_y > span.mid()).count();
    if slot == source_ix || slot == source_ix + 1 {
        return None;
    }
    Some(slot)
}

/// Computes the container-local Y center for the insertion rail when `slot` is active
/// and adjacent rows have parted open by `part_gap_px`.
pub fn drop_indicator_center_y(spans: &[SlotSpan], slot: usize, part_gap_px: f32) -> Option<f32> {
    if spans.is_empty() {
        return None;
    }
    if slot == 0 {
        return Some(spans[0].top + part_gap_px * 0.5);
    }
    if slot >= spans.len() {
        return spans.last().map(|last| last.bottom + part_gap_px * 0.5);
    }
    Some((spans[slot - 1].bottom + spans[slot].top + part_gap_px) * 0.5)
}

fn reorder_group_terminal(
    tabs: &mut [TerminalTab],
    group_positions: Vec<usize>,
    tab_id: u32,
    target_slot: usize,
) -> bool {
    if group_positions.len() < 2 {
        return false;
    }
    let Some(from_ix) = group_positions.iter().position(|&ix| tabs[ix].id == tab_id) else {
        return false;
    };
    let target_slot = target_slot.min(group_positions.len());
    if target_slot == from_ix || target_slot == from_ix + 1 {
        return false;
    }

    let mut reordered: Vec<TerminalTab> =
        group_positions.iter().map(|&ix| tabs[ix].clone()).collect();
    let moved = reordered.remove(from_ix);
    let insert_ix = if from_ix < target_slot {
        target_slot - 1
    } else {
        target_slot
    };
    reordered.insert(insert_ix, moved);

    for (pos, tab) in group_positions.into_iter().zip(reordered) {
        tabs[pos] = tab;
    }
    true
}

/// Reorders a Terminal within its Project group (`target_slot` is in `0..=group_len`),
/// preserving the Project group's top-level position and all other Terminals.
pub fn reorder_project_terminal(
    tabs: &mut [TerminalTab],
    projects: &[ProjectSummary],
    project_id: u32,
    tab_id: u32,
    target_slot: usize,
) -> bool {
    if !projects.iter().any(|p| p.id == project_id && !p.hidden) {
        return false;
    }
    let group_positions: Vec<usize> = tabs
        .iter()
        .enumerate()
        .filter_map(|(ix, tab)| (tab.project_id == Some(project_id)).then_some(ix))
        .collect();
    reorder_group_terminal(tabs, group_positions, tab_id, target_slot)
}

/// Reorders a Terminal within its SSH host group (`target_slot` is in `0..=group_len`),
/// preserving the SSH host group's top-level position and all other Terminals.
pub fn reorder_ssh_terminal(
    tabs: &mut [TerminalTab],
    connection_key: &str,
    tab_id: u32,
    target_slot: usize,
) -> bool {
    let group_positions: Vec<usize> = tabs
        .iter()
        .enumerate()
        .filter_map(|(ix, tab)| {
            tab.ssh
                .as_ref()
                .is_some_and(|ssh| ssh.connection_key == connection_key)
                .then_some(ix)
        })
        .collect();
    reorder_group_terminal(tabs, group_positions, tab_id, target_slot)
}

/// Reorders a top-level sidebar entry (a Project group, a single-Terminal Project, or a
/// projectless Terminal) to `target_slot` in `0..=entries.len()`.
pub fn reorder_top_level_entry(
    tabs: &mut Vec<TerminalTab>,
    projects: &[ProjectSummary],
    source: SidebarTopKey,
    target_slot: usize,
) -> bool {
    let mut entries = sidebar_entries(tabs, projects);
    if entries.len() < 2 {
        return false;
    }
    let Some(from_ix) = entries.iter().position(|e| e.top_key() == source) else {
        return false;
    };
    let target_slot = target_slot.min(entries.len());
    if target_slot == from_ix || target_slot == from_ix + 1 {
        return false;
    }

    let entry = entries.remove(from_ix);
    let insert_ix = if from_ix < target_slot {
        target_slot - 1
    } else {
        target_slot
    };
    entries.insert(insert_ix, entry);
    *tabs = sidebar_order(&entries);
    true
}

/// Groups Terminals by their known, non-hidden Project or SSH host in creation order.
pub fn sidebar_entries(tabs: &[TerminalTab], projects: &[ProjectSummary]) -> Vec<SidebarEntry> {
    let project_of = |tab: &TerminalTab| -> Option<&ProjectSummary> {
        let pid = tab.project_id?;
        projects.iter().find(|p| p.id == pid && !p.hidden)
    };

    let mut project_members: BTreeMap<u32, Vec<TerminalTab>> = BTreeMap::new();
    let mut ssh_members: BTreeMap<String, Vec<TerminalTab>> = BTreeMap::new();
    for tab in tabs {
        if let Some(project) = project_of(tab) {
            project_members
                .entry(project.id)
                .or_default()
                .push(tab.clone());
        } else if let Some(ssh) = &tab.ssh {
            ssh_members
                .entry(ssh.connection_key.clone())
                .or_default()
                .push(tab.clone());
        }
    }

    let mut entries = Vec::new();
    let mut placed_projects = BTreeSet::new();
    let mut placed_ssh = BTreeSet::new();
    for tab in tabs {
        if let Some(project) = project_of(tab) {
            if !placed_projects.insert(project.id) {
                continue;
            }
            let group = project_members
                .remove(&project.id)
                .unwrap_or_else(|| vec![tab.clone()]);
            if group.len() > 1 {
                entries.push(SidebarEntry::Group {
                    project: project.clone(),
                    tabs: group,
                });
            } else {
                entries.push(SidebarEntry::Terminal {
                    tab: group.into_iter().next().unwrap_or_else(|| tab.clone()),
                    project: Some(project.clone()),
                });
            }
        } else if let Some(ssh) = &tab.ssh {
            if !placed_ssh.insert(ssh.connection_key.clone()) {
                continue;
            }
            let group = ssh_members
                .remove(&ssh.connection_key)
                .unwrap_or_else(|| vec![tab.clone()]);
            if group.len() > 1 {
                entries.push(SidebarEntry::SshGroup {
                    ssh: ssh.clone(),
                    tabs: group,
                });
            } else {
                entries.push(SidebarEntry::Terminal {
                    tab: group.into_iter().next().unwrap_or_else(|| tab.clone()),
                    project: None,
                });
            }
        } else {
            entries.push(SidebarEntry::Terminal {
                tab: tab.clone(),
                project: None,
            });
        }
    }
    entries
}

/// Returns all Terminals in sidebar display order (`Mod+PageUp` / `Mod+PageDown`).
pub fn sidebar_order(entries: &[SidebarEntry]) -> Vec<TerminalTab> {
    let mut out = Vec::new();
    for entry in entries {
        match entry {
            SidebarEntry::Terminal { tab, .. } => out.push(tab.clone()),
            SidebarEntry::Group { tabs, .. } | SidebarEntry::SshGroup { tabs, .. } => {
                out.extend(tabs.iter().cloned())
            }
        }
    }
    out
}

/// Identifies a focusable row in the sidebar Terminals view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SidebarFocusItem {
    Terminal(u32),
    ProjectGroup(u32),
    SshGroup(u64),
}

/// Returns all currently visible group headers and Terminal rows in sidebar display order.
pub fn visible_sidebar_items(
    entries: &[SidebarEntry],
    folded_projects: &BTreeSet<u32>,
) -> Vec<SidebarFocusItem> {
    visible_sidebar_items_with_ssh(entries, folded_projects, &BTreeSet::new())
}

/// Returns all currently visible Project/SSH group headers and Terminal rows in sidebar display order.
pub fn visible_sidebar_items_with_ssh(
    entries: &[SidebarEntry],
    folded_projects: &BTreeSet<u32>,
    folded_ssh: &BTreeSet<String>,
) -> Vec<SidebarFocusItem> {
    let mut items = Vec::new();
    for entry in entries {
        match entry {
            SidebarEntry::Terminal { tab, .. } => {
                items.push(SidebarFocusItem::Terminal(tab.id));
            }
            SidebarEntry::Group { project, tabs } => {
                items.push(SidebarFocusItem::ProjectGroup(project.id));
                if !folded_projects.contains(&project.id) {
                    for tab in tabs {
                        items.push(SidebarFocusItem::Terminal(tab.id));
                    }
                }
            }
            SidebarEntry::SshGroup { ssh, tabs } => {
                items.push(SidebarFocusItem::SshGroup(ssh_host_key(
                    &ssh.connection_key,
                )));
                if !folded_ssh.contains(&ssh.connection_key) {
                    for tab in tabs {
                        items.push(SidebarFocusItem::Terminal(tab.id));
                    }
                }
            }
        }
    }
    items
}

/// Returns the parent Project group ID if `tab_id` is a child inside a multi-Terminal group.
pub fn sidebar_parent_group(entries: &[SidebarEntry], tab_id: u32) -> Option<u32> {
    entries.iter().find_map(|entry| match entry {
        SidebarEntry::Group { project, tabs } if tabs.iter().any(|t| t.id == tab_id) => {
            Some(project.id)
        }
        _ => None,
    })
}

/// Returns the parent group focus item (Project or SSH host) if `tab_id` is inside a multi-Terminal group.
pub fn sidebar_parent_focus_item(
    entries: &[SidebarEntry],
    tab_id: u32,
) -> Option<SidebarFocusItem> {
    entries.iter().find_map(|entry| match entry {
        SidebarEntry::Group { project, tabs } if tabs.iter().any(|t| t.id == tab_id) => {
            Some(SidebarFocusItem::ProjectGroup(project.id))
        }
        SidebarEntry::SshGroup { ssh, tabs } if tabs.iter().any(|t| t.id == tab_id) => Some(
            SidebarFocusItem::SshGroup(ssh_host_key(&ssh.connection_key)),
        ),
        _ => None,
    })
}

/// Returns the first child Terminal ID of a Project group, if `project_id` is a multi-Terminal group.
pub fn sidebar_group_first_child(entries: &[SidebarEntry], project_id: u32) -> Option<u32> {
    sidebar_group_first_child_for_item(entries, SidebarFocusItem::ProjectGroup(project_id))
}

/// Returns the first child Terminal ID of a Project or SSH group.
pub fn sidebar_group_first_child_for_item(
    entries: &[SidebarEntry],
    group: SidebarFocusItem,
) -> Option<u32> {
    entries.iter().find_map(|entry| match (entry, group) {
        (SidebarEntry::Group { project, tabs }, SidebarFocusItem::ProjectGroup(pid))
            if project.id == pid =>
        {
            tabs.first().map(|t| t.id)
        }
        (SidebarEntry::SshGroup { ssh, tabs }, SidebarFocusItem::SshGroup(host_key))
            if ssh_host_key(&ssh.connection_key) == host_key =>
        {
            tabs.first().map(|t| t.id)
        }
        _ => None,
    })
}

/// Readable display title for a Terminal row: until custom-renamed, a running agent CLI's session
/// name (else the agent's name), or the program any other command runs.
pub fn terminal_display_title(tab: &TerminalTab) -> String {
    if !tab.custom_name
        && let Some(running) = &tab.running
    {
        if let Some(agent) = running.agent {
            return running
                .session
                .clone()
                .unwrap_or_else(|| agent.name.to_string());
        }
        if !running.command.trim().is_empty() {
            return running.command.clone();
        }
    }
    tab.name.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_icons::detect_cli_agent;
    use crate::tab::RunningProgram;

    fn tab(id: u32, project_id: Option<u32>) -> TerminalTab {
        TerminalTab {
            id,
            shell_id: None,
            project_id,
            folder: None,
            repository: None,
            ssh: None,
            remote_session_id: None,
            name: format!("Terminal {id}"),
            custom_name: false,
            running: None,
            status: None,
        }
    }

    fn project(id: u32, name: &str) -> ProjectSummary {
        ProjectSummary {
            id,
            name: name.to_string(),
            path: format!("/code/{name}"),
            hidden: false,
            missing: false,
            last_used: None,
        }
    }

    #[test]
    fn a_running_agent_names_the_row_until_the_user_renames_it() {
        let mut row = tab(1, None);
        let running = |command: &str, session: Option<&str>| {
            Some(RunningProgram {
                command: command.into(),
                agent: detect_cli_agent(Some(command)),
                session: session.map(str::to_string),
            })
        };

        row.running = running("claude --dangerously-skip-permissions", None);
        assert_eq!(terminal_display_title(&row), "Claude Code");
        row.running = running("agy", None);
        assert_eq!(terminal_display_title(&row), "Antigravity");
        row.running = running("codex", Some("Change login button color"));
        assert_eq!(terminal_display_title(&row), "Change login button color");
        row.running = running("dnf", None);
        assert_eq!(terminal_display_title(&row), "dnf");

        row.custom_name = true;
        row.running = running("claude", Some("Fix the footer"));
        assert_eq!(terminal_display_title(&row), "Terminal 1");
    }

    #[test]
    fn groups_two_or_more_terminals_at_oldest_position() {
        let projects = vec![project(10, "oxide")];
        let tabs = vec![tab(1, Some(10)), tab(2, None), tab(3, Some(10))];
        let entries = sidebar_entries(&tabs, &projects);
        assert_eq!(entries.len(), 2);
        assert!(matches!(&entries[0], SidebarEntry::Group { tabs, .. } if tabs.len() == 2));
        assert!(matches!(
            &entries[1],
            SidebarEntry::Terminal { project: None, .. }
        ));
    }

    #[test]
    fn reorders_terminals_within_project_preserving_top_level_position() {
        let projects = vec![project(10, "oxide"), project(20, "other")];
        let mut tabs = vec![
            tab(1, Some(10)),
            tab(2, None),
            tab(3, Some(10)),
            tab(4, Some(20)),
            tab(5, Some(10)),
        ];

        // Move tab 1 (ix 0 in project 10) to end (slot 3 -> insert at 2)
        assert!(reorder_project_terminal(&mut tabs, &projects, 10, 1, 3));
        let entries = sidebar_entries(&tabs, &projects);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].top_key(), SidebarTopKey::Project(10));
        assert_eq!(entries[1].top_key(), SidebarTopKey::Terminal(2));
        assert_eq!(entries[2].top_key(), SidebarTopKey::Project(20));
        match &entries[0] {
            SidebarEntry::Group { tabs, .. } => {
                let ids: Vec<u32> = tabs.iter().map(|t| t.id).collect();
                assert_eq!(ids, vec![3, 5, 1]);
            }
            _ => panic!("expected group"),
        }

        // Move tab 1 (now ix 2) back to start (slot 0)
        assert!(reorder_project_terminal(&mut tabs, &projects, 10, 1, 0));
        let entries = sidebar_entries(&tabs, &projects);
        match &entries[0] {
            SidebarEntry::Group { tabs, .. } => {
                let ids: Vec<u32> = tabs.iter().map(|t| t.id).collect();
                assert_eq!(ids, vec![1, 3, 5]);
            }
            _ => panic!("expected group"),
        }

        // No-op slots (0 or 1 for item at ix 0) return false
        assert!(!reorder_project_terminal(&mut tabs, &projects, 10, 1, 0));
        assert!(!reorder_project_terminal(&mut tabs, &projects, 10, 1, 1));

        // Hidden project rejects reorder
        let hidden = vec![ProjectSummary {
            hidden: true,
            ..project(10, "oxide")
        }];
        assert!(!reorder_project_terminal(&mut tabs, &hidden, 10, 1, 2));
    }

    #[test]
    fn reorders_top_level_projects_and_single_terminals() {
        let projects = vec![project(10, "oxide"), project(20, "web")];
        let mut tabs = vec![
            tab(1, Some(10)),
            tab(2, None),
            tab(3, Some(10)),
            tab(4, Some(20)),
            tab(5, None),
        ];
        // Initial top-level entries: [Project(10) {1,3}, Terminal(2), Project(20) {4}, Terminal(5)]

        // Move Project(10) after Project(20) (slot 3)
        assert!(reorder_top_level_entry(
            &mut tabs,
            &projects,
            SidebarTopKey::Project(10),
            3,
        ));
        let top: Vec<SidebarTopKey> = sidebar_entries(&tabs, &projects)
            .iter()
            .map(SidebarEntry::top_key)
            .collect();
        assert_eq!(
            top,
            vec![
                SidebarTopKey::Terminal(2),
                SidebarTopKey::Project(20),
                SidebarTopKey::Project(10),
                SidebarTopKey::Terminal(5),
            ]
        );
        // Internal order of Project(10) is preserved
        assert_eq!(
            tabs.iter()
                .filter(|t| t.project_id == Some(10))
                .map(|t| t.id)
                .collect::<Vec<_>>(),
            vec![1, 3]
        );

        // Move single projectless Terminal(5) to top (slot 0)
        assert!(reorder_top_level_entry(
            &mut tabs,
            &projects,
            SidebarTopKey::Terminal(5),
            0,
        ));
        // Move single-terminal Project(20) to end (slot 4)
        assert!(reorder_top_level_entry(
            &mut tabs,
            &projects,
            SidebarTopKey::Project(20),
            4,
        ));
        let top: Vec<SidebarTopKey> = sidebar_entries(&tabs, &projects)
            .iter()
            .map(SidebarEntry::top_key)
            .collect();
        assert_eq!(
            top,
            vec![
                SidebarTopKey::Terminal(5),
                SidebarTopKey::Terminal(2),
                SidebarTopKey::Project(10),
                SidebarTopKey::Project(20),
            ]
        );

        // No-op slots
        assert!(!reorder_top_level_entry(
            &mut tabs,
            &projects,
            SidebarTopKey::Terminal(5),
            0,
        ));
        assert!(!reorder_top_level_entry(
            &mut tabs,
            &projects,
            SidebarTopKey::Terminal(5),
            1,
        ));
    }

    #[test]
    fn compute_drop_slot_and_indicator_center_handle_boundaries() {
        let spans = vec![
            SlotSpan {
                top: 0.0,
                bottom: 30.0,
            },
            SlotSpan {
                top: 32.0,
                bottom: 62.0,
            },
            SlotSpan {
                top: 64.0,
                bottom: 94.0,
            },
        ];

        // Dragging item 0: slots 0 and 1 are no-ops; slots 2 and 3 are valid
        assert_eq!(compute_drop_slot(&spans, 10.0, 0), None);
        assert_eq!(compute_drop_slot(&spans, 40.0, 0), None);
        assert_eq!(compute_drop_slot(&spans, 55.0, 0), Some(2));
        assert_eq!(compute_drop_slot(&spans, 85.0, 0), Some(3));

        // Dragging item 2: slot 0 and 1 are valid; 2 and 3 are no-ops
        assert_eq!(compute_drop_slot(&spans, 10.0, 2), Some(0));
        assert_eq!(compute_drop_slot(&spans, 40.0, 2), Some(1));
        assert_eq!(compute_drop_slot(&spans, 55.0, 2), None);
        assert_eq!(compute_drop_slot(&spans, 85.0, 2), None);

        assert_eq!(drop_indicator_center_y(&spans, 0, 8.0), Some(4.0));
        assert_eq!(drop_indicator_center_y(&spans, 1, 8.0), Some(35.0));
        assert_eq!(drop_indicator_center_y(&spans, 3, 8.0), Some(98.0));
    }

    #[test]
    fn visible_sidebar_items_tracks_folded_groups_parents_and_first_children() {
        let projects = vec![project(10, "alpha"), project(20, "beta")];
        let tabs = vec![
            tab(1, None),
            tab(2, Some(10)),
            tab(3, Some(10)),
            tab(4, Some(20)),
        ];
        let entries = sidebar_entries(&tabs, &projects);

        let mut folded = BTreeSet::new();
        assert_eq!(
            visible_sidebar_items(&entries, &folded),
            vec![
                SidebarFocusItem::Terminal(1),
                SidebarFocusItem::ProjectGroup(10),
                SidebarFocusItem::Terminal(2),
                SidebarFocusItem::Terminal(3),
                SidebarFocusItem::Terminal(4),
            ]
        );
        assert_eq!(sidebar_parent_group(&entries, 1), None);
        assert_eq!(sidebar_parent_group(&entries, 2), Some(10));
        assert_eq!(sidebar_parent_group(&entries, 3), Some(10));
        assert_eq!(sidebar_parent_group(&entries, 4), None);
        assert_eq!(sidebar_group_first_child(&entries, 10), Some(2));
        assert_eq!(sidebar_group_first_child(&entries, 20), None);

        folded.insert(10);
        assert_eq!(
            visible_sidebar_items(&entries, &folded),
            vec![
                SidebarFocusItem::Terminal(1),
                SidebarFocusItem::ProjectGroup(10),
                SidebarFocusItem::Terminal(4),
            ]
        );
    }

    fn ssh_tab(id: u32, connection_key: &str, alias: &str) -> TerminalTab {
        TerminalTab {
            id,
            shell_id: None,
            project_id: None,
            folder: None,
            repository: None,
            ssh: Some(TerminalSshHost {
                connection_key: connection_key.to_string(),
                alias: alias.to_string(),
                endpoint: format!("alice@{alias}"),
            }),
            remote_session_id: None,
            name: format!("Terminal {id}"),
            custom_name: false,
            running: None,
            status: None,
        }
    }

    #[test]
    fn groups_ssh_hosts_from_single_row_to_foldable_group_and_reorders() {
        let projects = vec![project(10, "oxide")];
        let prod_key = "oxide:prod";
        let staging_key = "config:staging";

        // 1 SSH terminal -> SidebarEntry::Terminal with SshHost top_key
        let single = vec![ssh_tab(1, prod_key, "prod"), tab(2, Some(10))];
        let entries = sidebar_entries(&single, &projects);
        assert_eq!(entries.len(), 2);
        assert!(matches!(&entries[0], SidebarEntry::Terminal { tab, .. } if tab.id == 1));
        assert_eq!(
            entries[0].top_key(),
            SidebarTopKey::SshHost(ssh_host_key(prod_key))
        );

        // 2+ SSH terminals on same host -> SidebarEntry::SshGroup at oldest position
        let mut tabs = vec![
            ssh_tab(1, prod_key, "prod"),
            tab(2, Some(10)),
            ssh_tab(3, prod_key, "prod"),
            ssh_tab(4, staging_key, "staging"),
            ssh_tab(5, prod_key, "prod"),
        ];
        let entries = sidebar_entries(&tabs, &projects);
        assert_eq!(entries.len(), 3);
        assert!(matches!(
            &entries[0],
            SidebarEntry::SshGroup { ssh, tabs } if ssh.connection_key == prod_key && tabs.len() == 3
        ));
        assert_eq!(entries[1].top_key(), SidebarTopKey::Project(10));
        assert_eq!(
            entries[2].top_key(),
            SidebarTopKey::SshHost(ssh_host_key(staging_key))
        );

        // Reorder within SSH group
        assert!(reorder_ssh_terminal(&mut tabs, prod_key, 1, 3));
        let entries = sidebar_entries(&tabs, &projects);
        match &entries[0] {
            SidebarEntry::SshGroup { tabs, .. } => {
                let ids: Vec<u32> = tabs.iter().map(|t| t.id).collect();
                assert_eq!(ids, vec![3, 5, 1]);
            }
            _ => panic!("expected SshGroup"),
        }

        // Reorder SSH group at top level after Project(10)
        assert!(reorder_top_level_entry(
            &mut tabs,
            &projects,
            SidebarTopKey::SshHost(ssh_host_key(prod_key)),
            2,
        ));
        let top: Vec<SidebarTopKey> = sidebar_entries(&tabs, &projects)
            .iter()
            .map(SidebarEntry::top_key)
            .collect();
        assert_eq!(
            top,
            vec![
                SidebarTopKey::Project(10),
                SidebarTopKey::SshHost(ssh_host_key(prod_key)),
                SidebarTopKey::SshHost(ssh_host_key(staging_key)),
            ]
        );

        // Visible items and fold support for SSH group
        let entries = sidebar_entries(&tabs, &projects);
        let folded_projects = BTreeSet::new();
        let mut folded_ssh = BTreeSet::new();
        let prod_focus = SidebarFocusItem::SshGroup(ssh_host_key(prod_key));
        assert_eq!(
            visible_sidebar_items_with_ssh(&entries, &folded_projects, &folded_ssh),
            vec![
                SidebarFocusItem::Terminal(2),
                prod_focus,
                SidebarFocusItem::Terminal(3),
                SidebarFocusItem::Terminal(5),
                SidebarFocusItem::Terminal(1),
                SidebarFocusItem::Terminal(4),
            ]
        );
        assert_eq!(sidebar_parent_focus_item(&entries, 3), Some(prod_focus));
        assert_eq!(
            sidebar_group_first_child_for_item(&entries, prod_focus),
            Some(3)
        );

        folded_ssh.insert(prod_key.to_string());
        assert_eq!(
            visible_sidebar_items_with_ssh(&entries, &folded_projects, &folded_ssh),
            vec![
                SidebarFocusItem::Terminal(2),
                prod_focus,
                SidebarFocusItem::Terminal(4),
            ]
        );
    }
}
