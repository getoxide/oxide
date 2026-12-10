//! Sidebar Terminals view grouping by Project in creation order (ADR-0023, ADR-0032).

use std::collections::{BTreeMap, BTreeSet};

use oxide_core::ProjectSummary;

use crate::workspace::model::TerminalTab;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarEntry {
    /// A known, non-hidden Project and its Terminals, even when it has only one (ADR-0032).
    Project {
        project: ProjectSummary,
        tabs: Vec<TerminalTab>,
    },
    /// The Terminals in no Project, under a heading of their own.
    Projectless { tabs: Vec<TerminalTab> },
}

impl SidebarEntry {
    pub fn tabs(&self) -> &[TerminalTab] {
        match self {
            Self::Project { tabs, .. } | Self::Projectless { tabs } => tabs,
        }
    }
}

/// Groups Terminals by their known, non-hidden Project, and the rest under one projectless
/// heading. Rows keep creation order; a group sits where its oldest Terminal is (ADR-0032).
pub fn sidebar_entries(tabs: &[TerminalTab], projects: &[ProjectSummary]) -> Vec<SidebarEntry> {
    let project_of = |tab: &TerminalTab| -> Option<&ProjectSummary> {
        let pid = tab.project_id?;
        projects.iter().find(|p| p.id == pid && !p.hidden)
    };

    let mut entries: Vec<SidebarEntry> = Vec::new();
    let mut slot_of_project: BTreeMap<u32, usize> = BTreeMap::new();
    let mut projectless_slot: Option<usize> = None;
    for tab in tabs {
        let slot = match project_of(tab) {
            Some(project) => *slot_of_project.entry(project.id).or_insert_with(|| {
                entries.push(SidebarEntry::Project {
                    project: project.clone(),
                    tabs: Vec::new(),
                });
                entries.len() - 1
            }),
            None => *projectless_slot.get_or_insert_with(|| {
                entries.push(SidebarEntry::Projectless { tabs: Vec::new() });
                entries.len() - 1
            }),
        };
        match &mut entries[slot] {
            SidebarEntry::Project { tabs, .. } | SidebarEntry::Projectless { tabs } => {
                tabs.push(tab.clone())
            }
        }
    }
    entries
}

/// One place in the Terminals view the keyboard can reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SidebarItem {
    /// A Project group header, by Project id.
    Group(u32),
    /// A Terminal row, by Terminal id.
    Terminal(u32),
}

/// The group headers and Terminal rows in the order they are shown, skipping the rows of a
/// folded group. The projectless heading is a label, not a stop.
pub fn keyboard_order(entries: &[SidebarEntry], folded: &BTreeSet<u32>) -> Vec<SidebarItem> {
    let mut items = Vec::new();
    for entry in entries {
        if let SidebarEntry::Project { project, .. } = entry {
            items.push(SidebarItem::Group(project.id));
            if folded.contains(&project.id) {
                continue;
            }
        }
        items.extend(entry.tabs().iter().map(|tab| SidebarItem::Terminal(tab.id)));
    }
    items
}

/// Returns all Terminals in sidebar display order (`Mod+PageUp` / `Mod+PageDown`).
pub fn sidebar_order(entries: &[SidebarEntry]) -> Vec<TerminalTab> {
    entries
        .iter()
        .flat_map(|entry| entry.tabs().iter().cloned())
        .collect()
}

/// Whether a Terminal's row offers Add as Project: it has a shell, is in no Project, and is not
/// in the home folder, which is never a Project.
pub fn offers_add_as_project(tab: &TerminalTab) -> bool {
    offers_add_as_project_with_home(tab, home_dir())
}

fn offers_add_as_project_with_home(tab: &TerminalTab, home: Option<&str>) -> bool {
    if tab.project_id.is_some() || tab.shell_id.is_none() {
        return false;
    }
    // A Terminal whose folder is not known yet starts in the home folder.
    tab.folder.as_deref().is_some_and(|folder| {
        let folder = folder.trim_end_matches(['/', '\\']);
        readable_path_with_home(folder, home) != "~"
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
    readable_path_with_home(path, home_dir())
}

fn home_dir() -> Option<&'static str> {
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
    home.as_deref()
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

    fn ids(tabs: &[TerminalTab]) -> Vec<u32> {
        tabs.iter().map(|t| t.id).collect()
    }

    #[test]
    fn a_project_with_one_terminal_is_a_group_of_one() {
        let projects = vec![project(10, "oxide")];
        let entries = sidebar_entries(&[tab(1, Some(10))], &projects);
        assert_eq!(entries.len(), 1);
        match &entries[0] {
            SidebarEntry::Project { project, tabs } => {
                assert_eq!(project.id, 10);
                assert_eq!(ids(tabs), [1]);
            }
            other => panic!("expected a Project group, got {other:?}"),
        }
    }

    #[test]
    fn groups_sit_where_their_oldest_terminal_is_and_rows_keep_creation_order() {
        let projects = vec![project(10, "oxide"), project(20, "site")];
        let tabs = vec![
            tab(1, None),
            tab(2, Some(20)),
            tab(3, Some(10)),
            tab(4, None),
            tab(5, Some(20)),
        ];
        let entries = sidebar_entries(&tabs, &projects);
        let shape: Vec<(Option<u32>, Vec<u32>)> = entries
            .iter()
            .map(|entry| match entry {
                SidebarEntry::Project { project, tabs } => (Some(project.id), ids(tabs)),
                SidebarEntry::Projectless { tabs } => (None, ids(tabs)),
            })
            .collect();
        assert_eq!(
            shape,
            [
                (None, vec![1, 4]),
                (Some(20), vec![2, 5]),
                (Some(10), vec![3]),
            ]
        );
        assert_eq!(ids(&sidebar_order(&entries)), [1, 4, 2, 5, 3]);
    }

    #[test]
    fn a_hidden_or_unknown_project_leaves_its_terminal_projectless() {
        let mut hidden = project(10, "oxide");
        hidden.hidden = true;
        let entries = sidebar_entries(&[tab(1, Some(10)), tab(2, Some(99))], &[hidden]);
        assert!(matches!(
            entries.as_slice(),
            [SidebarEntry::Projectless { tabs }] if ids(tabs) == [1, 2]
        ));
    }

    #[test]
    fn add_as_project_is_not_offered_for_the_home_folder() {
        let home = Some("/home/alice");
        let mut row = tab(1, None);
        row.shell_id = Some(7);

        row.folder = Some("/home/alice/dev/app".into());
        assert!(offers_add_as_project_with_home(&row, home));
        row.folder = Some("/home/alice".into());
        assert!(!offers_add_as_project_with_home(&row, home));
        row.folder = Some("/home/alice/".into());
        assert!(!offers_add_as_project_with_home(&row, home));
        // A Terminal with no folder yet starts in the home folder.
        row.folder = None;
        assert!(!offers_add_as_project_with_home(&row, home));

        row.folder = Some("/home/alice/dev/app".into());
        row.project_id = Some(10);
        assert!(
            !offers_add_as_project_with_home(&row, home),
            "already in a Project"
        );
        row.project_id = None;
        row.shell_id = None;
        assert!(!offers_add_as_project_with_home(&row, home), "no shell yet");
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
}
