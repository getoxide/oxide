//! Oxide keyboard actions, customizable bindings, Terminal priority, and native menu bar.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::input::{
    Copy as InputCopy, Cut as InputCut, Paste as InputPaste, Redo as InputRedo,
    SelectAll as InputSelectAll, Undo as InputUndo,
};
use gpui_kit::{
    Action, App, Global, KeyBinding, KeyBindingContextPredicate, Keystroke, Menu, MenuItem,
    OsAction, actions,
};
use serde::{Deserialize, Serialize};

use crate::preferences;
use crate::storage::UiStorage;

actions!(
    oxide,
    [
        OpenSettings,
        CheckForUpdates,
        ToggleSidebar,
        ToggleTools,
        NewTerminalPicker,
        NewRemoteTerminalPicker,
        PickerGithubHome,
        PickerGithubEnd,
        NewTerminal,
        CloseTerminal,
        DetachTerminal,
        PreviousTerminal,
        NextTerminal,
        NextAttentionTerminal,
        SelectTerminal1,
        SelectTerminal2,
        SelectTerminal3,
        SelectTerminal4,
        SelectTerminal5,
        SelectTerminal6,
        SelectTerminal7,
        SelectTerminal8,
        SelectTerminal9,
        OpenFiles,
        OpenIssues,
        OpenPullRequests,
        CommandPalette,
        CommandPaletteUp,
        CommandPaletteDown,
        CommandPalettePageUp,
        CommandPalettePageDown,
        CommandPaletteHome,
        CommandPaletteEnd,
        FocusNextRegion,
        FocusPreviousRegion,
        FocusTerminalsView,
        FocusTerminalHalf,
        FocusCodeHalf,
        ToggleCentreHalf,
        ToggleMaximizeHalf,
        SaveFile,
        SaveAllFiles,
        CloseFileTab,
        ReopenClosedTab,
        NextFileTab,
        PreviousFileTab,
        PinFileTab,
        SelectFileTab1,
        SelectFileTab2,
        SelectFileTab3,
        SelectFileTab4,
        SelectFileTab5,
        SelectFileTab6,
        SelectFileTab7,
        SelectFileTab8,
        SelectFileTab9,
        TogglePreview,
        ToggleSplitPreview,
        ToggleSplitFocus,
        SplitEditorRight,
        FocusNextEditorGroup,
        FocusPreviousEditorGroup,
        MoveTabToOtherGroup,
        OpenLanguagePopover,
        OpenIndentationPopover,
        QuickOpen,
        RevealInFilesView,
        FindInFile,
        FindAndReplace,
        SearchInFiles,
        ReplaceInFiles,
        ToggleLineComment,
        ToggleBlockComment,
        MoveLineUp,
        MoveLineDown,
        DuplicateLineUp,
        DuplicateLineDown,
        DeleteLine,
        InsertLineBelow,
        InsertLineAbove,
        SelectLine,
        JoinLines,
        ExpandSelection,
        ShrinkSelection,
        AddCursorAbove,
        AddCursorBelow,
        SelectNextOccurrence,
        SelectAllOccurrences,
        UndoCursor,
        SortLinesAscending,
        SortLinesDescending,
        Fold,
        Unfold,
        FoldAll,
        UnfoldAll,
        TriggerCompletions,
        NextProblem,
        PreviousProblem,
        NextChange,
        PreviousChange,
        PeekDiffHunk,
        RevertHunk,
        QuickFix,
        JumpToMatchingBracket,
        GoToDefinition,
        FindReferences,
        GoToImplementation,
        GoToTypeDefinition,
        WorkspaceSymbols,
        ShowHover,
        NavigateBack,
        NavigateForward,
        GoToLine,
        GoToSymbol,
        RenameSymbol,
        FormatDocument,
        FormatSelection,
        TriggerSignatureHelp,
        CodeBackspace,
        CodeIndent,
        CodeOutdent,
        Quit,
        TerminalTab,
        TerminalTabPrev,
        SettingsTab,
        SettingsTabPrev,
        SearchSettings,
        TerminalZoomIn,
        TerminalZoomOut,
        TerminalZoomReset,
        SwitchTerminalBranch,
        FormatBold,
        FormatItalic,
        FormatCode,
        FormatLink,
        FormatHeading,
        FormatQuote,
        FormatNumberedList,
        FormatBulletedList,
        FormatTaskList,
    ]
);

pub const WORKSPACE_CONTEXT: &str = "OxideWorkspace";
pub const TERMINAL_CONTEXT: &str = "OxideTerminal";
pub const CODE_CONTEXT: &str = "OxideCode";
/// The text field of a Markdown editor: issue and pull request descriptions and comments.
pub const MARKDOWN_EDITOR_CONTEXT: &str = "OxideMarkdownEditor";
pub const SETTINGS_CONTEXT: &str = "OxideSettings";
/// The workspace while Settings cover it, wherever the focus is.
pub const SETTINGS_OPEN_CONTEXT: &str = "OxideSettingsOpen";
pub const SHORTCUT_RECORDER_CONTEXT: &str = "OxideShortcutRecorder";
pub const COMMAND_PALETTE_CONTEXT: &str = "OxideCommandPalette";
pub const PICKER_CLONE_GITHUB_CONTEXT: &str = "OxidePickerCloneGithub";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShortcutActionId {
    OpenSettings,
    ToggleSidebar,
    ToggleTools,
    NewTerminalPicker,
    NewRemoteTerminalPicker,
    NewTerminal,
    CloseTerminal,
    DetachTerminal,
    PreviousTerminal,
    NextTerminal,
    NextAttentionTerminal,
    SelectTerminal1,
    SelectTerminal2,
    SelectTerminal3,
    SelectTerminal4,
    SelectTerminal5,
    SelectTerminal6,
    SelectTerminal7,
    SelectTerminal8,
    SelectTerminal9,
    OpenFiles,
    OpenIssues,
    OpenPullRequests,
    CommandPalette,
    FocusNextRegion,
    FocusPreviousRegion,
    FocusTerminalsView,
    FocusTerminalHalf,
    FocusCodeHalf,
    ToggleCentreHalf,
    ToggleMaximizeHalf,
    SaveFile,
    SaveAllFiles,
    CloseFileTab,
    ReopenClosedTab,
    NextFileTab,
    PreviousFileTab,
    PinFileTab,
    SelectFileTab1,
    SelectFileTab2,
    SelectFileTab3,
    SelectFileTab4,
    SelectFileTab5,
    SelectFileTab6,
    SelectFileTab7,
    SelectFileTab8,
    SelectFileTab9,
    TogglePreview,
    ToggleSplitPreview,
    ToggleSplitFocus,
    SplitEditorRight,
    FocusNextEditorGroup,
    FocusPreviousEditorGroup,
    MoveTabToOtherGroup,
    OpenLanguagePopover,
    OpenIndentationPopover,
    QuickOpen,
    RevealInFilesView,
    FindInFile,
    FindAndReplace,
    SearchInFiles,
    ReplaceInFiles,
    ToggleLineComment,
    ToggleBlockComment,
    MoveLineUp,
    MoveLineDown,
    DuplicateLineUp,
    DuplicateLineDown,
    DeleteLine,
    InsertLineBelow,
    InsertLineAbove,
    SelectLine,
    JoinLines,
    ExpandSelection,
    ShrinkSelection,
    AddCursorAbove,
    AddCursorBelow,
    SelectNextOccurrence,
    SelectAllOccurrences,
    UndoCursor,
    SortLinesAscending,
    SortLinesDescending,
    Fold,
    Unfold,
    FoldAll,
    UnfoldAll,
    TriggerCompletions,
    NextProblem,
    PreviousProblem,
    NextChange,
    PreviousChange,
    PeekDiffHunk,
    RevertHunk,
    QuickFix,
    JumpToMatchingBracket,
    GoToDefinition,
    FindReferences,
    GoToImplementation,
    GoToTypeDefinition,
    WorkspaceSymbols,
    ShowHover,
    NavigateBack,
    NavigateForward,
    GoToLine,
    GoToSymbol,
    RenameSymbol,
    FormatDocument,
    FormatSelection,
    TriggerSignatureHelp,
    TerminalZoomIn,
    TerminalZoomOut,
    TerminalZoomReset,
    SwitchTerminalBranch,
    FormatBold,
    FormatItalic,
    FormatCode,
    FormatLink,
    FormatHeading,
    FormatQuote,
    FormatNumberedList,
    FormatBulletedList,
    FormatTaskList,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutCategory {
    Navigation,
    ProjectsAndTerminals,
    SurfacesAndPanels,
    Code,
    Formatting,
}

impl ShortcutCategory {
    pub const ALL: [Self; 5] = [
        Self::Navigation,
        Self::ProjectsAndTerminals,
        Self::SurfacesAndPanels,
        Self::Code,
        Self::Formatting,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Navigation => "Navigation",
            Self::ProjectsAndTerminals => "Projects & Terminals",
            Self::SurfacesAndPanels => "Surfaces & Panels",
            Self::Code => "Code",
            Self::Formatting => "Formatting",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutScope {
    Global,
    Code,
    Terminal,
    /// The text field of a Markdown editor.
    Markdown,
}

impl ShortcutScope {
    /// Whether the shortcut can act while a Terminal has the focus.
    pub fn reaches_terminal(self) -> bool {
        matches!(self, Self::Global | Self::Terminal)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ShortcutSpec {
    pub id: ShortcutActionId,
    pub category: ShortcutCategory,
    pub label: &'static str,
    pub default_binding: &'static str,
    pub scope: ShortcutScope,
}

pub const SHORTCUT_SPECS: &[ShortcutSpec] = &[
    ShortcutSpec {
        id: ShortcutActionId::OpenSettings,
        category: ShortcutCategory::Navigation,
        label: "Open Settings",
        default_binding: "Mod+,",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::CommandPalette,
        category: ShortcutCategory::Navigation,
        label: "Open Command Palette",
        default_binding: "Mod+Shift+P",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::FocusNextRegion,
        category: ShortcutCategory::Navigation,
        label: "Focus next region",
        default_binding: "F6",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::FocusPreviousRegion,
        category: ShortcutCategory::Navigation,
        label: "Focus previous region",
        default_binding: "Shift+F6",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::FocusTerminalsView,
        category: ShortcutCategory::Navigation,
        label: "Focus Terminals",
        default_binding: "Mod+Shift+U",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::FocusTerminalHalf,
        category: ShortcutCategory::Navigation,
        label: "Focus Terminal half",
        default_binding: "Mod+Shift+J",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::FocusCodeHalf,
        category: ShortcutCategory::Navigation,
        label: "Focus Code half",
        default_binding: "Mod+Shift+D",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::ToggleCentreHalf,
        category: ShortcutCategory::Navigation,
        label: "Switch between Terminal and Code halves",
        default_binding: "Mod+Shift+R",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::ToggleSidebar,
        category: ShortcutCategory::Navigation,
        label: "Toggle sidebar",
        default_binding: "Mod+Shift+B",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::ToggleTools,
        category: ShortcutCategory::Navigation,
        label: "Toggle right dock",
        default_binding: "Mod+\\",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::NewTerminalPicker,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "New terminal",
        default_binding: "Mod+N",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::NewRemoteTerminalPicker,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "New remote SSH terminal",
        default_binding: "Mod+Shift+N",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::NewTerminal,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "New terminal beside the selected one",
        default_binding: "Mod+Shift+T",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::CloseTerminal,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Close terminal",
        default_binding: "Mod+Shift+W",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::DetachTerminal,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Detach SSH session",
        default_binding: "Mod+Alt+D",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::PreviousTerminal,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Previous terminal",
        default_binding: "Mod+PageUp",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::NextTerminal,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Next terminal",
        default_binding: "Mod+PageDown",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::NextAttentionTerminal,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Next terminal needing attention",
        default_binding: "Mod+Shift+A",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectTerminal1,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Select terminal 1",
        default_binding: "Mod+1",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectTerminal2,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Select terminal 2",
        default_binding: "Mod+2",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectTerminal3,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Select terminal 3",
        default_binding: "Mod+3",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectTerminal4,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Select terminal 4",
        default_binding: "Mod+4",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectTerminal5,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Select terminal 5",
        default_binding: "Mod+5",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectTerminal6,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Select terminal 6",
        default_binding: "Mod+6",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectTerminal7,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Select terminal 7",
        default_binding: "Mod+7",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectTerminal8,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Select terminal 8",
        default_binding: "Mod+8",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectTerminal9,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Select terminal 9",
        default_binding: "Mod+9",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::TerminalZoomIn,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Zoom in terminal",
        default_binding: "Mod++",
        scope: ShortcutScope::Terminal,
    },
    ShortcutSpec {
        id: ShortcutActionId::TerminalZoomOut,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Zoom out terminal",
        default_binding: "Mod+-",
        scope: ShortcutScope::Terminal,
    },
    ShortcutSpec {
        id: ShortcutActionId::TerminalZoomReset,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Reset terminal zoom",
        default_binding: "Mod+0",
        scope: ShortcutScope::Terminal,
    },
    ShortcutSpec {
        id: ShortcutActionId::SwitchTerminalBranch,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "Switch branch",
        default_binding: "Mod+Alt+B",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::OpenFiles,
        category: ShortcutCategory::SurfacesAndPanels,
        label: "Focus Files",
        default_binding: "Mod+Shift+E",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::OpenIssues,
        category: ShortcutCategory::SurfacesAndPanels,
        label: "Open Issues",
        default_binding: "Mod+Shift+I",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::OpenPullRequests,
        category: ShortcutCategory::SurfacesAndPanels,
        label: "Open Pull requests",
        default_binding: "Mod+Shift+G",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::ToggleMaximizeHalf,
        category: ShortcutCategory::SurfacesAndPanels,
        label: "Maximize / Restore active centre half",
        default_binding: "Mod+Shift+Enter",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::SaveFile,
        category: ShortcutCategory::Code,
        label: "Save file",
        default_binding: "Mod+S",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SaveAllFiles,
        category: ShortcutCategory::Code,
        label: "Save all files",
        default_binding: "Mod+Shift+S",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::CloseFileTab,
        category: ShortcutCategory::Code,
        label: "Close file tab",
        default_binding: "Mod+W",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::ReopenClosedTab,
        category: ShortcutCategory::Code,
        label: "Reopen closed file tab",
        default_binding: "Mod+Shift+T",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::NextFileTab,
        category: ShortcutCategory::Code,
        label: "Next file tab",
        default_binding: "Ctrl+Tab",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::PreviousFileTab,
        category: ShortcutCategory::Code,
        label: "Previous file tab",
        default_binding: "Ctrl+Shift+Tab",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::PinFileTab,
        category: ShortcutCategory::Code,
        label: "Pin file tab",
        default_binding: "Mod+Alt+P",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectFileTab1,
        category: ShortcutCategory::Code,
        label: "Switch to file tab 1",
        default_binding: "Mod+1",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectFileTab2,
        category: ShortcutCategory::Code,
        label: "Switch to file tab 2",
        default_binding: "Mod+2",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectFileTab3,
        category: ShortcutCategory::Code,
        label: "Switch to file tab 3",
        default_binding: "Mod+3",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectFileTab4,
        category: ShortcutCategory::Code,
        label: "Switch to file tab 4",
        default_binding: "Mod+4",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectFileTab5,
        category: ShortcutCategory::Code,
        label: "Switch to file tab 5",
        default_binding: "Mod+5",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectFileTab6,
        category: ShortcutCategory::Code,
        label: "Switch to file tab 6",
        default_binding: "Mod+6",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectFileTab7,
        category: ShortcutCategory::Code,
        label: "Switch to file tab 7",
        default_binding: "Mod+7",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectFileTab8,
        category: ShortcutCategory::Code,
        label: "Switch to file tab 8",
        default_binding: "Mod+8",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectFileTab9,
        category: ShortcutCategory::Code,
        label: "Switch to file tab 9",
        default_binding: "Mod+9",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::TogglePreview,
        category: ShortcutCategory::Code,
        label: "Toggle preview",
        default_binding: "Mod+Shift+V",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::ToggleSplitPreview,
        category: ShortcutCategory::Code,
        label: "Toggle split preview",
        default_binding: "Mod+Alt+V",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::ToggleSplitFocus,
        category: ShortcutCategory::Code,
        label: "Switch focus between Code and Preview",
        default_binding: "Mod+Alt+\\",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SplitEditorRight,
        category: ShortcutCategory::Code,
        label: "Split editor right",
        default_binding: "Mod+\\",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::FocusNextEditorGroup,
        category: ShortcutCategory::Code,
        label: "Focus next editor group",
        default_binding: "Mod+Alt+Right",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::FocusPreviousEditorGroup,
        category: ShortcutCategory::Code,
        label: "Focus previous editor group",
        default_binding: "Mod+Alt+Left",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::MoveTabToOtherGroup,
        category: ShortcutCategory::Code,
        label: "Move tab to other group",
        default_binding: "Mod+Shift+Alt+Right",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::OpenLanguagePopover,
        category: ShortcutCategory::Code,
        label: "Open language mode & LSP popover",
        default_binding: "Mod+Alt+L",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::OpenIndentationPopover,
        category: ShortcutCategory::Code,
        label: "Open indentation popover",
        default_binding: "Mod+Alt+E",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::QuickOpen,
        category: ShortcutCategory::Code,
        label: "Quick Open",
        default_binding: "Mod+P",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::RevealInFilesView,
        category: ShortcutCategory::Code,
        label: "Reveal active file in Files view",
        default_binding: "Mod+Alt+R",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::FindInFile,
        category: ShortcutCategory::Code,
        label: "Find in file",
        default_binding: "Mod+F",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::FindAndReplace,
        category: ShortcutCategory::Code,
        label: "Find and replace",
        default_binding: if cfg!(target_os = "macos") {
            "Mod+Alt+F"
        } else {
            "Ctrl+H"
        },
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SearchInFiles,
        category: ShortcutCategory::Code,
        label: "Search in files",
        default_binding: "Mod+Shift+F",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::ReplaceInFiles,
        category: ShortcutCategory::Code,
        label: "Replace in files",
        default_binding: "Mod+Shift+H",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::ToggleLineComment,
        category: ShortcutCategory::Code,
        label: "Toggle line comment",
        default_binding: "Mod+/",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::ToggleBlockComment,
        category: ShortcutCategory::Code,
        label: "Toggle block comment",
        default_binding: "Shift+Alt+A",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::MoveLineUp,
        category: ShortcutCategory::Code,
        label: "Move line up",
        default_binding: "Alt+Up",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::MoveLineDown,
        category: ShortcutCategory::Code,
        label: "Move line down",
        default_binding: "Alt+Down",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::DuplicateLineUp,
        category: ShortcutCategory::Code,
        label: "Duplicate line up",
        default_binding: "Shift+Alt+Up",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::DuplicateLineDown,
        category: ShortcutCategory::Code,
        label: "Duplicate line down",
        default_binding: "Shift+Alt+Down",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::DeleteLine,
        category: ShortcutCategory::Code,
        label: "Delete line",
        default_binding: "Mod+Shift+K",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::InsertLineBelow,
        category: ShortcutCategory::Code,
        label: "Insert line below",
        default_binding: "Mod+Enter",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::InsertLineAbove,
        category: ShortcutCategory::Code,
        label: "Insert line above",
        default_binding: "Mod+Shift+Enter",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectLine,
        category: ShortcutCategory::Code,
        label: "Select line",
        default_binding: "Mod+L",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::JoinLines,
        category: ShortcutCategory::Code,
        label: "Join lines",
        default_binding: "",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::ExpandSelection,
        category: ShortcutCategory::Code,
        label: "Expand selection",
        default_binding: "Shift+Alt+Right",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::ShrinkSelection,
        category: ShortcutCategory::Code,
        label: "Shrink selection",
        default_binding: "Shift+Alt+Left",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::AddCursorAbove,
        category: ShortcutCategory::Code,
        label: "Add cursor above",
        default_binding: "Mod+Alt+Up",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::AddCursorBelow,
        category: ShortcutCategory::Code,
        label: "Add cursor below",
        default_binding: "Mod+Alt+Down",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectNextOccurrence,
        category: ShortcutCategory::Code,
        label: "Select next occurrence",
        default_binding: "Mod+D",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SelectAllOccurrences,
        category: ShortcutCategory::Code,
        label: "Select all occurrences",
        default_binding: "Mod+Shift+L",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::UndoCursor,
        category: ShortcutCategory::Code,
        label: "Undo cursor",
        default_binding: "Mod+U",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SortLinesAscending,
        category: ShortcutCategory::Code,
        label: "Sort lines ascending",
        default_binding: "",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::SortLinesDescending,
        category: ShortcutCategory::Code,
        label: "Sort lines descending",
        default_binding: "",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::Fold,
        category: ShortcutCategory::Code,
        label: "Fold",
        default_binding: if cfg!(target_os = "macos") {
            "Mod+Alt+["
        } else {
            "Ctrl+Shift+["
        },
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::Unfold,
        category: ShortcutCategory::Code,
        label: "Unfold",
        default_binding: if cfg!(target_os = "macos") {
            "Mod+Alt+]"
        } else {
            "Ctrl+Shift+]"
        },
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::FoldAll,
        category: ShortcutCategory::Code,
        label: "Fold all",
        default_binding: "Mod+Shift+Alt+[",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::UnfoldAll,
        category: ShortcutCategory::Code,
        label: "Unfold all",
        default_binding: "Mod+Shift+Alt+]",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::TriggerCompletions,
        category: ShortcutCategory::Code,
        label: "Trigger completions",
        default_binding: "Ctrl+Space",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::NextProblem,
        category: ShortcutCategory::Code,
        label: "Next problem",
        default_binding: "F8",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::PreviousProblem,
        category: ShortcutCategory::Code,
        label: "Previous problem",
        default_binding: "Shift+F8",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::NextChange,
        category: ShortcutCategory::Code,
        label: "Next change",
        default_binding: "Alt+F5",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::PreviousChange,
        category: ShortcutCategory::Code,
        label: "Previous change",
        default_binding: "Shift+Alt+F5",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::PeekDiffHunk,
        category: ShortcutCategory::Code,
        label: "Peek diff hunk",
        default_binding: "Alt+F3",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::RevertHunk,
        category: ShortcutCategory::Code,
        label: "Revert hunk",
        default_binding: "",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::QuickFix,
        category: ShortcutCategory::Code,
        label: "Quick Fix",
        default_binding: "Mod+.",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::JumpToMatchingBracket,
        category: ShortcutCategory::Code,
        label: "Jump to matching bracket",
        default_binding: "Mod+Shift+\\",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::GoToDefinition,
        category: ShortcutCategory::Code,
        label: "Go to definition",
        default_binding: "F12",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::FindReferences,
        category: ShortcutCategory::Code,
        label: "Find all references",
        default_binding: "Shift+F12",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::GoToImplementation,
        category: ShortcutCategory::Code,
        label: "Go to implementation",
        default_binding: "Mod+F12",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::GoToTypeDefinition,
        category: ShortcutCategory::Code,
        label: "Go to type definition",
        default_binding: "",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::WorkspaceSymbols,
        category: ShortcutCategory::Code,
        label: "Go to symbol in workspace",
        default_binding: "Mod+T",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::ShowHover,
        category: ShortcutCategory::Code,
        label: "Show hover",
        default_binding: "Mod+Alt+I",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::NavigateBack,
        category: ShortcutCategory::Code,
        label: "Go back",
        default_binding: if cfg!(target_os = "macos") {
            "Ctrl+-"
        } else {
            "Alt+Left"
        },
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::NavigateForward,
        category: ShortcutCategory::Code,
        label: "Go forward",
        default_binding: if cfg!(target_os = "macos") {
            "Ctrl+Shift+-"
        } else {
            "Alt+Right"
        },
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::GoToLine,
        category: ShortcutCategory::Code,
        label: "Go to line",
        default_binding: "Ctrl+G",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::GoToSymbol,
        category: ShortcutCategory::Code,
        label: "Go to symbol in file",
        default_binding: "Mod+Shift+O",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::RenameSymbol,
        category: ShortcutCategory::Code,
        label: "Rename symbol",
        default_binding: "F2",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::FormatDocument,
        category: ShortcutCategory::Code,
        label: "Format document",
        default_binding: "Shift+Alt+F",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::FormatSelection,
        category: ShortcutCategory::Code,
        label: "Format selection",
        default_binding: "Mod+Shift+Alt+F",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::TriggerSignatureHelp,
        category: ShortcutCategory::Code,
        label: "Trigger parameter hints",
        default_binding: "Mod+Shift+Space",
        scope: ShortcutScope::Code,
    },
    // The same keys as on GitHub where a keyboard layout allows them. GitHub's own list keys are
    // Shift with a digit, which arrives as the symbol on that key instead. Ctrl+Alt is AltGr on
    // Windows and types a character with a digit on many layouts, so Alt stands alone there.
    ShortcutSpec {
        id: ShortcutActionId::FormatBold,
        category: ShortcutCategory::Formatting,
        label: "Bold",
        default_binding: "Mod+B",
        scope: ShortcutScope::Markdown,
    },
    ShortcutSpec {
        id: ShortcutActionId::FormatItalic,
        category: ShortcutCategory::Formatting,
        label: "Italic",
        default_binding: "Mod+I",
        scope: ShortcutScope::Markdown,
    },
    ShortcutSpec {
        id: ShortcutActionId::FormatCode,
        category: ShortcutCategory::Formatting,
        label: "Code",
        default_binding: "Mod+E",
        scope: ShortcutScope::Markdown,
    },
    ShortcutSpec {
        id: ShortcutActionId::FormatLink,
        category: ShortcutCategory::Formatting,
        label: "Link",
        default_binding: "Mod+K",
        scope: ShortcutScope::Markdown,
    },
    ShortcutSpec {
        id: ShortcutActionId::FormatHeading,
        category: ShortcutCategory::Formatting,
        label: "Heading",
        default_binding: if cfg!(target_os = "macos") {
            "Mod+Alt+3"
        } else {
            "Alt+3"
        },
        scope: ShortcutScope::Markdown,
    },
    ShortcutSpec {
        id: ShortcutActionId::FormatQuote,
        category: ShortcutCategory::Formatting,
        label: "Quote",
        default_binding: if cfg!(target_os = "macos") {
            "Mod+Alt+."
        } else {
            "Alt+."
        },
        scope: ShortcutScope::Markdown,
    },
    ShortcutSpec {
        id: ShortcutActionId::FormatNumberedList,
        category: ShortcutCategory::Formatting,
        label: "Numbered list",
        default_binding: if cfg!(target_os = "macos") {
            "Mod+Alt+7"
        } else {
            "Alt+7"
        },
        scope: ShortcutScope::Markdown,
    },
    ShortcutSpec {
        id: ShortcutActionId::FormatBulletedList,
        category: ShortcutCategory::Formatting,
        label: "Bulleted list",
        default_binding: if cfg!(target_os = "macos") {
            "Mod+Alt+8"
        } else {
            "Alt+8"
        },
        scope: ShortcutScope::Markdown,
    },
    ShortcutSpec {
        id: ShortcutActionId::FormatTaskList,
        category: ShortcutCategory::Formatting,
        label: "Task list",
        default_binding: if cfg!(target_os = "macos") {
            "Mod+Alt+9"
        } else {
            "Alt+9"
        },
        scope: ShortcutScope::Markdown,
    },
];

pub type ShortcutOverrides = BTreeMap<ShortcutActionId, String>;

/// Parsed representation of a canonical shortcut string (e.g. `Mod+Shift+T`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedShortcut {
    pub mod_key: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    pub key: String,
}

impl ParsedShortcut {
    pub fn parse(binding: &str) -> Option<Self> {
        let trimmed = binding.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut parts: Vec<&str> = trimmed
            .split('+')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if trimmed.ends_with('+') && !parts.is_empty() {
            parts.push("+");
        }
        if parts.is_empty() {
            return None;
        }

        let mut mod_key = false;
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut meta = false;
        let mut key: Option<String> = None;

        for (index, part) in parts.iter().enumerate() {
            let lower = part.to_ascii_lowercase();
            let is_last = index + 1 == parts.len();
            if !is_last && matches!(lower.as_str(), "mod" | "cmdorctrl") {
                mod_key = true;
            } else if !is_last && matches!(lower.as_str(), "ctrl" | "control") {
                ctrl = true;
            } else if !is_last && matches!(lower.as_str(), "alt" | "option") {
                alt = true;
            } else if !is_last && lower == "shift" {
                shift = true;
            } else if !is_last && matches!(lower.as_str(), "meta" | "cmd" | "super") {
                meta = true;
            } else if is_last {
                key = normalize_key_name(part);
            } else {
                return None;
            }
        }

        key.map(|k| Self {
            mod_key,
            ctrl,
            alt,
            shift,
            meta,
            key: k,
        })
    }

    pub fn gpui_key_name(&self) -> String {
        match self.normalized_gpui_key_name() {
            Some(name) => name.to_string(),
            None => self.key.to_ascii_lowercase(),
        }
    }

    fn normalized_gpui_key_name(&self) -> Option<&'static str> {
        Some(match self.key.as_str() {
            "Enter" => "enter",
            "Escape" => "escape",
            "Backspace" => "backspace",
            "Delete" => "delete",
            "Tab" => "tab",
            " " => "space",
            "PageUp" => "pageup",
            "PageDown" => "pagedown",
            "Home" => "home",
            "End" => "end",
            "ArrowUp" => "up",
            "ArrowDown" => "down",
            "ArrowLeft" => "left",
            "ArrowRight" => "right",
            _ => return None,
        })
    }

    fn gpui_key_name_eq(&self, key: &str) -> bool {
        match self.normalized_gpui_key_name() {
            Some(expected) => key.eq_ignore_ascii_case(expected),
            None => key.eq_ignore_ascii_case(&self.key),
        }
    }

    /// Converts to a GPUI [`KeyBinding`] keystroke string (using `secondary-` for `Mod`).
    pub fn to_gpui_keystroke(&self) -> String {
        let mut tokens = Vec::new();
        if self.ctrl {
            tokens.push("ctrl".to_string());
        }
        if self.alt {
            tokens.push("alt".to_string());
        }
        if self.shift {
            tokens.push("shift".to_string());
        }
        if self.meta {
            tokens.push("cmd".to_string());
        }
        if self.mod_key {
            tokens.push("secondary".to_string());
        }
        tokens.push(self.gpui_key_name());
        tokens.join("-")
    }

    /// Returns `true` if `keystroke` matches this shortcut on the given OS family.
    pub fn matches_keystroke(&self, keystroke: &Keystroke, is_mac: bool) -> bool {
        let want_ctrl = self.ctrl || (!is_mac && self.mod_key);
        let want_platform = self.meta || (is_mac && self.mod_key);
        let m = &keystroke.modifiers;
        if m.control != want_ctrl
            || m.platform != want_platform
            || m.alt != self.alt
            || m.shift != self.shift
        {
            return false;
        }
        self.gpui_key_name_eq(&keystroke.key)
    }

    /// Returns `true` for the keyboard variants accepted by `TerminalZoomIn`.
    pub fn matches_terminal_zoom_in_variant(&self, keystroke: &Keystroke, is_mac: bool) -> bool {
        if self.key != "+" || self.shift {
            return false;
        }
        let want_ctrl = self.ctrl || (!is_mac && self.mod_key);
        let want_platform = self.meta || (is_mac && self.mod_key);
        let m = &keystroke.modifiers;
        if m.control != want_ctrl || m.platform != want_platform || m.alt != self.alt {
            return false;
        }
        if !m.shift {
            keystroke.key.eq_ignore_ascii_case("=")
        } else {
            keystroke.key.eq_ignore_ascii_case("=") || keystroke.key.eq_ignore_ascii_case("+")
        }
    }

    /// Returns `true` if `other` resolves to the exact same keystroke on the given OS family.
    pub fn same_on_os(&self, other: &Self, is_mac: bool) -> bool {
        let want_ctrl_a = self.ctrl || (!is_mac && self.mod_key);
        let want_plat_a = self.meta || (is_mac && self.mod_key);
        let want_ctrl_b = other.ctrl || (!is_mac && other.mod_key);
        let want_plat_b = other.meta || (is_mac && other.mod_key);
        want_ctrl_a == want_ctrl_b
            && want_plat_a == want_plat_b
            && self.alt == other.alt
            && self.shift == other.shift
            && self.gpui_key_name() == other.gpui_key_name()
    }

    /// Returns `true` if `binding` collides with bare `Ctrl+<letter/control>` or `Escape` in a Terminal.
    pub fn is_terminal_conflict(&self, is_mac: bool) -> bool {
        if self.key == "Escape"
            && !self.mod_key
            && !self.ctrl
            && !self.alt
            && !self.shift
            && !self.meta
        {
            return true;
        }
        let has_ctrl = self.ctrl || (!is_mac && self.mod_key);
        let has_other = self.alt || self.shift || self.meta || (is_mac && self.mod_key);
        has_ctrl
            && !has_other
            && self.key.len() == 1
            && self
                .key
                .chars()
                .all(|c| c.is_ascii_alphabetic() || matches!(c, '\\' | '[' | ']' | '^' | '_'))
    }
}

fn normalize_key_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let named = match lower.as_str() {
        "enter" | "return" => Some("Enter"),
        "escape" | "esc" => Some("Escape"),
        "backspace" => Some("Backspace"),
        "delete" | "del" => Some("Delete"),
        "tab" => Some("Tab"),
        "space" => Some(" "),
        "pageup" => Some("PageUp"),
        "pagedown" => Some("PageDown"),
        "home" => Some("Home"),
        "end" => Some("End"),
        "arrowup" | "up" => Some("ArrowUp"),
        "arrowdown" | "down" => Some("ArrowDown"),
        "arrowleft" | "left" => Some("ArrowLeft"),
        "arrowright" | "right" => Some("ArrowRight"),
        _ => None,
    };
    if let Some(n) = named {
        return Some(n.to_string());
    }
    if lower.starts_with('f')
        && let Ok(num) = lower[1..].parse::<u8>()
        && (1..=12).contains(&num)
    {
        return Some(format!("F{num}"));
    }
    if trimmed.len() == 1 {
        return Some(lower);
    }
    Some(trimmed.to_string())
}

/// Formats a canonical shortcut string for tooltips, menus, and Settings.
pub fn format_shortcut(binding: &str, is_mac: bool) -> String {
    let parts = format_shortcut_parts(binding, is_mac);
    parts.join(if is_mac { "" } else { "+" })
}

/// The visible keys of a shortcut, one entry per key cap (modifiers first, then the key).
pub fn format_shortcut_parts(binding: &str, is_mac: bool) -> Vec<String> {
    let Some(parsed) = ParsedShortcut::parse(binding) else {
        return Vec::new();
    };
    let key_label = if is_mac {
        match parsed.key.as_str() {
            "Enter" => "↵".to_string(),
            "Backspace" => "⌫".to_string(),
            "Delete" => "⌦".to_string(),
            "Escape" => "Esc".to_string(),
            "PageUp" => "PgUp".to_string(),
            "PageDown" => "PgDn".to_string(),
            "ArrowUp" => "↑".to_string(),
            "ArrowDown" => "↓".to_string(),
            "ArrowLeft" => "←".to_string(),
            "ArrowRight" => "→".to_string(),
            " " => "Space".to_string(),
            other if other.len() == 1 => other.to_ascii_uppercase(),
            other => other.to_string(),
        }
    } else {
        match parsed.key.as_str() {
            "ArrowUp" => "Up".to_string(),
            "ArrowDown" => "Down".to_string(),
            "ArrowLeft" => "Left".to_string(),
            "ArrowRight" => "Right".to_string(),
            " " => "Space".to_string(),
            other if other.len() == 1 => other.to_ascii_uppercase(),
            other => other.to_string(),
        }
    };

    let mut parts = Vec::new();
    if is_mac {
        if parsed.ctrl {
            parts.push("⌃".to_string());
        }
        if parsed.alt {
            parts.push("⌥".to_string());
        }
        if parsed.shift {
            parts.push("⇧".to_string());
        }
        if parsed.mod_key || parsed.meta {
            parts.push("⌘".to_string());
        }
        parts.push(key_label);
        parts
    } else {
        if parsed.mod_key || parsed.ctrl {
            parts.push("Ctrl".to_string());
        }
        if parsed.meta {
            parts.push("Meta".to_string());
        }
        if parsed.alt {
            parts.push("Alt".to_string());
        }
        if parsed.shift {
            parts.push("Shift".to_string());
        }
        parts.push(key_label);
        parts
    }
}

/// Global shortcut registry holding defaults + persisted user overrides.
#[derive(Debug, Clone)]
pub struct ShortcutsGlobal {
    pub overrides: ShortcutOverrides,
    pub resolved: BTreeMap<ShortcutActionId, String>,
    parsed: Vec<(ShortcutActionId, ParsedShortcut)>,
}

impl Global for ShortcutsGlobal {}

impl ShortcutsGlobal {
    pub fn load(storage: &UiStorage) -> Self {
        let overrides = preferences::shortcut_overrides(storage)
            .into_iter()
            .filter(|(_, binding)| binding.is_empty() || ParsedShortcut::parse(binding).is_some())
            .collect();
        Self::from_overrides(overrides)
    }

    pub fn from_overrides(overrides: ShortcutOverrides) -> Self {
        let mut resolved = BTreeMap::new();
        let mut parsed = Vec::new();
        for spec in SHORTCUT_SPECS {
            let binding = overrides
                .get(&spec.id)
                .cloned()
                .unwrap_or_else(|| spec.default_binding.to_string());
            if let Some(parsed_binding) = ParsedShortcut::parse(&binding) {
                parsed.push((spec.id, parsed_binding));
            }
            resolved.insert(spec.id, binding);
        }
        Self {
            overrides,
            resolved,
            parsed,
        }
    }

    pub fn binding(&self, id: ShortcutActionId) -> &str {
        self.resolved.get(&id).map(String::as_str).unwrap_or("")
    }

    pub fn parsed(&self) -> &[(ShortcutActionId, ParsedShortcut)] {
        &self.parsed
    }

    pub fn parsed_binding(&self, id: ShortcutActionId) -> Option<&ParsedShortcut> {
        self.parsed
            .iter()
            .find(|(action, _)| *action == id)
            .map(|(_, parsed)| parsed)
    }

    pub fn is_explicit_override(&self, id: ShortcutActionId) -> bool {
        let Some(default) = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.default_binding)
        else {
            return false;
        };
        self.overrides
            .get(&id)
            .is_some_and(|value| value != default)
    }

    pub fn title_with_shortcut(&self, title: &str, id: ShortcutActionId) -> String {
        let formatted = format_shortcut(self.binding(id), cfg!(target_os = "macos"));
        if formatted.is_empty() {
            title.to_string()
        } else {
            format!("{title} ({formatted})")
        }
    }

    /// Saves overrides, updates the global, and rebinds GPUI keys + native menus.
    pub fn save_and_apply(overrides: ShortcutOverrides, storage: &UiStorage, cx: &mut App) {
        let clean: ShortcutOverrides = overrides
            .into_iter()
            .filter(|(id, binding)| {
                let is_default = SHORTCUT_SPECS
                    .iter()
                    .find(|s| s.id == *id)
                    .is_some_and(|s| s.default_binding == binding);
                !is_default && (binding.is_empty() || ParsedShortcut::parse(binding).is_some())
            })
            .collect();
        preferences::set_shortcut_overrides(storage, &clean);
        let next = Self::from_overrides(clean);
        cx.set_global(next);
        apply_keybindings_and_menus(cx);
    }
}

fn action_for_shortcut(id: ShortcutActionId) -> Box<dyn Action> {
    match id {
        ShortcutActionId::OpenSettings => Box::new(OpenSettings),
        ShortcutActionId::ToggleSidebar => Box::new(ToggleSidebar),
        ShortcutActionId::ToggleTools => Box::new(ToggleTools),
        ShortcutActionId::NewTerminalPicker => Box::new(NewTerminalPicker),
        ShortcutActionId::NewRemoteTerminalPicker => Box::new(NewRemoteTerminalPicker),
        ShortcutActionId::NewTerminal => Box::new(NewTerminal),
        ShortcutActionId::CloseTerminal => Box::new(CloseTerminal),
        ShortcutActionId::DetachTerminal => Box::new(DetachTerminal),
        ShortcutActionId::PreviousTerminal => Box::new(PreviousTerminal),
        ShortcutActionId::NextTerminal => Box::new(NextTerminal),
        ShortcutActionId::NextAttentionTerminal => Box::new(NextAttentionTerminal),
        ShortcutActionId::SelectTerminal1 => Box::new(SelectTerminal1),
        ShortcutActionId::SelectTerminal2 => Box::new(SelectTerminal2),
        ShortcutActionId::SelectTerminal3 => Box::new(SelectTerminal3),
        ShortcutActionId::SelectTerminal4 => Box::new(SelectTerminal4),
        ShortcutActionId::SelectTerminal5 => Box::new(SelectTerminal5),
        ShortcutActionId::SelectTerminal6 => Box::new(SelectTerminal6),
        ShortcutActionId::SelectTerminal7 => Box::new(SelectTerminal7),
        ShortcutActionId::SelectTerminal8 => Box::new(SelectTerminal8),
        ShortcutActionId::SelectTerminal9 => Box::new(SelectTerminal9),
        ShortcutActionId::OpenFiles => Box::new(OpenFiles),
        ShortcutActionId::OpenIssues => Box::new(OpenIssues),
        ShortcutActionId::OpenPullRequests => Box::new(OpenPullRequests),
        ShortcutActionId::CommandPalette => Box::new(CommandPalette),
        ShortcutActionId::FocusNextRegion => Box::new(FocusNextRegion),
        ShortcutActionId::FocusPreviousRegion => Box::new(FocusPreviousRegion),
        ShortcutActionId::FocusTerminalsView => Box::new(FocusTerminalsView),
        ShortcutActionId::FocusTerminalHalf => Box::new(FocusTerminalHalf),
        ShortcutActionId::FocusCodeHalf => Box::new(FocusCodeHalf),
        ShortcutActionId::ToggleCentreHalf => Box::new(ToggleCentreHalf),
        ShortcutActionId::ToggleMaximizeHalf => Box::new(ToggleMaximizeHalf),
        ShortcutActionId::SaveFile => Box::new(SaveFile),
        ShortcutActionId::SaveAllFiles => Box::new(SaveAllFiles),
        ShortcutActionId::CloseFileTab => Box::new(CloseFileTab),
        ShortcutActionId::ReopenClosedTab => Box::new(ReopenClosedTab),
        ShortcutActionId::NextFileTab => Box::new(NextFileTab),
        ShortcutActionId::PreviousFileTab => Box::new(PreviousFileTab),
        ShortcutActionId::PinFileTab => Box::new(PinFileTab),
        ShortcutActionId::SelectFileTab1 => Box::new(SelectFileTab1),
        ShortcutActionId::SelectFileTab2 => Box::new(SelectFileTab2),
        ShortcutActionId::SelectFileTab3 => Box::new(SelectFileTab3),
        ShortcutActionId::SelectFileTab4 => Box::new(SelectFileTab4),
        ShortcutActionId::SelectFileTab5 => Box::new(SelectFileTab5),
        ShortcutActionId::SelectFileTab6 => Box::new(SelectFileTab6),
        ShortcutActionId::SelectFileTab7 => Box::new(SelectFileTab7),
        ShortcutActionId::SelectFileTab8 => Box::new(SelectFileTab8),
        ShortcutActionId::SelectFileTab9 => Box::new(SelectFileTab9),
        ShortcutActionId::TogglePreview => Box::new(TogglePreview),
        ShortcutActionId::ToggleSplitPreview => Box::new(ToggleSplitPreview),
        ShortcutActionId::ToggleSplitFocus => Box::new(ToggleSplitFocus),
        ShortcutActionId::SplitEditorRight => Box::new(SplitEditorRight),
        ShortcutActionId::FocusNextEditorGroup => Box::new(FocusNextEditorGroup),
        ShortcutActionId::FocusPreviousEditorGroup => Box::new(FocusPreviousEditorGroup),
        ShortcutActionId::MoveTabToOtherGroup => Box::new(MoveTabToOtherGroup),
        ShortcutActionId::OpenLanguagePopover => Box::new(OpenLanguagePopover),
        ShortcutActionId::OpenIndentationPopover => Box::new(OpenIndentationPopover),
        ShortcutActionId::QuickOpen => Box::new(QuickOpen),
        ShortcutActionId::RevealInFilesView => Box::new(RevealInFilesView),
        ShortcutActionId::FindInFile => Box::new(FindInFile),
        ShortcutActionId::FindAndReplace => Box::new(FindAndReplace),
        ShortcutActionId::SearchInFiles => Box::new(SearchInFiles),
        ShortcutActionId::ReplaceInFiles => Box::new(ReplaceInFiles),
        ShortcutActionId::ToggleLineComment => Box::new(ToggleLineComment),
        ShortcutActionId::ToggleBlockComment => Box::new(ToggleBlockComment),
        ShortcutActionId::MoveLineUp => Box::new(MoveLineUp),
        ShortcutActionId::MoveLineDown => Box::new(MoveLineDown),
        ShortcutActionId::DuplicateLineUp => Box::new(DuplicateLineUp),
        ShortcutActionId::DuplicateLineDown => Box::new(DuplicateLineDown),
        ShortcutActionId::DeleteLine => Box::new(DeleteLine),
        ShortcutActionId::InsertLineBelow => Box::new(InsertLineBelow),
        ShortcutActionId::InsertLineAbove => Box::new(InsertLineAbove),
        ShortcutActionId::SelectLine => Box::new(SelectLine),
        ShortcutActionId::JoinLines => Box::new(JoinLines),
        ShortcutActionId::ExpandSelection => Box::new(ExpandSelection),
        ShortcutActionId::ShrinkSelection => Box::new(ShrinkSelection),
        ShortcutActionId::AddCursorAbove => Box::new(AddCursorAbove),
        ShortcutActionId::AddCursorBelow => Box::new(AddCursorBelow),
        ShortcutActionId::SelectNextOccurrence => Box::new(SelectNextOccurrence),
        ShortcutActionId::SelectAllOccurrences => Box::new(SelectAllOccurrences),
        ShortcutActionId::UndoCursor => Box::new(UndoCursor),
        ShortcutActionId::SortLinesAscending => Box::new(SortLinesAscending),
        ShortcutActionId::SortLinesDescending => Box::new(SortLinesDescending),
        ShortcutActionId::Fold => Box::new(Fold),
        ShortcutActionId::Unfold => Box::new(Unfold),
        ShortcutActionId::FoldAll => Box::new(FoldAll),
        ShortcutActionId::UnfoldAll => Box::new(UnfoldAll),
        ShortcutActionId::TriggerCompletions => Box::new(TriggerCompletions),
        ShortcutActionId::NextProblem => Box::new(NextProblem),
        ShortcutActionId::PreviousProblem => Box::new(PreviousProblem),
        ShortcutActionId::NextChange => Box::new(NextChange),
        ShortcutActionId::PreviousChange => Box::new(PreviousChange),
        ShortcutActionId::PeekDiffHunk => Box::new(PeekDiffHunk),
        ShortcutActionId::RevertHunk => Box::new(RevertHunk),
        ShortcutActionId::QuickFix => Box::new(QuickFix),
        ShortcutActionId::JumpToMatchingBracket => Box::new(JumpToMatchingBracket),
        ShortcutActionId::GoToDefinition => Box::new(GoToDefinition),
        ShortcutActionId::FindReferences => Box::new(FindReferences),
        ShortcutActionId::GoToImplementation => Box::new(GoToImplementation),
        ShortcutActionId::GoToTypeDefinition => Box::new(GoToTypeDefinition),
        ShortcutActionId::WorkspaceSymbols => Box::new(WorkspaceSymbols),
        ShortcutActionId::ShowHover => Box::new(ShowHover),
        ShortcutActionId::NavigateBack => Box::new(NavigateBack),
        ShortcutActionId::NavigateForward => Box::new(NavigateForward),
        ShortcutActionId::GoToLine => Box::new(GoToLine),
        ShortcutActionId::GoToSymbol => Box::new(GoToSymbol),
        ShortcutActionId::RenameSymbol => Box::new(RenameSymbol),
        ShortcutActionId::FormatDocument => Box::new(FormatDocument),
        ShortcutActionId::FormatSelection => Box::new(FormatSelection),
        ShortcutActionId::TriggerSignatureHelp => Box::new(TriggerSignatureHelp),
        ShortcutActionId::TerminalZoomIn => Box::new(TerminalZoomIn),
        ShortcutActionId::TerminalZoomOut => Box::new(TerminalZoomOut),
        ShortcutActionId::TerminalZoomReset => Box::new(TerminalZoomReset),
        ShortcutActionId::SwitchTerminalBranch => Box::new(SwitchTerminalBranch),
        ShortcutActionId::FormatBold => Box::new(FormatBold),
        ShortcutActionId::FormatItalic => Box::new(FormatItalic),
        ShortcutActionId::FormatCode => Box::new(FormatCode),
        ShortcutActionId::FormatLink => Box::new(FormatLink),
        ShortcutActionId::FormatHeading => Box::new(FormatHeading),
        ShortcutActionId::FormatQuote => Box::new(FormatQuote),
        ShortcutActionId::FormatNumberedList => Box::new(FormatNumberedList),
        ShortcutActionId::FormatBulletedList => Box::new(FormatBulletedList),
        ShortcutActionId::FormatTaskList => Box::new(FormatTaskList),
    }
}

/// Binds all active shortcuts and builds the native application menu bar.
///
/// Keybindings MUST be registered before `cx.set_menus` so GPUI bakes shortcuts into menu items.
pub fn apply_keybindings_and_menus(cx: &mut App) {
    let shortcuts = cx.global::<ShortcutsGlobal>().clone();
    let mut bindings = Vec::new();

    let root_terminal_excluded =
        KeyBindingContextPredicate::parse(&format!("Root && !{TERMINAL_CONTEXT}"))
            .ok()
            .map(Rc::new);
    let preserved: Vec<KeyBinding> = cx
        .key_bindings()
        .borrow()
        .bindings()
        .filter(|binding| !binding.action().name().starts_with("oxide::"))
        .map(|binding| {
            // `gpui-base` `Root` binds `ctrl-c` to `input::Copy` on non-macOS. Exclude
            // `OxideTerminal` so bare `Ctrl+C` reaches the terminal's `on_key_down` and sends
            // `0x03` to running programs instead of being consumed by `Root`'s Copy action.
            let is_root_ctrl_c = !cfg!(target_os = "macos")
                && binding.action().type_id() == std::any::TypeId::of::<InputCopy>()
                && binding.predicate().is_some_and(|p| p.to_string() == "Root")
                && matches!(
                    binding.keystrokes(),
                    [ks] if ks.modifiers().control
                        && !ks.modifiers().platform
                        && !ks.modifiers().alt
                        && !ks.modifiers().shift
                        && ks.key().eq_ignore_ascii_case("c")
                );
            if is_root_ctrl_c
                && let Some(predicate) = root_terminal_excluded.clone()
                && let Ok(scoped) = KeyBinding::load(
                    "ctrl-c",
                    binding.action().boxed_clone(),
                    Some(predicate),
                    false,
                    binding.action_input(),
                    cx,
                )
            {
                return scoped;
            }
            binding.clone()
        })
        .collect();

    // Tab belongs to the Terminal (completion, or the running program), not to focus traversal.
    let terminal = KeyBindingContextPredicate::parse(TERMINAL_CONTEXT)
        .ok()
        .map(Rc::new);
    for (keystroke, action) in [
        ("tab", Box::new(TerminalTab) as Box<dyn Action>),
        ("shift-tab", Box::new(TerminalTabPrev)),
    ] {
        if let Ok(binding) = KeyBinding::load(keystroke, action, terminal.clone(), false, None, cx)
        {
            bindings.push(binding);
        }
    }

    // Settings intercepts Tab / Shift+Tab so moving in and out of the page stays deterministic.
    let settings_ctx = KeyBindingContextPredicate::parse(&format!(
        "{SETTINGS_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}"
    ))
    .ok()
    .map(Rc::new);
    for (keystroke, action) in [
        ("tab", Box::new(SettingsTab) as Box<dyn Action>),
        ("shift-tab", Box::new(SettingsTabPrev)),
    ] {
        if let Ok(binding) =
            KeyBinding::load(keystroke, action, settings_ctx.clone(), false, None, cx)
        {
            bindings.push(binding);
        }
    }

    // Inside a searchable `Select`, `Input` binds `escape` to `input::Escape`; route it to
    // `Cancel` so Escape closes the dropdown and restores trigger focus.
    let select_input = KeyBindingContextPredicate::parse("Select > Input")
        .ok()
        .map(Rc::new);
    if let Ok(binding) = KeyBinding::load(
        "escape",
        Box::new(gpui_kit::base::actions::Cancel),
        select_input,
        false,
        None,
        cx,
    ) {
        bindings.push(binding);
    }

    for spec in SHORTCUT_SPECS {
        let raw = shortcuts.binding(spec.id);
        let Some(parsed) = ParsedShortcut::parse(raw) else {
            continue;
        };
        let keystroke = parsed.to_gpui_keystroke();
        let is_mac = cfg!(target_os = "macos");
        let context_expr: String = match spec.scope {
            ShortcutScope::Global
                if matches!(
                    spec.id,
                    ShortcutActionId::SearchInFiles | ShortcutActionId::ReplaceInFiles
                ) =>
            {
                if shortcuts.is_explicit_override(spec.id) {
                    format!(
                        "({WORKSPACE_CONTEXT} || {CODE_CONTEXT}) && !{SHORTCUT_RECORDER_CONTEXT}"
                    )
                } else {
                    format!(
                        "({WORKSPACE_CONTEXT} || {CODE_CONTEXT}) && !{TERMINAL_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}"
                    )
                }
            }
            ShortcutScope::Global if spec.id == ShortcutActionId::QuickOpen => {
                if is_mac || shortcuts.is_explicit_override(spec.id) {
                    format!(
                        "({WORKSPACE_CONTEXT} || {CODE_CONTEXT}) && !{SHORTCUT_RECORDER_CONTEXT}"
                    )
                } else {
                    format!(
                        "({WORKSPACE_CONTEXT} || {CODE_CONTEXT}) && !{TERMINAL_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}"
                    )
                }
            }
            ShortcutScope::Global => {
                if parsed.is_terminal_conflict(is_mac)
                    && !shortcuts.is_explicit_override(spec.id)
                    && spec.id != ShortcutActionId::NewTerminalPicker
                    && spec.id != ShortcutActionId::NewRemoteTerminalPicker
                {
                    format!(
                        "{WORKSPACE_CONTEXT} && !{TERMINAL_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}"
                    )
                } else {
                    format!("{WORKSPACE_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}")
                }
            }
            ShortcutScope::Code => CODE_CONTEXT.to_string(),
            ShortcutScope::Terminal => TERMINAL_CONTEXT.to_string(),
            // At the depth of the field itself, to come before its own keys.
            ShortcutScope::Markdown => format!("{MARKDOWN_EDITOR_CONTEXT} > Input"),
        };
        let predicate = KeyBindingContextPredicate::parse(&context_expr)
            .ok()
            .map(Rc::new);
        let action_box = action_for_shortcut(spec.id);
        if let Ok(binding) =
            KeyBinding::load(&keystroke, action_box, predicate.clone(), false, None, cx)
        {
            bindings.push(binding);
        }
        // Code-scoped shortcuts also bind on `Input` after preserved `gpui-kit`
        // bindings so they take precedence over `gpui-kit`'s default `Input`
        // bindings (such as `shift-alt-up` / `ctrl-h` / `cmd-f`) when the Code
        // editor has focus. `CodeWorkbenchView` propagates when its active
        // `EditorState` is not focused, and `OxideTerminal` does not have `Input`.
        // `ReopenClosedTab` shares `Mod+Shift+T` with global `NewTerminal`, so it
        // binds on `CODE_CONTEXT` only and never shadows `NewTerminal` in non-Code inputs.
        if spec.scope == ShortcutScope::Code && spec.id != ShortcutActionId::ReopenClosedTab {
            let input_predicate = KeyBindingContextPredicate::parse("Input").ok().map(Rc::new);
            if let Ok(binding) = KeyBinding::load(
                &keystroke,
                action_for_shortcut(spec.id),
                input_predicate,
                false,
                None,
                cx,
            ) {
                bindings.push(binding);
            }
        }
        // US keyboards send `=` (unshifted) or `+`/`=` (with Shift) for Cmd/Ctrl-+;
        // European keyboards send `+` (unshifted). Bind the `=` and shifted variants too.
        if spec.id == ShortcutActionId::TerminalZoomIn && parsed.key == "+" && !parsed.shift {
            for (alt_key, alt_shift) in [("=", false), ("=", true), ("+", true)] {
                let mut variant = parsed.clone();
                variant.key = alt_key.to_string();
                variant.shift = alt_shift;
                if let Ok(binding) = KeyBinding::load(
                    &variant.to_gpui_keystroke(),
                    Box::new(TerminalZoomIn),
                    predicate.clone(),
                    false,
                    None,
                    cx,
                ) {
                    bindings.push(binding);
                }
            }
        }
    }

    // Code-context editing interceptions: bind on `Input` (after preserved `gpui-kit`
    // bindings so these are evaluated first at `Input` depth). `CodeWorkbenchView` handles
    // them only when its active Code `EditorState` is focused and not in IME composition,
    // propagating otherwise so `gpui-kit`'s standard `Input` bindings run untouched and
    // Terminal priority is preserved (`OxideTerminal` does not have `Input`).
    let input_predicate = KeyBindingContextPredicate::parse("Input").ok().map(Rc::new);
    for (keystroke, action) in [
        ("backspace", Box::new(CodeBackspace) as Box<dyn Action>),
        ("tab", Box::new(CodeIndent)),
        ("shift-tab", Box::new(CodeOutdent)),
    ] {
        if let Ok(binding) =
            KeyBinding::load(keystroke, action, input_predicate.clone(), false, None, cx)
        {
            bindings.push(binding);
        }
    }

    let picker_github_input_ctx = format!("{PICKER_CLONE_GITHUB_CONTEXT} > Input");
    for (keystroke, action) in [
        ("home", Box::new(PickerGithubHome) as Box<dyn Action>),
        ("end", Box::new(PickerGithubEnd)),
    ] {
        if let Ok(binding) = KeyBinding::load(
            keystroke,
            action.boxed_clone(),
            KeyBindingContextPredicate::parse(&picker_github_input_ctx)
                .ok()
                .map(Rc::new),
            false,
            None,
            cx,
        ) {
            bindings.push(binding);
        }
        if let Ok(binding) = KeyBinding::load(
            keystroke,
            action,
            KeyBindingContextPredicate::parse(PICKER_CLONE_GITHUB_CONTEXT)
                .ok()
                .map(Rc::new),
            false,
            None,
            cx,
        ) {
            bindings.push(binding);
        }
    }

    let palette_input_ctx = format!("{COMMAND_PALETTE_CONTEXT} > Input");
    for (keystroke, action) in [
        ("up", Box::new(CommandPaletteUp) as Box<dyn Action>),
        ("down", Box::new(CommandPaletteDown)),
        ("pageup", Box::new(CommandPalettePageUp)),
        ("pagedown", Box::new(CommandPalettePageDown)),
        ("home", Box::new(CommandPaletteHome)),
        ("end", Box::new(CommandPaletteEnd)),
    ] {
        if let Ok(binding) = KeyBinding::load(
            keystroke,
            action.boxed_clone(),
            KeyBindingContextPredicate::parse(&palette_input_ctx)
                .ok()
                .map(Rc::new),
            false,
            None,
            cx,
        ) {
            bindings.push(binding);
        }
        if let Ok(binding) = KeyBinding::load(
            keystroke,
            action,
            KeyBindingContextPredicate::parse(COMMAND_PALETTE_CONTEXT)
                .ok()
                .map(Rc::new),
            false,
            None,
            cx,
        ) {
            bindings.push(binding);
        }
    }

    // While Settings are open, the platform's Find shortcut goes to their search field. A text field
    // is a deeper context, where Find in file is bound too, so it needs its own binding.
    for context in [
        format!("{SETTINGS_OPEN_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}"),
        format!("{SETTINGS_OPEN_CONTEXT} > Input"),
    ] {
        if let Ok(binding) = KeyBinding::load(
            "secondary-f",
            Box::new(SearchSettings),
            KeyBindingContextPredicate::parse(&context)
                .ok()
                .map(Rc::new),
            false,
            None,
            cx,
        ) {
            bindings.push(binding);
        }
    }

    let quit_predicate = if cfg!(target_os = "macos") {
        None
    } else {
        KeyBindingContextPredicate::parse(&format!("!{TERMINAL_CONTEXT}"))
            .ok()
            .map(Rc::new)
    };
    if let Ok(binding) = KeyBinding::load(
        "secondary-q",
        Box::new(Quit),
        quit_predicate,
        false,
        None,
        cx,
    ) {
        bindings.push(binding);
    }

    cx.clear_key_bindings();
    cx.bind_keys(preserved);
    cx.bind_keys(bindings);
    cx.set_menus(build_menus());
    if let Some(menus) = cx.get_menus() {
        gpui_kit::base::GlobalState::global_mut(cx).set_app_menus(menus);
    }
}

fn build_menus() -> Vec<Menu> {
    vec![
        Menu {
            name: "Oxide".into(),
            items: vec![
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::action("Check for Updates…", CheckForUpdates),
                MenuItem::separator(),
                MenuItem::action("Quit Oxide", Quit),
            ],
            disabled: false,
        },
        Menu {
            name: "File".into(),
            items: vec![
                MenuItem::action("Quick Open…", QuickOpen),
                MenuItem::action("Save", SaveFile),
                MenuItem::action("Save All", SaveAllFiles),
            ],
            disabled: false,
        },
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::os_action("Undo", InputUndo, OsAction::Undo),
                MenuItem::os_action("Redo", InputRedo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", InputCut, OsAction::Cut),
                MenuItem::os_action("Copy", InputCopy, OsAction::Copy),
                MenuItem::os_action("Paste", InputPaste, OsAction::Paste),
                MenuItem::os_action("Select All", InputSelectAll, OsAction::SelectAll),
                MenuItem::separator(),
                MenuItem::action("Find", FindInFile),
                MenuItem::action("Find and Replace", FindAndReplace),
                MenuItem::action("Search in Files…", SearchInFiles),
                MenuItem::action("Replace in Files…", ReplaceInFiles),
                MenuItem::separator(),
                MenuItem::action("Toggle Line Comment", ToggleLineComment),
                MenuItem::action("Toggle Block Comment", ToggleBlockComment),
                MenuItem::action("Format Document", FormatDocument),
                MenuItem::action("Format Selection", FormatSelection),
                MenuItem::separator(),
                MenuItem::submenu(Menu {
                    name: "Lines".into(),
                    items: vec![
                        MenuItem::action("Move Line Up", MoveLineUp),
                        MenuItem::action("Move Line Down", MoveLineDown),
                        MenuItem::action("Duplicate Line Up", DuplicateLineUp),
                        MenuItem::action("Duplicate Line Down", DuplicateLineDown),
                        MenuItem::action("Delete Line", DeleteLine),
                        MenuItem::action("Insert Line Below", InsertLineBelow),
                        MenuItem::action("Insert Line Above", InsertLineAbove),
                        MenuItem::action("Join Lines", JoinLines),
                        MenuItem::separator(),
                        MenuItem::action("Sort Lines Ascending", SortLinesAscending),
                        MenuItem::action("Sort Lines Descending", SortLinesDescending),
                    ],
                    disabled: false,
                }),
                MenuItem::submenu(Menu {
                    name: "Selection".into(),
                    items: vec![
                        MenuItem::action("Select Line", SelectLine),
                        MenuItem::action("Expand Selection", ExpandSelection),
                        MenuItem::action("Shrink Selection", ShrinkSelection),
                        MenuItem::separator(),
                        MenuItem::action("Add Cursor Above", AddCursorAbove),
                        MenuItem::action("Add Cursor Below", AddCursorBelow),
                        MenuItem::action("Select Next Occurrence", SelectNextOccurrence),
                        MenuItem::action("Select All Occurrences", SelectAllOccurrences),
                        MenuItem::action("Undo Cursor", UndoCursor),
                    ],
                    disabled: false,
                }),
            ],
            disabled: false,
        },
        Menu {
            name: "Code".into(),
            items: vec![
                MenuItem::action("Go to Line…", GoToLine),
                MenuItem::action("Go to Symbol…", GoToSymbol),
                MenuItem::action("Go to Symbol in Workspace…", WorkspaceSymbols),
                MenuItem::action("Go to Definition", GoToDefinition),
                MenuItem::action("Find All References", FindReferences),
                MenuItem::action("Go to Implementation", GoToImplementation),
                MenuItem::action("Go to Type Definition", GoToTypeDefinition),
                MenuItem::action("Navigate Back", NavigateBack),
                MenuItem::action("Navigate Forward", NavigateForward),
                MenuItem::separator(),
                MenuItem::action("Jump to Matching Bracket", JumpToMatchingBracket),
                MenuItem::action("Show Hover", ShowHover),
                MenuItem::action("Trigger Completions", TriggerCompletions),
                MenuItem::action("Trigger Signature Help", TriggerSignatureHelp),
                MenuItem::separator(),
                MenuItem::action("Rename Symbol", RenameSymbol),
                MenuItem::action("Quick Fix…", QuickFix),
                MenuItem::action("Next Problem", NextProblem),
                MenuItem::action("Previous Problem", PreviousProblem),
                MenuItem::separator(),
                MenuItem::submenu(Menu {
                    name: "Folding".into(),
                    items: vec![
                        MenuItem::action("Fold", Fold),
                        MenuItem::action("Unfold", Unfold),
                        MenuItem::action("Fold All", FoldAll),
                        MenuItem::action("Unfold All", UnfoldAll),
                    ],
                    disabled: false,
                }),
            ],
            disabled: false,
        },
        Menu {
            name: "Terminal".into(),
            items: vec![
                MenuItem::action("New Terminal…", NewTerminalPicker),
                MenuItem::action("New Remote Terminal…", NewRemoteTerminalPicker),
                MenuItem::action("New Terminal Here", NewTerminal),
                MenuItem::action("Close Terminal", CloseTerminal),
                MenuItem::action("Detach Session", DetachTerminal),
                MenuItem::separator(),
                MenuItem::action("Previous Terminal", PreviousTerminal),
                MenuItem::action("Next Terminal", NextTerminal),
                MenuItem::action("Next Terminal Needing Attention", NextAttentionTerminal),
                MenuItem::action("Switch Branch…", SwitchTerminalBranch),
                MenuItem::separator(),
                MenuItem::action("Zoom In", TerminalZoomIn),
                MenuItem::action("Zoom Out", TerminalZoomOut),
                MenuItem::action("Reset Zoom", TerminalZoomReset),
            ],
            disabled: false,
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Command Palette…", CommandPalette),
                MenuItem::separator(),
                MenuItem::action("Toggle Sidebar", ToggleSidebar),
                MenuItem::action("Toggle Right Dock", ToggleTools),
                MenuItem::separator(),
                MenuItem::action("Focus Next Region", FocusNextRegion),
                MenuItem::action("Focus Previous Region", FocusPreviousRegion),
                MenuItem::separator(),
                MenuItem::action("Terminals", FocusTerminalsView),
                MenuItem::action("Files", OpenFiles),
                MenuItem::action("Issues", OpenIssues),
                MenuItem::action("Pull Requests", OpenPullRequests),
                MenuItem::separator(),
                MenuItem::action("Focus Terminal Half", FocusTerminalHalf),
                MenuItem::action("Focus Code Half", FocusCodeHalf),
                MenuItem::action("Switch Terminal / Code Half", ToggleCentreHalf),
                MenuItem::action("Maximize / Restore Half", ToggleMaximizeHalf),
            ],
            disabled: false,
        },
    ]
}

fn menu_contains_action(items: &[MenuItem], action_name: &str) -> bool {
    items.iter().any(|item| match item {
        MenuItem::Action { action, .. } => action.name() == action_name,
        MenuItem::Submenu(sub) => menu_contains_action(&sub.items, action_name),
        MenuItem::Separator | MenuItem::SystemMenu(_) => false,
    })
}

fn is_function_key(key: &str) -> bool {
    key.len() > 1 && key.starts_with('f') && key[1..].bytes().all(|b| b.is_ascii_digit())
}

/// Resolves which top-level macOS menu title should flash for a triggered keystroke/action.
pub fn menu_title_for_keystroke(
    keystroke: &Keystroke,
    action_name: Option<&str>,
) -> Option<&'static str> {
    let has_shortcut_modifier = keystroke.modifiers.platform
        || keystroke.modifiers.control
        || keystroke.modifiers.alt
        || is_function_key(&keystroke.key);
    if !has_shortcut_modifier {
        return None;
    }

    if let Some(name) = action_name {
        const TOP_MENUS: [&str; 6] = ["Oxide", "File", "Edit", "Code", "Terminal", "View"];
        for menu in build_menus() {
            if menu_contains_action(&menu.items, name) {
                return TOP_MENUS
                    .into_iter()
                    .find(|&title| title == menu.name.as_ref());
            }
        }
        let short = name.rsplit("::").next().unwrap_or(name);
        if matches!(
            short,
            "Undo" | "Redo" | "Cut" | "Copy" | "Paste" | "SelectAll"
        ) {
            return Some("Edit");
        }
    }

    if keystroke.modifiers.platform
        && !keystroke.modifiers.control
        && !keystroke.modifiers.alt
        && matches!(keystroke.key.as_str(), "z" | "x" | "c" | "v" | "a")
    {
        return Some("Edit");
    }

    None
}

/// Flashes the matching top-level macOS menu bar title when a menu shortcut is used.
pub fn install_menu_flash_observer(cx: &mut App) {
    if !cfg!(target_os = "macos") {
        return;
    }
    cx.observe_keystrokes(|event, _window, cx| {
        let action_name = event.action.as_deref().map(|a| a.name());
        if let Some(title) = menu_title_for_keystroke(&event.keystroke, action_name) {
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1))
                    .await;
                oxide_platform::system::flash_menu_bar_title(title);
            })
            .detach();
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_shortcuts_across_platforms() {
        let parsed = ParsedShortcut::parse("Mod+Shift+T").expect("valid shortcut");
        assert_eq!(parsed.to_gpui_keystroke(), "shift-secondary-t");
        assert_eq!(format_shortcut("Mod+Shift+T", true), "⇧⌘T");
        assert_eq!(format_shortcut("Mod+Shift+T", false), "Ctrl+Shift+T");
    }

    #[test]
    fn terminal_zoom_in_matches_keyboard_variants_on_both_os_families() {
        let zoom_in = ParsedShortcut::parse("Mod++").expect("valid zoom-in shortcut");
        let unshifted_equals = Keystroke::parse("ctrl-=").unwrap();
        let shifted_equals = Keystroke::parse("ctrl-shift-=").unwrap();
        let shifted_plus = Keystroke::parse("ctrl-shift-+").unwrap();
        assert!(zoom_in.matches_terminal_zoom_in_variant(&unshifted_equals, false));
        assert!(zoom_in.matches_terminal_zoom_in_variant(&shifted_equals, false));
        assert!(zoom_in.matches_terminal_zoom_in_variant(&shifted_plus, false));

        let cmd_equals = Keystroke::parse("cmd-=").unwrap();
        let cmd_shift_equals = Keystroke::parse("cmd-shift-=").unwrap();
        let cmd_shift_plus = Keystroke::parse("cmd-shift-+").unwrap();
        assert!(zoom_in.matches_terminal_zoom_in_variant(&cmd_equals, true));
        assert!(zoom_in.matches_terminal_zoom_in_variant(&cmd_shift_equals, true));
        assert!(zoom_in.matches_terminal_zoom_in_variant(&cmd_shift_plus, true));
        assert!(!zoom_in.matches_terminal_zoom_in_variant(&unshifted_equals, true));
    }

    #[test]
    fn shortcuts_global_caches_parsed_bindings_and_overrides() {
        let defaults = ShortcutsGlobal::from_overrides(BTreeMap::new());
        let new_terminal = defaults
            .parsed_binding(ShortcutActionId::NewTerminal)
            .expect("default NewTerminal binding is cached");
        assert_eq!(
            new_terminal,
            &ParsedShortcut::parse("Mod+Shift+T").expect("valid default binding")
        );

        let overrides =
            BTreeMap::from([(ShortcutActionId::NewTerminal, "Ctrl+Shift+O".to_string())]);
        let rebound = ShortcutsGlobal::from_overrides(overrides);
        let new_terminal = rebound
            .parsed_binding(ShortcutActionId::NewTerminal)
            .expect("rebound NewTerminal binding is cached");
        assert_eq!(
            new_terminal,
            &ParsedShortcut::parse("Ctrl+Shift+O").expect("valid override")
        );
    }

    #[test]
    fn terminal_priority_detects_bare_ctrl_letter_and_escape() {
        let ctrl_c = ParsedShortcut::parse("Ctrl+C").expect("ctrl+c");
        assert!(ctrl_c.is_terminal_conflict(true));
        assert!(ctrl_c.is_terminal_conflict(false));

        let esc = ParsedShortcut::parse("Escape").expect("escape");
        assert!(esc.is_terminal_conflict(true));

        let mod_n = ParsedShortcut::parse("Mod+N").expect("mod+n");
        assert!(!mod_n.is_terminal_conflict(true));
        assert!(mod_n.is_terminal_conflict(false));
    }

    #[test]
    fn parses_and_formats_terminal_zoom_shortcuts() {
        let zoom_in = ParsedShortcut::parse("Mod++").expect("mod++");
        assert_eq!(zoom_in.to_gpui_keystroke(), "secondary-+");
        assert_eq!(format_shortcut("Mod++", true), "⌘+");
        assert_eq!(format_shortcut("Mod++", false), "Ctrl++");
        assert!(!zoom_in.is_terminal_conflict(true));
        assert!(!zoom_in.is_terminal_conflict(false));
    }

    #[test]
    fn resolves_menu_title_for_mac_shortcuts_and_edit_actions() {
        let cmd_c = Keystroke::parse("cmd-c").expect("cmd-c");
        assert_eq!(
            menu_title_for_keystroke(&cmd_c, Some("input::Copy")),
            Some("Edit")
        );
        assert_eq!(menu_title_for_keystroke(&cmd_c, None), Some("Edit"));

        let cmd_s = Keystroke::parse("cmd-s").expect("cmd-s");
        assert_eq!(
            menu_title_for_keystroke(&cmd_s, Some(SaveFile.name())),
            Some("File")
        );

        let plain_a = Keystroke::parse("a").expect("a");
        assert_eq!(menu_title_for_keystroke(&plain_a, None), None);
    }

    #[test]
    fn menus_do_not_duplicate_actions() {
        fn collect(items: &[MenuItem], seen: &mut std::collections::HashSet<String>) {
            for item in items {
                match item {
                    MenuItem::Action { action, .. } => {
                        let name = action.name().to_string();
                        assert!(seen.insert(name.clone()), "duplicate menu action: {name}");
                    }
                    MenuItem::Submenu(sub) => collect(&sub.items, seen),
                    MenuItem::Separator | MenuItem::SystemMenu(_) => {}
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        for menu in build_menus() {
            collect(&menu.items, &mut seen);
        }
    }

    #[test]
    fn parses_and_formats_terminal_zoom_shortcuts_part2() {
        let zoom_out = ParsedShortcut::parse("Mod+-").expect("mod+-");
        assert_eq!(zoom_out.to_gpui_keystroke(), "secondary--");
        assert_eq!(format_shortcut("Mod+-", true), "⌘-");
        assert_eq!(format_shortcut("Mod+-", false), "Ctrl+-");
        assert!(!zoom_out.is_terminal_conflict(true));
        assert!(!zoom_out.is_terminal_conflict(false));

        let zoom_reset = ParsedShortcut::parse("Mod+0").expect("mod+0");
        assert_eq!(zoom_reset.to_gpui_keystroke(), "secondary-0");
        assert_eq!(format_shortcut("Mod+0", true), "⌘0");
        assert_eq!(format_shortcut("Mod+0", false), "Ctrl+0");
    }

    #[test]
    fn preview_shortcut_labels_use_sentence_case() {
        for (id, expected) in [
            (ShortcutActionId::TogglePreview, "Toggle preview"),
            (ShortcutActionId::ToggleSplitPreview, "Toggle split preview"),
        ] {
            let spec = SHORTCUT_SPECS
                .iter()
                .find(|spec| spec.id == id)
                .expect("preview shortcut spec");
            assert_eq!(spec.label, expected);
        }
    }

    #[test]
    fn trigger_completions_shortcut_is_ctrl_space_scoped_to_code() {
        let spec = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == ShortcutActionId::TriggerCompletions)
            .expect("TriggerCompletions spec");
        assert_eq!(spec.category, ShortcutCategory::Code);
        assert_eq!(spec.scope, ShortcutScope::Code);
        assert_eq!(spec.default_binding, "Ctrl+Space");
        let parsed = ParsedShortcut::parse(spec.default_binding).expect("valid Ctrl+Space");
        assert_eq!(parsed.to_gpui_keystroke(), "ctrl-space");
    }

    #[test]
    fn problem_navigation_shortcuts_are_f8_and_shift_f8_scoped_to_code() {
        let next = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == ShortcutActionId::NextProblem)
            .expect("NextProblem spec");
        assert_eq!(next.category, ShortcutCategory::Code);
        assert_eq!(next.scope, ShortcutScope::Code);
        assert_eq!(next.default_binding, "F8");
        let parsed_next = ParsedShortcut::parse(next.default_binding).expect("valid F8");
        assert_eq!(parsed_next.to_gpui_keystroke(), "f8");

        let prev = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == ShortcutActionId::PreviousProblem)
            .expect("PreviousProblem spec");
        assert_eq!(prev.category, ShortcutCategory::Code);
        assert_eq!(prev.scope, ShortcutScope::Code);
        assert_eq!(prev.default_binding, "Shift+F8");
        let parsed_prev = ParsedShortcut::parse(prev.default_binding).expect("valid Shift+F8");
        assert_eq!(parsed_prev.to_gpui_keystroke(), "shift-f8");
    }

    #[test]
    fn quick_fix_shortcut_is_mod_dot_scoped_to_code() {
        let spec = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == ShortcutActionId::QuickFix)
            .expect("QuickFix spec");
        assert_eq!(spec.category, ShortcutCategory::Code);
        assert_eq!(spec.scope, ShortcutScope::Code);
        assert_eq!(spec.default_binding, "Mod+.");
        let parsed = ParsedShortcut::parse(spec.default_binding).expect("valid Mod+.");
        assert_eq!(parsed.to_gpui_keystroke(), "secondary-.");
    }

    #[test]
    fn goto_def_hover_and_nav_history_shortcuts_are_scoped_to_code() {
        let expected = [
            (ShortcutActionId::GoToDefinition, "F12", "f12"),
            (ShortcutActionId::FindReferences, "Shift+F12", "shift-f12"),
            (
                ShortcutActionId::GoToImplementation,
                "Mod+F12",
                "secondary-f12",
            ),
            (ShortcutActionId::WorkspaceSymbols, "Mod+T", "secondary-t"),
            (ShortcutActionId::ShowHover, "Mod+Alt+I", "alt-secondary-i"),
            (
                ShortcutActionId::NavigateBack,
                if cfg!(target_os = "macos") {
                    "Ctrl+-"
                } else {
                    "Alt+Left"
                },
                if cfg!(target_os = "macos") {
                    "ctrl--"
                } else {
                    "alt-left"
                },
            ),
            (
                ShortcutActionId::NavigateForward,
                if cfg!(target_os = "macos") {
                    "Ctrl+Shift+-"
                } else {
                    "Alt+Right"
                },
                if cfg!(target_os = "macos") {
                    "ctrl-shift--"
                } else {
                    "alt-right"
                },
            ),
        ];

        for (id, binding, gpui_key) in expected {
            let spec = SHORTCUT_SPECS
                .iter()
                .find(|s| s.id == id)
                .expect("shortcut spec registered");
            assert_eq!(spec.category, ShortcutCategory::Code);
            assert_eq!(spec.scope, ShortcutScope::Code);
            assert_eq!(spec.default_binding, binding);
            let parsed = ParsedShortcut::parse(spec.default_binding).expect("valid shortcut");
            assert_eq!(parsed.to_gpui_keystroke(), gpui_key);
        }
    }

    #[test]
    fn goto_line_and_symbol_shortcuts_are_scoped_to_code() {
        let expected = [
            (ShortcutActionId::GoToLine, "Ctrl+G", "ctrl-g"),
            (
                ShortcutActionId::GoToSymbol,
                "Mod+Shift+O",
                "shift-secondary-o",
            ),
        ];

        for (id, binding, gpui_key) in expected {
            let spec = SHORTCUT_SPECS
                .iter()
                .find(|s| s.id == id)
                .expect("shortcut spec registered");
            assert_eq!(spec.category, ShortcutCategory::Code);
            assert_eq!(spec.scope, ShortcutScope::Code);
            assert_eq!(spec.default_binding, binding);
            let parsed = ParsedShortcut::parse(spec.default_binding).expect("valid shortcut");
            assert_eq!(parsed.to_gpui_keystroke(), gpui_key);
        }
    }

    #[test]
    fn rename_and_format_shortcuts_are_scoped_to_code() {
        let expected = [
            (ShortcutActionId::RenameSymbol, "F2", "f2"),
            (
                ShortcutActionId::FormatDocument,
                "Shift+Alt+F",
                "alt-shift-f",
            ),
        ];

        for (id, binding, gpui_key) in expected {
            let spec = SHORTCUT_SPECS
                .iter()
                .find(|s| s.id == id)
                .expect("shortcut spec registered");
            assert_eq!(spec.category, ShortcutCategory::Code);
            assert_eq!(spec.scope, ShortcutScope::Code);
            assert_eq!(spec.default_binding, binding);
            let parsed = ParsedShortcut::parse(spec.default_binding).expect("valid shortcut");
            assert_eq!(parsed.to_gpui_keystroke(), gpui_key);
        }
    }

    #[test]
    fn trigger_signature_help_shortcut_is_mod_shift_space_scoped_to_code() {
        let spec = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == ShortcutActionId::TriggerSignatureHelp)
            .expect("TriggerSignatureHelp spec");
        assert_eq!(spec.category, ShortcutCategory::Code);
        assert_eq!(spec.scope, ShortcutScope::Code);
        assert_eq!(spec.default_binding, "Mod+Shift+Space");
        let parsed = ParsedShortcut::parse(spec.default_binding).expect("valid Mod+Shift+Space");
        assert_eq!(parsed.to_gpui_keystroke(), "shift-secondary-space");
    }

    #[test]
    fn mod_n_matches_ctrl_n_on_non_macos_and_cmd_n_on_macos() {
        let parsed = ParsedShortcut::parse("Mod+N").expect("valid Mod+N");
        let ctrl_n = Keystroke::parse("ctrl-n").expect("ctrl-n");
        let cmd_n = Keystroke::parse("cmd-n").expect("cmd-n");

        assert!(parsed.matches_keystroke(&ctrl_n, false));
        assert!(!parsed.matches_keystroke(&cmd_n, false));
        assert!(!parsed.matches_keystroke(&ctrl_n, true));
        assert!(parsed.matches_keystroke(&cmd_n, true));
    }

    #[gpui_kit::test]
    fn new_terminal_picker_is_bound_inside_terminal_context(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(ShortcutsGlobal::from_overrides(BTreeMap::new()));
            apply_keybindings_and_menus(cx);

            let key_bindings_ref = cx.key_bindings();
            let key_bindings = key_bindings_ref.borrow();
            let new_terminal_binding = key_bindings
                .bindings()
                .find(|b| b.action().name() == NewTerminalPicker.name())
                .expect("NewTerminalPicker keybinding registered");
            let predicate = new_terminal_binding
                .predicate()
                .expect("workspace predicate");
            assert_eq!(
                predicate.to_string(),
                format!("{WORKSPACE_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}")
            );
        });
    }

    #[test]
    fn ctrl_backslash_is_a_terminal_conflict_on_linux_and_windows() {
        let toggle_tools = ParsedShortcut::parse("Mod+\\").expect("valid Mod+\\");
        assert!(!toggle_tools.is_terminal_conflict(true));
        assert!(toggle_tools.is_terminal_conflict(false));
    }

    #[gpui_kit::test]
    fn root_ctrl_c_excludes_terminal_context_on_non_macos(cx: &mut gpui_kit::TestAppContext) {
        if cfg!(target_os = "macos") {
            return;
        }
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(ShortcutsGlobal::from_overrides(BTreeMap::new()));
            apply_keybindings_and_menus(cx);

            let key_bindings_ref = cx.key_bindings();
            let key_bindings = key_bindings_ref.borrow();
            let root_copy = key_bindings
                .bindings()
                .find(|b| {
                    b.action().type_id() == std::any::TypeId::of::<InputCopy>()
                        && b.keystrokes().len() == 1
                        && b.keystrokes()[0].modifiers().control
                        && b.keystrokes()[0].key().eq_ignore_ascii_case("c")
                        && b.predicate()
                            .is_some_and(|p| p.to_string().contains("Root"))
                })
                .expect("Root ctrl-c Copy keybinding registered");
            let predicate = root_copy.predicate().expect("Root predicate");
            assert_eq!(
                predicate.to_string(),
                format!("Root && !{TERMINAL_CONTEXT}")
            );
        });
    }

    #[test]
    fn non_macos_arrow_shortcuts_display_short_names_and_resolve_aliases() {
        assert_eq!(format_shortcut("Alt+Left", false), "Alt+Left");
        assert_eq!(format_shortcut("Alt+Up", false), "Alt+Up");
        let mod_h = ParsedShortcut::parse("Mod+H").expect("Mod+H");
        let ctrl_h = ParsedShortcut::parse("Ctrl+H").expect("Ctrl+H");
        assert!(mod_h.same_on_os(&ctrl_h, false));
        assert!(!mod_h.same_on_os(&ctrl_h, true));
    }

    #[gpui_kit::test]
    fn switch_terminal_branch_shortcut_is_terminal_priority_safe_and_in_menu(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let spec = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == ShortcutActionId::SwitchTerminalBranch)
            .expect("SwitchTerminalBranch spec registered");
        assert_eq!(spec.category, ShortcutCategory::ProjectsAndTerminals);
        assert_eq!(spec.scope, ShortcutScope::Global);
        let parsed = ParsedShortcut::parse(spec.default_binding).expect("valid default binding");
        assert!(!parsed.is_terminal_conflict(true));
        assert!(!parsed.is_terminal_conflict(false));

        let terminal_menu = build_menus()
            .into_iter()
            .find(|m| m.name.as_ref() == "Terminal")
            .expect("Terminal menu");
        assert!(terminal_menu.items.iter().any(|item| {
            matches!(item, MenuItem::Action { action, .. } if action.name() == SwitchTerminalBranch.name())
        }));

        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(ShortcutsGlobal::from_overrides(BTreeMap::new()));
            apply_keybindings_and_menus(cx);

            let key_bindings_ref = cx.key_bindings();
            let key_bindings = key_bindings_ref.borrow();
            let binding = key_bindings
                .bindings()
                .find(|b| b.action().name() == SwitchTerminalBranch.name())
                .expect("SwitchTerminalBranch keybinding registered");
            let predicate = binding.predicate().expect("workspace predicate");
            assert_eq!(
                predicate.to_string(),
                format!("{WORKSPACE_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}")
            );
        });
    }

    #[gpui_kit::test]
    fn focus_navigation_shortcuts_are_registered_and_terminal_safe(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let expected = [
            (
                ShortcutActionId::FocusNextRegion,
                "F6",
                FocusNextRegion.name(),
            ),
            (
                ShortcutActionId::FocusPreviousRegion,
                "Shift+F6",
                FocusPreviousRegion.name(),
            ),
            (
                ShortcutActionId::FocusTerminalsView,
                "Mod+Shift+U",
                FocusTerminalsView.name(),
            ),
            (
                ShortcutActionId::FocusTerminalHalf,
                "Mod+Shift+J",
                FocusTerminalHalf.name(),
            ),
            (
                ShortcutActionId::FocusCodeHalf,
                "Mod+Shift+D",
                FocusCodeHalf.name(),
            ),
            (
                ShortcutActionId::ToggleCentreHalf,
                "Mod+Shift+R",
                ToggleCentreHalf.name(),
            ),
        ];

        let menus = build_menus();
        for (id, binding, action_name) in expected {
            let spec = SHORTCUT_SPECS
                .iter()
                .find(|s| s.id == id)
                .expect("shortcut spec registered");
            assert_eq!(spec.category, ShortcutCategory::Navigation);
            assert_eq!(spec.scope, ShortcutScope::Global);
            assert_eq!(spec.default_binding, binding);

            let parsed = ParsedShortcut::parse(spec.default_binding).expect("valid shortcut");
            assert!(!parsed.is_terminal_conflict(true), "{id:?} macOS conflict");
            assert!(
                !parsed.is_terminal_conflict(false),
                "{id:?} Linux/Windows conflict"
            );
            assert!(
                menus
                    .iter()
                    .any(|m| menu_contains_action(&m.items, action_name)),
                "{action_name} must be present in native menus"
            );
        }

        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(ShortcutsGlobal::from_overrides(BTreeMap::new()));
            apply_keybindings_and_menus(cx);

            let key_bindings_ref = cx.key_bindings();
            let key_bindings = key_bindings_ref.borrow();
            for (_, _, action_name) in expected {
                let binding = key_bindings
                    .bindings()
                    .find(|b| b.action().name() == action_name)
                    .expect("navigation keybinding registered");
                let predicate = binding.predicate().expect("workspace predicate");
                assert_eq!(
                    predicate.to_string(),
                    format!("{WORKSPACE_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}")
                );
            }
        });
    }

    #[gpui_kit::test]
    fn code_workspace_navigation_shortcuts_are_registered_and_quick_open_is_global(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let expected = [
            (ShortcutActionId::CloseFileTab, "Mod+W", CloseFileTab.name()),
            (
                ShortcutActionId::NextFileTab,
                "Ctrl+Tab",
                NextFileTab.name(),
            ),
            (
                ShortcutActionId::PreviousFileTab,
                "Ctrl+Shift+Tab",
                PreviousFileTab.name(),
            ),
            (ShortcutActionId::PinFileTab, "Mod+Alt+P", PinFileTab.name()),
            (
                ShortcutActionId::SelectFileTab1,
                "Mod+1",
                SelectFileTab1.name(),
            ),
            (
                ShortcutActionId::SelectFileTab9,
                "Mod+9",
                SelectFileTab9.name(),
            ),
            (
                ShortcutActionId::ToggleSplitFocus,
                "Mod+Alt+\\",
                ToggleSplitFocus.name(),
            ),
            (
                ShortcutActionId::OpenLanguagePopover,
                "Mod+Alt+L",
                OpenLanguagePopover.name(),
            ),
            (
                ShortcutActionId::OpenIndentationPopover,
                "Mod+Alt+E",
                OpenIndentationPopover.name(),
            ),
        ];

        for (id, binding, _action_name) in expected {
            let spec = SHORTCUT_SPECS
                .iter()
                .find(|s| s.id == id)
                .expect("code workspace shortcut spec registered");
            assert_eq!(spec.category, ShortcutCategory::Code);
            assert_eq!(spec.scope, ShortcutScope::Code);
            assert_eq!(spec.default_binding, binding);
            assert!(
                ParsedShortcut::parse(spec.default_binding).is_some(),
                "{id:?} default binding must parse"
            );
        }

        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(ShortcutsGlobal::from_overrides(BTreeMap::new()));
            apply_keybindings_and_menus(cx);

            let key_bindings_ref = cx.key_bindings();
            let key_bindings = key_bindings_ref.borrow();
            for (_, _, action_name) in expected {
                let binding = key_bindings
                    .bindings()
                    .find(|b| b.action().name() == action_name)
                    .expect("code workspace keybinding registered");
                let predicate = binding.predicate().expect("code predicate");
                assert_eq!(predicate.to_string(), CODE_CONTEXT);
            }

            let quick_open = key_bindings
                .bindings()
                .find(|b| b.action().name() == QuickOpen.name())
                .expect("QuickOpen keybinding registered");
            let qo_predicate = quick_open.predicate().expect("QuickOpen predicate");
            let expected_qo = if cfg!(target_os = "macos") {
                format!("({WORKSPACE_CONTEXT} || {CODE_CONTEXT}) && !{SHORTCUT_RECORDER_CONTEXT}")
            } else {
                format!(
                    "({WORKSPACE_CONTEXT} || {CODE_CONTEXT}) && !{TERMINAL_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}"
                )
            };
            assert_eq!(qo_predicate.to_string(), expected_qo);
            assert!(SHORTCUT_SPECS.iter().any(|s| s.id == ShortcutActionId::QuickOpen));
            assert!(
                SHORTCUT_SPECS
                    .iter()
                    .any(|s| s.id == ShortcutActionId::RevealInFilesView)
            );
            for (action_id, action_name) in [
                (ShortcutActionId::SearchInFiles, SearchInFiles.name()),
                (ShortcutActionId::ReplaceInFiles, ReplaceInFiles.name()),
            ] {
                assert!(SHORTCUT_SPECS.iter().any(|s| s.id == action_id));
                let binding = key_bindings
                    .bindings()
                    .find(|b| b.action().name() == action_name)
                    .expect("project search/replace keybinding registered");
                let predicate = binding.predicate().expect("search/replace predicate");
                assert_eq!(
                    predicate.to_string(),
                    format!(
                        "({WORKSPACE_CONTEXT} || {CODE_CONTEXT}) && !{TERMINAL_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}"
                    ),
                    "SearchInFiles / ReplaceInFiles must respect strict Terminal priority"
                );
            }
        });
    }

    #[gpui_kit::test]
    async fn terminal_jump_and_attention_shortcuts_are_registered_and_terminal_safe(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let expected = [
            (
                ShortcutActionId::NextAttentionTerminal,
                "Mod+Shift+A",
                NextAttentionTerminal.name(),
            ),
            (
                ShortcutActionId::SelectTerminal1,
                "Mod+1",
                SelectTerminal1.name(),
            ),
            (
                ShortcutActionId::SelectTerminal2,
                "Mod+2",
                SelectTerminal2.name(),
            ),
            (
                ShortcutActionId::SelectTerminal3,
                "Mod+3",
                SelectTerminal3.name(),
            ),
            (
                ShortcutActionId::SelectTerminal4,
                "Mod+4",
                SelectTerminal4.name(),
            ),
            (
                ShortcutActionId::SelectTerminal5,
                "Mod+5",
                SelectTerminal5.name(),
            ),
            (
                ShortcutActionId::SelectTerminal6,
                "Mod+6",
                SelectTerminal6.name(),
            ),
            (
                ShortcutActionId::SelectTerminal7,
                "Mod+7",
                SelectTerminal7.name(),
            ),
            (
                ShortcutActionId::SelectTerminal8,
                "Mod+8",
                SelectTerminal8.name(),
            ),
            (
                ShortcutActionId::SelectTerminal9,
                "Mod+9",
                SelectTerminal9.name(),
            ),
        ];

        let menus = build_menus();
        assert!(
            menus
                .iter()
                .any(|m| menu_contains_action(&m.items, NextAttentionTerminal.name())),
            "NextAttentionTerminal must be present in native menus"
        );

        for (id, binding, _) in expected {
            let spec = SHORTCUT_SPECS
                .iter()
                .find(|s| s.id == id)
                .expect("shortcut spec registered");
            assert_eq!(spec.category, ShortcutCategory::ProjectsAndTerminals);
            assert_eq!(spec.scope, ShortcutScope::Global);
            assert_eq!(spec.default_binding, binding);

            let parsed = ParsedShortcut::parse(spec.default_binding).expect("valid shortcut");
            assert!(!parsed.is_terminal_conflict(true), "{id:?} macOS conflict");
            assert!(
                !parsed.is_terminal_conflict(false),
                "{id:?} Linux/Windows conflict"
            );
        }

        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(ShortcutsGlobal::from_overrides(BTreeMap::new()));
            apply_keybindings_and_menus(cx);

            let key_bindings_ref = cx.key_bindings();
            let key_bindings = key_bindings_ref.borrow();
            for (_, _, action_name) in expected {
                let binding = key_bindings
                    .bindings()
                    .find(|b| b.action().name() == action_name)
                    .expect("terminal jump keybinding registered");
                let predicate = binding.predicate().expect("workspace predicate");
                assert_eq!(
                    predicate.to_string(),
                    format!("{WORKSPACE_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}")
                );
            }
        });
    }

    #[gpui_kit::test]
    async fn command_palette_shortcut_is_registered_terminal_safe_and_in_menu(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let spec = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == ShortcutActionId::CommandPalette)
            .expect("CommandPalette shortcut spec registered");
        assert_eq!(spec.category, ShortcutCategory::Navigation);
        assert_eq!(spec.scope, ShortcutScope::Global);
        assert_eq!(spec.default_binding, "Mod+Shift+P");

        let parsed = ParsedShortcut::parse(spec.default_binding).expect("valid shortcut");
        assert!(!parsed.is_terminal_conflict(true), "macOS conflict");
        assert!(
            !parsed.is_terminal_conflict(false),
            "Linux/Windows conflict"
        );

        let menus = build_menus();
        assert!(
            menus
                .iter()
                .any(|m| menu_contains_action(&m.items, CommandPalette.name())),
            "CommandPalette must be present in native menus"
        );

        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(ShortcutsGlobal::from_overrides(BTreeMap::new()));
            apply_keybindings_and_menus(cx);

            let key_bindings_ref = cx.key_bindings();
            let key_bindings = key_bindings_ref.borrow();
            let binding = key_bindings
                .bindings()
                .find(|b| b.action().name() == CommandPalette.name())
                .expect("CommandPalette keybinding registered");
            let predicate = binding.predicate().expect("workspace predicate");
            assert_eq!(
                predicate.to_string(),
                format!("{WORKSPACE_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}")
            );
        });
    }

    #[gpui_kit::test]
    async fn picker_github_home_end_are_scoped_to_clone_github_context(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(ShortcutsGlobal::from_overrides(BTreeMap::new()));
            apply_keybindings_and_menus(cx);

            let key_bindings_ref = cx.key_bindings();
            let key_bindings = key_bindings_ref.borrow();
            for action_name in [PickerGithubHome.name(), PickerGithubEnd.name()] {
                let matches: Vec<_> = key_bindings
                    .bindings()
                    .filter(|b| b.action().name() == action_name)
                    .collect();
                assert!(
                    !matches.is_empty(),
                    "{action_name} must remain registered for the New Terminal picker"
                );
                for binding in matches {
                    let predicate = binding
                        .predicate()
                        .expect("picker github home/end must be scoped")
                        .to_string();
                    assert!(
                        predicate.contains(PICKER_CLONE_GITHUB_CONTEXT),
                        "{action_name} must be scoped to {PICKER_CLONE_GITHUB_CONTEXT}, got {predicate}"
                    );
                    assert_ne!(
                        predicate, "Input",
                        "{action_name} must not be bound globally on bare Input"
                    );
                }
            }
        });
    }

    #[gpui_kit::test]
    async fn editor_group_shortcuts_are_scoped_to_code_and_preserve_terminal_priority(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        for (id, expected_binding) in [
            (ShortcutActionId::SplitEditorRight, "Mod+\\"),
            (ShortcutActionId::FocusNextEditorGroup, "Mod+Alt+Right"),
            (ShortcutActionId::FocusPreviousEditorGroup, "Mod+Alt+Left"),
            (ShortcutActionId::MoveTabToOtherGroup, "Mod+Shift+Alt+Right"),
        ] {
            let spec = SHORTCUT_SPECS
                .iter()
                .find(|s| s.id == id)
                .expect("spec exists");
            assert_eq!(spec.scope, ShortcutScope::Code);
            assert_eq!(spec.default_binding, expected_binding);
        }

        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(ShortcutsGlobal::from_overrides(BTreeMap::new()));
            apply_keybindings_and_menus(cx);

            let key_bindings_ref = cx.key_bindings();
            let key_bindings = key_bindings_ref.borrow();
            for action_name in [
                SplitEditorRight.name(),
                FocusNextEditorGroup.name(),
                FocusPreviousEditorGroup.name(),
                MoveTabToOtherGroup.name(),
            ] {
                let matches: Vec<_> = key_bindings
                    .bindings()
                    .filter(|b| b.action().name() == action_name)
                    .collect();
                assert!(!matches.is_empty(), "{action_name} must be registered");
                for binding in matches {
                    let predicate = binding
                        .predicate()
                        .expect("editor group action must be scoped")
                        .to_string();
                    assert!(
                        predicate == CODE_CONTEXT || predicate == "Input",
                        "{action_name} must be scoped to Code or Input (never Terminal), got {predicate}"
                    );
                }
            }
        });
    }

    #[gpui_kit::test]
    async fn vscode_editing_shortcuts_preserve_terminal_priority_and_avoid_cursor_collisions(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let specs = [
            (ShortcutActionId::InsertLineAbove, "Mod+Shift+Enter"),
            (ShortcutActionId::SelectLine, "Mod+L"),
            (ShortcutActionId::JoinLines, ""),
            (ShortcutActionId::ExpandSelection, "Shift+Alt+Right"),
            (ShortcutActionId::ShrinkSelection, "Shift+Alt+Left"),
            (ShortcutActionId::AddCursorAbove, "Mod+Alt+Up"),
            (ShortcutActionId::AddCursorBelow, "Mod+Alt+Down"),
            (ShortcutActionId::UndoCursor, "Mod+U"),
            (ShortcutActionId::SortLinesAscending, ""),
            (ShortcutActionId::SortLinesDescending, ""),
        ];
        for (id, expected_binding) in specs {
            let spec = SHORTCUT_SPECS
                .iter()
                .find(|s| s.id == id)
                .expect("spec exists");
            assert_eq!(spec.category, ShortcutCategory::Code);
            assert_eq!(spec.scope, ShortcutScope::Code);
            assert_eq!(spec.default_binding, expected_binding);
        }

        // AddCursorAbove/Below must not collide with DuplicateLineUp/Down on any OS.
        let dup_up = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == ShortcutActionId::DuplicateLineUp)
            .unwrap()
            .default_binding;
        let dup_down = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == ShortcutActionId::DuplicateLineDown)
            .unwrap()
            .default_binding;
        let add_up = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == ShortcutActionId::AddCursorAbove)
            .unwrap()
            .default_binding;
        let add_down = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == ShortcutActionId::AddCursorBelow)
            .unwrap()
            .default_binding;
        assert_ne!(dup_up, add_up);
        assert_ne!(dup_down, add_down);

        // Verify parameterized binding matches across macOS, Linux, and Windows.
        let add_up_parsed = ParsedShortcut::parse(add_up).unwrap();
        let dup_up_parsed = ParsedShortcut::parse(dup_up).unwrap();
        for is_mac in [true, false] {
            let shift_alt_up = Keystroke::parse("shift-alt-up").unwrap();
            let mod_alt_up = if is_mac {
                Keystroke::parse("cmd-alt-up").unwrap()
            } else {
                Keystroke::parse("ctrl-alt-up").unwrap()
            };
            assert!(add_up_parsed.matches_keystroke(&mod_alt_up, is_mac));
            assert!(!add_up_parsed.matches_keystroke(&shift_alt_up, is_mac));
            assert!(dup_up_parsed.matches_keystroke(&shift_alt_up, is_mac));
            assert!(!dup_up_parsed.matches_keystroke(&mod_alt_up, is_mac));
        }

        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(ShortcutsGlobal::from_overrides(BTreeMap::new()));
            apply_keybindings_and_menus(cx);

            let key_bindings_ref = cx.key_bindings();
            let key_bindings = key_bindings_ref.borrow();

            // Every bound Code editing action is scoped to Code or Input (never Terminal).
            for action_name in [
                InsertLineAbove.name(),
                SelectLine.name(),
                ExpandSelection.name(),
                ShrinkSelection.name(),
                AddCursorAbove.name(),
                AddCursorBelow.name(),
                UndoCursor.name(),
            ] {
                let matches: Vec<_> = key_bindings
                    .bindings()
                    .filter(|b| b.action().name() == action_name)
                    .collect();
                assert!(!matches.is_empty(), "{action_name} must be registered");
                for binding in matches {
                    let predicate = binding
                        .predicate()
                        .expect("code editing action must be scoped")
                        .to_string();
                    assert!(
                        predicate == CODE_CONTEXT || predicate == "Input",
                        "{action_name} must be scoped to Code or Input (never Terminal), got {predicate}"
                    );
                }
            }

            // On Linux and Windows, Ctrl+Shift+Z is bound to InputRedo on Input (not Terminal).
            if !cfg!(target_os = "macos") {
                let ctrl_shift_z_redo = key_bindings.bindings().any(|b| {
                    b.action().type_id() == std::any::TypeId::of::<InputRedo>()
                        && b.predicate().is_some_and(|p| p.to_string() == "Input")
                        && matches!(
                            b.keystrokes(),
                            [ks] if ks.modifiers().control
                                && ks.modifiers().shift
                                && !ks.modifiers().alt
                                && !ks.modifiers().platform
                                && ks.key().eq_ignore_ascii_case("z")
                        )
                });
                assert!(
                    ctrl_shift_z_redo,
                    "Ctrl+Shift+Z must be bound to Redo on Input for Linux/Windows"
                );
            }
        });
    }

    #[gpui_kit::test]
    async fn reopen_closed_tab_binds_to_code_context_only_preserving_terminal_priority(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let reopen_spec = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == ShortcutActionId::ReopenClosedTab)
            .expect("ReopenClosedTab spec");
        assert_eq!(reopen_spec.default_binding, "Mod+Shift+T");
        assert_eq!(reopen_spec.scope, ShortcutScope::Code);

        let new_term_spec = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == ShortcutActionId::NewTerminal)
            .expect("NewTerminal spec");
        assert_eq!(new_term_spec.default_binding, "Mod+Shift+T");

        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(ShortcutsGlobal::from_overrides(BTreeMap::new()));
            apply_keybindings_and_menus(cx);
            let bindings_ref = cx.key_bindings();
            let bindings = bindings_ref.borrow();

            let reopen_matches: Vec<_> = bindings
                .bindings()
                .filter(|b| b.action().name() == ReopenClosedTab.name())
                .collect();
            assert_eq!(reopen_matches.len(), 1);
            assert_eq!(
                reopen_matches[0]
                    .predicate()
                    .expect("ReopenClosedTab must be scoped")
                    .to_string(),
                CODE_CONTEXT
            );

            let new_term_matches: Vec<_> = bindings
                .bindings()
                .filter(|b| b.action().name() == NewTerminal.name())
                .collect();
            assert!(!new_term_matches.is_empty());
            assert!(
                new_term_matches.iter().any(|b| {
                    b.predicate()
                        .is_some_and(|p| p.to_string().contains(WORKSPACE_CONTEXT))
                }),
                "NewTerminal must stay bound in workspace context"
            );
        });
    }

    #[test]
    fn formatting_shortcuts_share_no_keys_and_stay_out_of_the_terminal() {
        let formatting: Vec<_> = SHORTCUT_SPECS
            .iter()
            .filter(|s| s.category == ShortcutCategory::Formatting)
            .collect();
        assert_eq!(formatting.len(), 9);
        for spec in formatting {
            assert_eq!(spec.scope, ShortcutScope::Markdown);
            assert!(!spec.scope.reaches_terminal());
            let parsed = ParsedShortcut::parse(spec.default_binding).expect(spec.label);
            // macOS reports Shift with a digit or a symbol as another key, which never matches.
            assert!(!parsed.shift, "{}", spec.label);
            for is_mac in [true, false] {
                for other in SHORTCUT_SPECS.iter().filter(|other| other.id != spec.id) {
                    assert!(
                        ParsedShortcut::parse(other.default_binding)
                            .is_none_or(|other| !other.same_on_os(&parsed, is_mac)),
                        "{} and {} share their keys",
                        spec.label,
                        other.label
                    );
                }
            }
        }
    }
}
