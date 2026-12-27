//! Command Palette entry catalog and titlebar update command dispatch for [`WorkspaceShell`].

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::WindowExt as _;
use gpui_kit::{App, AppContext as _, Context, ParentElement as _, Window, px};

use super::{FocusCallback, WorkspaceShell};
use crate::workspace::command_palette::{CommandEntry, CommandPalette};
use crate::workspace::model::RightTool;
use oxide_settings_ui::view::SettingsSectionId;
use oxide_terminal_ui::sidebar_entries::{sidebar_entries, sidebar_order};
use oxide_ui::preferences::OxygenMode;
use oxide_ui::shortcuts::{
    AddCursorAbove, AddCursorBelow, CheckForUpdates, CloseFileTab, CloseTerminal,
    CommandPalette as CommandPaletteAction, DeleteLine, DetachTerminal, DuplicateLineDown,
    DuplicateLineUp, ExpandSelection, FindAndReplace, FindInFile, FindReferences, FocusCodeHalf,
    FocusNextRegion, FocusPreviousRegion, FocusTerminalHalf, FocusTerminalsView, Fold, FoldAll,
    FormatDocument, FormatSelection, GoToDefinition, GoToImplementation, GoToLine, GoToSymbol,
    GoToTypeDefinition, InsertLineAbove, InsertLineBelow, JoinLines, JumpToMatchingBracket,
    MoveLineDown, MoveLineUp, NavigateBack, NavigateForward, NewTerminal,
    NewTerminalPicker as NewTerminalPickerAction, NextAttentionTerminal, NextChange, NextFileTab,
    NextProblem, NextTerminal, OpenFiles, OpenIndentationPopover, OpenIssues, OpenLanguagePopover,
    OpenPullRequests, OpenSettings, PeekDiffHunk, PinFileTab, PreviousChange, PreviousFileTab,
    PreviousProblem, PreviousTerminal, QuickFix, QuickOpen, RenameSymbol, ReopenClosedTab,
    ReplaceInFiles, RevealInFilesView, RevertHunk, SaveAllFiles, SaveFile, SearchInFiles,
    SelectAllOccurrences, SelectLine, SelectNextOccurrence, ShortcutActionId, ShortcutsGlobal,
    ShowHover, ShrinkSelection, SortLinesAscending, SortLinesDescending, SwitchTerminalBranch,
    TerminalZoomIn, TerminalZoomOut, TerminalZoomReset, ToggleBlockComment, ToggleCentreHalf,
    ToggleLineComment, ToggleMaximizeHalf, TogglePreview, ToggleSidebar, ToggleSplitFocus,
    ToggleSplitPreview, ToggleTools, TriggerCompletions, TriggerSignatureHelp, UndoCursor, Unfold,
    UnfoldAll, WorkspaceSymbols, format_shortcut,
};
use oxide_ui::updates::{self, UpdatesGlobal};

impl WorkspaceShell {
    pub(super) fn on_command_palette(
        &mut self,
        _: &CommandPaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_command_palette(window, cx);
    }

    fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prior_focus = window.focused(cx).filter(|fh| fh != &self.focus_handle);
        let executed = Rc::new(AtomicBool::new(false));
        let dialog_slot: Rc<Cell<Option<gpui_kit::component::dialog::DialogId>>> =
            Rc::new(Cell::new(None));
        let entries = self.build_command_palette_entries(cx);
        let palette = cx.new(|cx| {
            CommandPalette::new(
                entries,
                Rc::clone(&dialog_slot),
                Rc::clone(&executed),
                window,
                cx,
            )
        });
        let palette_for_dialog = palette.clone();
        let shell_weak = cx.entity().downgrade();
        let restore_on_cancel: FocusCallback = {
            let executed = Rc::clone(&executed);
            Rc::new(move |window: &mut Window, cx: &mut App| {
                if executed.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(fh) = &prior_focus {
                    fh.focus(window, cx);
                } else if let Some(shell) = shell_weak.upgrade() {
                    shell.update(cx, |shell, cx| shell.restore_workspace_focus(window, cx));
                }
            })
        };
        let dialog_id = window.open_dialog(cx, move |dialog, _, _| {
            let on_close_restore = Rc::clone(&restore_on_cancel);
            dialog
                .title("Command Palette")
                .w(px(600.0))
                // `CommandPalette` owns Enter dispatch and closes via `close_dialog_slot`;
                // suppress GPUI Kit 1.1's host fallback (`confirm_unclaimed_enter`).
                .on_ok(|_, _, _| false)
                .on_close(move |_, window, cx| {
                    let restore = Rc::clone(&on_close_restore);
                    window.defer(cx, move |window, cx| restore(window, cx));
                })
                .child(palette_for_dialog.clone())
        });
        dialog_slot.set(Some(dialog_id));
        palette.update(cx, |p, cx| p.focus_input(window, cx));
    }

    fn build_command_palette_entries(&self, cx: &Context<Self>) -> Vec<CommandEntry> {
        let is_mac = cfg!(target_os = "macos");
        let hint = |id: ShortcutActionId| -> Option<String> {
            let raw = cx.global::<ShortcutsGlobal>().binding(id);
            if raw.is_empty() {
                None
            } else {
                Some(format_shortcut(raw, is_mac))
            }
        };
        type ShellCommandCallback =
            Rc<dyn Fn(&mut WorkspaceShell, &mut Window, &mut Context<WorkspaceShell>)>;
        let shell_weak = cx.entity().downgrade();
        let shell_cmd = |id: &str,
                         category: &'static str,
                         label: &str,
                         shortcut: Option<String>,
                         f: ShellCommandCallback|
         -> CommandEntry {
            let shell_weak = shell_weak.clone();
            CommandEntry {
                id: id.to_string(),
                category,
                label: label.to_string(),
                subtitle: None,
                shortcut,
                on_execute: Rc::new(move |window, cx| {
                    if let Some(shell) = shell_weak.upgrade() {
                        shell.update(cx, |shell, cx| f(shell, window, cx));
                    }
                }),
            }
        };

        // 1. Region jumps & layout toggles
        let mut entries = vec![
            shell_cmd(
                "focus-next-region",
                "View",
                "Focus Next Region",
                hint(ShortcutActionId::FocusNextRegion),
                Rc::new(|s, w, cx| s.on_focus_next_region(&FocusNextRegion, w, cx)),
            ),
            shell_cmd(
                "focus-previous-region",
                "View",
                "Focus Previous Region",
                hint(ShortcutActionId::FocusPreviousRegion),
                Rc::new(|s, w, cx| s.on_focus_previous_region(&FocusPreviousRegion, w, cx)),
            ),
            shell_cmd(
                "focus-terminals-view",
                "View",
                "Focus Terminals View",
                hint(ShortcutActionId::FocusTerminalsView),
                Rc::new(|s, w, cx| s.on_focus_terminals_view(&FocusTerminalsView, w, cx)),
            ),
            shell_cmd(
                "focus-files-view",
                "View",
                "Focus Files View",
                hint(ShortcutActionId::OpenFiles),
                Rc::new(|s, w, cx| s.on_open_files(&OpenFiles, w, cx)),
            ),
            shell_cmd(
                "focus-terminal-half",
                "View",
                "Focus Terminal Half",
                hint(ShortcutActionId::FocusTerminalHalf),
                Rc::new(|s, w, cx| s.on_focus_terminal_half(&FocusTerminalHalf, w, cx)),
            ),
            shell_cmd(
                "focus-code-half",
                "View",
                "Focus Code Half",
                hint(ShortcutActionId::FocusCodeHalf),
                Rc::new(|s, w, cx| s.on_focus_code_half(&FocusCodeHalf, w, cx)),
            ),
            shell_cmd(
                "toggle-centre-half",
                "View",
                "Switch Terminal / Code Half",
                hint(ShortcutActionId::ToggleCentreHalf),
                Rc::new(|s, w, cx| s.on_toggle_centre_half(&ToggleCentreHalf, w, cx)),
            ),
            shell_cmd(
                "toggle-maximize-half",
                "View",
                "Maximize / Restore Half",
                hint(ShortcutActionId::ToggleMaximizeHalf),
                Rc::new(|s, w, cx| s.on_toggle_maximize_half(&ToggleMaximizeHalf, w, cx)),
            ),
            shell_cmd(
                "toggle-sidebar",
                "View",
                "Toggle Sidebar",
                hint(ShortcutActionId::ToggleSidebar),
                Rc::new(|s, w, cx| s.on_toggle_sidebar(&ToggleSidebar, w, cx)),
            ),
            shell_cmd(
                "toggle-tools",
                "View",
                "Toggle Right Dock",
                hint(ShortcutActionId::ToggleTools),
                Rc::new(|s, w, cx| s.on_toggle_tools(&ToggleTools, w, cx)),
            ),
        ];

        // 2. Open Terminals + Terminal actions
        {
            let m = self.model.read(cx);
            let entries_list = sidebar_entries(&m.tabs, &m.projects);
            let ordered_tabs = sidebar_order(&entries_list);
            let select_ids = [
                ShortcutActionId::SelectTerminal1,
                ShortcutActionId::SelectTerminal2,
                ShortcutActionId::SelectTerminal3,
                ShortcutActionId::SelectTerminal4,
                ShortcutActionId::SelectTerminal5,
                ShortcutActionId::SelectTerminal6,
                ShortcutActionId::SelectTerminal7,
                ShortcutActionId::SelectTerminal8,
                ShortcutActionId::SelectTerminal9,
            ];
            for (idx, tab) in ordered_tabs.into_iter().enumerate() {
                let tab_id = tab.id;
                let project_name = tab.project_id.and_then(|pid| {
                    m.projects
                        .iter()
                        .find(|p| p.id == pid)
                        .map(|p| p.name.clone())
                });
                let subtitle = project_name.or_else(|| tab.folder.clone());
                let sc = select_ids.get(idx).and_then(|id| hint(*id));
                let shell_weak = shell_weak.clone();
                entries.push(CommandEntry {
                    id: format!("switch-terminal-{tab_id}"),
                    category: "Terminal",
                    label: format!("Switch to Terminal: {}", tab.name),
                    subtitle,
                    shortcut: sc,
                    on_execute: Rc::new(move |window, cx| {
                        if let Some(shell) = shell_weak.upgrade() {
                            shell.update(cx, |shell, cx| {
                                shell.model.update(cx, |m, cx| {
                                    if m.show_settings {
                                        m.toggle_settings(cx);
                                    }
                                    m.select_terminal(tab_id, cx);
                                    m.reveal_terminal_half(cx);
                                });
                                shell.focus_active_terminal(window, cx);
                            });
                        }
                    }),
                });
            }
        }
        entries.push(shell_cmd(
            "new-terminal-picker",
            "Terminal",
            "New Terminal…",
            hint(ShortcutActionId::NewTerminalPicker),
            Rc::new(|s, w, cx| s.on_new_terminal_picker(&NewTerminalPickerAction, w, cx)),
        ));
        entries.push(shell_cmd(
            "connect-ssh-host",
            "Terminal",
            "Connect to SSH host…",
            None,
            Rc::new(|s, w, cx| s.open_ssh_hosts(w, cx)),
        ));
        entries.push(shell_cmd(
            "add-ssh-host",
            "Terminal",
            "Add SSH host…",
            None,
            Rc::new(|s, w, cx| s.add_ssh_host(w, cx)),
        ));
        entries.push(shell_cmd(
            "remote-ssh-sessions",
            "Terminal",
            "Remote SSH Sessions…",
            None,
            Rc::new(|s, w, cx| {
                let target_key = {
                    let m = s.model.read(cx);
                    m.selected_tab()
                        .and_then(|t| t.ssh.as_ref())
                        .map(|ssh| ssh.connection_key.clone())
                        .filter(|k| {
                            matches!(
                                m.ssh_transport_mode(k),
                                Some(oxide_core::SshTransportMode::Persistent)
                            )
                        })
                        .or_else(|| {
                            oxide_ui::bridge::CoreGlobal::read(cx)
                                .core
                                .connected_ssh_hosts()
                                .into_iter()
                                .find(|c| {
                                    matches!(
                                        c.transport_mode,
                                        oxide_core::SshTransportMode::Persistent
                                    )
                                })
                                .map(|c| c.connection_key)
                        })
                };
                if let Some(key) = target_key {
                    s.open_remote_ssh_sessions_dialog(&key, w, cx);
                } else {
                    w.push_notification("Connect to a persistent SSH host first.", cx);
                }
            }),
        ));
        entries.push(shell_cmd(
            "new-terminal-here",
            "Terminal",
            "New Terminal Here",
            hint(ShortcutActionId::NewTerminal),
            Rc::new(|s, w, cx| s.on_new_terminal(&NewTerminal, w, cx)),
        ));
        entries.push(shell_cmd(
            "close-terminal",
            "Terminal",
            "Close Terminal",
            hint(ShortcutActionId::CloseTerminal),
            Rc::new(|s, w, cx| s.on_close_terminal(&CloseTerminal, w, cx)),
        ));
        entries.push(shell_cmd(
            "detach-terminal",
            "Terminal",
            "Detach Session",
            hint(ShortcutActionId::DetachTerminal),
            Rc::new(|s, w, cx| s.on_detach_terminal(&DetachTerminal, w, cx)),
        ));
        entries.push(shell_cmd(
            "previous-terminal",
            "Terminal",
            "Previous Terminal",
            hint(ShortcutActionId::PreviousTerminal),
            Rc::new(|s, w, cx| s.on_previous_terminal(&PreviousTerminal, w, cx)),
        ));
        entries.push(shell_cmd(
            "next-terminal",
            "Terminal",
            "Next Terminal",
            hint(ShortcutActionId::NextTerminal),
            Rc::new(|s, w, cx| s.on_next_terminal(&NextTerminal, w, cx)),
        ));
        entries.push(shell_cmd(
            "next-attention-terminal",
            "Terminal",
            "Next Terminal Needing Attention",
            hint(ShortcutActionId::NextAttentionTerminal),
            Rc::new(|s, w, cx| s.on_next_attention_terminal(&NextAttentionTerminal, w, cx)),
        ));
        entries.push(shell_cmd(
            "switch-terminal-branch",
            "Terminal",
            "Switch Terminal Branch…",
            hint(ShortcutActionId::SwitchTerminalBranch),
            Rc::new(|s, w, cx| s.on_switch_terminal_branch(&SwitchTerminalBranch, w, cx)),
        ));
        entries.push(shell_cmd(
            "terminal-zoom-in",
            "Terminal",
            "Terminal Zoom In",
            hint(ShortcutActionId::TerminalZoomIn),
            Rc::new(|s, w, cx| s.on_terminal_zoom_in(&TerminalZoomIn, w, cx)),
        ));
        entries.push(shell_cmd(
            "terminal-zoom-out",
            "Terminal",
            "Terminal Zoom Out",
            hint(ShortcutActionId::TerminalZoomOut),
            Rc::new(|s, w, cx| s.on_terminal_zoom_out(&TerminalZoomOut, w, cx)),
        ));
        entries.push(shell_cmd(
            "terminal-zoom-reset",
            "Terminal",
            "Terminal Reset Zoom",
            hint(ShortcutActionId::TerminalZoomReset),
            Rc::new(|s, w, cx| s.on_terminal_zoom_reset(&TerminalZoomReset, w, cx)),
        ));

        // 3. Project & Files view actions
        entries.push(shell_cmd(
            "quick-open",
            "Files",
            "Quick Open File…",
            hint(ShortcutActionId::QuickOpen),
            Rc::new(|s, w, cx| s.on_quick_open(&QuickOpen, w, cx)),
        ));
        entries.push(shell_cmd(
            "files-new-file",
            "Files",
            "New File",
            None,
            Rc::new(|s, w, cx| {
                s.model.update(cx, |m, cx| {
                    if m.show_settings {
                        m.toggle_settings(cx);
                    }
                    m.show_sidebar(cx);
                });
                s.files_view.update(cx, |fv, cx| fv.start_new_file(w, cx));
            }),
        ));
        entries.push(shell_cmd(
            "files-new-folder",
            "Files",
            "New Folder",
            None,
            Rc::new(|s, w, cx| {
                s.model.update(cx, |m, cx| {
                    if m.show_settings {
                        m.toggle_settings(cx);
                    }
                    m.show_sidebar(cx);
                });
                s.files_view.update(cx, |fv, cx| fv.start_new_folder(w, cx));
            }),
        ));
        entries.push(shell_cmd(
            "files-reveal",
            "Files",
            &oxide_ui::widgets::menu::reveal_label(),
            None,
            Rc::new(|s, _, cx| {
                s.files_view
                    .update(cx, |fv, cx| fv.reveal_selected_or_folder(cx));
            }),
        ));
        entries.push(shell_cmd(
            "files-copy-path",
            "Files",
            "Copy Path",
            None,
            Rc::new(|s, _, cx| {
                s.files_view
                    .update(cx, |fv, cx| fv.copy_selected_or_folder_path(cx));
            }),
        ));

        // 4. Code workspace actions
        let code_cmd = |id: &str,
                        label: &str,
                        shortcut_id: ShortcutActionId,
                        action: Rc<dyn gpui_kit::Action>|
         -> CommandEntry {
            let shell_weak = shell_weak.clone();
            let sc = hint(shortcut_id);
            CommandEntry {
                id: id.to_string(),
                category: "Code",
                label: label.to_string(),
                subtitle: None,
                shortcut: sc,
                on_execute: Rc::new(move |window, cx| {
                    if let Some(shell) = shell_weak.upgrade() {
                        shell.update(cx, |shell, cx| {
                            if let Some(cv) = shell.active_code_view(cx)
                                && cv.read(cx).has_open_tabs()
                            {
                                shell.model.update(cx, |m, cx| {
                                    if m.show_settings {
                                        m.toggle_settings(cx);
                                    }
                                    m.reveal_code_half(cx);
                                });
                                cv.update(cx, |v, cx| v.focus(window, cx));
                                window.dispatch_action(action.boxed_clone(), cx);
                            }
                        });
                    }
                }),
            }
        };
        entries.push(code_cmd(
            "code-save-file",
            "Save File",
            ShortcutActionId::SaveFile,
            Rc::new(SaveFile),
        ));
        entries.push(code_cmd(
            "code-save-all",
            "Save All Files",
            ShortcutActionId::SaveAllFiles,
            Rc::new(SaveAllFiles),
        ));
        entries.push(code_cmd(
            "code-close-tab",
            "Close File Tab",
            ShortcutActionId::CloseFileTab,
            Rc::new(CloseFileTab),
        ));
        entries.push(code_cmd(
            "code-reopen-closed-tab",
            "Reopen Closed Tab",
            ShortcutActionId::ReopenClosedTab,
            Rc::new(ReopenClosedTab),
        ));
        entries.push(code_cmd(
            "code-next-tab",
            "Next File Tab",
            ShortcutActionId::NextFileTab,
            Rc::new(NextFileTab),
        ));
        entries.push(code_cmd(
            "code-prev-tab",
            "Previous File Tab",
            ShortcutActionId::PreviousFileTab,
            Rc::new(PreviousFileTab),
        ));
        entries.push(code_cmd(
            "code-pin-tab",
            "Pin / Unpin File Tab",
            ShortcutActionId::PinFileTab,
            Rc::new(PinFileTab),
        ));
        entries.push(code_cmd(
            "code-toggle-preview",
            "Toggle Preview",
            ShortcutActionId::TogglePreview,
            Rc::new(TogglePreview),
        ));
        entries.push(code_cmd(
            "code-toggle-split-preview",
            "Toggle Split Preview",
            ShortcutActionId::ToggleSplitPreview,
            Rc::new(ToggleSplitPreview),
        ));
        entries.push(code_cmd(
            "code-toggle-split-focus",
            "Switch Focus Between Code and Preview",
            ShortcutActionId::ToggleSplitFocus,
            Rc::new(ToggleSplitFocus),
        ));
        entries.push(code_cmd(
            "code-language-popover",
            "Open Language Mode & LSP Popover",
            ShortcutActionId::OpenLanguagePopover,
            Rc::new(OpenLanguagePopover),
        ));
        entries.push(code_cmd(
            "code-indentation-popover",
            "Open Indentation Popover",
            ShortcutActionId::OpenIndentationPopover,
            Rc::new(OpenIndentationPopover),
        ));
        entries.push(code_cmd(
            "reveal-in-files-view",
            "Reveal Active File in Files View",
            ShortcutActionId::RevealInFilesView,
            Rc::new(RevealInFilesView),
        ));
        entries.push(code_cmd(
            "code-find",
            "Find in File",
            ShortcutActionId::FindInFile,
            Rc::new(FindInFile),
        ));
        entries.push(code_cmd(
            "code-find-replace",
            "Find and Replace",
            ShortcutActionId::FindAndReplace,
            Rc::new(FindAndReplace),
        ));
        entries.push(code_cmd(
            "code-search-in-files",
            "Search in Files",
            ShortcutActionId::SearchInFiles,
            Rc::new(SearchInFiles),
        ));
        entries.push(code_cmd(
            "code-replace-in-files",
            "Replace in Files",
            ShortcutActionId::ReplaceInFiles,
            Rc::new(ReplaceInFiles),
        ));
        entries.push(code_cmd(
            "code-goto-line",
            "Go to Line…",
            ShortcutActionId::GoToLine,
            Rc::new(GoToLine),
        ));
        entries.push(code_cmd(
            "code-goto-symbol",
            "Go to Symbol…",
            ShortcutActionId::GoToSymbol,
            Rc::new(GoToSymbol),
        ));
        entries.push(code_cmd(
            "code-goto-definition",
            "Go to Definition",
            ShortcutActionId::GoToDefinition,
            Rc::new(GoToDefinition),
        ));
        entries.push(code_cmd(
            "code-find-references",
            "Find All References",
            ShortcutActionId::FindReferences,
            Rc::new(FindReferences),
        ));
        entries.push(code_cmd(
            "code-goto-implementation",
            "Go to Implementation",
            ShortcutActionId::GoToImplementation,
            Rc::new(GoToImplementation),
        ));
        entries.push(code_cmd(
            "code-goto-type-definition",
            "Go to Type Definition",
            ShortcutActionId::GoToTypeDefinition,
            Rc::new(GoToTypeDefinition),
        ));
        entries.push(code_cmd(
            "code-workspace-symbols",
            "Go to Symbol in Workspace…",
            ShortcutActionId::WorkspaceSymbols,
            Rc::new(WorkspaceSymbols),
        ));
        entries.push(code_cmd(
            "code-nav-back",
            "Navigate Back",
            ShortcutActionId::NavigateBack,
            Rc::new(NavigateBack),
        ));
        entries.push(code_cmd(
            "code-nav-forward",
            "Navigate Forward",
            ShortcutActionId::NavigateForward,
            Rc::new(NavigateForward),
        ));
        entries.push(code_cmd(
            "code-hover",
            "Show Hover",
            ShortcutActionId::ShowHover,
            Rc::new(ShowHover),
        ));
        entries.push(code_cmd(
            "code-completions",
            "Trigger Completions",
            ShortcutActionId::TriggerCompletions,
            Rc::new(TriggerCompletions),
        ));
        entries.push(code_cmd(
            "code-signature-help",
            "Trigger Signature Help",
            ShortcutActionId::TriggerSignatureHelp,
            Rc::new(TriggerSignatureHelp),
        ));
        entries.push(code_cmd(
            "code-format",
            "Format Document",
            ShortcutActionId::FormatDocument,
            Rc::new(FormatDocument),
        ));
        entries.push(code_cmd(
            "code-format-selection",
            "Format Selection",
            ShortcutActionId::FormatSelection,
            Rc::new(FormatSelection),
        ));
        entries.push(code_cmd(
            "code-rename",
            "Rename Symbol",
            ShortcutActionId::RenameSymbol,
            Rc::new(RenameSymbol),
        ));
        entries.push(code_cmd(
            "code-quick-fix",
            "Quick Fix…",
            ShortcutActionId::QuickFix,
            Rc::new(QuickFix),
        ));
        entries.push(code_cmd(
            "code-next-problem",
            "Next Problem",
            ShortcutActionId::NextProblem,
            Rc::new(NextProblem),
        ));
        entries.push(code_cmd(
            "code-prev-problem",
            "Previous Problem",
            ShortcutActionId::PreviousProblem,
            Rc::new(PreviousProblem),
        ));
        entries.push(code_cmd(
            "code-next-change",
            "Next Change",
            ShortcutActionId::NextChange,
            Rc::new(NextChange),
        ));
        entries.push(code_cmd(
            "code-prev-change",
            "Previous Change",
            ShortcutActionId::PreviousChange,
            Rc::new(PreviousChange),
        ));
        entries.push(code_cmd(
            "code-peek-diff-hunk",
            "Peek Diff Hunk",
            ShortcutActionId::PeekDiffHunk,
            Rc::new(PeekDiffHunk),
        ));
        entries.push(code_cmd(
            "code-revert-hunk",
            "Revert Hunk",
            ShortcutActionId::RevertHunk,
            Rc::new(RevertHunk),
        ));
        entries.push(code_cmd(
            "code-line-comment",
            "Toggle Line Comment",
            ShortcutActionId::ToggleLineComment,
            Rc::new(ToggleLineComment),
        ));
        entries.push(code_cmd(
            "code-block-comment",
            "Toggle Block Comment",
            ShortcutActionId::ToggleBlockComment,
            Rc::new(ToggleBlockComment),
        ));
        entries.push(code_cmd(
            "code-move-line-up",
            "Move Line Up",
            ShortcutActionId::MoveLineUp,
            Rc::new(MoveLineUp),
        ));
        entries.push(code_cmd(
            "code-move-line-down",
            "Move Line Down",
            ShortcutActionId::MoveLineDown,
            Rc::new(MoveLineDown),
        ));
        entries.push(code_cmd(
            "code-duplicate-line-up",
            "Duplicate Line Up",
            ShortcutActionId::DuplicateLineUp,
            Rc::new(DuplicateLineUp),
        ));
        entries.push(code_cmd(
            "code-duplicate-line-down",
            "Duplicate Line Down",
            ShortcutActionId::DuplicateLineDown,
            Rc::new(DuplicateLineDown),
        ));
        entries.push(code_cmd(
            "code-delete-line",
            "Delete Line",
            ShortcutActionId::DeleteLine,
            Rc::new(DeleteLine),
        ));
        entries.push(code_cmd(
            "code-insert-line-below",
            "Insert Line Below",
            ShortcutActionId::InsertLineBelow,
            Rc::new(InsertLineBelow),
        ));
        entries.push(code_cmd(
            "code-insert-line-above",
            "Insert Line Above",
            ShortcutActionId::InsertLineAbove,
            Rc::new(InsertLineAbove),
        ));
        entries.push(code_cmd(
            "code-join-lines",
            "Join Lines",
            ShortcutActionId::JoinLines,
            Rc::new(JoinLines),
        ));
        entries.push(code_cmd(
            "code-sort-lines-asc",
            "Sort Lines Ascending",
            ShortcutActionId::SortLinesAscending,
            Rc::new(SortLinesAscending),
        ));
        entries.push(code_cmd(
            "code-sort-lines-desc",
            "Sort Lines Descending",
            ShortcutActionId::SortLinesDescending,
            Rc::new(SortLinesDescending),
        ));
        entries.push(code_cmd(
            "code-select-line",
            "Select Line",
            ShortcutActionId::SelectLine,
            Rc::new(SelectLine),
        ));
        entries.push(code_cmd(
            "code-expand-selection",
            "Expand Selection",
            ShortcutActionId::ExpandSelection,
            Rc::new(ExpandSelection),
        ));
        entries.push(code_cmd(
            "code-shrink-selection",
            "Shrink Selection",
            ShortcutActionId::ShrinkSelection,
            Rc::new(ShrinkSelection),
        ));
        entries.push(code_cmd(
            "code-add-cursor-above",
            "Add Cursor Above",
            ShortcutActionId::AddCursorAbove,
            Rc::new(AddCursorAbove),
        ));
        entries.push(code_cmd(
            "code-add-cursor-below",
            "Add Cursor Below",
            ShortcutActionId::AddCursorBelow,
            Rc::new(AddCursorBelow),
        ));
        entries.push(code_cmd(
            "code-select-next-occurrence",
            "Select Next Occurrence",
            ShortcutActionId::SelectNextOccurrence,
            Rc::new(SelectNextOccurrence),
        ));
        entries.push(code_cmd(
            "code-select-all-occurrences",
            "Select All Occurrences",
            ShortcutActionId::SelectAllOccurrences,
            Rc::new(SelectAllOccurrences),
        ));
        entries.push(code_cmd(
            "code-undo-cursor",
            "Undo Cursor",
            ShortcutActionId::UndoCursor,
            Rc::new(UndoCursor),
        ));
        entries.push(code_cmd(
            "code-bracket",
            "Jump to Matching Bracket",
            ShortcutActionId::JumpToMatchingBracket,
            Rc::new(JumpToMatchingBracket),
        ));
        entries.push(code_cmd(
            "code-fold",
            "Fold",
            ShortcutActionId::Fold,
            Rc::new(Fold),
        ));
        entries.push(code_cmd(
            "code-unfold",
            "Unfold",
            ShortcutActionId::Unfold,
            Rc::new(Unfold),
        ));
        entries.push(code_cmd(
            "code-fold-all",
            "Fold All",
            ShortcutActionId::FoldAll,
            Rc::new(FoldAll),
        ));
        entries.push(code_cmd(
            "code-unfold-all",
            "Unfold All",
            ShortcutActionId::UnfoldAll,
            Rc::new(UnfoldAll),
        ));

        // 5. Issues & Pull Request actions
        entries.push(shell_cmd(
            "open-issues",
            "GitHub",
            "Open Issues",
            hint(ShortcutActionId::OpenIssues),
            Rc::new(|s, w, cx| s.on_open_issues(&OpenIssues, w, cx)),
        ));
        entries.push(shell_cmd(
            "open-prs",
            "GitHub",
            "Open Pull Requests",
            hint(ShortcutActionId::OpenPullRequests),
            Rc::new(|s, w, cx| s.on_open_pull_requests(&OpenPullRequests, w, cx)),
        ));
        entries.push(shell_cmd(
            "new-issue",
            "GitHub",
            "New Issue",
            None,
            Rc::new(|s, w, cx| {
                s.model.update(cx, |m, cx| {
                    if m.show_settings {
                        m.toggle_settings(cx);
                    }
                    m.select_tool(RightTool::Issues, cx);
                });
                s.issues_view.update(cx, |iv, cx| iv.start_create(w, cx));
            }),
        ));
        entries.push(shell_cmd(
            "new-pull-request",
            "GitHub",
            "New Pull Request",
            None,
            Rc::new(|s, w, cx| {
                s.model.update(cx, |m, cx| {
                    if m.show_settings {
                        m.toggle_settings(cx);
                    }
                    m.select_tool(RightTool::PullRequests, cx);
                });
                s.prs_view.update(cx, |pv, cx| pv.start_create(w, cx));
            }),
        ));

        // 6. Settings sections & Titlebar actions
        entries.push(shell_cmd(
            "open-settings",
            "Settings",
            "Open Settings",
            hint(ShortcutActionId::OpenSettings),
            Rc::new(|s, w, cx| s.on_open_settings(&OpenSettings, w, cx)),
        ));
        for section in SettingsSectionId::ALL {
            let label = format!("Settings: {}", section.label());
            let id = format!("settings-section-{}", section.label().to_lowercase());
            entries.push(shell_cmd(
                &id,
                "Settings",
                &label,
                None,
                Rc::new(move |s, w, cx| {
                    let sv = s.ensure_settings_view(w, cx);
                    sv.update(cx, |sv, cx| sv.select_section(section, w, cx));
                    s.model.update(cx, |m, cx| {
                        if !m.show_settings {
                            m.toggle_settings(cx);
                        }
                    });
                    sv.update(cx, |sv, cx| sv.focus(w, cx));
                }),
            ));
        }
        let model = self.model.read(cx);
        if model.open_error.is_some() {
            entries.push(shell_cmd(
                "dismiss-titlebar-error",
                "Titlebar",
                "Dismiss Error Banner",
                None,
                Rc::new(|s, w, cx| {
                    s.model.update(cx, |m, cx| m.dismiss_open_error(cx));
                    s.restore_workspace_focus(w, cx);
                }),
            ));
        }
        let update_state = UpdatesGlobal::read(cx).model.read(cx).state();
        let update_installing = matches!(
            update_state.operation,
            oxide_core::UpdateOperation::Downloading { .. }
                | oxide_core::UpdateOperation::Installing
        );
        let update_restart_ready = matches!(
            update_state.operation,
            oxide_core::UpdateOperation::Installed { .. }
        );
        if let Some(available) = update_state.available.as_ref()
            && !update_installing
        {
            let label = if update_restart_ready {
                "Restart to Update".to_string()
            } else {
                format!("Update to {}", available.version)
            };
            entries.push(shell_cmd(
                "apply-titlebar-update",
                "Oxide",
                &label,
                None,
                Rc::new(|s, w, cx| s.activate_titlebar_update(w, cx)),
            ));
        }
        if !self.active_ssh_uploads(cx).is_empty() {
            let label = if self.ssh_upload_popover_open {
                "Hide Active SSH Uploads"
            } else {
                "Show Active SSH Uploads"
            };
            entries.push(shell_cmd(
                "toggle-ssh-upload-popover",
                "SSH",
                label,
                None,
                Rc::new(|s, w, cx| {
                    s.restore_workspace_focus(w, cx);
                    s.ssh_upload_popover_open = !s.ssh_upload_popover_open;
                    cx.notify();
                }),
            ));
        }
        for mode in OxygenMode::ALL {
            let label = format!("Oxygen: {}", mode.label());
            let id = format!("oxygen-{}", mode.label().to_lowercase().replace(' ', "-"));
            entries.push(shell_cmd(
                &id,
                "View",
                &label,
                None,
                Rc::new(move |s, w, cx| {
                    s.restore_workspace_focus(w, cx);
                    s.footer
                        .update(cx, |footer, cx| footer.set_oxygen(mode, cx));
                }),
            ));
        }
        entries.push(shell_cmd(
            "show-local-servers",
            "View",
            "Show local servers",
            None,
            Rc::new(|_, w, cx| {
                // After the palette's dialog has closed and let go of the focus.
                let shell = cx.entity().downgrade();
                w.defer(cx, move |w, cx| {
                    let _updated = shell.update(cx, |shell, cx| {
                        shell
                            .footer
                            .update(cx, |footer, cx| footer.show_local_servers(w, cx));
                    });
                });
            }),
        ));
        entries.push(shell_cmd(
            "check-for-updates",
            "Oxide",
            "Check for Updates…",
            None,
            Rc::new(|s, w, cx| s.on_check_for_updates(&CheckForUpdates, w, cx)),
        ));

        entries
    }

    pub(super) fn activate_titlebar_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let update_state = UpdatesGlobal::read(cx).model.read(cx).state();
        let update_restart_ready = matches!(
            update_state.operation,
            oxide_core::UpdateOperation::Installed { .. }
        );
        let update_in_app_allowed = update_state.channel == oxide_core::InstallChannel::InApp
            && update_state.install_location == oxide_core::InstallLocation::Allowed;
        if update_restart_ready {
            updates::restart_to_apply(cx);
        } else if update_in_app_allowed {
            updates::install_now(cx);
        } else {
            let sv = self.ensure_settings_view(window, cx);
            sv.update(cx, |settings, cx| {
                settings.select_section(SettingsSectionId::Updates, window, cx);
            });
            self.model.update(cx, |model, cx| {
                if !model.show_settings {
                    model.toggle_settings(cx);
                }
            });
            sv.update(cx, |settings, cx| settings.focus(window, cx));
        }
    }
}
