//! Ranking and fuzzy/substring filtering for the New Terminal picker.

use std::cmp::Ordering;

use oxide_core::{ProjectSummary, RemoteProject, SshHostTarget};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteActionId {
    AddFolder,
    NewProject,
    CloneUrl,
    CloneGithub,
}

#[derive(Debug, Clone, Copy)]
pub struct PaletteAction {
    pub id: PaletteActionId,
    pub label: &'static str,
}

pub const PALETTE_ACTIONS: &[PaletteAction] = &[
    PaletteAction {
        id: PaletteActionId::AddFolder,
        label: "Add a local folder as a Project",
    },
    PaletteAction {
        id: PaletteActionId::NewProject,
        label: "Create a new Project (git init)",
    },
    PaletteAction {
        id: PaletteActionId::CloneUrl,
        label: "Clone a repository from a Git URL",
    },
    PaletteAction {
        id: PaletteActionId::CloneGithub,
        label: "Clone one of your GitHub repositories",
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerSshHost {
    pub target: SshHostTarget,
    pub connection_key: String,
    pub alias: String,
    pub detail: String,
    pub connected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerRow {
    Home,
    RemoteProject(RemoteProject),
    Project(ProjectSummary),
    SshHost(PickerSshHost),
}

/// Lower is better; `None` when `query` is not found (prefix -> substring -> subsequence).
pub fn score(text: &str, query: &str) -> Option<usize> {
    let haystack = text.to_ascii_lowercase();
    if haystack.starts_with(query) {
        return Some(0);
    }
    if haystack.contains(query) {
        return Some(1);
    }
    let mut rest = haystack.as_str();
    for ch in query.chars() {
        let idx = rest.find(ch)?;
        rest = &rest[idx + ch.len_utf8()..];
    }
    Some(2)
}

fn by_recency(a: &ProjectSummary, b: &ProjectSummary) -> Ordering {
    match (a.last_used.as_deref(), b.last_used.as_deref()) {
        (Some(left), Some(right)) if left != right => right.cmp(left),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        _ => a
            .name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.id.cmp(&b.id)),
    }
}

/// Returns picker rows for `query`: Home first, then MRU visible/present Projects, then never-used alphabetically.
pub fn picker_rows(projects: &[ProjectSummary], query: &str) -> Vec<PickerRow> {
    picker_rows_with_ssh(projects, &[], query)
}

/// Returns picker rows for `query`: Home first, then MRU Projects, then SSH hosts (connected first).
pub fn picker_rows_with_ssh(
    projects: &[ProjectSummary],
    ssh_hosts: &[PickerSshHost],
    query: &str,
) -> Vec<PickerRow> {
    picker_rows_with_remote(projects, &[], ssh_hosts, query)
}

/// Returns picker rows including discovered remote SSH projects. When `remote_projects` is
/// non-empty, they appear right after Home (before local Projects and SSH hosts).
pub fn picker_rows_with_remote(
    projects: &[ProjectSummary],
    remote_projects: &[RemoteProject],
    ssh_hosts: &[PickerSshHost],
    query: &str,
) -> Vec<PickerRow> {
    let q = query.trim().to_ascii_lowercase();
    let mut candidates: Vec<&ProjectSummary> = projects
        .iter()
        .filter(|p| !p.hidden && !p.missing)
        .collect();
    candidates.sort_by(|a, b| by_recency(a, b));

    let mut ssh_candidates: Vec<&PickerSshHost> = ssh_hosts.iter().collect();
    ssh_candidates.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| {
                a.alias
                    .to_ascii_lowercase()
                    .cmp(&b.alias.to_ascii_lowercase())
            })
            .then_with(|| a.connection_key.cmp(&b.connection_key))
    });

    if q.is_empty() {
        let mut rows =
            Vec::with_capacity(1 + remote_projects.len() + candidates.len() + ssh_candidates.len());
        rows.push(PickerRow::Home);
        rows.extend(
            remote_projects
                .iter()
                .cloned()
                .map(PickerRow::RemoteProject),
        );
        rows.extend(candidates.into_iter().cloned().map(PickerRow::Project));
        rows.extend(ssh_candidates.into_iter().cloned().map(PickerRow::SshHost));
        return rows;
    }

    let home_match = score("home", &q).or_else(|| score("~", &q));
    let mut matched: Vec<(usize, usize, PickerRow)> = Vec::new();
    for (index, project) in remote_projects.iter().enumerate() {
        let by_name = score(&project.name, &q);
        let by_path = score(&project.path, &q);
        if let Some(rank) = by_name.or_else(|| by_path.map(|r| 10 + r)) {
            matched.push((rank, index, PickerRow::RemoteProject(project.clone())));
        }
    }
    let local_offset = remote_projects.len() + 500;
    for (index, project) in candidates.into_iter().enumerate() {
        let by_name = score(&project.name, &q);
        let by_path = score(&project.path, &q);
        if let Some(rank) = by_name.or_else(|| by_path.map(|r| 10 + r)) {
            matched.push((
                rank,
                local_offset + index,
                PickerRow::Project(project.clone()),
            ));
        }
    }
    let ssh_offset = local_offset + candidates_len_hint(projects) + 1000;
    for (index, host) in ssh_candidates.into_iter().enumerate() {
        let by_alias = score(&host.alias, &q);
        let by_detail = score(&host.detail, &q);
        if let Some(rank) = by_alias.or_else(|| by_detail.map(|r| 10 + r)) {
            matched.push((rank, ssh_offset + index, PickerRow::SshHost(host.clone())));
        }
    }
    matched.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut rows = Vec::with_capacity(matched.len() + usize::from(home_match.is_some()));
    if home_match.is_some() {
        rows.push(PickerRow::Home);
    }
    rows.extend(matched.into_iter().map(|(_, _, row)| row));
    rows
}

fn candidates_len_hint(projects: &[ProjectSummary]) -> usize {
    projects.len()
}

/// Projects shown in the empty-terminal centre state: recently opened visible/present Projects
/// if any have been used, otherwise all visible/present Projects sorted alphabetically, capped at
/// `limit`. The boolean is `true` when showing recently opened Projects.
pub fn empty_state_projects(
    projects: &[ProjectSummary],
    limit: usize,
) -> (bool, Vec<ProjectSummary>) {
    let mut visible: Vec<&ProjectSummary> = projects
        .iter()
        .filter(|p| !p.hidden && !p.missing)
        .collect();
    let has_recent = visible.iter().any(|p| p.last_used.is_some());
    if has_recent {
        visible.retain(|p| p.last_used.is_some());
    }
    visible.sort_by(|a, b| by_recency(a, b));
    visible.truncate(limit);
    (has_recent, visible.into_iter().cloned().collect())
}

/// The row highlighted when the picker opens: the Project of the selected Terminal, so a new
/// Terminal there is one Enter away, else the first row (Home).
pub fn initial_highlight(rows: &[PickerRow], current_project: Option<u32>) -> usize {
    initial_highlight_with_ssh(rows, current_project, None)
}

/// The row highlighted when the picker opens: the Project or SSH host of the selected Terminal,
/// else the first row (Home).
pub fn initial_highlight_with_ssh(
    rows: &[PickerRow],
    current_project: Option<u32>,
    current_ssh_key: Option<&str>,
) -> usize {
    if let Some(id) = current_project
        && let Some(ix) = rows
            .iter()
            .position(|row| matches!(row, PickerRow::Project(p) if p.id == id))
    {
        return ix;
    }
    if let Some(key) = current_ssh_key
        && let Some(ix) = rows
            .iter()
            .position(|row| matches!(row, PickerRow::SshHost(h) if h.connection_key == key))
    {
        return ix;
    }
    0
}

pub fn match_actions(query: &str) -> Vec<PaletteAction> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return PALETTE_ACTIONS.to_vec();
    }
    PALETTE_ACTIONS
        .iter()
        .copied()
        .filter(|action| score(action.label, &q).is_some())
        .collect()
}

pub fn move_highlight(current: usize, count: usize, delta: isize) -> usize {
    if count == 0 {
        return 0;
    }
    ((current as isize + delta).rem_euclid(count as isize)) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: u32, name: &str, last_used: Option<&str>) -> ProjectSummary {
        ProjectSummary {
            id,
            name: name.to_string(),
            path: format!("/code/{name}"),
            hidden: false,
            missing: false,
            last_used: last_used.map(str::to_string),
        }
    }

    #[test]
    fn orders_home_then_mru_then_alphabetical() {
        let projects = vec![
            project(1, "zeta", None),
            project(2, "alpha", None),
            project(3, "beta", Some("2026-11-30T10:00:00Z")),
            project(4, "gamma", Some("2026-11-30T12:00:00Z")),
        ];
        let rows = picker_rows(&projects, "");
        assert_eq!(rows[0], PickerRow::Home);
        assert_eq!(rows[1], PickerRow::Project(projects[3].clone()));
        assert_eq!(rows[2], PickerRow::Project(projects[2].clone()));
        assert_eq!(rows[3], PickerRow::Project(projects[1].clone()));
        assert_eq!(rows[4], PickerRow::Project(projects[0].clone()));
    }

    #[test]
    fn highlights_the_project_of_the_selected_terminal() {
        let projects = vec![
            project(1, "alpha", Some("2026-11-30T12:00:00Z")),
            project(2, "oxide", Some("2026-11-30T10:00:00Z")),
        ];
        let rows = picker_rows(&projects, "");
        // Home, then alpha (used last), then oxide.
        assert_eq!(rows[2], PickerRow::Project(projects[1].clone()));
        assert_eq!(initial_highlight(&rows, Some(2)), 2);
        assert_eq!(initial_highlight(&rows, None), 0);
        assert_eq!(initial_highlight(&rows, Some(99)), 0);
    }

    #[test]
    fn filters_by_name_before_path() {
        let projects = vec![project(1, "other", None), project(2, "oxide", None)];
        let rows = picker_rows(&projects, "ox");
        assert_eq!(rows, vec![PickerRow::Project(projects[1].clone())]);
    }

    #[test]
    fn empty_state_prefers_recent_projects_and_falls_back_to_all_visible() {
        let mut hidden = project(10, "hidden", Some("2026-12-01T12:00:00Z"));
        hidden.hidden = true;
        let mut missing = project(11, "missing", Some("2026-12-01T12:00:00Z"));
        missing.missing = true;

        let mixed = vec![
            project(1, "zeta", None),
            project(2, "alpha", Some("2026-11-30T10:00:00Z")),
            project(3, "beta", Some("2026-11-30T12:00:00Z")),
            hidden.clone(),
            missing.clone(),
        ];
        let (has_recent, list) = empty_state_projects(&mixed, 8);
        assert!(has_recent);
        assert_eq!(list, vec![mixed[2].clone(), mixed[1].clone()]);

        let never_used = vec![
            project(1, "zeta", None),
            project(2, "alpha", None),
            hidden,
            missing,
        ];
        let (has_recent, list) = empty_state_projects(&never_used, 8);
        assert!(!has_recent);
        assert_eq!(list, vec![never_used[1].clone(), never_used[0].clone()]);

        let (has_recent, list) = empty_state_projects(&[], 8);
        assert!(!has_recent);
        assert!(list.is_empty());
    }

    fn ssh_host(alias: &str, detail: &str, connected: bool) -> PickerSshHost {
        let target = SshHostTarget::Oxide(alias.to_string());
        PickerSshHost {
            connection_key: target.connection_key(),
            target,
            alias: alias.to_string(),
            detail: detail.to_string(),
            connected,
        }
    }

    #[test]
    fn includes_ssh_hosts_filters_and_highlights_current_ssh_host() {
        let projects = vec![project(1, "oxide", None)];
        let ssh_hosts = vec![
            ssh_host("zeta-box", "alice@10.0.0.2", false),
            ssh_host("prod-api", "ubuntu@10.0.0.1", true),
        ];
        let rows = picker_rows_with_ssh(&projects, &ssh_hosts, "");
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0], PickerRow::Home);
        assert_eq!(rows[1], PickerRow::Project(projects[0].clone()));
        // Connected SSH host comes before disconnected SSH host
        assert_eq!(rows[2], PickerRow::SshHost(ssh_hosts[1].clone()));
        assert_eq!(rows[3], PickerRow::SshHost(ssh_hosts[0].clone()));

        // Highlight current SSH host when inside an SSH Terminal
        assert_eq!(
            initial_highlight_with_ssh(&rows, None, Some("oxide:prod-api")),
            2
        );

        // Filter matches SSH host by alias or detail
        let filtered = picker_rows_with_ssh(&projects, &ssh_hosts, "prod");
        assert_eq!(filtered, vec![PickerRow::SshHost(ssh_hosts[1].clone())]);
        let filtered_detail = picker_rows_with_ssh(&projects, &ssh_hosts, "10.0.0.2");
        assert_eq!(
            filtered_detail,
            vec![PickerRow::SshHost(ssh_hosts[0].clone())]
        );
    }
}
