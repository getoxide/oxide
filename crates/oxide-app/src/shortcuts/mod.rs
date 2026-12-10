//! Oxide keyboard actions, customizable bindings, Terminal priority, and native menu bar.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::input::{
    Copy as InputCopy, Cut as InputCut, Paste as InputPaste, Redo as InputRedo,
    SelectAll as InputSelectAll, Undo as InputUndo,
};
use gpui_kit::{
    Action, App, Global, KeyBinding, KeyBindingContextPredicate, Keystroke, Menu, MenuItem,
    OsAction, SystemMenuType, actions,
};
use serde::{Deserialize, Serialize};

use crate::storage::{UiStorage, keys};

actions!(
    oxide,
    [
        OpenSettings,
        CheckForUpdates,
        ToggleSidebar,
        ToggleTools,
        NewTerminalPicker,
        NewTerminal,
        CloseTerminal,
        PreviousTerminal,
        NextTerminal,
        OpenFiles,
        FocusTerminals,
        OpenIssues,
        OpenPullRequests,
        ToggleMaximizeHalf,
        SwitchHalf,
        NextTab,
        PreviousTab,
        CloseTab,
        SaveFile,
        SaveAllFiles,
        QuickOpen,
        FindInFile,
        FindAndReplace,
        ToggleLineComment,
        ToggleBlockComment,
        MoveLineUp,
        MoveLineDown,
        DuplicateLineUp,
        DuplicateLineDown,
        DeleteLine,
        InsertLineBelow,
        SelectNextOccurrence,
        SelectAllOccurrences,
        Fold,
        Unfold,
        FoldAll,
        UnfoldAll,
        TriggerCompletions,
        NextProblem,
        PreviousProblem,
        QuickFix,
        JumpToMatchingBracket,
        GoToDefinition,
        ShowHover,
        NavigateBack,
        NavigateForward,
        GoToLine,
        GoToSymbol,
        RenameSymbol,
        FormatDocument,
        TriggerSignatureHelp,
        CodeBackspace,
        CodeIndent,
        CodeOutdent,
        Quit,
        TerminalTab,
        TerminalTabPrev,
        TerminalZoomIn,
        TerminalZoomOut,
        TerminalZoomReset,
        AboutOxide,
        HideOxide,
        HideOtherApps,
        ShowAllApps,
        MinimizeWindow,
        ZoomWindow,
        ShowShortcuts,
        ReportIssue,
    ]
);

/// Where Help › Report an Issue leads.
pub const REPORT_ISSUE_URL: &str = "https://github.com/getoxide/oxide/issues";

pub const WORKSPACE_CONTEXT: &str = "OxideWorkspace";
pub const TERMINAL_CONTEXT: &str = "OxideTerminal";
pub const CODE_CONTEXT: &str = "OxideCode";
/// Set on Settings › Shortcuts while it records, so pressed keys are recorded, not run.
pub const SHORTCUT_RECORDER_CONTEXT: &str = "OxideShortcutRecorder";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShortcutActionId {
    OpenSettings,
    ToggleSidebar,
    ToggleTools,
    NewTerminalPicker,
    NewTerminal,
    CloseTerminal,
    PreviousTerminal,
    NextTerminal,
    OpenFiles,
    FocusTerminals,
    OpenIssues,
    OpenPullRequests,
    ToggleMaximizeHalf,
    SwitchHalf,
    NextTab,
    PreviousTab,
    CloseTab,
    SaveFile,
    SaveAllFiles,
    FindInFile,
    FindAndReplace,
    ToggleLineComment,
    ToggleBlockComment,
    MoveLineUp,
    MoveLineDown,
    DuplicateLineUp,
    DuplicateLineDown,
    DeleteLine,
    InsertLineBelow,
    SelectNextOccurrence,
    SelectAllOccurrences,
    Fold,
    Unfold,
    FoldAll,
    UnfoldAll,
    TriggerCompletions,
    NextProblem,
    PreviousProblem,
    QuickFix,
    JumpToMatchingBracket,
    GoToDefinition,
    ShowHover,
    NavigateBack,
    NavigateForward,
    GoToLine,
    GoToSymbol,
    RenameSymbol,
    FormatDocument,
    TriggerSignatureHelp,
    TerminalZoomIn,
    TerminalZoomOut,
    TerminalZoomReset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutCategory {
    Navigation,
    ProjectsAndTerminals,
    SurfacesAndPanels,
    Code,
}

impl ShortcutCategory {
    pub const ALL: [Self; 4] = [
        Self::Navigation,
        Self::ProjectsAndTerminals,
        Self::SurfacesAndPanels,
        Self::Code,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Navigation => "Navigation",
            Self::ProjectsAndTerminals => "Projects and Terminals",
            Self::SurfacesAndPanels => "Panels",
            Self::Code => "Code",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutScope {
    Global,
    Code,
    Terminal,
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
        id: ShortcutActionId::ToggleSidebar,
        category: ShortcutCategory::Navigation,
        label: "Toggle sidebar",
        default_binding: "Mod+Shift+B",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::ToggleTools,
        category: ShortcutCategory::Navigation,
        label: "Toggle Issues and pull requests",
        default_binding: "Mod+\\",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::NewTerminalPicker,
        category: ShortcutCategory::ProjectsAndTerminals,
        label: "New terminal",
        // Ctrl+N belongs to the shell on Linux and Windows (Terminal priority).
        default_binding: if cfg!(target_os = "macos") {
            "Mod+N"
        } else {
            "Mod+Shift+N"
        },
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
        id: ShortcutActionId::OpenFiles,
        category: ShortcutCategory::SurfacesAndPanels,
        label: "Focus Files",
        default_binding: "Mod+Shift+E",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::FocusTerminals,
        category: ShortcutCategory::SurfacesAndPanels,
        label: "Focus Terminals",
        default_binding: "Mod+Shift+J",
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
        id: ShortcutActionId::SwitchHalf,
        category: ShortcutCategory::SurfacesAndPanels,
        label: "Switch focus between Terminal and Code",
        default_binding: "Ctrl+`",
        scope: ShortcutScope::Global,
    },
    ShortcutSpec {
        id: ShortcutActionId::NextTab,
        category: ShortcutCategory::Code,
        label: "Next tab",
        default_binding: "Ctrl+Tab",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::PreviousTab,
        category: ShortcutCategory::Code,
        label: "Previous tab",
        default_binding: "Ctrl+Shift+Tab",
        scope: ShortcutScope::Code,
    },
    ShortcutSpec {
        id: ShortcutActionId::CloseTab,
        category: ShortcutCategory::Code,
        label: "Close tab",
        default_binding: "Mod+W",
        scope: ShortcutScope::Code,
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
        id: ShortcutActionId::TriggerSignatureHelp,
        category: ShortcutCategory::Code,
        label: "Trigger parameter hints",
        default_binding: "Mod+Shift+Space",
        scope: ShortcutScope::Code,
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

    fn gpui_key_name(&self) -> String {
        match self.key.as_str() {
            "Enter" => "enter".to_string(),
            "Escape" => "escape".to_string(),
            "Backspace" => "backspace".to_string(),
            "Delete" => "delete".to_string(),
            "Tab" => "tab".to_string(),
            " " => "space".to_string(),
            "PageUp" => "pageup".to_string(),
            "PageDown" => "pagedown".to_string(),
            "Home" => "home".to_string(),
            "End" => "end".to_string(),
            "ArrowUp" => "up".to_string(),
            "ArrowDown" => "down".to_string(),
            "ArrowLeft" => "left".to_string(),
            "ArrowRight" => "right".to_string(),
            other => other.to_ascii_lowercase(),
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
        keystroke.key.eq_ignore_ascii_case(&self.gpui_key_name())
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
}

impl Global for ShortcutsGlobal {}

impl ShortcutsGlobal {
    pub fn load(storage: &UiStorage) -> Self {
        let overrides = storage
            .read::<ShortcutOverrides>(keys::SHORTCUTS)
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, binding)| binding.is_empty() || ParsedShortcut::parse(binding).is_some())
            .collect();
        Self::from_overrides(overrides)
    }

    pub fn from_overrides(overrides: ShortcutOverrides) -> Self {
        let mut resolved = BTreeMap::new();
        for spec in SHORTCUT_SPECS {
            let binding = overrides
                .get(&spec.id)
                .cloned()
                .unwrap_or_else(|| spec.default_binding.to_string());
            resolved.insert(spec.id, binding);
        }
        Self {
            overrides,
            resolved,
        }
    }

    pub fn binding(&self, id: ShortcutActionId) -> &str {
        self.resolved.get(&id).map(String::as_str).unwrap_or("")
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
        storage.write(keys::SHORTCUTS, &clean);
        let next = Self::from_overrides(clean);
        cx.set_global(next);
        apply_keybindings_and_menus(cx);
    }
}

/// Keys no shortcut can take: the Terminal's interrupt, and Oxide's fixed app keys.
fn reserved_reason(candidate: &ParsedShortcut, is_mac: bool) -> Option<&'static str> {
    let mut reserved = vec![
        (
            "Ctrl+C",
            "is reserved: it interrupts the program running in a Terminal.",
        ),
        ("Mod+Q", "is reserved for Quit Oxide."),
    ];
    if is_mac {
        reserved.push(("Mod+H", "is reserved for Hide Oxide."));
        reserved.push(("Mod+M", "is reserved for Minimize."));
    }
    reserved.into_iter().find_map(|(binding, reason)| {
        ParsedShortcut::parse(binding)
            .is_some_and(|key| key.same_on_os(candidate, is_mac))
            .then_some(reason)
    })
}

/// Why `candidate` cannot become the shortcut of `target`, as one sentence for the row being
/// edited: the key is reserved, or another action already uses it. `None` when it is free.
pub fn shortcut_refusal(
    shortcuts: &ShortcutsGlobal,
    target: ShortcutActionId,
    candidate: &str,
    is_mac: bool,
) -> Option<String> {
    let parsed = ParsedShortcut::parse(candidate)?;
    let formatted = format_shortcut(candidate, is_mac);
    if let Some(reason) = reserved_reason(&parsed, is_mac) {
        return Some(format!("{formatted} {reason}"));
    }
    let other = SHORTCUT_SPECS.iter().find(|spec| {
        spec.id != target
            && ParsedShortcut::parse(shortcuts.binding(spec.id))
                .is_some_and(|bound| bound.same_on_os(&parsed, is_mac))
    })?;
    Some(format!("{formatted} is already bound to {}.", other.label))
}

fn action_for_shortcut(id: ShortcutActionId) -> Box<dyn Action> {
    match id {
        ShortcutActionId::OpenSettings => Box::new(OpenSettings),
        ShortcutActionId::ToggleSidebar => Box::new(ToggleSidebar),
        ShortcutActionId::ToggleTools => Box::new(ToggleTools),
        ShortcutActionId::NewTerminalPicker => Box::new(NewTerminalPicker),
        ShortcutActionId::NewTerminal => Box::new(NewTerminal),
        ShortcutActionId::CloseTerminal => Box::new(CloseTerminal),
        ShortcutActionId::PreviousTerminal => Box::new(PreviousTerminal),
        ShortcutActionId::NextTerminal => Box::new(NextTerminal),
        ShortcutActionId::OpenFiles => Box::new(OpenFiles),
        ShortcutActionId::FocusTerminals => Box::new(FocusTerminals),
        ShortcutActionId::OpenIssues => Box::new(OpenIssues),
        ShortcutActionId::OpenPullRequests => Box::new(OpenPullRequests),
        ShortcutActionId::ToggleMaximizeHalf => Box::new(ToggleMaximizeHalf),
        ShortcutActionId::SwitchHalf => Box::new(SwitchHalf),
        ShortcutActionId::NextTab => Box::new(NextTab),
        ShortcutActionId::PreviousTab => Box::new(PreviousTab),
        ShortcutActionId::CloseTab => Box::new(CloseTab),
        ShortcutActionId::SaveFile => Box::new(SaveFile),
        ShortcutActionId::SaveAllFiles => Box::new(SaveAllFiles),
        ShortcutActionId::FindInFile => Box::new(FindInFile),
        ShortcutActionId::FindAndReplace => Box::new(FindAndReplace),
        ShortcutActionId::ToggleLineComment => Box::new(ToggleLineComment),
        ShortcutActionId::ToggleBlockComment => Box::new(ToggleBlockComment),
        ShortcutActionId::MoveLineUp => Box::new(MoveLineUp),
        ShortcutActionId::MoveLineDown => Box::new(MoveLineDown),
        ShortcutActionId::DuplicateLineUp => Box::new(DuplicateLineUp),
        ShortcutActionId::DuplicateLineDown => Box::new(DuplicateLineDown),
        ShortcutActionId::DeleteLine => Box::new(DeleteLine),
        ShortcutActionId::InsertLineBelow => Box::new(InsertLineBelow),
        ShortcutActionId::SelectNextOccurrence => Box::new(SelectNextOccurrence),
        ShortcutActionId::SelectAllOccurrences => Box::new(SelectAllOccurrences),
        ShortcutActionId::Fold => Box::new(Fold),
        ShortcutActionId::Unfold => Box::new(Unfold),
        ShortcutActionId::FoldAll => Box::new(FoldAll),
        ShortcutActionId::UnfoldAll => Box::new(UnfoldAll),
        ShortcutActionId::TriggerCompletions => Box::new(TriggerCompletions),
        ShortcutActionId::NextProblem => Box::new(NextProblem),
        ShortcutActionId::PreviousProblem => Box::new(PreviousProblem),
        ShortcutActionId::QuickFix => Box::new(QuickFix),
        ShortcutActionId::JumpToMatchingBracket => Box::new(JumpToMatchingBracket),
        ShortcutActionId::GoToDefinition => Box::new(GoToDefinition),
        ShortcutActionId::ShowHover => Box::new(ShowHover),
        ShortcutActionId::NavigateBack => Box::new(NavigateBack),
        ShortcutActionId::NavigateForward => Box::new(NavigateForward),
        ShortcutActionId::GoToLine => Box::new(GoToLine),
        ShortcutActionId::GoToSymbol => Box::new(GoToSymbol),
        ShortcutActionId::RenameSymbol => Box::new(RenameSymbol),
        ShortcutActionId::FormatDocument => Box::new(FormatDocument),
        ShortcutActionId::TriggerSignatureHelp => Box::new(TriggerSignatureHelp),
        ShortcutActionId::TerminalZoomIn => Box::new(TerminalZoomIn),
        ShortcutActionId::TerminalZoomOut => Box::new(TerminalZoomOut),
        ShortcutActionId::TerminalZoomReset => Box::new(TerminalZoomReset),
    }
}

/// Binds all active shortcuts and builds the native application menu bar.
///
/// Keybindings MUST be registered before `cx.set_menus` so GPUI bakes shortcuts into menu items.
pub fn apply_keybindings_and_menus(cx: &mut App) {
    let shortcuts = cx.global::<ShortcutsGlobal>().clone();
    let mut bindings = Vec::new();

    let preserved: Vec<KeyBinding> = cx
        .key_bindings()
        .borrow()
        .bindings()
        .filter(|binding| !binding.action().name().starts_with("oxide::"))
        .cloned()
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

    for spec in SHORTCUT_SPECS {
        let raw = shortcuts.binding(spec.id);
        let Some(parsed) = ParsedShortcut::parse(raw) else {
            continue;
        };
        let keystroke = parsed.to_gpui_keystroke();
        let is_mac = cfg!(target_os = "macos");
        let context_expr: String = match spec.scope {
            ShortcutScope::Global => {
                if parsed.is_terminal_conflict(is_mac) && !shortcuts.is_explicit_override(spec.id) {
                    format!("{WORKSPACE_CONTEXT} && !{TERMINAL_CONTEXT}")
                } else {
                    format!("{WORKSPACE_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}")
                }
            }
            ShortcutScope::Code => CODE_CONTEXT.to_string(),
            ShortcutScope::Terminal => TERMINAL_CONTEXT.to_string(),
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
        if spec.scope == ShortcutScope::Code {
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

    let code_predicate = KeyBindingContextPredicate::parse(CODE_CONTEXT)
        .ok()
        .map(Rc::new);
    if let Ok(binding) = KeyBinding::load(
        "secondary-p",
        Box::new(QuickOpen),
        code_predicate,
        false,
        None,
        cx,
    ) {
        bindings.push(binding);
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

    let not_recording = KeyBindingContextPredicate::parse(&format!("!{SHORTCUT_RECORDER_CONTEXT}"))
        .ok()
        .map(Rc::new);
    let quit_predicate = if cfg!(target_os = "macos") {
        not_recording.clone()
    } else {
        KeyBindingContextPredicate::parse(&format!(
            "!{TERMINAL_CONTEXT} && !{SHORTCUT_RECORDER_CONTEXT}"
        ))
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

    // The standard macOS app and window keys, shown next to their menu items.
    if cfg!(target_os = "macos") {
        for (keystroke, action) in [
            ("cmd-h", Box::new(HideOxide) as Box<dyn Action>),
            ("alt-cmd-h", Box::new(HideOtherApps)),
            ("cmd-m", Box::new(MinimizeWindow)),
        ] {
            if let Ok(binding) =
                KeyBinding::load(keystroke, action, not_recording.clone(), false, None, cx)
            {
                bindings.push(binding);
            }
        }
    }

    cx.clear_key_bindings();
    cx.bind_keys(preserved);
    cx.bind_keys(bindings);
    cx.set_menus(build_menus(cfg!(target_os = "macos")));
    if let Some(menus) = cx.get_menus() {
        gpui_kit::base::GlobalState::global_mut(cx).set_app_menus(menus);
    }
}

/// Handles the app-level menu actions that need no window: hiding apps and opening links.
pub fn install_app_menu_actions(cx: &mut App) {
    cx.on_action(|_: &HideOxide, cx| cx.hide());
    cx.on_action(|_: &HideOtherApps, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAllApps, cx| cx.unhide_other_apps());
}

/// The menu bar: the native one on macOS (with About, Hide, Window and Help), the in-window one
/// elsewhere.
fn build_menus(is_mac: bool) -> Vec<Menu> {
    let app_items = if is_mac {
        vec![
            MenuItem::action("About Oxide", AboutOxide),
            MenuItem::separator(),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::action("Check for Updates…", CheckForUpdates),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide Oxide", HideOxide),
            MenuItem::action("Hide Others", HideOtherApps),
            MenuItem::action("Show All", ShowAllApps),
            MenuItem::separator(),
            MenuItem::action("Quit Oxide", Quit),
        ]
    } else {
        vec![
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::action("Check for Updates…", CheckForUpdates),
            MenuItem::separator(),
            MenuItem::action("Quit Oxide", Quit),
        ]
    };
    let mut menus = vec![
        Menu {
            name: "Oxide".into(),
            items: app_items,
            disabled: false,
        },
        Menu {
            name: "File".into(),
            items: vec![
                MenuItem::action("Quick Open…", QuickOpen),
                MenuItem::action("Save", SaveFile),
                MenuItem::action("Save All", SaveAllFiles),
                MenuItem::separator(),
                MenuItem::action("Close Tab", CloseTab),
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
                MenuItem::separator(),
                MenuItem::action("Toggle Line Comment", ToggleLineComment),
                MenuItem::action("Toggle Block Comment", ToggleBlockComment),
                MenuItem::action("Format Document", FormatDocument),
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
                    ],
                    disabled: false,
                }),
                MenuItem::submenu(Menu {
                    name: "Selection".into(),
                    items: vec![
                        MenuItem::action("Select Next Occurrence", SelectNextOccurrence),
                        MenuItem::action("Select All Occurrences", SelectAllOccurrences),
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
                MenuItem::action("Go to Definition", GoToDefinition),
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
                MenuItem::action("New Terminal Here", NewTerminal),
                MenuItem::action("Close Terminal", CloseTerminal),
                MenuItem::separator(),
                MenuItem::action("Previous Terminal", PreviousTerminal),
                MenuItem::action("Next Terminal", NextTerminal),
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
                MenuItem::action("Toggle Sidebar", ToggleSidebar),
                MenuItem::action("Toggle Issues and pull requests", ToggleTools),
                MenuItem::separator(),
                MenuItem::action("Terminals", FocusTerminals),
                MenuItem::action("Files", OpenFiles),
                MenuItem::action("Issues", OpenIssues),
                MenuItem::action("Pull requests", OpenPullRequests),
                MenuItem::separator(),
                MenuItem::action("Maximize / Restore Half", ToggleMaximizeHalf),
                MenuItem::action("Switch Terminal / Code", SwitchHalf),
                MenuItem::separator(),
                MenuItem::action("Next Tab", NextTab),
                MenuItem::action("Previous Tab", PreviousTab),
            ],
            disabled: false,
        },
    ];
    if is_mac {
        // A menu named "Window" becomes the macOS Windows menu, which lists the open windows.
        menus.push(Menu {
            name: "Window".into(),
            items: vec![
                MenuItem::action("Minimize", MinimizeWindow),
                MenuItem::action("Zoom", ZoomWindow),
            ],
            disabled: false,
        });
        menus.push(Menu {
            name: "Help".into(),
            items: vec![
                MenuItem::action("Keyboard Shortcuts", ShowShortcuts),
                MenuItem::action("Report an Issue", ReportIssue),
            ],
            disabled: false,
        });
    }
    menus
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
        const TOP_MENUS: [&str; 8] = [
            "Oxide", "File", "Edit", "Code", "Terminal", "View", "Window", "Help",
        ];
        for menu in build_menus(cfg!(target_os = "macos")) {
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
    fn macos_menu_bar_has_about_hide_window_and_help() {
        fn top_level(menus: &[Menu]) -> Vec<String> {
            menus.iter().map(|menu| menu.name.to_string()).collect()
        }
        fn item_names(menu: &Menu) -> Vec<String> {
            menu.items
                .iter()
                .filter_map(|item| match item {
                    MenuItem::Action { name, .. } => Some(name.to_string()),
                    MenuItem::Submenu(sub) => Some(sub.name.to_string()),
                    MenuItem::SystemMenu(os_menu) => Some(os_menu.name.to_string()),
                    MenuItem::Separator => None,
                })
                .collect()
        }

        let mac = build_menus(true);
        let app_menu = item_names(&mac[0]);
        assert!(
            app_menu.contains(&"About Oxide".to_string()),
            "{app_menu:?}"
        );
        assert!(app_menu.contains(&"Hide Oxide".to_string()), "{app_menu:?}");
        let names = top_level(&mac);
        assert!(names.contains(&"Window".to_string()), "{names:?}");
        assert_eq!(names.last().map(String::as_str), Some("Help"));

        // The in-window menu bar on Linux and Windows keeps only what those systems use.
        let other = build_menus(false);
        assert!(!item_names(&other[0]).contains(&"Hide Oxide".to_string()));
        assert!(!top_level(&other).contains(&"Window".to_string()));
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
        for menu in build_menus(true) {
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

    #[gpui_kit::test]
    fn new_terminal_shortcut_leaves_ctrl_n_to_the_terminal_off_macos(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(ShortcutsGlobal::from_overrides(BTreeMap::new()));
            apply_keybindings_and_menus(cx);

            let in_terminal = [
                gpui_kit::KeyContext::parse(WORKSPACE_CONTEXT).expect("workspace context"),
                gpui_kit::KeyContext::parse(TERMINAL_CONTEXT).expect("terminal context"),
            ];
            let key_bindings_ref = cx.key_bindings();
            let key_bindings = key_bindings_ref.borrow();
            let actions_for = |keys: &'static str| -> Vec<&'static str> {
                let keystroke = Keystroke::parse(keys).expect("keystroke");
                key_bindings
                    .bindings_for_input(&[keystroke], &in_terminal)
                    .0
                    .iter()
                    .map(|binding| binding.action().name())
                    .collect()
            };
            if cfg!(target_os = "macos") {
                assert_eq!(actions_for("cmd-n"), vec![NewTerminalPicker.name()]);
            } else {
                assert!(
                    actions_for("ctrl-n").is_empty(),
                    "Ctrl+N must reach the shell in a focused Terminal"
                );
                assert_eq!(actions_for("ctrl-shift-n"), vec![NewTerminalPicker.name()]);
            }
        });
    }

    #[test]
    fn recording_refuses_ctrl_c_and_duplicates_with_one_sentence() {
        let shortcuts = ShortcutsGlobal::from_overrides(BTreeMap::new());
        let refuse = |candidate: &str, is_mac: bool| {
            shortcut_refusal(&shortcuts, ShortcutActionId::NewTerminal, candidate, is_mac)
        };

        // Ctrl+C interrupts the Terminal's program on every OS (Linux records it as Mod+C).
        assert_eq!(
            refuse("Ctrl+C", true).as_deref(),
            Some("⌃C is reserved: it interrupts the program running in a Terminal.")
        );
        assert_eq!(
            refuse("Mod+C", false).as_deref(),
            Some("Ctrl+C is reserved: it interrupts the program running in a Terminal.")
        );
        assert_eq!(
            refuse("Mod+Q", true).as_deref(),
            Some("⌘Q is reserved for Quit Oxide.")
        );

        assert_eq!(
            refuse("Mod+,", true).as_deref(),
            Some("⌘, is already bound to Open Settings.")
        );
        assert_eq!(
            refuse("Mod+,", false).as_deref(),
            Some("Ctrl+, is already bound to Open Settings.")
        );

        // A free key, or the row's own key, is accepted.
        assert_eq!(refuse("Mod+Shift+Y", true), None);
        assert_eq!(refuse("Mod+Shift+T", true), None);
    }

    #[test]
    fn ctrl_backslash_is_a_terminal_conflict_on_linux_and_windows() {
        let toggle_tools = ParsedShortcut::parse("Mod+\\").expect("valid Mod+\\");
        assert!(!toggle_tools.is_terminal_conflict(true));
        assert!(toggle_tools.is_terminal_conflict(false));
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
}
