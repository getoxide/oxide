//! Sidebar Terminals view grouping by Project in creation order (ADR-0023).

use std::collections::{BTreeMap, BTreeSet};

use oxide_core::ProjectSummary;

use crate::workspace::model::TerminalTab;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SidebarTopKey {
    Project(u32),
    Terminal(u32),
}

impl SidebarTopKey {
    /// Stable domain-derived key for `ElementId`s across top-level sidebar entries.
    pub fn element_key(self) -> u64 {
        match self {
            Self::Project(id) => u64::from(id),
            Self::Terminal(id) => (1u64 << 32) | u64::from(id),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarEntry {
    Terminal {
        tab: TerminalTab,
        project: Option<ProjectSummary>,
    },
    Group {
        project: ProjectSummary,
        tabs: Vec<TerminalTab>,
    },
}

impl SidebarEntry {
    pub fn top_key(&self) -> SidebarTopKey {
        match self {
            Self::Group { project, .. } => SidebarTopKey::Project(project.id),
            Self::Terminal {
                project: Some(project),
                ..
            } => SidebarTopKey::Project(project.id),
            Self::Terminal { tab, project: None } => SidebarTopKey::Terminal(tab.id),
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

/// Groups Terminals by their known, non-hidden Project in creation order.
pub fn sidebar_entries(tabs: &[TerminalTab], projects: &[ProjectSummary]) -> Vec<SidebarEntry> {
    let project_of = |tab: &TerminalTab| -> Option<&ProjectSummary> {
        let pid = tab.project_id?;
        projects.iter().find(|p| p.id == pid && !p.hidden)
    };

    let mut members: BTreeMap<u32, Vec<TerminalTab>> = BTreeMap::new();
    for tab in tabs {
        if let Some(project) = project_of(tab) {
            members.entry(project.id).or_default().push(tab.clone());
        }
    }

    let mut entries = Vec::new();
    let mut placed = BTreeSet::new();
    for tab in tabs {
        let Some(project) = project_of(tab) else {
            entries.push(SidebarEntry::Terminal {
                tab: tab.clone(),
                project: None,
            });
            continue;
        };
        if !placed.insert(project.id) {
            continue;
        }
        let group = members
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
    }
    entries
}

/// Returns all Terminals in sidebar display order (`Mod+PageUp` / `Mod+PageDown`).
pub fn sidebar_order(entries: &[SidebarEntry]) -> Vec<TerminalTab> {
    let mut out = Vec::new();
    for entry in entries {
        match entry {
            SidebarEntry::Terminal { tab, .. } => out.push(tab.clone()),
            SidebarEntry::Group { tabs, .. } => out.extend(tabs.iter().cloned()),
        }
    }
    out
}

/// Identifies a focusable row in the sidebar Terminals view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SidebarFocusItem {
    Terminal(u32),
    ProjectGroup(u32),
}

/// Returns all currently visible Project group headers and Terminal rows in sidebar display order.
pub fn visible_sidebar_items(
    entries: &[SidebarEntry],
    folded_projects: &BTreeSet<u32>,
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

/// Returns the first child Terminal ID of a Project group, if `project_id` is a multi-Terminal group.
pub fn sidebar_group_first_child(entries: &[SidebarEntry], project_id: u32) -> Option<u32> {
    entries.iter().find_map(|entry| match entry {
        SidebarEntry::Group { project, tabs } if project.id == project_id => {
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

/// Shortens the user's home directory prefix (e.g. `/home/<user>/...` or `C:\Users\<user>\...`) to `~`.
pub fn readable_path(path: &str) -> String {
    static HOME_DIR: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let home = HOME_DIR.get_or_init(|| {
        if cfg!(windows) {
            std::env::var("USERPROFILE")
                .ok()
                .filter(|h| !h.is_empty())
                .or_else(|| std::env::var("HOME").ok().filter(|h| !h.is_empty()))
        } else {
            std::env::var("HOME")
                .ok()
                .filter(|h| !h.is_empty())
                .or_else(|| std::env::var("USERPROFILE").ok().filter(|h| !h.is_empty()))
        }
    });
    readable_path_with_home(path, home.as_deref())
}

fn readable_path_with_home(path: &str, home: Option<&str>) -> String {
    if let Some(home) = home.map(|h| h.trim_end_matches(['/', '\\']))
        && !home.is_empty()
        && let Some(rest) = path.strip_prefix(home)
    {
        if rest.is_empty() {
            return "~".to_string();
        }
        if rest.starts_with('/') || rest.starts_with('\\') {
            return format!("~{rest}");
        }
    }
    path.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::agent_icons::detect_cli_agent;
    use crate::workspace::model::RunningProgram;

    fn tab(id: u32, project_id: Option<u32>) -> TerminalTab {
        TerminalTab {
            id,
            shell_id: None,
            project_id,
            folder: None,
            repository: None,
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
    fn readable_path_shortens_unix_and_windows_homes() {
        assert_eq!(
            readable_path_with_home("/home/alice/dev/app", Some("/home/alice")),
            "~/dev/app"
        );
        assert_eq!(
            readable_path_with_home(r"C:\Users\alice\dev\app", Some(r"C:\Users\alice")),
            r"~\dev\app"
        );
        assert_eq!(
            readable_path_with_home(r"C:\Users\alice", Some(r"C:\Users\alice\")),
            "~"
        );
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
}
