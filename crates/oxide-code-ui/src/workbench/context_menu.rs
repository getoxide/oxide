//! Right-click context menu for the Code editor.

use gpui_kit::component::input::{Copy, Cut, Paste};
use gpui_kit::component::native_menu::NativeMenu;

use super::*;

gpui_kit::actions!(
    oxide_code_ui,
    [CopyActiveFilePath, CopyActiveFileRelativePath]
);

/// Snapshot of buffer and language server state used to enable or disable editor context menu items.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EditorContextMenuState {
    pub readonly: bool,
    pub has_selection: bool,
    pub has_definition: bool,
    pub has_type_definition: bool,
    pub has_implementation: bool,
    pub has_references: bool,
    pub has_rename: bool,
    pub has_quick_fix: bool,
    pub has_format_document: bool,
    pub has_format_selection: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorContextMenuAction {
    GoToDefinition,
    GoToTypeDefinition,
    GoToImplementation,
    FindReferences,
    RenameSymbol,
    QuickFix,
    FormatDocument,
    FormatSelection,
    Cut,
    Copy,
    Paste,
    CopyPath,
    CopyRelativePath,
    RevealInFilesView,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorContextMenuItem {
    Separator,
    Item {
        label: &'static str,
        disabled: bool,
        action: EditorContextMenuAction,
    },
}

/// Computes the structured items and enabled/disabled states for the editor right-click menu.
pub fn editor_context_menu_items(state: &EditorContextMenuState) -> Vec<EditorContextMenuItem> {
    let editable = !state.readonly;
    let item = |label: &'static str, enabled: bool, action: EditorContextMenuAction| {
        EditorContextMenuItem::Item {
            label,
            disabled: !enabled,
            action,
        }
    };
    vec![
        item(
            "Go to Definition",
            state.has_definition,
            EditorContextMenuAction::GoToDefinition,
        ),
        item(
            "Go to Type Definition",
            state.has_type_definition,
            EditorContextMenuAction::GoToTypeDefinition,
        ),
        item(
            "Go to Implementation",
            state.has_implementation,
            EditorContextMenuAction::GoToImplementation,
        ),
        item(
            "Find All References",
            state.has_references,
            EditorContextMenuAction::FindReferences,
        ),
        item(
            "Rename Symbol",
            editable && state.has_rename,
            EditorContextMenuAction::RenameSymbol,
        ),
        item(
            "Quick Fix",
            editable && state.has_quick_fix,
            EditorContextMenuAction::QuickFix,
        ),
        EditorContextMenuItem::Separator,
        item(
            "Format Document",
            editable && state.has_format_document,
            EditorContextMenuAction::FormatDocument,
        ),
        item(
            "Format Selection",
            editable && state.has_selection && state.has_format_selection,
            EditorContextMenuAction::FormatSelection,
        ),
        EditorContextMenuItem::Separator,
        item("Cut", editable, EditorContextMenuAction::Cut),
        item("Copy", true, EditorContextMenuAction::Copy),
        item("Paste", editable, EditorContextMenuAction::Paste),
        EditorContextMenuItem::Separator,
        item("Copy Path", true, EditorContextMenuAction::CopyPath),
        item(
            "Copy Relative Path",
            true,
            EditorContextMenuAction::CopyRelativePath,
        ),
        item(
            "Reveal in Files view",
            true,
            EditorContextMenuAction::RevealInFilesView,
        ),
    ]
}

fn action_for_item(action: EditorContextMenuAction) -> Box<dyn gpui_kit::Action> {
    match action {
        EditorContextMenuAction::GoToDefinition => Box::new(GoToDefinition),
        EditorContextMenuAction::GoToTypeDefinition => Box::new(GoToTypeDefinition),
        EditorContextMenuAction::GoToImplementation => Box::new(GoToImplementation),
        EditorContextMenuAction::FindReferences => Box::new(FindReferences),
        EditorContextMenuAction::RenameSymbol => Box::new(RenameSymbol),
        EditorContextMenuAction::QuickFix => Box::new(QuickFix),
        EditorContextMenuAction::FormatDocument => Box::new(FormatDocument),
        EditorContextMenuAction::FormatSelection => Box::new(FormatSelection),
        EditorContextMenuAction::Cut => Box::new(Cut),
        EditorContextMenuAction::Copy => Box::new(Copy),
        EditorContextMenuAction::Paste => Box::new(Paste),
        EditorContextMenuAction::CopyPath => Box::new(CopyActiveFilePath),
        EditorContextMenuAction::CopyRelativePath => Box::new(CopyActiveFileRelativePath),
        EditorContextMenuAction::RevealInFilesView => Box::new(RevealInFilesView),
    }
}

/// Builds the structured right-click context menu for the Code editor.
pub fn build_editor_context_menu(
    mut menu: NativeMenu,
    state: &EditorContextMenuState,
) -> NativeMenu {
    for entry in editor_context_menu_items(state) {
        menu = match entry {
            EditorContextMenuItem::Separator => menu.separator(),
            EditorContextMenuItem::Item {
                label,
                disabled,
                action,
            } => menu.menu_with_disabled(label, disabled, action_for_item(action)),
        };
    }
    menu
}

impl CodeWorkbenchView {
    pub(super) fn editor_context_menu_state(
        &self,
        tab: &EditorTab,
        cx: &App,
    ) -> EditorContextMenuState {
        let trusted = self.trust_state == ProjectTrustState::Trusted;
        let srv = trusted
            .then(|| self.server_language_for(&tab.effective_language()))
            .flatten();
        let ready = srv
            .as_deref()
            .is_some_and(|s| self.lsp.state_for(s).status == LanguageServerStatus::Ready);
        let has_selection = !tab.buffer.editor_state.read(cx).selected_range().is_empty();
        let srv_ref = ready.then_some(srv.as_deref()).flatten();

        EditorContextMenuState {
            readonly: tab.truncated,
            has_selection,
            has_definition: srv_ref.is_some(),
            has_type_definition: srv_ref.is_some_and(|s| self.lsp.supports_type_definition(s)),
            has_implementation: srv_ref.is_some_and(|s| self.lsp.supports_implementation(s)),
            has_references: srv_ref.is_some_and(|s| self.lsp.supports_references(s)),
            has_rename: srv_ref.is_some_and(|s| self.lsp.rename_support(s).is_some_and(|(r, _)| r)),
            has_quick_fix: srv_ref.is_some(),
            has_format_document: srv_ref.is_some_and(|s| self.lsp.supports_formatting(s)),
            has_format_selection: srv_ref.is_some_and(|s| self.lsp.supports_range_formatting(s)),
        }
    }

    pub(super) fn on_copy_active_file_path_action(
        &mut self,
        _: &CopyActiveFilePath,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rel_path) = self.model.active_path() else {
            return;
        };
        let full_path = self.full_path_for(rel_path);
        cx.write_to_clipboard(ClipboardItem::new_string(full_path));
    }

    pub(super) fn on_copy_active_file_relative_path_action(
        &mut self,
        _: &CopyActiveFileRelativePath,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rel_path) = self.model.active_path() else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(rel_path.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item_states(state: &EditorContextMenuState) -> Vec<(&'static str, bool)> {
        editor_context_menu_items(state)
            .into_iter()
            .filter_map(|item| match item {
                EditorContextMenuItem::Item {
                    label, disabled, ..
                } => Some((label, disabled)),
                EditorContextMenuItem::Separator => None,
            })
            .collect()
    }

    #[test]
    fn context_menu_enables_all_items_when_editable_with_selection_and_full_lsp() {
        let state = EditorContextMenuState {
            readonly: false,
            has_selection: true,
            has_definition: true,
            has_type_definition: true,
            has_implementation: true,
            has_references: true,
            has_rename: true,
            has_quick_fix: true,
            has_format_document: true,
            has_format_selection: true,
        };
        assert_eq!(
            item_states(&state),
            vec![
                ("Go to Definition", false),
                ("Go to Type Definition", false),
                ("Go to Implementation", false),
                ("Find All References", false),
                ("Rename Symbol", false),
                ("Quick Fix", false),
                ("Format Document", false),
                ("Format Selection", false),
                ("Cut", false),
                ("Copy", false),
                ("Paste", false),
                ("Copy Path", false),
                ("Copy Relative Path", false),
                ("Reveal in Files view", false),
            ]
        );
    }

    #[test]
    fn context_menu_disables_mutating_items_when_readonly_and_missing_caps() {
        let state = EditorContextMenuState {
            readonly: true,
            has_selection: true,
            has_definition: true,
            has_type_definition: false,
            has_implementation: false,
            has_references: true,
            has_rename: true,
            has_quick_fix: true,
            has_format_document: true,
            has_format_selection: true,
        };
        let states = item_states(&state);
        let lookup = |name: &str| states.iter().find(|(l, _)| *l == name).unwrap().1;

        assert!(!lookup("Go to Definition"));
        assert!(lookup("Go to Type Definition"));
        assert!(lookup("Go to Implementation"));
        assert!(!lookup("Find All References"));
        assert!(lookup("Rename Symbol"));
        assert!(lookup("Quick Fix"));
        assert!(lookup("Format Document"));
        assert!(lookup("Format Selection"));
        assert!(lookup("Cut"));
        assert!(!lookup("Copy"));
        assert!(lookup("Paste"));
        assert!(!lookup("Copy Path"));
        assert!(!lookup("Copy Relative Path"));
        assert!(!lookup("Reveal in Files view"));
    }

    #[test]
    fn context_menu_disables_format_selection_but_allows_line_cut_and_copy_without_selection() {
        let state = EditorContextMenuState {
            readonly: false,
            has_selection: false,
            has_format_document: true,
            has_format_selection: true,
            ..Default::default()
        };
        let states = item_states(&state);
        let lookup = |name: &str| states.iter().find(|(l, _)| *l == name).unwrap().1;

        assert!(!lookup("Format Document"));
        assert!(lookup("Format Selection"));
        assert!(!lookup("Cut"));
        assert!(!lookup("Copy"));
        assert!(!lookup("Paste"));
    }

    #[test]
    fn context_menu_disables_cut_but_allows_copy_when_readonly_without_selection() {
        let state = EditorContextMenuState {
            readonly: true,
            has_selection: false,
            ..Default::default()
        };
        let states = item_states(&state);
        let lookup = |name: &str| states.iter().find(|(l, _)| *l == name).unwrap().1;

        assert!(lookup("Cut"));
        assert!(!lookup("Copy"));
        assert!(lookup("Paste"));
    }
}
