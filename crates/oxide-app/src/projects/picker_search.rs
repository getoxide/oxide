//! Ranking and fuzzy/substring filtering for the New Terminal picker.

use std::cmp::Ordering;

use oxide_core::ProjectSummary;

use crate::assets::LucideIcon;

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
    /// Ends with "…": every action asks for more input (a folder, a form) before it runs.
    pub label: &'static str,
    pub icon: LucideIcon,
}

pub const PALETTE_ACTIONS: &[PaletteAction] = &[
    PaletteAction {
        id: PaletteActionId::AddFolder,
        label: "Add local folder as Project…",
        icon: LucideIcon::FolderOpen,
    },
    PaletteAction {
        id: PaletteActionId::NewProject,
        label: "New Project…",
        icon: LucideIcon::FolderPlus,
    },
    PaletteAction {
        id: PaletteActionId::CloneUrl,
        label: "Clone from Git URL…",
        icon: LucideIcon::Link,
    },
    PaletteAction {
        id: PaletteActionId::CloneGithub,
        label: "Clone from GitHub…",
        icon: LucideIcon::Github,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerRow {
    Home,
    Project(ProjectSummary),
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

/// A group of picker rows under an optional heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerSectionId {
    /// The Project of the selected Terminal, alone, preselected.
    Current,
    /// Home and the other Projects, below the Current Project section.
    Other,
    /// Everything else: the whole list when there is no current Project, or the matches of a filter.
    All,
}

impl PickerSectionId {
    /// The heading shown above the section, if any.
    pub fn title(self) -> Option<&'static str> {
        match self {
            Self::Current => Some("Current Project"),
            Self::Other => Some("Other places"),
            Self::All => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerSection {
    pub id: PickerSectionId,
    pub rows: Vec<PickerRow>,
}

/// The picker's places for `query`, in sections. With an empty filter and a `current_project`
/// (the Project of the selected Terminal) that Project comes first in its own section, so the
/// first row, which the picker preselects, opens a Terminal where the user already is. Then Home,
/// the visible Projects from most to least recently used, and never-used ones alphabetically.
/// A filter ranks matches in one section.
pub fn picker_sections(
    projects: &[ProjectSummary],
    query: &str,
    current_project: Option<u32>,
) -> Vec<PickerSection> {
    let q = query.trim().to_ascii_lowercase();
    let mut candidates: Vec<&ProjectSummary> = projects
        .iter()
        .filter(|p| !p.hidden && !p.missing)
        .collect();
    candidates.sort_by(|a, b| by_recency(a, b));

    if q.is_empty() {
        let current = current_project
            .and_then(|id| candidates.iter().position(|p| p.id == id))
            .map(|ix| candidates.remove(ix));
        let mut rows = Vec::with_capacity(1 + candidates.len());
        rows.push(PickerRow::Home);
        rows.extend(candidates.into_iter().cloned().map(PickerRow::Project));
        return match current {
            Some(current) => vec![
                PickerSection {
                    id: PickerSectionId::Current,
                    rows: vec![PickerRow::Project(current.clone())],
                },
                PickerSection {
                    id: PickerSectionId::Other,
                    rows,
                },
            ],
            None => vec![PickerSection {
                id: PickerSectionId::All,
                rows,
            }],
        };
    }

    let home_match = score("home", &q).or_else(|| score("~", &q));
    let mut matched: Vec<(usize, usize, PickerRow)> = candidates
        .into_iter()
        .enumerate()
        .filter_map(|(index, project)| {
            let by_name = score(&project.name, &q);
            let by_path = score(&project.path, &q);
            let rank = by_name.or_else(|| by_path.map(|r| 10 + r))?;
            Some((rank, index, PickerRow::Project(project.clone())))
        })
        .collect();
    matched.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut rows = Vec::with_capacity(matched.len() + usize::from(home_match.is_some()));
    if home_match.is_some() {
        rows.push(PickerRow::Home);
    }
    rows.extend(matched.into_iter().map(|(_, _, row)| row));
    vec![PickerSection {
        id: PickerSectionId::All,
        rows,
    }]
}

/// The rows of [`picker_sections`] in display order, as the highlight counts them.
pub fn picker_rows(
    projects: &[ProjectSummary],
    query: &str,
    current_project: Option<u32>,
) -> Vec<PickerRow> {
    picker_sections(projects, query, current_project)
        .into_iter()
        .flat_map(|section| section.rows)
        .collect()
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
        let rows = picker_rows(&projects, "", None);
        assert_eq!(rows[0], PickerRow::Home);
        assert_eq!(rows[1], PickerRow::Project(projects[3].clone()));
        assert_eq!(rows[2], PickerRow::Project(projects[2].clone()));
        assert_eq!(rows[3], PickerRow::Project(projects[1].clone()));
        assert_eq!(rows[4], PickerRow::Project(projects[0].clone()));
    }

    #[test]
    fn puts_the_current_project_first_in_its_own_section() {
        let projects = vec![
            project(1, "alpha", Some("2026-11-30T12:00:00Z")),
            project(2, "oxide", Some("2026-11-30T10:00:00Z")),
        ];
        let sections = picker_sections(&projects, "", Some(2));
        assert_eq!(
            sections,
            vec![
                PickerSection {
                    id: PickerSectionId::Current,
                    rows: vec![PickerRow::Project(projects[1].clone())],
                },
                PickerSection {
                    id: PickerSectionId::Other,
                    rows: vec![PickerRow::Home, PickerRow::Project(projects[0].clone())],
                },
            ]
        );
        assert_eq!(PickerSectionId::Current.title(), Some("Current Project"));
    }

    #[test]
    fn has_no_current_section_without_a_known_current_project_or_with_a_filter() {
        let projects = vec![project(1, "alpha", None), project(2, "oxide", None)];
        for (query, current) in [("", None), ("", Some(99)), ("ox", Some(2))] {
            let sections = picker_sections(&projects, query, current);
            assert_eq!(sections.len(), 1, "{query:?} {current:?}");
            assert_eq!(sections[0].id, PickerSectionId::All);
        }
    }

    #[test]
    fn each_action_has_its_own_icon_and_an_ellipsis_for_the_input_it_asks_for() {
        let labels: Vec<&str> = PALETTE_ACTIONS.iter().map(|action| action.label).collect();
        assert_eq!(
            labels,
            [
                "Add local folder as Project…",
                "New Project…",
                "Clone from Git URL…",
                "Clone from GitHub…",
            ]
        );
        let icons: std::collections::HashSet<LucideIcon> =
            PALETTE_ACTIONS.iter().map(|action| action.icon).collect();
        assert_eq!(icons.len(), PALETTE_ACTIONS.len(), "one icon per action");
    }

    #[test]
    fn filters_by_name_before_path() {
        let projects = vec![project(1, "other", None), project(2, "oxide", None)];
        let rows = picker_rows(&projects, "ox", None);
        assert_eq!(rows, vec![PickerRow::Project(projects[1].clone())]);
    }
}
