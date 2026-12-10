//! The context menus of the Terminals view. A Terminal row and a Project group header name the
//! actions they share the same way and list them in the same order (ADR-0032).

use gpui_kit::SharedString;
use gpui_kit::component::IconName;

/// One line of a Terminals view context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarMenuItem {
    Rename,
    NewTerminalHere,
    AddAsProject,
    Reveal,
    CopyPath,
    CloseTerminal,
    CloseAllTerminals,
    Separator,
}

impl SidebarMenuItem {
    pub fn label(self) -> SharedString {
        match self {
            Self::Rename => "Rename…".into(),
            Self::NewTerminalHere => "New terminal here".into(),
            Self::AddAsProject => "Add as Project".into(),
            Self::Reveal => crate::shared::menu::reveal_label(),
            Self::CopyPath => "Copy path".into(),
            Self::CloseTerminal => "Close terminal".into(),
            Self::CloseAllTerminals => "Close all terminals".into(),
            Self::Separator => SharedString::default(),
        }
    }

    pub fn icon(self) -> Option<IconName> {
        match self {
            Self::NewTerminalHere => Some(IconName::Plus),
            Self::AddAsProject => Some(IconName::Folder),
            Self::Reveal => Some(IconName::ExternalLink),
            Self::CopyPath => Some(IconName::Copy),
            Self::CloseTerminal | Self::CloseAllTerminals => Some(IconName::Close),
            Self::Rename | Self::Separator => None,
        }
    }

    /// A short name for element ids.
    pub fn key(self) -> &'static str {
        match self {
            Self::Rename => "rename",
            Self::NewTerminalHere => "new",
            Self::AddAsProject => "add-project",
            Self::Reveal => "reveal",
            Self::CopyPath => "copy-path",
            Self::CloseTerminal => "close",
            Self::CloseAllTerminals => "close-all",
            Self::Separator => "separator",
        }
    }
}

/// The menu of a Terminal row. `in_project`: the Terminal is in a Project, which can be revealed;
/// `has_folder`: its folder is known, so its path can be copied.
pub fn terminal_row_menu(
    in_project: bool,
    has_folder: bool,
    offers_add_as_project: bool,
) -> Vec<SidebarMenuItem> {
    use SidebarMenuItem::*;
    let mut items = vec![Rename, NewTerminalHere];
    if offers_add_as_project {
        items.push(AddAsProject);
    }
    if in_project || has_folder {
        items.push(Separator);
        if in_project {
            items.push(Reveal);
        }
        if has_folder {
            items.push(CopyPath);
        }
    }
    items.extend([Separator, CloseTerminal]);
    items
}

/// The menu of a Project group header.
pub fn project_group_menu() -> Vec<SidebarMenuItem> {
    use SidebarMenuItem::*;
    vec![
        NewTerminalHere,
        Separator,
        Reveal,
        CopyPath,
        Separator,
        CloseAllTerminals,
    ]
}

#[cfg(test)]
mod tests {
    use super::SidebarMenuItem::*;
    use super::*;

    fn labels(items: &[SidebarMenuItem]) -> Vec<String> {
        items
            .iter()
            .filter(|item| **item != Separator)
            .map(|item| item.label().to_string())
            .collect()
    }

    #[test]
    fn a_terminal_row_and_its_project_group_share_names_and_order() {
        let row = labels(&terminal_row_menu(true, true, false));
        let group = labels(&project_group_menu());
        let reveal = crate::shared::menu::reveal_label().to_string();
        assert_eq!(
            row,
            [
                "Rename…",
                "New terminal here",
                &reveal,
                "Copy path",
                "Close terminal"
            ]
        );
        assert_eq!(
            group,
            [
                "New terminal here",
                &reveal,
                "Copy path",
                "Close all terminals"
            ]
        );
        let shared_in_row: Vec<&String> = row.iter().filter(|l| group.contains(l)).collect();
        let shared_in_group: Vec<&String> = group.iter().filter(|l| row.contains(l)).collect();
        assert_eq!(shared_in_row, shared_in_group);
    }

    #[test]
    fn a_projectless_row_offers_add_as_project_only_when_asked_and_never_reveal() {
        assert_eq!(
            terminal_row_menu(false, true, true),
            [
                Rename,
                NewTerminalHere,
                AddAsProject,
                Separator,
                CopyPath,
                Separator,
                CloseTerminal
            ]
        );
        assert_eq!(
            terminal_row_menu(false, false, false),
            [Rename, NewTerminalHere, Separator, CloseTerminal]
        );
    }
}
