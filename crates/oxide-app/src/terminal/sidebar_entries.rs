//! Sidebar Terminals view grouping by Project in creation order (ADR-0023).

use std::collections::{BTreeMap, BTreeSet};

use oxide_core::ProjectSummary;

use crate::workspace::model::TerminalTab;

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
}
