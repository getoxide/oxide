//! Top-level [`WorkspaceShell`] view mounted inside `gpui_kit::open_window`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::shared::resize_handle::{HandleEdge, resize_handle};
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{AppMenuBar, ContextMenuExt as _};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, InteractiveElementExt as _, Sizable as _, StyledExt as _,
    WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Axis, Bounds, ClipboardItem, Context, Empty, Entity,
    FocusHandle, Focusable as _, HoverListenerMode, InteractiveElement as _, IntoElement,
    KeyDownEvent, MouseButton, ParentElement as _, Pixels, Point, Render, ScrollHandle,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, Subscription,
    TestSupportExt as _, Window, canvas, div, img, px, relative, transparent_black,
};

use super::command_palette::{CommandEntry, CommandPalette};
use super::model::{RightTool, TerminalTab, WorkspaceModel};
use super::panel_layout::{LayoutPriority, workspace_layout};
use super::split_layout::{
    CodeTarget, Half, SplitMode, centre_split, shown_half, split_mode, visible_mode,
};
use crate::assets::LucideIcon;
use crate::editor::files_view::FilesView;
use crate::editor::workbench::CodeWorkbenchView;
use crate::issues::surface::IssuesSurface;
use crate::platform_ui::{TitlebarProps, render_titlebar};
use crate::projects::picker_dialog::{NewTerminalPicker, PickerCallbacks};
use crate::projects::picker_search::empty_state_projects;
use crate::pull_requests::surface::PullRequestsSurface;
use crate::settings::view::{SettingsSectionId, SettingsView};
use crate::shared::menu::context_menu_item;
use crate::shortcuts::{
    CheckForUpdates, CloseFileTab, CloseTerminal, CommandPalette as CommandPaletteAction,
    FindAndReplace, FindInFile, FocusCodeHalf, FocusNextRegion, FocusPreviousRegion,
    FocusTerminalHalf, FocusTerminalsView, Fold, FoldAll, FormatDocument, GoToDefinition, GoToLine,
    GoToSymbol, JumpToMatchingBracket, NavigateBack, NavigateForward, NewTerminal,
    NewTerminalPicker as NewTerminalPickerAction, NextAttentionTerminal, NextFileTab, NextProblem,
    NextTerminal, OpenFiles, OpenIndentationPopover, OpenIssues, OpenLanguagePopover,
    OpenPullRequests, OpenSettings, PinFileTab, PreviousFileTab, PreviousProblem, PreviousTerminal,
    QuickFix, QuickOpen, Quit, RenameSymbol, SaveAllFiles, SaveFile, SelectTerminal1,
    SelectTerminal2, SelectTerminal3, SelectTerminal4, SelectTerminal5, SelectTerminal6,
    SelectTerminal7, SelectTerminal8, SelectTerminal9, ShortcutActionId, ShortcutsGlobal,
    ShowHover, SwitchTerminalBranch, TerminalZoomIn, TerminalZoomOut, TerminalZoomReset,
    ToggleBlockComment, ToggleCentreHalf, ToggleLineComment, ToggleMaximizeHalf, TogglePreview,
    ToggleSidebar, ToggleSplitFocus, ToggleSplitPreview, ToggleTools, TriggerCompletions,
    TriggerSignatureHelp, Unfold, UnfoldAll, WORKSPACE_CONTEXT, format_shortcut,
};
use crate::terminal::session_view::{
    GhPrCommandFinished, SshUploadChanged, SshUploadStatusSnapshot, TerminalSessionView,
    TerminalStatusChanged,
};
use crate::terminal::sidebar_drag::{
    PART_GAP_PX, SidebarDragGhost, SidebarDragItem, SidebarDragPayload, SidebarDragState,
    SidebarDropFlash, SidebarLayoutCache, fallback_spans, render_drop_flash, render_drop_indicator,
    spans_from_bounds, wrap_parting_slot,
};
use crate::terminal::sidebar_entries::{
    SidebarEntry, SidebarFocusItem, SidebarTopKey, compute_drop_slot, drop_indicator_center_y,
    readable_path, sidebar_entries, sidebar_group_first_child, sidebar_order, sidebar_parent_group,
    terminal_display_title, visible_sidebar_items,
};
use crate::terminal::status::TerminalStatus;
use crate::terminal::status_mark::{status_color, status_mark};
use crate::theme::{OxidePalette, OxideTheme};
use crate::updates::{self, UpdatesGlobal};

#[derive(Clone)]
struct DragSidebar;

impl Render for DragSidebar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

#[derive(Clone)]
struct DragTools;

impl Render for DragTools {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// Drag payload of the divider between the sidebar's Terminals and Files views.
#[derive(Clone)]
struct DragSidebarFiles;

impl Render for DragSidebarFiles {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// How long the window placement must stay unchanged before it is saved.
const WINDOW_SAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(300);

/// Neither sidebar pane shrinks below this, however small the window gets.
const SIDEBAR_PANE_MIN_HEIGHT: f32 = 96.0;

#[derive(Clone)]
struct DragCentreSplit;

impl Render for DragCentreSplit {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

#[derive(Default, PartialEq, Eq)]
struct LastSyncedChildren {
    tab_ids: Vec<u32>,
    selected_tab_id: Option<u32>,
    selected_project_id: Option<u32>,
    selected_project_name: String,
    selected_project_path: String,
    tools_visible: bool,
    active_tool: Option<RightTool>,
    is_max_code: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusLandmark {
    TerminalsView,
    FilesView,
    TerminalHalf,
    CodeHalf,
    RightDock,
    Settings,
}

/// Main window shell coordinating the titlebar, sidebar, centre workbench, and right tools dock.
pub struct WorkspaceShell {
    model: Entity<WorkspaceModel>,
    terminal_views: HashMap<u32, Entity<TerminalSessionView>>,
    code_views: HashMap<CodeTarget, Entity<CodeWorkbenchView>>,
    files_view: Entity<FilesView>,
    issues_view: Entity<IssuesSurface>,
    prs_view: Entity<PullRequestsSurface>,
    settings_view: Entity<SettingsView>,
    menu_bar: Entity<AppMenuBar>,
    renaming_tab: Option<(u32, Entity<InputState>, Subscription)>,
    rename_from_sidebar: bool,
    rename_was_focused: bool,
    /// The Terminal whose sidebar row is under the pointer.
    hovered_terminal: Option<u32>,
    sidebar_drag: Option<SidebarDragState>,
    sidebar_layout_cache: Rc<RefCell<SidebarLayoutCache>>,
    sidebar_row_bounds: Rc<RefCell<HashMap<SidebarFocusItem, Bounds<Pixels>>>>,
    sidebar_drop_flash: Option<SidebarDropFlash>,
    sidebar_drop_flash_gen: u64,
    ssh_upload_popover_open: bool,
    last_synced: Option<LastSyncedChildren>,
    auto_start_terminals: bool,
    focus_handle: FocusHandle,
    terminals_focus_handle: FocusHandle,
    terminals_scroll_handle: ScrollHandle,
    sidebar_focused_item: Option<SidebarFocusItem>,
    sidebar_row_focus_handles: HashMap<SidebarFocusItem, FocusHandle>,
    group_new_focus_handles: HashMap<u32, FocusHandle>,
    pending_sidebar_scroll: Option<SidebarFocusItem>,
    preserve_sidebar_focus: bool,
    empty_terminal_focus_handle: FocusHandle,
    issues_tab_focus_handle: FocusHandle,
    prs_tab_focus_handle: FocusHandle,
    _drop_task: Option<gpui_kit::Task<()>>,
    /// Saves the window placement once it stops changing (see [`Self::schedule_window_save`]).
    _window_save_task: Option<gpui_kit::Task<()>>,
    window_handle: AnyWindowHandle,
    _subscriptions: Vec<Subscription>,
}

type FocusCallback = Rc<dyn Fn(&mut Window, &mut App)>;

impl WorkspaceShell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(true, window, cx)
    }

    pub fn new_without_pty(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(false, window, cx)
    }

    fn build(auto_start_terminals: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = cx.new(WorkspaceModel::new);
        let focus_handle = cx.focus_handle();
        let terminals_focus_handle = cx.focus_handle();
        let empty_terminal_focus_handle = cx.focus_handle();
        let issues_tab_focus_handle = cx.focus_handle();
        let prs_tab_focus_handle = cx.focus_handle();
        let update_model = UpdatesGlobal::read(cx).model.clone();

        let shell_weak = cx.entity().downgrade();
        let window_handle = window.window_handle();
        let files_view = cx.new(|cx| {
            FilesView::new(
                Rc::new(move |target, pin, window, cx| {
                    let _updated = shell_weak.update(cx, |shell, cx| {
                        match target {
                            oxide_core::TerminalFileTarget::Project { project_id, path } => {
                                shell.open_file_in_project(project_id, path, pin, window, cx);
                            }
                            oxide_core::TerminalFileTarget::Folder { root, path } => {
                                shell.open_file_in_folder(root, path, pin, window, cx);
                            }
                        }
                        if pin {
                            shell.focus_landmark(FocusLandmark::CodeHalf, window, cx);
                        }
                    });
                }),
                cx,
            )
            .with_window_handle(window_handle)
        });

        let shell_weak_code = cx.entity().downgrade();
        let model_for_issues = model.clone();
        let issues_view = cx.new(|cx| IssuesSurface::new(model_for_issues, window, cx));
        let model_for_prs = model.clone();
        let prs_view = cx.new(|cx| PullRequestsSurface::new(model_for_prs, window, cx));
        {
            let prs_for_issues = prs_view.downgrade();
            let model_for_open_pr = model.clone();
            issues_view.update(cx, |iv, _| {
                iv.set_on_open_pr(Arc::new(move |num, cx| {
                    model_for_open_pr
                        .update(cx, |m, cx| m.select_tool(RightTool::PullRequests, cx));
                    let _updated = prs_for_issues.update(cx, |pv, cx| pv.open_detail(num, cx));
                }));
            });
            let issues_for_prs = issues_view.downgrade();
            let model_for_open_issue = model.clone();
            prs_view.update(cx, |pv, _| {
                pv.set_on_open_issue(Arc::new(move |num, cx| {
                    model_for_open_issue.update(cx, |m, cx| m.select_tool(RightTool::Issues, cx));
                    let _updated = issues_for_prs.update(cx, |iv, cx| iv.open_detail(num, cx));
                }));
            });
        }
        let shell_weak_settings_close = cx.entity().downgrade();
        let settings_view = cx.new(|cx| {
            SettingsView::new(
                Rc::new(move |window, cx| {
                    let _updated = shell_weak_settings_close.update(cx, |shell, cx| {
                        shell.model.update(cx, |m, cx| {
                            if m.show_settings {
                                m.toggle_settings(cx);
                            }
                        });
                        shell.restore_workspace_focus(window, cx);
                    });
                }),
                Rc::new(move |window, cx| {
                    let _updated = shell_weak_code.update(cx, |shell, cx| {
                        let views: Vec<_> = shell.code_views.values().cloned().collect();
                        for cv in views {
                            cv.update(cx, |view, cx| view.reload_settings(window, cx));
                        }
                    });
                }),
                window,
                cx,
            )
        });

        let menu_bar = AppMenuBar::new(cx);
        let menu_bar_for_sub = menu_bar.clone();

        let _subscriptions = vec![
            cx.observe_in(&model, window, |this, _, window, cx| {
                this.sync_children(window, cx);
                cx.notify();
            }),
            cx.observe(&update_model, |_, _, cx| cx.notify()),
            cx.observe_global::<OxideTheme>(|_, cx| cx.notify()),
            cx.observe_global::<ShortcutsGlobal>(move |_, cx| {
                menu_bar_for_sub.update(cx, |bar, cx| bar.reload(cx));
                cx.notify();
                cx.refresh_windows();
            }),
            cx.on_focus_lost(window, |this, window, cx| {
                if std::mem::take(&mut this.preserve_sidebar_focus) {
                    this.focus_terminals_view_row(window, cx);
                } else if let Some(target) = window.focus_lost_restore_target(cx) {
                    target.focus(window, cx);
                } else if !this.focus_active_terminal(window, cx) {
                    this.focus_handle.focus(window, cx);
                }
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                let active = window.is_window_active();
                this.model
                    .update(cx, |m, cx| m.set_window_active(active, cx));
                if active {
                    this.restore_terminal_focus_if_unfocused(window, cx);
                    this.prs_view.update(cx, |pv, cx| pv.poll_if_active(cx));
                }
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                this.schedule_window_save(window, cx);
            }),
        ];

        let shell_weak_close = cx.entity().downgrade();
        // Closing the window quits Oxide (asking first about unsaved files and programs still
        // running in the Terminals), like the titlebar's close button. Closing only the window
        // would leave Oxide running with its shells alive and no window, and on macOS the Dock
        // icon could not bring it back.
        window.on_window_should_close(cx, move |window, cx| {
            super::window_state::save(window, cx);
            shell_weak_close
                .update(cx, |shell, cx| {
                    shell.model.update(cx, |m, cx| m.request_quit(window, cx));
                })
                .is_err()
        });

        let drop_task = auto_start_terminals.then(|| {
            let rx = oxide_platform::system::subscribe_dropped_files();
            let window_handle = window.window_handle();
            crate::bridge::bridge_channel(rx, cx, move |this, batches, cx| {
                let paths: Vec<std::path::PathBuf> = batches.into_iter().flatten().collect();
                if paths.is_empty() {
                    return;
                }
                let Some(tab_id) = this.model.read(cx).selected_tab_id else {
                    return;
                };
                if let Some(tv) = this.terminal_views.get(&tab_id).cloned() {
                    let _updated = window_handle.update(cx, |_, window, cx| {
                        tv.update(cx, |view, cx| {
                            view.insert_dropped_paths(&paths, window, cx);
                        });
                    });
                }
            })
        });

        let mut shell = Self {
            model,
            terminal_views: HashMap::new(),
            code_views: HashMap::new(),
            files_view,
            issues_view,
            prs_view,
            settings_view,
            menu_bar,
            renaming_tab: None,
            rename_from_sidebar: false,
            rename_was_focused: false,
            hovered_terminal: None,
            sidebar_drag: None,
            sidebar_layout_cache: Rc::new(RefCell::new(SidebarLayoutCache::default())),
            sidebar_row_bounds: Rc::new(RefCell::new(HashMap::new())),
            sidebar_drop_flash: None,
            sidebar_drop_flash_gen: 0,
            ssh_upload_popover_open: false,
            last_synced: None,
            auto_start_terminals,
            focus_handle,
            terminals_focus_handle,
            terminals_scroll_handle: ScrollHandle::new(),
            sidebar_focused_item: None,
            sidebar_row_focus_handles: HashMap::new(),
            group_new_focus_handles: HashMap::new(),
            pending_sidebar_scroll: None,
            preserve_sidebar_focus: false,
            empty_terminal_focus_handle,
            issues_tab_focus_handle,
            prs_tab_focus_handle,
            _drop_task: drop_task,
            _window_save_task: None,
            window_handle,
            _subscriptions,
        };
        shell.sync_children(window, cx);
        shell
    }

    /// Saves the window placement once it has stopped changing for [`WINDOW_SAVE_DELAY`], so a
    /// drag, a resize or the zoom animation is saved once, at its end, and not frame by frame.
    fn schedule_window_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._window_save_task = Some(cx.spawn_in(window, async move |_, cx| {
            cx.background_executor().timer(WINDOW_SAVE_DELAY).await;
            let _saved = cx.update(|window, cx| super::window_state::save(window, cx));
        }));
    }

    /// Quits Oxide through the same prompt as Cmd-Q.
    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.request_quit(window, cx));
    }

    pub fn model(&self) -> &Entity<WorkspaceModel> {
        &self.model
    }

    pub fn code_view_for_project(&self, project_id: u32) -> Option<&Entity<CodeWorkbenchView>> {
        self.code_views.get(&CodeTarget::Project(project_id))
    }

    pub fn files_view(&self) -> &Entity<FilesView> {
        &self.files_view
    }

    fn active_ssh_uploads(&self, cx: &App) -> Vec<SshUploadStatusSnapshot> {
        let mut uploads: Vec<SshUploadStatusSnapshot> = self
            .terminal_views
            .values()
            .filter_map(|view| view.read(cx).ssh_upload_snapshot())
            .collect();
        uploads.sort_by_key(|u| u.tab_id);
        uploads
    }

    pub fn restore_terminal_focus_if_unfocused(&self, window: &mut Window, cx: &mut App) {
        if window.focused(cx).is_none() || self.focus_handle.is_focused(window) {
            self.focus_active_terminal(window, cx);
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn issues_view(&self) -> &Entity<IssuesSurface> {
        &self.issues_view
    }

    pub fn prs_view(&self) -> &Entity<PullRequestsSurface> {
        &self.prs_view
    }

    pub fn issues_tab_focus_handle(&self) -> &FocusHandle {
        &self.issues_tab_focus_handle
    }

    pub fn prs_tab_focus_handle(&self) -> &FocusHandle {
        &self.prs_tab_focus_handle
    }

    pub fn active_terminal_view(&self, cx: &App) -> Option<Entity<TerminalSessionView>> {
        let tab_id = self.model.read(cx).selected_tab_id?;
        self.terminal_views.get(&tab_id).cloned()
    }

    pub fn active_code_view(&self, cx: &App) -> Option<Entity<CodeWorkbenchView>> {
        let target = self.model.read(cx).active_code_target()?;
        self.code_views.get(&target).cloned()
    }

    fn is_terminal_visible(&self, cx: &App) -> bool {
        let m = self.model.read(cx);
        if m.show_settings {
            return false;
        }
        let is_max_code = m
            .active_code_target()
            .is_some_and(|t| m.layout_for_target(&t).maximized == Some(Half::Code));
        !is_max_code
    }

    fn focus_active_terminal(&self, window: &mut Window, cx: &mut App) -> bool {
        if self.renaming_tab.is_some() || !self.is_terminal_visible(cx) {
            return false;
        }
        let Some(tv) = self.active_terminal_view(cx) else {
            return false;
        };
        tv.update(cx, |v, cx| v.focus_for_input(window, cx));
        true
    }

    fn visible_landmarks(&self, window: &Window, cx: &App) -> Vec<FocusLandmark> {
        let viewport_width: f32 = window.viewport_size().width.into();
        let m = self.model.read(cx);
        let layout = workspace_layout(
            viewport_width,
            m.sidebar_width,
            m.tools_width,
            m.show_tools() && !m.show_settings,
            m.show_sidebar,
            LayoutPriority::Tools,
            false,
        );
        let sidebar_w = if layout.sidebar_visible {
            layout.sidebar.value
        } else {
            0.0
        };
        let tools_w = if layout.tools_visible {
            layout.tools.value
        } else {
            0.0
        };
        let centre_width = (viewport_width - sidebar_w - tools_w).max(0.0);

        let mut landmarks = Vec::new();
        if layout.sidebar_visible {
            landmarks.push(FocusLandmark::TerminalsView);
            landmarks.push(FocusLandmark::FilesView);
        }

        if m.show_settings {
            landmarks.push(FocusLandmark::Settings);
            return landmarks;
        }

        let terminals_open = self.active_terminal_view(cx).is_some();
        let code_open = self
            .active_code_view(cx)
            .is_some_and(|cv| cv.read(cx).has_open_tabs());
        let raw_mode = split_mode(terminals_open, code_open);
        let active_target = m.active_code_target();
        let layout_for_project = active_target
            .as_ref()
            .map(|t| m.layout_for_target(t))
            .unwrap_or_default();
        let last_half = active_target
            .as_ref()
            .map(|t| m.last_half_for_target(t))
            .unwrap_or(Half::Terminal);
        let forced = shown_half(centre_width, layout_for_project.maximized, last_half);
        let effective_mode = visible_mode(raw_mode, forced);

        if matches!(effective_mode, SplitMode::Terminal | SplitMode::Split) {
            landmarks.push(FocusLandmark::TerminalHalf);
        }
        if matches!(effective_mode, SplitMode::Code | SplitMode::Split) {
            landmarks.push(FocusLandmark::CodeHalf);
        }
        if layout.tools_visible {
            landmarks.push(FocusLandmark::RightDock);
        }
        landmarks
    }

    fn current_landmark(&self, window: &Window, cx: &App) -> Option<FocusLandmark> {
        if self.terminals_focus_handle.contains_focused(window, cx) {
            Some(FocusLandmark::TerminalsView)
        } else if self
            .files_view
            .read(cx)
            .focus_handle()
            .contains_focused(window, cx)
        {
            Some(FocusLandmark::FilesView)
        } else if self
            .settings_view
            .read(cx)
            .focus_handle()
            .contains_focused(window, cx)
        {
            Some(FocusLandmark::Settings)
        } else if self
            .active_terminal_view(cx)
            .is_some_and(|tv| tv.read(cx).has_input_focus(window, cx))
            || self
                .empty_terminal_focus_handle
                .contains_focused(window, cx)
        {
            Some(FocusLandmark::TerminalHalf)
        } else if self
            .active_code_view(cx)
            .is_some_and(|cv| cv.read(cx).has_focus(window, cx))
        {
            Some(FocusLandmark::CodeHalf)
        } else if self.issues_tab_focus_handle.is_focused(window)
            || self.prs_tab_focus_handle.is_focused(window)
            || self
                .issues_view
                .read(cx)
                .focus_handle()
                .contains_focused(window, cx)
            || self
                .prs_view
                .read(cx)
                .focus_handle()
                .contains_focused(window, cx)
        {
            Some(FocusLandmark::RightDock)
        } else {
            None
        }
    }

    fn focus_landmark(
        &mut self,
        landmark: FocusLandmark,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match landmark {
            FocusLandmark::TerminalsView => {
                self.focus_terminals_view_row(window, cx);
            }
            FocusLandmark::FilesView => {
                self.files_view.update(cx, |fv, cx| fv.focus(window, cx));
            }
            FocusLandmark::TerminalHalf => {
                if !self.focus_active_terminal(window, cx) {
                    self.empty_terminal_focus_handle.focus(window, cx);
                }
            }
            FocusLandmark::CodeHalf => {
                if let Some(cv) = self.active_code_view(cx) {
                    cv.update(cx, |v, cx| v.focus(window, cx));
                }
            }
            FocusLandmark::RightDock => match self.model.read(cx).active_tool {
                RightTool::Issues => self.issues_view.update(cx, |iv, cx| iv.focus(window, cx)),
                RightTool::PullRequests => self.prs_view.update(cx, |pv, cx| pv.focus(window, cx)),
            },
            FocusLandmark::Settings => {
                self.settings_view.update(cx, |sv, cx| sv.focus(window, cx));
            }
        }
    }

    fn step_landmark(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let landmarks = self.visible_landmarks(window, cx);
        if landmarks.is_empty() {
            return;
        }
        let target = match self
            .current_landmark(window, cx)
            .and_then(|cur| landmarks.iter().position(|&l| l == cur))
        {
            Some(idx) => {
                let len = landmarks.len() as isize;
                let next = (idx as isize + delta).rem_euclid(len) as usize;
                landmarks[next]
            }
            None => {
                if delta >= 0 {
                    landmarks[0]
                } else {
                    landmarks[landmarks.len() - 1]
                }
            }
        };
        self.focus_landmark(target, window, cx);
    }

    pub fn open_file_in_project(
        &mut self,
        project_id: u32,
        path: String,
        pin: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self
            .model
            .read(cx)
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .cloned()
        else {
            return;
        };
        let code = self.ensure_code_view(project.id, project.path, cx);
        code.update(cx, |view, cx| {
            view.open_file(path, pin, window, cx);
        });
        self.model.update(cx, |m, cx| m.reveal_code_half(cx));
        cx.notify();
    }

    pub fn open_file_in_folder(
        &mut self,
        root: String,
        path: String,
        pin: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let code = self.ensure_folder_code_view(root, cx);
        code.update(cx, |view, cx| {
            view.open_file(path, pin, window, cx);
        });
        self.model.update(cx, |m, cx| m.reveal_code_half(cx));
        cx.notify();
    }

    fn ensure_code_view(
        &mut self,
        project_id: u32,
        root_path: String,
        cx: &mut Context<Self>,
    ) -> Entity<CodeWorkbenchView> {
        let key = CodeTarget::Project(project_id);
        if let Some(existing) = self.code_views.get(&key) {
            return existing.clone();
        }
        let model = self.model.clone();
        let external_link_model = self.model.clone();
        let reveal_model = self.model.clone();
        let window_handle = self.window_handle;
        let entity = cx.new(|cx| {
            CodeWorkbenchView::new(
                project_id,
                root_path,
                Rc::new(move |_, cx| {
                    model.update(cx, |m, cx| m.toggle_maximize_half(Half::Code, cx));
                }),
                cx,
            )
            .with_window_handle(window_handle)
            .with_external_link_handler(Rc::new(move |url, window, cx| {
                external_link_model.update(cx, |model, cx| {
                    model.open_external_link(&url, window, cx);
                });
            }))
            .with_reveal_code_half_handler(Rc::new(move |cx| {
                reveal_model.update(cx, |m, cx| m.reveal_code_half(cx));
            }))
        });
        self._subscriptions
            .push(cx.observe(&entity, |_, _, cx| cx.notify()));
        self.code_views.insert(key, entity.clone());
        entity
    }

    fn ensure_folder_code_view(
        &mut self,
        root_path: String,
        cx: &mut Context<Self>,
    ) -> Entity<CodeWorkbenchView> {
        let key = CodeTarget::Folder(root_path.clone());
        if let Some(existing) = self.code_views.get(&key) {
            return existing.clone();
        }
        let model = self.model.clone();
        let external_link_model = self.model.clone();
        let window_handle = self.window_handle;
        let entity = cx.new(|cx| {
            CodeWorkbenchView::new_folder(
                root_path,
                Rc::new(move |_, cx| {
                    model.update(cx, |m, cx| m.toggle_maximize_half(Half::Code, cx));
                }),
                cx,
            )
            .with_window_handle(window_handle)
            .with_external_link_handler(Rc::new(move |url, window, cx| {
                external_link_model.update(cx, |model, cx| {
                    model.open_external_link(&url, window, cx);
                });
            }))
        });
        self._subscriptions
            .push(cx.observe(&entity, |_, _, cx| cx.notify()));
        self.code_views.insert(key, entity.clone());
        entity
    }

    fn ensure_terminal_view(
        &mut self,
        tab: &TerminalTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalSessionView> {
        if let Some(existing) = self.terminal_views.get(&tab.id) {
            return existing.clone();
        }
        let tab_id = tab.id;
        let project_id = tab.project_id;
        let root_path = project_id.and_then(|pid| {
            self.model
                .read(cx)
                .projects
                .iter()
                .find(|p| p.id == pid)
                .map(|p| p.path.clone())
        });
        let start_folder = tab.folder.clone();
        let model_place = self.model.clone();
        let model_running = self.model.clone();
        let model_shell = self.model.clone();

        let auto_start = self.auto_start_terminals;
        let entity = cx.new(|cx| {
            TerminalSessionView::new(
                tab_id,
                project_id,
                root_path.as_deref(),
                start_folder,
                auto_start,
                Arc::new(move |place, cx| {
                    model_place.update(cx, |m, cx| m.update_terminal_place(tab_id, place, cx));
                }),
                Arc::new(move |running, cx| {
                    model_running.update(cx, |m, cx| m.set_terminal_running(tab_id, running, cx));
                }),
                Arc::new(move |shell_id, cx| {
                    model_shell.update(cx, |m, cx| m.set_terminal_shell_id(tab_id, shell_id, cx));
                }),
                window,
                cx,
            )
        });
        cx.subscribe(
            &entity,
            move |this, _, event: &TerminalStatusChanged, cx| {
                this.model
                    .update(cx, |m, cx| m.set_terminal_status(tab_id, event.0, cx));
            },
        )
        .detach();
        cx.subscribe(&entity, move |this, _, event: &GhPrCommandFinished, cx| {
            this.prs_view.update(cx, |pv, cx| {
                pv.on_external_pr_mutation(event.project_id, cx)
            });
        })
        .detach();
        cx.subscribe(&entity, move |this, _, _: &SshUploadChanged, cx| {
            if this.active_ssh_uploads(cx).is_empty() {
                this.ssh_upload_popover_open = false;
            }
            cx.notify();
        })
        .detach();
        let shell_for_open_file = cx.entity().downgrade();
        entity.update(cx, |view, _| {
            view.set_on_open_file(Rc::new(move |path, window, cx| {
                let core = crate::CoreGlobal::read(cx).core.clone();
                if path.is_file() {
                    let in_active_project =
                        core.project_for_resolved_path(&path)
                            .filter(|(project_id, _)| {
                                shell_for_open_file
                                    .read_with(cx, |shell, cx| {
                                        shell.model.read(cx).active_code_target()
                                            == Some(CodeTarget::Project(*project_id))
                                    })
                                    .unwrap_or(false)
                            });
                    if let Some((project_id, rel)) = in_active_project
                        && is_supported_code_file(&core, project_id, &rel)
                    {
                        let _updated = shell_for_open_file.update(cx, |shell, cx| {
                            shell.open_file_in_project(project_id, rel, true, window, cx);
                        });
                    } else {
                        core.open_local_path(&path);
                    }
                } else if path.is_dir() {
                    core.open_local_path(&path);
                }
            }));
        });
        self.terminal_views.insert(tab_id, entity.clone());
        entity
    }

    /// Points the Files view at the selected Terminal's folder. Cheap when nothing changed, so it
    /// runs on every model change: a command ending is what reloads the listing.
    fn sync_files_view(&mut self, cx: &mut Context<Self>) {
        let (terminal_id, folder, busy) = match self.model.read(cx).selected_tab() {
            Some(tab) => (
                tab.shell_id,
                tab.shell_id.and(tab.folder.clone()),
                tab.running.is_some(),
            ),
            None => (None, None, false),
        };
        self.files_view.update(cx, |fv, cx| {
            fv.set_terminal(terminal_id, folder, busy, cx);
        });
    }

    fn sync_children(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.restore_focus_if_hidden(window, cx);
        self.sync_sidebar_focus_handles(window, cx);
        self.sync_files_view(cx);
        let (
            tab_ids,
            selected_tab,
            selected_project,
            active_target,
            show_tools,
            show_settings,
            active_tool,
            is_max_code,
        ) = {
            let m = self.model.read(cx);
            let ids: Vec<u32> = m.tabs.iter().map(|t| t.id).collect();
            let proj = m.selected_project().cloned();
            let target = m.active_code_target();
            let max_code = target
                .as_ref()
                .is_some_and(|t| m.layout_for_target(t).maximized == Some(Half::Code));
            (
                ids,
                m.selected_tab().cloned(),
                proj,
                target,
                m.show_tools(),
                m.show_settings,
                m.active_tool,
                max_code,
            )
        };
        let tools_visible = show_tools && !show_settings;
        let snapshot = LastSyncedChildren {
            tab_ids: tab_ids.clone(),
            selected_tab_id: selected_tab.as_ref().map(|t| t.id),
            selected_project_id: selected_project.as_ref().map(|p| p.id),
            selected_project_name: selected_project
                .as_ref()
                .map(|p| p.name.clone())
                .unwrap_or_default(),
            selected_project_path: selected_project
                .as_ref()
                .map(|p| p.path.clone())
                .unwrap_or_default(),
            tools_visible,
            active_tool: Some(active_tool),
            is_max_code,
        };
        if self.last_synced.as_ref() == Some(&snapshot) {
            return;
        }
        let selected_tab_changed =
            self.last_synced.as_ref().and_then(|s| s.selected_tab_id) != snapshot.selected_tab_id;
        self.last_synced = Some(snapshot);

        self.issues_view.update(cx, |iv, cx| {
            iv.set_active(tools_visible && active_tool == RightTool::Issues, cx);
        });
        self.prs_view.update(cx, |pv, cx| {
            pv.set_active(tools_visible && active_tool == RightTool::PullRequests, cx);
        });
        self.terminal_views.retain(|id, _| tab_ids.contains(id));

        if let Some(tab) = selected_tab {
            let _ = self.ensure_terminal_view(&tab, window, cx);
            if selected_tab_changed
                && !self.preserve_sidebar_focus
                && !self.terminals_focus_handle.contains_focused(window, cx)
            {
                self.focus_active_terminal(window, cx);
            }
        }
        if let Some(project) = selected_project {
            let pid = project.id;
            let cv = self.ensure_code_view(pid, project.path, cx);
            cv.update(cx, |v, cx| v.set_maximized_code(is_max_code, cx));
            self.issues_view
                .update(cx, |iv, cx| iv.set_project(Some(pid), cx));
            self.prs_view
                .update(cx, |pv, cx| pv.set_project(Some(pid), cx));
        } else {
            if let Some(CodeTarget::Folder(folder)) = active_target
                && let Some(cv) = self.code_views.get(&CodeTarget::Folder(folder))
            {
                cv.update(cx, |v, cx| v.set_maximized_code(is_max_code, cx));
            }
            self.issues_view
                .update(cx, |iv, cx| iv.set_project(None, cx));
            self.prs_view.update(cx, |pv, cx| pv.set_project(None, cx));
        }
    }

    fn restore_terminal_focus_callback(&self, cx: &Context<Self>) -> FocusCallback {
        let shell_weak = cx.entity().downgrade();
        Rc::new(move |window: &mut Window, cx: &mut App| {
            if let Some(shell) = shell_weak.upgrade() {
                shell.update(cx, |shell, cx| {
                    if !shell.focus_active_terminal(window, cx) && window.focused(cx).is_none() {
                        shell.focus_handle.focus(window, cx);
                    }
                });
            }
        })
    }

    fn open_new_terminal_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prior_focus = window.focused(cx).filter(|fh| fh != &self.focus_handle);
        let confirmed = Arc::new(AtomicBool::new(false));
        let model = self.model.read(cx);
        let projects = model.projects.clone();
        let current_project = model.selected_project().map(|p| p.id);
        let model_home = self.model.clone();
        let model_proj = self.model.clone();
        let restore_terminal_focus = self.restore_terminal_focus_callback(cx);
        let restore_on_cancel: FocusCallback = {
            let confirmed = Arc::clone(&confirmed);
            let restore_terminal = Rc::clone(&restore_terminal_focus);
            Rc::new(move |window: &mut Window, cx: &mut App| {
                if confirmed.load(Ordering::Relaxed) {
                    restore_terminal(window, cx);
                } else if let Some(fh) = &prior_focus {
                    fh.focus(window, cx);
                } else {
                    restore_terminal(window, cx);
                }
            })
        };
        let confirmed_home = Arc::clone(&confirmed);
        let confirmed_proj = Arc::clone(&confirmed);
        let callbacks = PickerCallbacks {
            on_open_home: Rc::new(move |_, cx| {
                confirmed_home.store(true, Ordering::Relaxed);
                model_home.update(cx, |m, cx| m.open_terminal(None, cx));
            }),
            on_open_project: Rc::new(move |project, _, cx| {
                confirmed_proj.store(true, Ordering::Relaxed);
                model_proj.update(cx, |m, cx| m.open_terminal_for_project(project.id, cx));
            }),
            on_cancel: Rc::clone(&restore_on_cancel),
        };
        let picker =
            cx.new(|cx| NewTerminalPicker::new(projects, current_project, callbacks, window, cx));
        let picker_for_dialog = picker.clone();
        let dialog_id = window.open_dialog(cx, move |dialog, _, _| {
            let on_close_restore = Rc::clone(&restore_on_cancel);
            dialog
                .title("New Terminal")
                .w(px(520.0))
                .on_close(move |_, window, cx| {
                    let restore = Rc::clone(&on_close_restore);
                    window.defer(cx, move |window, cx| restore(window, cx));
                })
                .child(picker_for_dialog.clone())
        });
        picker.read(cx).set_dialog_id(dialog_id);
        picker.update(cx, |p, cx| p.focus_search(window, cx));
    }

    pub fn start_rename_tab(&mut self, tab_id: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_rename_tab(tab_id, false, window, cx);
    }

    fn start_rename_tab_from_sidebar(
        &mut self,
        tab_id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_rename_tab(tab_id, true, window, cx);
    }

    fn begin_rename_tab(
        &mut self,
        tab_id: u32,
        from_sidebar: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current_name) = self
            .model
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.name.clone())
        else {
            return;
        };
        self.rename_from_sidebar = from_sidebar;
        self.rename_was_focused = false;
        let len = current_name.len();
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Terminal name");
            s.set_value(current_name, window, cx);
            s.set_selected_range(0..len, cx);
            s
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            move |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => {
                    let next = state.read(cx).value().to_string();
                    this.model
                        .update(cx, |m, cx| m.rename_terminal(tab_id, &next, cx));
                    let return_to_sidebar = this.rename_from_sidebar;
                    this.renaming_tab = None;
                    this.rename_from_sidebar = false;
                    this.rename_was_focused = false;
                    if return_to_sidebar {
                        this.focus_sidebar_item(SidebarFocusItem::Terminal(tab_id), window, cx);
                    } else {
                        this.focus_active_terminal(window, cx);
                    }
                    cx.notify();
                }
                InputEvent::Blur
                    if this
                        .renaming_tab
                        .as_ref()
                        .is_some_and(|(id, _, _)| *id == tab_id) =>
                {
                    let next = state.read(cx).value().to_string();
                    this.model
                        .update(cx, |m, cx| m.rename_terminal(tab_id, &next, cx));
                    this.renaming_tab = None;
                    this.rename_from_sidebar = false;
                    this.rename_was_focused = false;
                    cx.notify();
                }
                _ => {}
            },
        );
        input.update(cx, |s, cx| s.focus(window, cx));
        self.renaming_tab = Some((tab_id, input, sub));
        cx.notify();
    }

    fn on_toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.toggle_sidebar(cx));
    }

    fn on_toggle_tools(&mut self, _: &ToggleTools, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.toggle_tools(cx));
    }

    fn on_open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        let opened = self.model.update(cx, |m, cx| {
            m.toggle_settings(cx);
            m.show_settings
        });
        if opened {
            self.settings_view.update(cx, |sv, cx| sv.focus(window, cx));
        } else {
            self.restore_workspace_focus(window, cx);
        }
    }

    fn on_check_for_updates(
        &mut self,
        _: &CheckForUpdates,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_view.update(cx, |settings, cx| {
            settings.select_section(SettingsSectionId::Updates, window, cx);
        });
        self.model.update(cx, |model, cx| {
            if !model.show_settings {
                model.toggle_settings(cx);
            }
        });
        self.settings_view.update(cx, |sv, cx| sv.focus(window, cx));
        updates::check_now(cx);
    }

    fn on_quick_open(&mut self, _: &QuickOpen, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.model.read(cx).selected_project() {
            let pid = project.id;
            let path = project.path.clone();
            let cv = self.ensure_code_view(pid, path, cx);
            cv.update(cx, |view, cx| view.toggle_quick_open(window, cx));
        }
    }

    fn on_command_palette(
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
            Some(format_shortcut("Mod+P", is_mac)),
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
            &crate::shared::menu::reveal_label(),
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
                    s.settings_view
                        .update(cx, |sv, cx| sv.select_section(section, w, cx));
                    s.model.update(cx, |m, cx| {
                        if !m.show_settings {
                            m.toggle_settings(cx);
                        }
                    });
                    s.settings_view.update(cx, |sv, cx| sv.focus(w, cx));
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
                Rc::new(|s, _, cx| {
                    s.model.update(cx, |m, cx| m.dismiss_open_error(cx));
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
                Rc::new(|s, _, cx| {
                    s.ssh_upload_popover_open = !s.ssh_upload_popover_open;
                    cx.notify();
                }),
            ));
        }
        entries.push(shell_cmd(
            "check-for-updates",
            "Oxide",
            "Check for Updates…",
            None,
            Rc::new(|s, w, cx| s.on_check_for_updates(&CheckForUpdates, w, cx)),
        ));

        entries
    }

    fn activate_titlebar_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            self.settings_view.update(cx, |settings, cx| {
                settings.select_section(SettingsSectionId::Updates, window, cx);
            });
            self.model.update(cx, |model, cx| {
                if !model.show_settings {
                    model.toggle_settings(cx);
                }
            });
            self.settings_view
                .update(cx, |settings, cx| settings.focus(window, cx));
        }
    }

    fn on_new_terminal(&mut self, _: &NewTerminal, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            let pid = m.selected_project().map(|p| p.id);
            m.open_terminal(pid, cx);
        });
    }

    fn on_new_terminal_picker(
        &mut self,
        _: &NewTerminalPickerAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_new_terminal_picker(window, cx);
    }

    fn on_close_terminal(
        &mut self,
        _: &CloseTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.update(cx, |m, cx| {
            if let Some(id) = m.selected_tab_id {
                m.request_close_terminal(id, window, cx);
            }
        });
    }

    fn on_previous_terminal(
        &mut self,
        _: &PreviousTerminal,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let order: Vec<u32> = {
            let m = self.model.read(cx);
            let entries = sidebar_entries(&m.tabs, &m.projects);
            sidebar_order(&entries).into_iter().map(|t| t.id).collect()
        };
        self.model
            .update(cx, |m, cx| m.step_terminal_in_order(&order, -1, cx));
    }

    fn on_next_terminal(&mut self, _: &NextTerminal, _: &mut Window, cx: &mut Context<Self>) {
        let order: Vec<u32> = {
            let m = self.model.read(cx);
            let entries = sidebar_entries(&m.tabs, &m.projects);
            sidebar_order(&entries).into_iter().map(|t| t.id).collect()
        };
        self.model
            .update(cx, |m, cx| m.step_terminal_in_order(&order, 1, cx));
    }

    fn on_next_attention_terminal(
        &mut self,
        _: &NextAttentionTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let jumped = self
            .model
            .update(cx, |m, cx| m.select_next_attention_terminal(cx));
        if jumped {
            self.focus_landmark(FocusLandmark::TerminalHalf, window, cx);
        }
    }

    fn select_terminal_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let jumped = self
            .model
            .update(cx, |m, cx| m.select_terminal_at_index(index, cx));
        if jumped {
            self.focus_landmark(FocusLandmark::TerminalHalf, window, cx);
        }
    }

    crate::shared::numbered_selection_handlers!(
        select_terminal_at,
        (on_select_terminal_1, SelectTerminal1, 0),
        (on_select_terminal_2, SelectTerminal2, 1),
        (on_select_terminal_3, SelectTerminal3, 2),
        (on_select_terminal_4, SelectTerminal4, 3),
        (on_select_terminal_5, SelectTerminal5, 4),
        (on_select_terminal_6, SelectTerminal6, 5),
        (on_select_terminal_7, SelectTerminal7, 6),
        (on_select_terminal_8, SelectTerminal8, 7),
        (on_select_terminal_9, SelectTerminal9, 8),
    );

    fn on_open_files(&mut self, _: &OpenFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            if m.show_settings {
                m.toggle_settings(cx);
            }
            m.show_sidebar(cx);
        });
        let files_view = self.files_view.clone();
        files_view.update(cx, |fv, cx| fv.focus(window, cx));
    }

    fn on_open_issues(&mut self, _: &OpenIssues, window: &mut Window, cx: &mut Context<Self>) {
        self.model
            .update(cx, |m, cx| m.select_tool(RightTool::Issues, cx));
        self.issues_view.update(cx, |iv, cx| iv.focus(window, cx));
    }

    fn on_open_pull_requests(
        &mut self,
        _: &OpenPullRequests,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model
            .update(cx, |m, cx| m.select_tool(RightTool::PullRequests, cx));
        self.prs_view.update(cx, |pv, cx| pv.focus(window, cx));
    }

    fn on_focus_next_region(
        &mut self,
        _: &FocusNextRegion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_landmark(1, window, cx);
    }

    fn on_focus_previous_region(
        &mut self,
        _: &FocusPreviousRegion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_landmark(-1, window, cx);
    }

    fn on_focus_terminals_view(
        &mut self,
        _: &FocusTerminalsView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.update(cx, |m, cx| {
            if m.show_settings {
                m.toggle_settings(cx);
            }
            m.show_sidebar(cx);
        });
        self.focus_terminals_view_row(window, cx);
    }

    fn on_focus_terminal_half(
        &mut self,
        _: &FocusTerminalHalf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.update(cx, |m, cx| {
            if m.show_settings {
                m.toggle_settings(cx);
            }
            m.reveal_terminal_half(cx);
        });
        self.focus_landmark(FocusLandmark::TerminalHalf, window, cx);
    }

    fn on_focus_code_half(
        &mut self,
        _: &FocusCodeHalf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let code_open = self
            .active_code_view(cx)
            .is_some_and(|cv| cv.read(cx).has_open_tabs());
        if !code_open {
            return;
        }
        self.model.update(cx, |m, cx| {
            if m.show_settings {
                m.toggle_settings(cx);
            }
            m.reveal_code_half(cx);
        });
        self.focus_landmark(FocusLandmark::CodeHalf, window, cx);
    }

    fn on_toggle_centre_half(
        &mut self,
        _: &ToggleCentreHalf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let code_open = self
            .active_code_view(cx)
            .is_some_and(|cv| cv.read(cx).has_open_tabs());
        if !code_open {
            self.on_focus_terminal_half(&FocusTerminalHalf, window, cx);
            return;
        }
        if self.current_landmark(window, cx) == Some(FocusLandmark::CodeHalf) {
            self.on_focus_terminal_half(&FocusTerminalHalf, window, cx);
        } else {
            self.on_focus_code_half(&FocusCodeHalf, window, cx);
        }
    }

    fn restore_workspace_focus(&self, window: &mut Window, cx: &mut App) {
        if self.focus_active_terminal(window, cx) {
            return;
        }
        if let Some(cv) = self.active_code_view(cx)
            && cv.read(cx).has_open_tabs()
        {
            cv.update(cx, |v, cx| v.focus(window, cx));
            return;
        }
        self.empty_terminal_focus_handle.focus(window, cx);
    }

    fn restore_focus_if_hidden(&self, window: &mut Window, cx: &mut App) {
        if let Some(cur) = self.current_landmark(window, cx)
            && !self.visible_landmarks(window, cx).contains(&cur)
        {
            self.restore_workspace_focus(window, cx);
        }
    }

    fn on_save_file(&mut self, _: &SaveFile, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.model.read(cx).active_code_target();
        if let Some(target) = target
            && let Some(cv) = self.code_views.get(&target)
        {
            cv.update(cx, |view, cx| view.save_active(window, cx));
        }
    }

    fn on_save_all_files(&mut self, _: &SaveAllFiles, window: &mut Window, cx: &mut Context<Self>) {
        let views: Vec<Entity<CodeWorkbenchView>> = self.code_views.values().cloned().collect();
        for cv in views {
            cv.update(cx, |view, cx| view.save_all(window, cx));
        }
    }

    fn on_toggle_maximize_half(
        &mut self,
        _: &ToggleMaximizeHalf,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.update(cx, |m, cx| {
            let pid = m.selected_project().map(|p| p.id);
            let target = pid
                .and_then(|id| m.last_half.get(&id).copied())
                .unwrap_or(Half::Terminal);
            m.toggle_maximize_half(target, cx);
        });
    }

    fn on_quit(&mut self, _: &Quit, window: &mut Window, cx: &mut Context<Self>) {
        super::window_state::save(window, cx);
        self.model.update(cx, |m, cx| m.request_quit(window, cx));
    }

    fn on_terminal_zoom_in(&mut self, _: &TerminalZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        crate::theme::zoom_terminal_font(Some(1), cx);
        cx.notify();
    }

    fn on_terminal_zoom_out(
        &mut self,
        _: &TerminalZoomOut,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::theme::zoom_terminal_font(Some(-1), cx);
        cx.notify();
    }

    fn on_terminal_zoom_reset(
        &mut self,
        _: &TerminalZoomReset,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::theme::zoom_terminal_font(None, cx);
        cx.notify();
    }

    fn on_switch_terminal_branch(
        &mut self,
        _: &SwitchTerminalBranch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.active_terminal_view(cx) {
            view.update(cx, |tv, cx| tv.open_branch_popover(window, cx));
        }
    }

    fn begin_sidebar_drag(&mut self, payload: &SidebarDragPayload, cx: &mut Context<Self>) {
        self.hovered_terminal = None;
        self.renaming_tab = None;
        self.sidebar_drop_flash = None;

        let (entries, tabs_len_for_project) = {
            let m = self.model.read(cx);
            let entries = sidebar_entries(&m.tabs, &m.projects);
            let group_len = match payload.item {
                SidebarDragItem::ProjectTerminal { project_id, .. } => m
                    .tabs
                    .iter()
                    .filter(|t| t.project_id == Some(project_id))
                    .count(),
                SidebarDragItem::TopLevel(_) => 0,
            };
            (entries, group_len)
        };

        let cache = self.sidebar_layout_cache.borrow();
        let (source_ix, rest_spans) = match payload.item {
            SidebarDragItem::TopLevel(key) => {
                let Some(ix) = entries.iter().position(|e| e.top_key() == key) else {
                    return;
                };
                let spans = if cache.top_spans.len() == entries.len() {
                    cache.top_spans.clone()
                } else {
                    fallback_spans(entries.len(), 36.0, 2.0)
                };
                (ix, spans)
            }
            SidebarDragItem::ProjectTerminal { project_id, tab_id } => {
                let Some(SidebarEntry::Group { tabs, .. }) = entries.iter().find(|e| {
                    matches!(e, SidebarEntry::Group { project, .. } if project.id == project_id)
                }) else {
                    return;
                };
                let Some(ix) = tabs.iter().position(|t| t.id == tab_id) else {
                    return;
                };
                let cached = cache.group_spans.get(&project_id);
                let spans = if let Some(s) = cached
                    && s.len() == tabs_len_for_project
                {
                    s.clone()
                } else {
                    fallback_spans(tabs.len(), 30.0, 2.0)
                };
                (ix, spans)
            }
        };
        drop(cache);

        let last_indicator_y = drop_indicator_center_y(&rest_spans, source_ix, PART_GAP_PX);
        self.sidebar_drag = Some(SidebarDragState {
            item: payload.item,
            source_ix,
            rest_spans,
            target_slot: None,
            last_indicator_y,
            pointer_in_viewport: true,
        });
        cx.notify();
    }

    fn update_sidebar_drag_viewport(
        &mut self,
        bounds: Bounds<Pixels>,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.sidebar_drag.as_mut() else {
            return;
        };
        let inside = pos.x >= bounds.left() - px(20.0)
            && pos.x <= bounds.right() + px(28.0)
            && pos.y >= bounds.top() - px(12.0)
            && pos.y <= bounds.bottom() + px(12.0);
        if drag.pointer_in_viewport != inside {
            drag.pointer_in_viewport = inside;
            if !inside && drag.target_slot.take().is_some() {
                cx.notify();
            }
        }
    }

    fn update_sidebar_drag_top_level(
        &mut self,
        bounds: Bounds<Pixels>,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.sidebar_drag.as_mut() else {
            return;
        };
        if !matches!(drag.item, SidebarDragItem::TopLevel(_)) || !drag.pointer_in_viewport {
            return;
        }
        let local_y = f32::from(pos.y) - f32::from(bounds.top());
        let next_slot = compute_drop_slot(&drag.rest_spans, local_y, drag.source_ix);
        if next_slot != drag.target_slot {
            drag.target_slot = next_slot;
            if let Some(slot) = next_slot {
                drag.last_indicator_y =
                    drop_indicator_center_y(&drag.rest_spans, slot, PART_GAP_PX);
            }
            cx.notify();
        }
    }

    fn update_sidebar_drag_group(
        &mut self,
        project_id: u32,
        bounds: Bounds<Pixels>,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.sidebar_drag.as_mut() else {
            return;
        };
        if !matches!(
            drag.item,
            SidebarDragItem::ProjectTerminal { project_id: pid, .. } if pid == project_id
        ) {
            return;
        }
        if !drag.pointer_in_viewport {
            if drag.target_slot.take().is_some() {
                cx.notify();
            }
            return;
        }
        let local_y = f32::from(pos.y) - f32::from(bounds.top());
        let height = f32::from(bounds.size.height);
        let next_slot = if local_y < -4.0 || local_y > height + 4.0 {
            None
        } else {
            compute_drop_slot(&drag.rest_spans, local_y, drag.source_ix)
        };
        if next_slot != drag.target_slot {
            drag.target_slot = next_slot;
            if let Some(slot) = next_slot {
                drag.last_indicator_y =
                    drop_indicator_center_y(&drag.rest_spans, slot, PART_GAP_PX);
            }
            cx.notify();
        }
    }

    fn commit_sidebar_drag(&mut self, payload: &SidebarDragPayload, cx: &mut Context<Self>) {
        let Some(state) = self.sidebar_drag.take() else {
            return;
        };
        if state.item == payload.item
            && let Some(target_slot) = state.target_slot
        {
            let reordered = match payload.item {
                SidebarDragItem::TopLevel(source) => self
                    .model
                    .update(cx, |m, cx| m.reorder_sidebar_entry(source, target_slot, cx)),
                SidebarDragItem::ProjectTerminal { project_id, tab_id } => {
                    self.model.update(cx, |m, cx| {
                        m.reorder_project_terminal(project_id, tab_id, target_slot, cx)
                    })
                }
            };
            if reordered {
                self.sidebar_drop_flash_gen = self.sidebar_drop_flash_gen.saturating_add(1);
                self.sidebar_drop_flash = Some(SidebarDropFlash {
                    item: payload.item,
                    generation: self.sidebar_drop_flash_gen,
                });
            }
        }
        cx.notify();
    }

    fn cancel_sidebar_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.sidebar_drag.take().is_some() {
            cx.stop_active_drag(window);
            cx.notify();
            true
        } else {
            false
        }
    }

    fn sync_sidebar_focus_handles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (entries, folded, selected_tab_id) = {
            let m = self.model.read(cx);
            (
                sidebar_entries(&m.tabs, &m.projects),
                m.folded_projects.clone(),
                m.selected_tab_id,
            )
        };
        let visible = visible_sidebar_items(&entries, &folded);
        self.sidebar_row_focus_handles
            .retain(|k, _| visible.contains(k));
        for &item in &visible {
            self.sidebar_row_focus_handles
                .entry(item)
                .or_insert_with(|| cx.focus_handle().tab_stop(false));
        }
        let group_pids: Vec<u32> = entries
            .iter()
            .filter_map(|e| match e {
                SidebarEntry::Group { project, .. } => Some(project.id),
                SidebarEntry::Terminal { .. } => None,
            })
            .collect();
        self.group_new_focus_handles
            .retain(|pid, _| group_pids.contains(pid));
        for pid in group_pids {
            self.group_new_focus_handles
                .entry(pid)
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
        self.sidebar_row_bounds
            .borrow_mut()
            .retain(|k, _| visible.contains(k));

        if let Some(cur) = self.sidebar_focused_item
            && !visible.contains(&cur)
        {
            self.sidebar_focused_item =
                Self::default_sidebar_focus_item(&entries, &visible, selected_tab_id);
        }
        if let Some((tab_id, ref input, _)) = self.renaming_tab {
            let is_focused = input.read(cx).focus_handle(cx).is_focused(window);
            if is_focused {
                self.rename_was_focused = true;
            } else if self.rename_was_focused {
                let next = input.read(cx).value().to_string();
                self.model
                    .update(cx, |m, cx| m.rename_terminal(tab_id, &next, cx));
                self.renaming_tab = None;
                self.rename_from_sidebar = false;
                self.rename_was_focused = false;
            }
        }
        if self.terminals_focus_handle.is_focused(window)
            && !visible.is_empty()
            && self.renaming_tab.is_none()
        {
            self.focus_terminals_view_row(window, cx);
        }
    }

    fn default_sidebar_focus_item(
        entries: &[SidebarEntry],
        visible: &[SidebarFocusItem],
        selected_tab_id: Option<u32>,
    ) -> Option<SidebarFocusItem> {
        if let Some(tab_id) = selected_tab_id {
            let candidate = SidebarFocusItem::Terminal(tab_id);
            if visible.contains(&candidate) {
                return Some(candidate);
            }
            if let Some(pid) = sidebar_parent_group(entries, tab_id) {
                let group = SidebarFocusItem::ProjectGroup(pid);
                if visible.contains(&group) {
                    return Some(group);
                }
            }
        }
        visible.first().copied()
    }

    fn focus_terminals_view_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (entries, folded, selected_tab_id) = {
            let m = self.model.read(cx);
            (
                sidebar_entries(&m.tabs, &m.projects),
                m.folded_projects.clone(),
                m.selected_tab_id,
            )
        };
        let visible = visible_sidebar_items(&entries, &folded);
        if visible.is_empty() {
            self.sidebar_focused_item = None;
            self.terminals_focus_handle.focus(window, cx);
            return;
        }
        let target = self
            .sidebar_focused_item
            .filter(|item| visible.contains(item))
            .or_else(|| Self::default_sidebar_focus_item(&entries, &visible, selected_tab_id))
            .unwrap_or(visible[0]);
        self.focus_sidebar_item(target, window, cx);
    }

    fn focus_sidebar_item(
        &mut self,
        item: SidebarFocusItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_focused_item = Some(item);
        let fh = self
            .sidebar_row_focus_handles
            .entry(item)
            .or_insert_with(|| cx.focus_handle().tab_stop(false))
            .clone();
        fh.focus(window, cx);
        self.scroll_sidebar_item_into_view(item, window, cx);
        cx.notify();
    }

    fn focused_sidebar_item(&self, window: &Window) -> Option<SidebarFocusItem> {
        self.sidebar_row_focus_handles
            .iter()
            .find_map(|(&item, fh)| fh.is_focused(window).then_some(item))
    }

    fn scroll_sidebar_item_into_view(
        &mut self,
        item: SidebarFocusItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.apply_sidebar_scroll(item) {
            self.pending_sidebar_scroll = Some(item);
        }
        let weak = cx.entity().downgrade();
        window.on_next_frame(move |_, cx| {
            let _updated = weak.update(cx, |this, _| {
                if let Some(pending) = this.pending_sidebar_scroll.take() {
                    this.apply_sidebar_scroll(pending);
                }
            });
        });
    }

    fn apply_sidebar_scroll(&self, item: SidebarFocusItem) -> bool {
        let Some(item_bounds) = self.sidebar_row_bounds.borrow().get(&item).copied() else {
            return false;
        };
        let viewport = self.terminals_scroll_handle.bounds();
        if viewport.size.height <= px(0.0) {
            return false;
        }
        let viewport_top = f32::from(viewport.top());
        let viewport_bottom = f32::from(viewport.bottom());
        let item_top = f32::from(item_bounds.top());
        let item_bottom = f32::from(item_bounds.bottom());
        let max_y = f32::from(self.terminals_scroll_handle.max_offset().y.max(px(0.0)));
        let mut offset = self.terminals_scroll_handle.offset();
        let offset_y = f32::from(offset.y);
        if item_top < viewport_top {
            offset.y = px((offset_y + (viewport_top - item_top)).clamp(-max_y, 0.0));
            self.terminals_scroll_handle.set_offset(offset);
        } else if item_bottom > viewport_bottom {
            offset.y = px((offset_y - (item_bottom - viewport_bottom)).clamp(-max_y, 0.0));
            self.terminals_scroll_handle.set_offset(offset);
        }
        true
    }

    fn reorder_focused_sidebar_item(
        &mut self,
        item: SidebarFocusItem,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries = {
            let m = self.model.read(cx);
            sidebar_entries(&m.tabs, &m.projects)
        };
        let moved = match item {
            SidebarFocusItem::Terminal(tab_id) => {
                if let Some(pid) = sidebar_parent_group(&entries, tab_id) {
                    let Some(tabs) = entries.iter().find_map(|e| match e {
                        SidebarEntry::Group { project, tabs } if project.id == pid => Some(tabs),
                        _ => None,
                    }) else {
                        return;
                    };
                    let Some(from_ix) = tabs.iter().position(|t| t.id == tab_id) else {
                        return;
                    };
                    let target_ix = from_ix as isize + delta;
                    if target_ix < 0 || target_ix >= tabs.len() as isize {
                        return;
                    }
                    let target_slot = if delta < 0 { from_ix - 1 } else { from_ix + 2 };
                    self.model.update(cx, |m, cx| {
                        m.reorder_project_terminal(pid, tab_id, target_slot, cx)
                    })
                } else {
                    let Some((from_ix, top_key)) =
                        entries.iter().enumerate().find_map(|(ix, e)| match e {
                            SidebarEntry::Terminal { tab, .. } if tab.id == tab_id => {
                                Some((ix, e.top_key()))
                            }
                            _ => None,
                        })
                    else {
                        return;
                    };
                    let target_ix = from_ix as isize + delta;
                    if target_ix < 0 || target_ix >= entries.len() as isize {
                        return;
                    }
                    let target_slot = if delta < 0 { from_ix - 1 } else { from_ix + 2 };
                    self.model.update(cx, |m, cx| {
                        m.reorder_sidebar_entry(top_key, target_slot, cx)
                    })
                }
            }
            SidebarFocusItem::ProjectGroup(pid) => {
                let Some(from_ix) = entries.iter().position(
                    |e| matches!(e, SidebarEntry::Group { project, .. } if project.id == pid),
                ) else {
                    return;
                };
                let target_ix = from_ix as isize + delta;
                if target_ix < 0 || target_ix >= entries.len() as isize {
                    return;
                }
                let target_slot = if delta < 0 { from_ix - 1 } else { from_ix + 2 };
                self.model.update(cx, |m, cx| {
                    m.reorder_sidebar_entry(SidebarTopKey::Project(pid), target_slot, cx)
                })
            }
        };
        if moved {
            self.focus_sidebar_item(item, window, cx);
        }
    }

    fn on_terminals_view_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.renaming_tab.is_some() {
            return;
        }
        let mods = &ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();

        if mods.alt
            && !mods.platform
            && !mods.control
            && !mods.shift
            && matches!(key, "up" | "down")
        {
            if let Some(focused_item) = self.focused_sidebar_item(window) {
                let delta = if key == "up" { -1 } else { 1 };
                self.reorder_focused_sidebar_item(focused_item, delta, window, cx);
                cx.stop_propagation();
            }
            return;
        }

        if mods.platform || mods.control || mods.alt {
            return;
        }

        if matches!(key, "menu" | "contextmenu") && !mods.shift {
            if self.focused_sidebar_item(window).is_some() {
                window.dispatch_action(Box::new(gpui_kit::component::menu::ShowContextMenu), cx);
                cx.stop_propagation();
            }
            return;
        }

        if mods.shift {
            return;
        }

        let (entries, folded) = {
            let m = self.model.read(cx);
            (
                sidebar_entries(&m.tabs, &m.projects),
                m.folded_projects.clone(),
            )
        };
        let visible = visible_sidebar_items(&entries, &folded);

        match key {
            "up" | "down" | "home" | "end" => {
                if visible.is_empty() {
                    return;
                }
                let current_ix = self
                    .focused_sidebar_item(window)
                    .and_then(|item| visible.iter().position(|&x| x == item));
                let next_ix = match key {
                    "up" => current_ix.map(|ix| ix.saturating_sub(1)).unwrap_or(0),
                    "down" => current_ix
                        .map(|ix| (ix + 1).min(visible.len() - 1))
                        .unwrap_or(0),
                    "home" => 0,
                    "end" => visible.len() - 1,
                    _ => unreachable!(),
                };
                self.focus_sidebar_item(visible[next_ix], window, cx);
                cx.stop_propagation();
            }
            "enter" | "space" => {
                let Some(focused_item) = self.focused_sidebar_item(window) else {
                    return;
                };
                match focused_item {
                    SidebarFocusItem::Terminal(tab_id) => {
                        self.model.update(cx, |m, cx| m.select_terminal(tab_id, cx));
                        self.focus_landmark(FocusLandmark::TerminalHalf, window, cx);
                    }
                    SidebarFocusItem::ProjectGroup(pid) => {
                        self.model
                            .update(cx, |m, cx| m.toggle_project_fold(pid, cx));
                    }
                }
                cx.stop_propagation();
            }
            "right" => {
                let Some(SidebarFocusItem::ProjectGroup(pid)) = self.focused_sidebar_item(window)
                else {
                    return;
                };
                if folded.contains(&pid) {
                    self.model
                        .update(cx, |m, cx| m.toggle_project_fold(pid, cx));
                } else if let Some(first_child) = sidebar_group_first_child(&entries, pid) {
                    self.focus_sidebar_item(SidebarFocusItem::Terminal(first_child), window, cx);
                }
                cx.stop_propagation();
            }
            "left" => {
                let Some(focused_item) = self.focused_sidebar_item(window) else {
                    return;
                };
                match focused_item {
                    SidebarFocusItem::ProjectGroup(pid) => {
                        if !folded.contains(&pid) {
                            self.model
                                .update(cx, |m, cx| m.toggle_project_fold(pid, cx));
                        }
                        cx.stop_propagation();
                    }
                    SidebarFocusItem::Terminal(tab_id) => {
                        if let Some(pid) = sidebar_parent_group(&entries, tab_id) {
                            self.focus_sidebar_item(
                                SidebarFocusItem::ProjectGroup(pid),
                                window,
                                cx,
                            );
                            cx.stop_propagation();
                        }
                    }
                }
            }
            "f2" => {
                if let Some(SidebarFocusItem::Terminal(tab_id)) = self.focused_sidebar_item(window)
                {
                    self.start_rename_tab_from_sidebar(tab_id, window, cx);
                    cx.stop_propagation();
                }
            }
            "delete" | "backspace" => {
                if let Some(SidebarFocusItem::Terminal(tab_id)) = self.focused_sidebar_item(window)
                {
                    let neighbor = visible
                        .iter()
                        .position(|&item| item == SidebarFocusItem::Terminal(tab_id))
                        .and_then(|ix| {
                            visible
                                .get(ix + 1)
                                .copied()
                                .or_else(|| ix.checked_sub(1).and_then(|p| visible.get(p).copied()))
                        });
                    if let Some(next_item) = neighbor {
                        self.sidebar_focused_item = Some(next_item);
                    } else {
                        self.sidebar_focused_item = None;
                    }
                    self.preserve_sidebar_focus = true;
                    self.terminals_focus_handle.focus(window, cx);
                    self.model
                        .update(cx, |m, cx| m.request_close_terminal(tab_id, window, cx));
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }

    fn render_terminal_row(
        &self,
        tab: &TerminalTab,
        subtitle: Option<String>,
        indented: bool,
        project_id: Option<u32>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let m = self.model.read(cx);
        let is_selected = m.selected_tab_id == Some(tab.id);
        let palette = OxideTheme::read(cx).palette;
        let tab_id = tab.id;
        let is_renaming = self
            .renaming_tab
            .as_ref()
            .is_some_and(|(id, _, _)| *id == tab_id);
        let title = terminal_display_title(tab);
        let can_add_project = project_id.is_none() && tab.shell_id.is_some();
        let agent = tab.running.as_ref().and_then(|running| running.agent);
        let status = tab.status;
        // An alert tints the whole row; the selected row keeps the selection colour.
        let tint = status
            .filter(|s| s.is_alert())
            .map(|s| status_color(s, &palette));
        let is_hovered = self.hovered_terminal == Some(tab_id);
        let drag_item = if indented && let Some(pid) = project_id {
            SidebarDragItem::ProjectTerminal {
                project_id: pid,
                tab_id,
            }
        } else if let Some(pid) = project_id {
            SidebarDragItem::TopLevel(SidebarTopKey::Project(pid))
        } else {
            SidebarDragItem::TopLevel(SidebarTopKey::Terminal(tab_id))
        };
        let is_being_dragged = self
            .sidebar_drag
            .as_ref()
            .is_some_and(|d| d.item == drag_item);
        let drop_flash_gen = self
            .sidebar_drop_flash
            .filter(|f| f.item == drag_item)
            .map(|f| f.generation);
        let drag_payload = SidebarDragPayload {
            item: drag_item,
            label: title.clone().into(),
            subtitle: subtitle.clone().map(Into::into),
            agent,
            group_count: None,
        };
        let shell_for_drag = cx.entity().downgrade();

        let model_select = self.model.clone();
        let model_close = self.model.clone();
        let model_middle_close = self.model.clone();
        let model_ctx_new = self.model.clone();
        let model_ctx_add = self.model.clone();
        let model_ctx_close = self.model.clone();
        let folder_ctx = tab.folder.clone();
        let shell_weak = cx.entity().downgrade();

        let row_focus_handle = self
            .sidebar_row_focus_handles
            .get(&SidebarFocusItem::Terminal(tab_id));
        let is_row_focused =
            !is_renaming && row_focus_handle.is_some_and(|fh| fh.is_focused(window));
        let row_bounds_cache = Rc::clone(&self.sidebar_row_bounds);

        let rename_input_el = is_renaming
            .then(|| self.renaming_tab.as_ref().map(|(_, input, _)| input))
            .flatten()
            .map(|input| {
                div()
                    .id("terminal-rename-input")
                    .test_support()
                    .w_full()
                    .min_w_0()
                    .h(px(20.0))
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "escape" {
                            let return_to_sidebar = this.rename_from_sidebar;
                            this.renaming_tab = None;
                            this.rename_from_sidebar = false;
                            if return_to_sidebar {
                                this.focus_sidebar_item(
                                    SidebarFocusItem::Terminal(tab_id),
                                    window,
                                    cx,
                                );
                            } else {
                                this.focus_active_terminal(window, cx);
                            }
                            cx.notify();
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        Input::new(input)
                            .xsmall()
                            .appearance(false)
                            .bordered(false)
                            .p_0()
                            .h(px(20.0))
                            .text_size(px(14.0))
                            .line_height(px(20.0))
                            .font_medium()
                            .text_color(palette.text_bright),
                    )
                    .into_any_element()
            });

        h_flex()
            .id(("sidebar-terminal", tab_id))
            .test_support()
            .when_some(row_focus_handle, |row, fh| {
                row.track_focus(fh).tab_stop(false)
            })
            .border_1()
            .border_color(if is_row_focused {
                palette.focus_ring
            } else {
                cx.theme().transparent
            })
            .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let next = if *hovered {
                    Some(tab_id)
                } else {
                    this.hovered_terminal.filter(|id| *id != tab_id)
                };
                if this.hovered_terminal != next {
                    this.hovered_terminal = next;
                    cx.notify();
                }
            }))
            .relative()
            .w_full()
            .min_h(px(30.0))
            .px(px(8.0))
            .py(px(5.0))
            .gap(px(8.0))
            .rounded(px(6.0))
            .justify_between()
            .items_center()
            .cursor_pointer()
            .when(is_selected, |row| {
                row.bg(palette.element).text_color(palette.text_bright)
            })
            .when(!is_selected, |row| match tint {
                Some(color) => row
                    .bg(color.opacity(0.10))
                    .hover(move |s| s.bg(color.opacity(0.16))),
                None => row.hover(|s| s.bg(palette.elevated)),
            })
            .active(|s| s.bg(palette.element_active))
            .when(is_being_dragged, |row| row.opacity(0.35))
            .when(!is_renaming, |row| {
                row.on_drag(drag_payload, move |drag, _, _, cx| {
                    let _updated = shell_for_drag.update(cx, |shell, cx| {
                        shell.begin_sidebar_drag(drag, cx);
                    });
                    let payload = drag.clone();
                    cx.new(|_| SidebarDragGhost::new(payload))
                })
            })
            .on_click(
                cx.listener(move |this, ev: &gpui_kit::ClickEvent, window, cx| {
                    if ev.click_count() >= 2 {
                        this.start_rename_tab(tab_id, window, cx);
                    } else {
                        model_select.update(cx, |m, cx| m.select_terminal(tab_id, cx));
                    }
                }),
            )
            .when(!is_renaming, |row| {
                row.on_mouse_down(MouseButton::Middle, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_mouse_up(MouseButton::Middle, move |_, window, cx| {
                    cx.stop_propagation();
                    model_middle_close.update(cx, |m, cx| {
                        m.request_close_terminal(tab_id, window, cx);
                    });
                })
            })
            .context_menu(move |menu, _, _| {
                let weak_rename = shell_weak.clone();
                let m_new = model_ctx_new.clone();
                let m_add = model_ctx_add.clone();
                let m_close = model_ctx_close.clone();
                let f_copy = folder_ctx.clone();
                menu.item(context_menu_item(
                    ("ctx-term-rename", tab_id),
                    "Rename",
                    None,
                    true,
                    move |_, window, cx| {
                        let _updated = weak_rename.update(cx, |shell, cx| {
                            shell.start_rename_tab(tab_id, window, cx);
                        });
                    },
                ))
                .when(!indented, |m| {
                    m.item(context_menu_item(
                        ("ctx-term-new", tab_id),
                        "New terminal here",
                        Some(IconName::Plus),
                        true,
                        move |_, _, cx| {
                            m_new.update(cx, |model, cx| {
                                model.open_terminal(project_id, cx);
                            });
                        },
                    ))
                    .when(can_add_project, |m2| {
                        let m_add = m_add.clone();
                        m2.item(context_menu_item(
                            ("ctx-term-add-proj", tab_id),
                            "Add as Project",
                            Some(IconName::Folder),
                            true,
                            move |_, _, cx| {
                                m_add.update(cx, |model, cx| {
                                    model.add_terminal_as_project(tab_id, cx);
                                });
                            },
                        ))
                    })
                })
                .when_some(f_copy, |m, folder| {
                    m.separator().item(context_menu_item(
                        ("ctx-term-copy-folder", tab_id),
                        "Copy folder path",
                        Some(IconName::Copy),
                        true,
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(folder.clone()));
                        },
                    ))
                })
                .when_some(project_id, |m, pid| {
                    m.item(context_menu_item(
                        ("ctx-term-reveal", tab_id),
                        crate::shared::menu::reveal_label(),
                        Some(IconName::ExternalLink),
                        true,
                        move |_, _, cx| {
                            let core = Arc::clone(&crate::bridge::CoreGlobal::read(cx).core);
                            cx.background_executor()
                                .spawn(async move {
                                    oxide_core::diag::best_effort(
                                        "reveal folder",
                                        core.reveal_in_finder(pid),
                                    );
                                })
                                .detach();
                        },
                    ))
                })
                .separator()
                .item(context_menu_item(
                    ("ctx-term-close", tab_id),
                    "Close terminal",
                    Some(IconName::Close),
                    true,
                    move |_, window, cx| {
                        m_close.update(cx, |model, cx| {
                            model.request_close_terminal(tab_id, window, cx)
                        });
                    },
                ))
            })
            .occlude(true)
            .when(is_selected && !indented && project_id.is_some(), |row| {
                row.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(6.0))
                        .bottom(px(6.0))
                        .w(px(3.0))
                        .rounded_r(px(2.0))
                        .bg(palette.accent),
                )
            })
            .child(if let Some(agent) = agent {
                img(agent.asset_path)
                    .size(px(16.0))
                    .flex_shrink_0()
                    .into_any_element()
            } else {
                Icon::new(IconName::SquareTerminal)
                    .size(px(16.0))
                    .flex_shrink_0()
                    .text_color(if is_selected {
                        palette.text_bright
                    } else {
                        palette.text_muted
                    })
                    .into_any_element()
            })
            .child(if !indented {
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .when_some(subtitle, |col, sub| {
                        let sub_color = if is_selected && project_id.is_some() {
                            palette.text_accent
                        } else if project_id.is_some() {
                            palette.text_muted
                        } else {
                            palette.text_disabled
                        };
                        col.child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(16.0))
                                .when(project_id.is_some(), |d| d.font_semibold())
                                .when(project_id.is_none(), |d| d.font_medium())
                                .truncate()
                                .text_color(sub_color)
                                .child(sub),
                        )
                    })
                    .child(rename_input_el.unwrap_or_else(|| {
                        div()
                            .id(("sidebar-terminal-title", tab_id))
                            .test_support()
                            .text_size(px(14.0))
                            .line_height(px(20.0))
                            .font_medium()
                            .truncate()
                            .text_color(if is_selected {
                                palette.text_bright
                            } else {
                                palette.text_muted
                            })
                            .child(title)
                            .into_any_element()
                    }))
                    .into_any_element()
            } else if let Some(input_el) = rename_input_el {
                div().flex_1().min_w_0().child(input_el).into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(14.0))
                    .line_height(px(20.0))
                    .font_medium()
                    .truncate()
                    .text_color(if is_selected {
                        palette.text_bright
                    } else {
                        palette.text_muted
                    })
                    .child(title)
                    .into_any_element()
            })
            .child(
                // The close button takes room only under the pointer, so the status mark sits at
                // the row's edge. A hover style can't do this: it repaints but doesn't lay out.
                h_flex()
                    .gap_1()
                    .items_center()
                    .when_some(status, |el, status| {
                        el.child(status_mark(status, tab_id, &palette))
                    })
                    .when(is_hovered, |el| {
                        el.child(
                            Button::new(("sidebar-close-terminal", tab_id))
                                .custom(
                                    ButtonCustomVariant::new(cx)
                                        .color(transparent_black())
                                        .foreground(palette.text_muted)
                                        .hover(palette.element_active)
                                        .hover_foreground(palette.text_bright)
                                        .active(palette.element_active),
                                )
                                .xsmall()
                                .icon(IconName::Close)
                                .tooltip("Close terminal")
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    model_close.update(cx, |m, cx| {
                                        m.request_close_terminal(tab_id, window, cx)
                                    });
                                }),
                        )
                    }),
            )
            .when_some(drop_flash_gen, |row, gen_id| {
                row.child(render_drop_flash(gen_id, &palette))
            })
            .child(
                canvas(
                    move |bounds, _, _| {
                        row_bounds_cache
                            .borrow_mut()
                            .insert(SidebarFocusItem::Terminal(tab_id), bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
    }

    fn render_sidebar(
        &self,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (files_fraction, folded_projects, entries, active_project_id) = {
            let m = self.model.read(cx);
            (
                m.files_fraction(),
                m.folded_projects.clone(),
                sidebar_entries(&m.tabs, &m.projects),
                m.selected_project().map(|p| p.id),
            )
        };
        let palette = OxideTheme::read(cx).palette;
        let shortcuts = cx.global::<ShortcutsGlobal>();
        let new_tip =
            shortcuts.title_with_shortcut("New terminal", ShortcutActionId::NewTerminalPicker);
        let model_for_reset = self.model.clone();
        let model_for_files_reset = self.model.clone();
        let model_for_files_drag = self.model.clone();
        let drag_snapshot = self.sidebar_drag.clone();
        let drop_flash = self.sidebar_drop_flash;
        let is_any_drag = drag_snapshot.is_some();
        let is_top_dragging = matches!(
            drag_snapshot.as_ref().map(|d| d.item),
            Some(SidebarDragItem::TopLevel(_))
        );
        let top_target_slot = if is_top_dragging {
            drag_snapshot.as_ref().and_then(|d| d.target_slot)
        } else {
            None
        };
        let top_indicator_y = if is_top_dragging {
            drag_snapshot.as_ref().and_then(|d| d.last_indicator_y)
        } else {
            None
        };

        let entry_count = entries.len();
        let sidebar_items: Vec<gpui_kit::AnyElement> = {
            entries
                .into_iter()
                .enumerate()
                .map(|(entry_ix, entry)| {
                    let top_key = entry.top_key();
                    let entry_el = match entry {
                        SidebarEntry::Terminal { tab, project } => {
                            let subtitle = project
                                .as_ref()
                                .map(|p| p.name.clone())
                                .or_else(|| tab.folder.as_deref().map(readable_path))
                                // A Terminal outside any Project starts in the home folder.
                                .or_else(|| Some("~".to_string()));
                            self.render_terminal_row(
                                &tab,
                                subtitle,
                                false,
                                project.map(|p| p.id),
                                window,
                                cx,
                            )
                            .into_any_element()
                        }
                        SidebarEntry::Group { project, tabs } => {
                            let pid = project.id;
                            let folded = folded_projects.contains(&pid);
                            let is_active_project = active_project_id == Some(pid);
                            let count = tabs.len();
                            let group_drag_item =
                                SidebarDragItem::TopLevel(SidebarTopKey::Project(pid));
                            let is_group_self_dragged = drag_snapshot
                                .as_ref()
                                .is_some_and(|d| d.item == group_drag_item);
                            let group_drop_flash_gen = drop_flash
                                .filter(|f| f.item == group_drag_item)
                                .map(|f| f.generation);
                            let is_group_child_dragging = matches!(
                                drag_snapshot.as_ref().map(|d| d.item),
                                Some(SidebarDragItem::ProjectTerminal { project_id, .. })
                                    if project_id == pid
                            );
                            let group_target_slot = if is_group_child_dragging {
                                drag_snapshot.as_ref().and_then(|d| d.target_slot)
                            } else {
                                None
                            };
                            let group_indicator_y = if is_group_child_dragging {
                                drag_snapshot.as_ref().and_then(|d| d.last_indicator_y)
                            } else {
                                None
                            };
                            let group_payload = SidebarDragPayload {
                                item: group_drag_item,
                                label: project.name.clone().into(),
                                subtitle: None,
                                agent: None,
                                group_count: Some(count),
                            };
                            let shell_for_group_drag = cx.entity().downgrade();
                            let layout_cache_group = Rc::clone(&self.sidebar_layout_cache);

                            // Folded, the group speaks for the rows it hides.
                            let group_status = folded
                                .then(|| {
                                    TerminalStatus::most_urgent(
                                        tabs.iter().filter_map(|t| t.status),
                                    )
                                })
                                .flatten();
                            let group_name: gpui_kit::SharedString =
                                format!("sidebar-group-{pid}").into();
                            let model_fold = self.model.clone();
                            let model_new = self.model.clone();
                            let model_ctx_new = self.model.clone();
                            let model_ctx_close_all = self.model.clone();
                            let proj_path = project.path.clone();
                            let proj_missing = project.missing;
                            let child_count = tabs.len();
                            let child_rows: Vec<gpui_kit::AnyElement> = if folded {
                                Vec::new()
                            } else {
                                tabs.iter()
                                    .enumerate()
                                    .map(|(child_ix, tab)| {
                                        let row = self
                                            .render_terminal_row(
                                                tab,
                                                None,
                                                true,
                                                Some(pid),
                                                window,
                                                cx,
                                            )
                                            .into_any_element();
                                        wrap_parting_slot(
                                            "sidebar-tab-mt",
                                            "sidebar-tab-mb",
                                            u64::from(tab.id),
                                            child_ix,
                                            child_count,
                                            group_target_slot,
                                            is_group_child_dragging,
                                            row,
                                        )
                                    })
                                    .collect()
                            };

                            let group_focus_handle = self
                                .sidebar_row_focus_handles
                                .get(&SidebarFocusItem::ProjectGroup(pid));
                            let is_group_focused =
                                group_focus_handle.is_some_and(|fh| fh.is_focused(window));
                            let group_new_fh = self.group_new_focus_handles.get(&pid);
                            let is_group_new_focused =
                                group_new_fh.is_some_and(|fh| fh.is_focused(window));
                            let group_bounds_cache = Rc::clone(&self.sidebar_row_bounds);

                            v_flex()
                                .w_full()
                                .gap_0p5()
                                .when(is_group_self_dragged, |col| col.opacity(0.35))
                                .child(
                                    h_flex()
                                        .id(("sidebar-group", pid))
                                        .test_support()
                                        .when_some(group_focus_handle, |el, fh| {
                                            el.track_focus(fh).tab_stop(false)
                                        })
                                        .border_1()
                                        .border_color(if is_group_focused {
                                            palette.focus_ring
                                        } else {
                                            cx.theme().transparent
                                        })
                                        .group(group_name.clone())
                                        .relative()
                                        .w_full()
                                        .px(px(8.0))
                                        .py(px(6.0))
                                        .gap(px(8.0))
                                        .items_center()
                                        .justify_between()
                                        .rounded(px(6.0))
                                        .cursor_pointer()
                                        .when(is_active_project, |el| {
                                            el.bg(palette.tint(palette.accent, 0.14))
                                                .hover(|s| s.bg(palette.tint(palette.accent, 0.20)))
                                        })
                                        .when(!is_active_project, |el| {
                                            el.hover(|s| s.bg(palette.elevated))
                                        })
                                        .active(|s| s.bg(palette.element_active))
                                        .on_drag(group_payload, move |drag, _, _, cx| {
                                            let _updated =
                                                shell_for_group_drag.update(cx, |shell, cx| {
                                                    shell.begin_sidebar_drag(drag, cx);
                                                });
                                            let payload = drag.clone();
                                            cx.new(|_| SidebarDragGhost::new(payload))
                                        })
                                        .on_click(move |_, _, cx| {
                                            model_fold.update(cx, |m, cx| {
                                                m.toggle_project_fold(pid, cx);
                                            });
                                        })
                                    .context_menu(move |menu, _, _| {
                                        let m_new = model_ctx_new.clone();
                                        let m_close = model_ctx_close_all.clone();
                                        let p_copy = proj_path.clone();
                                        menu.item(context_menu_item(
                                            ("ctx-proj-new", pid),
                                            "New terminal here",
                                            Some(IconName::Plus),
                                            true,
                                            move |_, _, cx| {
                                                m_new.update(cx, |m, cx| {
                                                    m.open_terminal_for_project(pid, cx);
                                                });
                                            },
                                        ))
                                        .separator()
                                        .item(context_menu_item(
                                            ("ctx-proj-reveal", pid),
                                            crate::shared::menu::reveal_label(),
                                            Some(IconName::ExternalLink),
                                            true,
                                            move |_, _, cx| {
                                                let core = Arc::clone(
                                                    &crate::bridge::CoreGlobal::read(cx).core,
                                                );
                                                cx.background_executor()
                                                    .spawn(async move {
                                                        oxide_core::diag::best_effort(
                                                            "reveal folder",
                                                            core.reveal_in_finder(pid),
                                                        );
                                                    })
                                                    .detach();
                                            },
                                        ))
                                        .item(context_menu_item(
                                            ("ctx-proj-copy", pid),
                                            "Copy path",
                                            Some(IconName::Copy),
                                            true,
                                            move |_, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    p_copy.clone(),
                                                ));
                                            },
                                        ))
                                        .separator()
                                        .item(
                                            context_menu_item(
                                                ("ctx-proj-close-all", pid),
                                                "Close all terminals",
                                                Some(IconName::Close),
                                                true,
                                                move |_, window, cx| {
                                                    m_close.update(cx, |m, cx| {
                                                        m.request_close_project_terminals(
                                                            pid, window, cx,
                                                        );
                                                    });
                                                },
                                            ),
                                        )
                                    })
                                    .occlude(true)
                                    .when(is_active_project, |el| {
                                        el.child(
                                            div()
                                                .absolute()
                                                .left_0()
                                                .top(px(6.0))
                                                .bottom(px(6.0))
                                                .w(px(3.0))
                                                .rounded_r(px(2.0))
                                                .bg(palette.accent),
                                        )
                                    })
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(8.0))
                                            .items_center()
                                            .child(
                                                Icon::new(LucideIcon::FolderGit2)
                                                    .size(px(16.0))
                                                    .flex_shrink_0()
                                                    .text_color(if is_active_project {
                                                        palette.text_accent
                                                    } else if folded {
                                                        palette.text_disabled
                                                    } else {
                                                        palette.text_bright
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(14.0))
                                                    .line_height(px(20.0))
                                                    .font_semibold()
                                                    .text_color(palette.text_muted)
                                                    .when(proj_missing, |d| {
                                                        d.line_through()
                                                            .text_color(palette.text_disabled)
                                                    })
                                                    .when(!proj_missing && is_active_project, |d| {
                                                        d.text_color(palette.text_bright)
                                                    })
                                                    .child(project.name),
                                            )
                                            .when(proj_missing, |row| {
                                                row.child(
                                                    Tag::secondary().xsmall().child("MISSING"),
                                                )
                                            }),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .items_center()
                                            .when_some(group_status, |row, status| {
                                                row.child(status_mark(status, pid, &palette))
                                            })
                                            .when(folded, |row| {
                                                row.child(
                                                    div()
                                                        .text_size(px(11.0))
                                                        .text_color(palette.text_disabled)
                                                        .group_hover(group_name.clone(), |s| {
                                                            s.opacity(0.0)
                                                        })
                                                        .child(format!("{count}")),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .opacity(if is_group_new_focused { 1.0 } else { 0.0 })
                                                    .group_hover(group_name, |s| s.opacity(1.0))
                                                    .child(
                                                        Button::new(("group-new", pid))
                                                            .when_some(group_new_fh, |b, fh| {
                                                                b.track_focus(fh)
                                                            })
                                                            .ghost()
                                                            .xsmall()
                                                            .icon(IconName::Plus)
                                                            .tooltip("New terminal")
                                                            .on_click(move |_, _, cx| {
                                                                cx.stop_propagation();
                                                                model_new.update(cx, |m, cx| {
                                                                    m.open_terminal_for_project(
                                                                        pid, cx,
                                                                    );
                                                                });
                                                            }),
                                                    ),
                                            ),
                                    )
                                    .when_some(group_drop_flash_gen, |header, gen_id| {
                                        header.child(render_drop_flash(gen_id, &palette))
                                    })
                                    .child(
                                        canvas(
                                            move |bounds, _, _| {
                                                group_bounds_cache.borrow_mut().insert(
                                                    SidebarFocusItem::ProjectGroup(pid),
                                                    bounds,
                                                );
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0(),
                                    ),
                            )
                            .when(!child_rows.is_empty(), |col| {
                                col.child(
                                    div()
                                        .relative()
                                        .ml(px(14.0))
                                        .my(px(2.0))
                                        .pl(px(8.0))
                                        .border_l_1()
                                        .border_color(if is_group_child_dragging {
                                            palette.accent.opacity(0.65)
                                        } else {
                                            palette.element_border
                                        })
                                        .on_drag_move::<SidebarDragPayload>(cx.listener(
                                            move |this, ev: &gpui_kit::DragMoveEvent<SidebarDragPayload>, _, cx| {
                                                this.update_sidebar_drag_group(
                                                    pid,
                                                    ev.bounds,
                                                    ev.event.position,
                                                    cx,
                                                );
                                            },
                                        ))
                                        .child(
                                            v_flex()
                                                .w_full()
                                                .gap_0p5()
                                                .on_children_prepainted(move |bounds, _, _| {
                                                    if !is_any_drag {
                                                        layout_cache_group
                                                            .borrow_mut()
                                                            .group_spans
                                                            .insert(pid, spans_from_bounds(&bounds));
                                                    }
                                                })
                                                .children(child_rows),
                                        )
                                        .when(is_group_child_dragging, |wrap| {
                                            wrap.when_some(group_indicator_y, |w, y| {
                                                w.child(render_drop_indicator(
                                                    u64::from(pid) + 1,
                                                    y,
                                                    group_target_slot.is_some(),
                                                    &palette,
                                                ))
                                            })
                                        }),
                                )
                            })
                            .into_any_element()
                        }
                    };
                    wrap_parting_slot(
                        "sidebar-top-mt",
                        "sidebar-top-mb",
                        top_key.element_key(),
                        entry_ix,
                        entry_count,
                        top_target_slot,
                        is_top_dragging,
                        entry_el,
                    )
                })
                .collect()
        };
        let layout_cache_top = Rc::clone(&self.sidebar_layout_cache);

        v_flex()
            .id("workspace-sidebar")
            .test_support()
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .on_drag_move::<DragSidebarFiles>(move |ev, _, cx| {
                let top: f32 = ev.bounds.top().into();
                let height: f32 = ev.bounds.size.height.into();
                if height <= 0.0 {
                    return;
                }
                let y: f32 = ev.event.position.y.into();
                let fraction = (top + height - y) / height;
                model_for_files_drag.update(cx, |m, cx| m.set_files_fraction(Some(fraction), cx));
            })
            .child(
                v_flex()
                    .id("sidebar-terminals")
                    .test_support()
                    .track_focus(&self.terminals_focus_handle)
                    .on_key_down(cx.listener(Self::on_terminals_view_key_down))
                    .w_full()
                    .flex_1()
                    .min_h(px(SIDEBAR_PANE_MIN_HEIGHT))
                    .child(
                        div()
                            .id("sidebar-new-terminal")
                            .test_support()
                            .w_full()
                            .p_3()
                            .child(
                                Button::new("sidebar-new-terminal-btn")
                                    .outline()
                                    .w_full()
                                    .h(px(32.0))
                                    .text_size(px(14.0))
                                    .font_medium()
                                    .icon(IconName::Plus)
                                    .label("New terminal")
                                    .tooltip(new_tip)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_new_terminal_picker(window, cx);
                                    })),
                            ),
                    )
                    .child(if sidebar_items.is_empty() {
                        v_flex()
                            .flex_1()
                            .min_h_0()
                            .px_5()
                            .py_6()
                            .gap_2()
                            .items_start()
                            .child(
                                Icon::new(IconName::SquareTerminal)
                                    .size_5()
                                    .text_color(palette.text_disabled),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(cx.theme().foreground)
                                    .child("No terminals"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("Open one with New terminal."),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(
                                v_flex()
                                    .id("sidebar-terminals-list")
                                    .test_support()
                                    .size_full()
                                    .px_2()
                                    .pb_2()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.terminals_scroll_handle)
                                    .on_drag_move::<SidebarDragPayload>(cx.listener(
                                        |this,
                                         ev: &gpui_kit::DragMoveEvent<SidebarDragPayload>,
                                         _,
                                         cx| {
                                            this.update_sidebar_drag_viewport(
                                                ev.bounds,
                                                ev.event.position,
                                                cx,
                                            );
                                        },
                                    ))
                                    .on_drop::<SidebarDragPayload>(cx.listener(
                                        |this, drag, _, cx| {
                                            this.commit_sidebar_drag(drag, cx);
                                        },
                                    ))
                                    .child(
                                        div()
                                            .relative()
                                            .w_full()
                                            .on_drag_move::<SidebarDragPayload>(cx.listener(
                                                |this,
                                                 ev: &gpui_kit::DragMoveEvent<SidebarDragPayload>,
                                                 _,
                                                 cx| {
                                                    this.update_sidebar_drag_top_level(
                                                        ev.bounds,
                                                        ev.event.position,
                                                        cx,
                                                    );
                                                },
                                            ))
                                            .child(
                                                v_flex()
                                                    .w_full()
                                                    .gap_0p5()
                                                    .on_children_prepainted(move |bounds, _, _| {
                                                        if !is_any_drag {
                                                            layout_cache_top
                                                                .borrow_mut()
                                                                .top_spans =
                                                                spans_from_bounds(&bounds);
                                                        }
                                                    })
                                                    .children(sidebar_items),
                                            )
                                            .when(is_top_dragging, |wrap| {
                                                wrap.when_some(top_indicator_y, |w, y| {
                                                    w.child(render_drop_indicator(
                                                        0,
                                                        y,
                                                        top_target_slot.is_some(),
                                                        &palette,
                                                    ))
                                                })
                                            }),
                                    ),
                            )
                            .child(gpui_kit::component::scroll::Scrollbar::vertical(
                                &self.terminals_scroll_handle,
                            ))
                            .into_any_element()
                    }),
            )
            .child(
                div()
                    .id("sidebar-files")
                    .test_support()
                    .relative()
                    .w_full()
                    .flex_shrink_0()
                    .h(relative(files_fraction))
                    .min_h(px(SIDEBAR_PANE_MIN_HEIGHT))
                    .border_t_1()
                    .border_color(palette.border)
                    .child(
                        self.files_view
                            .clone()
                            .cached(StyleRefinement::default().size_full()),
                    )
                    .child(
                        resize_handle("sidebar-files-resize-handle", Axis::Vertical)
                            .inside(HandleEdge::Leading)
                            .on_drag(DragSidebarFiles, |drag, _, _, cx| cx.new(|_| drag.clone()))
                            .on_double_click(move |_, _, cx| {
                                model_for_files_reset
                                    .update(cx, |m, cx| m.set_files_fraction(None, cx));
                            }),
                    ),
            )
            .child(
                resize_handle("sidebar-resize-handle", Axis::Horizontal)
                    .inside(HandleEdge::Trailing)
                    .on_drag(DragSidebar, |drag, _, _, cx| cx.new(|_| drag.clone()))
                    .on_double_click(move |_, _, cx| {
                        model_for_reset.update(cx, |m, cx| m.set_sidebar_width(None, cx));
                    }),
            )
    }

    /// Tells the model which Terminal is on screen, after this frame, so it can drop its alert.
    fn report_drawn_terminal(&self, tab_id: Option<u32>, cx: &mut Context<Self>) {
        if self.model.read(cx).drawn_terminal() != tab_id {
            let model = self.model.clone();
            cx.defer(move |cx| model.update(cx, |m, cx| m.set_drawn_terminal(tab_id, cx)));
        }
    }

    fn render_empty_terminal_centre(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        const EMPTY_STATE_PROJECT_LIMIT: usize = 8;
        let (has_recent, projects) =
            empty_state_projects(&self.model.read(cx).projects, EMPTY_STATE_PROJECT_LIMIT);
        let palette = OxideTheme::read(cx).palette;

        if projects.is_empty() {
            return v_flex()
                .id("empty-terminal-centre")
                .test_support()
                .track_focus(&self.empty_terminal_focus_handle)
                .size_full()
                .items_center()
                .justify_center()
                .p_6()
                .gap_3()
                .child(
                    Icon::new(IconName::SquareTerminal)
                        .size(px(28.0))
                        .text_color(palette.text_disabled),
                )
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(palette.text_bright)
                        .child("No Terminal selected"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("Open a new terminal to get started."),
                )
                .child(
                    Button::new("empty-state-new-terminal")
                        .outline()
                        .small()
                        .icon(IconName::Plus)
                        .label("New terminal")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_new_terminal_picker(window, cx);
                        })),
                )
                .into_any_element();
        }

        let heading = if has_recent {
            "Recent projects"
        } else {
            "Projects"
        };
        let model = self.model.clone();

        v_flex()
            .id("empty-terminal-centre")
            .test_support()
            .track_focus(&self.empty_terminal_focus_handle)
            .size_full()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(440.0))
                    .gap_3()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_muted)
                                    .child(heading),
                            )
                            .child(
                                Button::new("empty-state-new-terminal")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .label("New terminal")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_new_terminal_picker(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("empty-state-projects")
                            .test_support()
                            .w_full()
                            .gap_1()
                            .children(projects.into_iter().map(|project| {
                                let pid = project.id;
                                let model_click = model.clone();
                                h_flex()
                                    .id(("empty-state-project", pid))
                                    .test_support()
                                    .w_full()
                                    .px_3()
                                    .py_2()
                                    .gap_3()
                                    .items_center()
                                    .justify_between()
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_color(palette.element_border)
                                    .bg(palette.elevated.opacity(0.45))
                                    .hover(|s| {
                                        s.bg(palette.element_hover)
                                            .border_color(palette.element_border)
                                    })
                                    .active(|s| s.bg(palette.element_active))
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        model_click.update(cx, |m, cx| {
                                            m.open_terminal_for_project(pid, cx);
                                        });
                                    })
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .min_w_0()
                                            .child(
                                                Icon::new(LucideIcon::FolderGit2)
                                                    .size(px(16.0))
                                                    .flex_shrink_0()
                                                    .text_color(palette.text_muted),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_medium()
                                                    .text_color(palette.text_bright)
                                                    .truncate()
                                                    .child(project.name),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.text_muted)
                                            .truncate()
                                            .child(readable_path(&project.path)),
                                    )
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_centre(
        &self,
        centre_width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let m = self.model.read(cx);

        if m.show_settings {
            self.report_drawn_terminal(None, cx);
            return v_flex()
                .id("workspace-settings-centre")
                .test_support()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(cx.theme().background)
                .child(
                    self.settings_view
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                );
        }

        let active_tab_id = m.selected_tab_id;
        let active_target = m.active_code_target();
        let terminal_view = active_tab_id.and_then(|id| self.terminal_views.get(&id).cloned());
        let code_view = active_target
            .as_ref()
            .and_then(|t| self.code_views.get(t).cloned());

        let terminals_open = terminal_view.is_some();
        let code_open = code_view
            .as_ref()
            .is_some_and(|cv| cv.read(cx).has_open_tabs());
        let raw_mode = split_mode(terminals_open, code_open);
        let layout_for_project = active_target
            .as_ref()
            .map(|t| m.layout_for_target(t))
            .unwrap_or_default();
        let last_half = active_target
            .as_ref()
            .map(|t| m.last_half_for_target(t))
            .unwrap_or(Half::Terminal);
        let forced = shown_half(centre_width, layout_for_project.maximized, last_half);
        let effective_mode = visible_mode(raw_mode, forced);
        let split_bounds = centre_split(centre_width, layout_for_project.divider);

        let terminal_focused = terminal_view
            .as_ref()
            .is_some_and(|tv| tv.read(cx).has_input_focus(window, cx));
        let code_focused = code_view
            .as_ref()
            .is_some_and(|cv| cv.read(cx).has_focus(window, cx));

        let show_terminal = matches!(effective_mode, SplitMode::Terminal | SplitMode::Split);
        let show_code = matches!(effective_mode, SplitMode::Code | SplitMode::Split);
        self.report_drawn_terminal(
            active_tab_id.filter(|_| show_terminal && terminals_open),
            cx,
        );

        v_flex()
            .id("workspace-centre")
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(cx.theme().background)
            .when(
                raw_mode == SplitMode::Split
                    && forced.is_some()
                    && layout_for_project.maximized.is_none(),
                |col| {
                    let palette = OxideTheme::read(cx).palette;
                    let m_term = self.model.clone();
                    let m_code = self.model.clone();
                    col.child(
                        h_flex()
                            .id("narrow-half-switcher")
                            .test_support()
                            .w_full()
                            .h(px(36.0))
                            .px_2()
                            .gap_1()
                            .items_stretch()
                            .bg(cx.theme().tab_bar)
                            .border_b_1()
                            .border_color(cx.theme().border)
                            .child(render_narrow_half_tab(
                                "narrow-half-terminal",
                                LucideIcon::SquareTerminal,
                                "Terminal",
                                effective_mode == SplitMode::Terminal,
                                &palette,
                                cx,
                                move |cx| {
                                    m_term.update(cx, |m, cx| m.set_last_half(Half::Terminal, cx))
                                },
                            ))
                            .child(render_narrow_half_tab(
                                "narrow-half-code",
                                LucideIcon::Code,
                                "Code",
                                effective_mode == SplitMode::Code,
                                &palette,
                                cx,
                                move |cx| {
                                    m_code.update(cx, |m, cx| m.set_last_half(Half::Code, cx))
                                },
                            )),
                    )
                },
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .w_full()
                    .when(show_terminal, |row| {
                        let term_el = if let Some(tv) = terminal_view {
                            tv.cached(StyleRefinement::default().size_full())
                                .into_any_element()
                        } else {
                            self.render_empty_terminal_centre(cx)
                        };
                        if show_code {
                            row.child(
                                div()
                                    .id("workspace-terminal-half")
                                    .test_support()
                                    .w(px(split_bounds.value))
                                    .min_w(px(split_bounds.min))
                                    .h_full()
                                    .min_h_0()
                                    .when(code_focused && !terminal_focused, |el| el.opacity(0.72))
                                    .child(term_el),
                            )
                        } else {
                            row.child(
                                div()
                                    .id("workspace-terminal-half")
                                    .test_support()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .min_h_0()
                                    .child(term_el),
                            )
                        }
                    })
                    .when(show_code, |row| {
                        if let Some(cv) = code_view {
                            let m_reset_split = self.model.clone();
                            row.child(
                                div()
                                    .id("workspace-code-half")
                                    .test_support()
                                    .relative()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .min_h_0()
                                    .when(
                                        show_terminal && terminal_focused && !code_focused,
                                        |el| el.opacity(0.72),
                                    )
                                    .child(cv.cached(StyleRefinement::default().size_full()))
                                    .when(show_terminal, |pane| {
                                        pane.child(
                                            resize_handle("centre-split-handle", Axis::Horizontal)
                                                .inside(HandleEdge::Leading)
                                                .on_drag(DragCentreSplit, |drag, _, _, cx| {
                                                    cx.new(|_| drag.clone())
                                                })
                                                .when_some(active_target.clone(), |h, target| {
                                                    h.on_double_click(move |_, _, cx| {
                                                        m_reset_split.update(cx, |m, cx| {
                                                            m.set_target_split_divider(
                                                                &target, None, cx,
                                                            )
                                                        });
                                                    })
                                                }),
                                        )
                                    }),
                            )
                        } else {
                            row
                        }
                    }),
            )
    }

    fn render_right_dock(
        &self,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let m = self.model.read(cx);
        let active_tool = m.active_tool;
        let palette = OxideTheme::read(cx).palette;
        let model_issues = self.model.clone();
        let model_issues_key = self.model.clone();
        let model_prs = self.model.clone();
        let model_prs_key = self.model.clone();
        let model_reset_tools = self.model.clone();
        let issues_view_reset = self.issues_view.clone();
        let issues_view_key_reset = self.issues_view.clone();
        let issues_view_focus = self.issues_view.clone();
        let prs_view_reset = self.prs_view.clone();
        let prs_view_key_reset = self.prs_view.clone();
        let prs_view_focus = self.prs_view.clone();
        let issues_tab_focused = self.issues_tab_focus_handle.is_focused(window);
        let prs_tab_focused = self.prs_tab_focus_handle.is_focused(window);
        let issues_tab_fh_for_prs = self.issues_tab_focus_handle.clone();
        let prs_tab_fh_for_issues = self.prs_tab_focus_handle.clone();

        v_flex()
            .id("workspace-tools-dock")
            .test_support()
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .w_full()
                    .h(px(36.0))
                    .px_3()
                    .gap_4()
                    .items_stretch()
                    .bg(cx.theme().tab_bar)
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .border_b_2()
                            .border_color(if active_tool == RightTool::Issues {
                                palette.text_accent
                            } else {
                                cx.theme().transparent
                            })
                            .child(
                                h_flex()
                                    .id("dock-tab-issues")
                                    .test_support()
                                    .track_focus(&self.issues_tab_focus_handle)
                                    .tab_index(0)
                                    .tab_stop(true)
                                    .px_1p5()
                                    .py(px(4.0))
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(if issues_tab_focused {
                                        palette.focus_ring
                                    } else {
                                        cx.theme().transparent
                                    })
                                    .gap_1p5()
                                    .items_center()
                                    .cursor_pointer()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(if active_tool == RightTool::Issues {
                                        palette.text_bright
                                    } else {
                                        cx.theme().muted_foreground
                                    })
                                    .hover(|s| s.text_color(cx.theme().foreground))
                                    .active(|s| s.opacity(0.7))
                                    .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                                        match ev.keystroke.key.as_str() {
                                            "right" | "left" => {
                                                prs_tab_fh_for_issues.focus(window, cx);
                                                cx.stop_propagation();
                                            }
                                            "enter" | "space" => {
                                                if active_tool == RightTool::Issues {
                                                    issues_view_key_reset
                                                        .update(cx, |v, cx| v.reset_to_list(cx));
                                                } else {
                                                    model_issues_key.update(cx, |m, cx| {
                                                        m.select_tool(RightTool::Issues, cx)
                                                    });
                                                }
                                                issues_view_focus
                                                    .update(cx, |v, cx| v.focus(window, cx));
                                                cx.stop_propagation();
                                            }
                                            _ => {}
                                        }
                                    })
                                    .on_click(move |_, _, cx| {
                                        if active_tool == RightTool::Issues {
                                            issues_view_reset
                                                .update(cx, |v, cx| v.reset_to_list(cx));
                                        } else {
                                            model_issues.update(cx, |m, cx| {
                                                m.select_tool(RightTool::Issues, cx)
                                            });
                                        }
                                    })
                                    .child(Icon::new(LucideIcon::CircleDot).size(px(16.0)))
                                    .child(RightTool::Issues.label()),
                            ),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .border_b_2()
                            .border_color(if active_tool == RightTool::PullRequests {
                                palette.text_accent
                            } else {
                                cx.theme().transparent
                            })
                            .child(
                                h_flex()
                                    .id("dock-tab-prs")
                                    .test_support()
                                    .track_focus(&self.prs_tab_focus_handle)
                                    .tab_index(0)
                                    .tab_stop(true)
                                    .px_1p5()
                                    .py(px(4.0))
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(if prs_tab_focused {
                                        palette.focus_ring
                                    } else {
                                        cx.theme().transparent
                                    })
                                    .gap_1p5()
                                    .items_center()
                                    .cursor_pointer()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(if active_tool == RightTool::PullRequests {
                                        palette.text_bright
                                    } else {
                                        cx.theme().muted_foreground
                                    })
                                    .hover(|s| s.text_color(cx.theme().foreground))
                                    .active(|s| s.opacity(0.7))
                                    .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                                        match ev.keystroke.key.as_str() {
                                            "left" | "right" => {
                                                issues_tab_fh_for_prs.focus(window, cx);
                                                cx.stop_propagation();
                                            }
                                            "enter" | "space" => {
                                                if active_tool == RightTool::PullRequests {
                                                    prs_view_key_reset
                                                        .update(cx, |v, cx| v.reset_to_list(cx));
                                                } else {
                                                    model_prs_key.update(cx, |m, cx| {
                                                        m.select_tool(RightTool::PullRequests, cx)
                                                    });
                                                }
                                                prs_view_focus
                                                    .update(cx, |v, cx| v.focus(window, cx));
                                                cx.stop_propagation();
                                            }
                                            _ => {}
                                        }
                                    })
                                    .on_click(move |_, _, cx| {
                                        if active_tool == RightTool::PullRequests {
                                            prs_view_reset.update(cx, |v, cx| v.reset_to_list(cx));
                                        } else {
                                            model_prs.update(cx, |m, cx| {
                                                m.select_tool(RightTool::PullRequests, cx)
                                            });
                                        }
                                    })
                                    .child(Icon::new(LucideIcon::GitPullRequest).size(px(16.0)))
                                    .child(RightTool::PullRequests.label()),
                            ),
                    ),
            )
            .child(
                div().flex_1().min_h_0().w_full().child(match active_tool {
                    RightTool::Issues => self
                        .issues_view
                        .clone()
                        .cached(StyleRefinement::default().size_full())
                        .into_any_element(),
                    RightTool::PullRequests => self
                        .prs_view
                        .clone()
                        .cached(StyleRefinement::default().size_full())
                        .into_any_element(),
                }),
            )
            .child(
                resize_handle("tools-resize-handle", Axis::Horizontal)
                    .inside(HandleEdge::Leading)
                    .on_drag(DragTools, |drag, _, _, cx| cx.new(|_| drag.clone()))
                    .on_double_click(move |_, _, cx| {
                        model_reset_tools.update(cx, |m, cx| m.set_tools_width(None, cx));
                    }),
            )
    }
}

impl Render for WorkspaceShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.sidebar_drag.is_some() && !cx.has_active_drag() {
            self.sidebar_drag = None;
        }
        self.restore_focus_if_hidden(window, cx);
        self.sync_sidebar_focus_handles(window, cx);
        let viewport_width: f32 = window.viewport_size().width.into();
        let m = self.model.read(cx);
        let layout = workspace_layout(
            viewport_width,
            m.sidebar_width,
            m.tools_width,
            m.show_tools() && !m.show_settings,
            m.show_sidebar,
            LayoutPriority::Tools,
            false,
        );
        let sidebar_visible = layout.sidebar_visible;
        let settings_open = m.show_settings;
        let dock_visible = layout.tools_visible;
        let sidebar_min = layout.sidebar.min;
        let sidebar_max = layout.sidebar.max;
        let tools_min = layout.tools.min;
        let tools_max = layout.tools.max;
        let sidebar_w = if sidebar_visible {
            layout.sidebar.value
        } else {
            0.0
        };
        let tools_w = if dock_visible {
            layout.tools.value
        } else {
            0.0
        };
        let centre_width = (viewport_width - sidebar_w - tools_w).max(0.0);
        let active_target = m.active_code_target();
        let split_divider = active_target
            .as_ref()
            .and_then(|t| m.layout_for_target(t).divider);
        let split_bounds = centre_split(centre_width, split_divider);
        let error_text = m.open_error.clone();
        let update_state = UpdatesGlobal::read(cx).model.read(cx).state();
        let update_version = update_state.available.as_ref().map(|u| u.version.clone());
        let update_installing = matches!(
            update_state.operation,
            oxide_core::UpdateOperation::Downloading { .. }
                | oxide_core::UpdateOperation::Installing
        );
        let update_restart_ready = matches!(
            update_state.operation,
            oxide_core::UpdateOperation::Installed { .. }
        );
        let update_in_app_allowed = update_state.channel == oxide_core::InstallChannel::InApp
            && update_state.install_location == oxide_core::InstallLocation::Allowed;
        let update_tooltip = if update_restart_ready {
            "Restart Oxide to apply the downloaded update"
        } else if update_in_app_allowed {
            "Download, verify, and install this update"
        } else {
            "View update instructions in Settings"
        };
        let shell_for_update = cx.entity().downgrade();

        let ssh_uploads = self.active_ssh_uploads(cx);
        let ssh_upload_popover_open = self.ssh_upload_popover_open && !ssh_uploads.is_empty();
        let shell_for_upload_popover = cx.entity().downgrade();
        let shell_for_cancel_upload = cx.entity().downgrade();
        let model_sidebar = self.model.clone();
        let shell_for_settings_toggle = cx.entity().downgrade();
        let model_dock = self.model.clone();
        let model_dismiss = self.model.clone();
        let model_close = self.model.clone();
        let model_drag_sidebar = self.model.clone();
        let model_drag_tools = self.model.clone();
        let model_drag_split = self.model.clone();

        v_flex()
            .id("oxide-workspace-root")
            .key_context(WORKSPACE_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_toggle_tools))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_check_for_updates))
            .on_action(cx.listener(Self::on_quick_open))
            .on_action(cx.listener(Self::on_command_palette))
            .on_action(cx.listener(Self::on_new_terminal))
            .on_action(cx.listener(Self::on_new_terminal_picker))
            .on_action(cx.listener(Self::on_close_terminal))
            .on_action(cx.listener(Self::on_previous_terminal))
            .on_action(cx.listener(Self::on_next_terminal))
            .on_action(cx.listener(Self::on_next_attention_terminal))
            .on_action(cx.listener(Self::on_select_terminal_1))
            .on_action(cx.listener(Self::on_select_terminal_2))
            .on_action(cx.listener(Self::on_select_terminal_3))
            .on_action(cx.listener(Self::on_select_terminal_4))
            .on_action(cx.listener(Self::on_select_terminal_5))
            .on_action(cx.listener(Self::on_select_terminal_6))
            .on_action(cx.listener(Self::on_select_terminal_7))
            .on_action(cx.listener(Self::on_select_terminal_8))
            .on_action(cx.listener(Self::on_select_terminal_9))
            .on_action(cx.listener(Self::on_open_files))
            .on_action(cx.listener(Self::on_open_issues))
            .on_action(cx.listener(Self::on_open_pull_requests))
            .on_action(cx.listener(Self::on_focus_next_region))
            .on_action(cx.listener(Self::on_focus_previous_region))
            .on_action(cx.listener(Self::on_focus_terminals_view))
            .on_action(cx.listener(Self::on_focus_terminal_half))
            .on_action(cx.listener(Self::on_focus_code_half))
            .on_action(cx.listener(Self::on_toggle_centre_half))
            .on_action(cx.listener(Self::on_save_file))
            .on_action(cx.listener(Self::on_save_all_files))
            .on_action(cx.listener(Self::on_toggle_maximize_half))
            .on_action(cx.listener(Self::on_quit))
            .on_action(cx.listener(Self::on_terminal_zoom_in))
            .on_action(cx.listener(Self::on_terminal_zoom_out))
            .on_action(cx.listener(Self::on_terminal_zoom_reset))
            .on_action(cx.listener(Self::on_switch_terminal_branch))
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Escape, window, cx| {
                    if let Some((tab_id, _, _)) = this.renaming_tab.take() {
                        let return_to_sidebar = this.rename_from_sidebar;
                        this.rename_from_sidebar = false;
                        if return_to_sidebar {
                            this.focus_sidebar_item(SidebarFocusItem::Terminal(tab_id), window, cx);
                        } else {
                            this.focus_active_terminal(window, cx);
                        }
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                    let terminal_focused = this
                        .active_terminal_view(cx)
                        .is_some_and(|tv| tv.read(cx).has_input_focus(window, cx));
                    if !terminal_focused && !this.model.read(cx).show_settings {
                        this.restore_workspace_focus(window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    if this.cancel_sidebar_drag(window, cx) {
                        cx.stop_propagation();
                        return;
                    }
                    let terminal_focused = this
                        .active_terminal_view(cx)
                        .is_some_and(|tv| tv.read(cx).has_input_focus(window, cx));
                    if !terminal_focused && !this.model.read(cx).show_settings {
                        this.restore_workspace_focus(window, cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .child(render_titlebar(
                TitlebarProps {
                    sidebar_visible,
                    settings_open,
                    dock_visible,
                    ssh_uploads,
                    ssh_upload_popover_open,
                    error_text: error_text.as_deref(),
                    update_available_version: update_version.as_deref(),
                    update_installing,
                    update_restart_ready,
                    update_tooltip: Some(update_tooltip),
                    menu_bar: if cfg!(target_os = "macos") {
                        None
                    } else {
                        Some(self.menu_bar.clone())
                    },
                    on_toggle_sidebar: Box::new(move |_, cx| {
                        model_sidebar.update(cx, |m, cx| m.toggle_sidebar(cx));
                    }),
                    on_toggle_settings: Box::new(move |window, cx| {
                        let _updated = shell_for_settings_toggle.update(cx, |shell, cx| {
                            shell.on_open_settings(&OpenSettings, window, cx);
                        });
                    }),
                    on_toggle_dock: Box::new(move |_, cx| {
                        model_dock.update(cx, |m, cx| m.toggle_tools(cx));
                    }),
                    on_toggle_ssh_upload_popover: Box::new(move |open, _, cx| {
                        let _updated = shell_for_upload_popover.update(cx, |shell, cx| {
                            shell.ssh_upload_popover_open = open;
                            cx.notify();
                        });
                    }),
                    on_cancel_ssh_upload: Box::new(move |tab_id, _, cx| {
                        let _updated = shell_for_cancel_upload.update(cx, |shell, cx| {
                            if let Some(view) = shell.terminal_views.get(&tab_id).cloned() {
                                view.update(cx, |v, cx| v.cancel_ssh_upload(cx));
                            }
                        });
                    }),
                    on_click_update: Box::new(move |window, cx| {
                        let _updated = shell_for_update.update(cx, |shell, cx| {
                            shell.activate_titlebar_update(window, cx);
                        });
                    }),
                    on_dismiss_error: Box::new(move |_, cx| {
                        model_dismiss.update(cx, |m, cx| m.dismiss_open_error(cx));
                    }),
                    on_close_window: Box::new(move |window, cx| {
                        super::window_state::save(window, cx);
                        model_close.update(cx, |m, cx| m.request_quit(window, cx));
                    }),
                },
                cx,
            ))
            .child(
                h_flex()
                    .items_stretch()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .on_drag_move::<DragSidebar>(move |ev, _, cx| {
                        let x: f32 = ev.event.position.x.into();
                        let next = x.clamp(sidebar_min, sidebar_max);
                        model_drag_sidebar.update(cx, |m, cx| m.set_sidebar_width(Some(next), cx));
                    })
                    .on_drag_move::<DragTools>(move |ev, _, cx| {
                        let x: f32 = ev.event.position.x.into();
                        let next = (viewport_width - x).clamp(tools_min, tools_max);
                        model_drag_tools.update(cx, |m, cx| m.set_tools_width(Some(next), cx));
                    })
                    .on_drag_move::<DragCentreSplit>(move |ev, _, cx| {
                        if let Some(ref target) = active_target {
                            let x: f32 = ev.event.position.x.into();
                            let next = (x - sidebar_w).clamp(split_bounds.min, split_bounds.max);
                            model_drag_split.update(cx, |m, cx| {
                                m.set_target_split_divider(target, Some(next), cx)
                            });
                        }
                    })
                    .when(sidebar_visible, |row| {
                        row.child(self.render_sidebar(layout.sidebar.value, window, cx))
                    })
                    .child(self.render_centre(centre_width, window, cx))
                    .when(dock_visible, |row| {
                        row.child(self.render_right_dock(layout.tools.value, window, cx))
                    }),
            )
    }
}

fn render_narrow_half_tab(
    id: &'static str,
    icon: LucideIcon,
    label: &'static str,
    active: bool,
    palette: &OxidePalette,
    cx: &App,
    on_select: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    let element_hover = palette.element_hover;
    let element_active = palette.element_active;
    h_flex()
        .id(id)
        .test_support()
        .px_3()
        .gap_1p5()
        .items_center()
        .cursor_pointer()
        .border_b_2()
        .border_color(if active {
            palette.text_accent
        } else {
            cx.theme().transparent
        })
        .text_sm()
        .font_medium()
        .text_color(if active {
            palette.text_bright
        } else {
            cx.theme().muted_foreground
        })
        .hover(move |s| s.bg(element_hover).text_color(cx.theme().foreground))
        .active(move |s| s.bg(element_active))
        .on_click(move |_, _, cx| on_select(cx))
        .child(Icon::new(icon).size(px(16.0)))
        .child(label)
}

/// Returns whether `rel` inside `project_id` can be opened in Oxide's Code pane (text, dual-mode
/// preview, or raster image); binary/unsupported files fall back to the OS default application.
fn is_supported_code_file(core: &oxide_core::Core, project_id: u32, rel: &str) -> bool {
    let cap = crate::editor::preview::preview_capability(rel, None);
    if cap.is_preview_only() || cap.is_dual_mode() {
        return true;
    }
    core.read_file(project_id, rel)
        .is_ok_and(|content| !content.binary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{TestAppContext, VisualTestContext};
    use oxide_core::{Core, LockExt as _};
    use std::sync::Mutex;

    #[gpui_kit::test]
    fn terminal_file_link_routes_supported_project_files_to_code_and_others_to_os(
        cx: &mut TestAppContext,
    ) {
        struct RecordingSystem(Arc<Mutex<Vec<std::path::PathBuf>>>);
        impl oxide_core::System for RecordingSystem {
            fn open_path(&self, path: &std::path::Path) {
                self.0.lock_recover().push(path.to_path_buf());
            }
        }

        let temp = tempfile::tempdir().expect("tempdir");
        let repo_dir = temp.path().join("repo");
        std::fs::create_dir_all(repo_dir.join("src")).expect("create src");
        std::fs::write(repo_dir.join("src/main.rs"), "fn main() {}\n").expect("write rs");
        std::fs::write(repo_dir.join("doc.pdf"), b"%PDF-1.4\0\x01\x02").expect("write pdf");
        let outside_file = temp.path().join("outside.txt");
        std::fs::write(&outside_file, "outside").expect("write outside");

        let core = Arc::new(Core::open(temp.path()).expect("open core"));
        let opened_paths = Arc::new(Mutex::new(Vec::new()));
        core.set_system(Arc::new(RecordingSystem(Arc::clone(&opened_paths))));
        let project = core
            .add_project(repo_dir.to_str().expect("utf8 path"))
            .expect("add project");
        let storage = crate::UiStorage::in_memory();

        cx.update(|cx| crate::init_app(&core, storage, cx));
        let task = cx.update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
            })
        });
        cx.run_until_parked();
        let (handle, shell) = {
            use std::future::Future as _;
            let mut task = std::pin::pin!(task);
            match task
                .as_mut()
                .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
            {
                std::task::Poll::Ready(res) => res.expect("open test window"),
                std::task::Poll::Pending => panic!("open_window task did not finish"),
            }
        };
        let mut window = VisualTestContext::from_window(handle, cx);

        window.update(|window, cx| {
            let model = shell.read(cx).model().clone();
            model.update(cx, |m, cx| m.open_terminal(Some(project.id), cx));
            // Maximize Terminal to verify opening a file unmaximizes it and reveals Code.
            model.update(cx, |m, cx| m.toggle_maximize_half(Half::Terminal, cx));
            window.render_frame(cx);
        });
        window.run_until_parked();

        let tv = window.update(|_, cx| {
            shell
                .read(cx)
                .active_terminal_view(cx)
                .expect("active terminal view")
        });

        // 1. Supported file inside active project -> opens in Code pane and clears Terminal maximize.
        window.update(|window, cx| {
            let cb = tv.read(cx).on_open_file_for_test().expect("on_open_file");
            cb(
                std::fs::canonicalize(repo_dir.join("src/main.rs")).unwrap(),
                window,
                cx,
            );
        });
        window.run_until_parked();
        window.update(|_, cx| {
            let s = shell.read(cx);
            assert!(
                s.code_views
                    .get(&CodeTarget::Project(project.id))
                    .is_some_and(|cv| cv.read(cx).has_open_tabs())
            );
            assert_eq!(
                s.model
                    .read(cx)
                    .layout_for_target(&CodeTarget::Project(project.id))
                    .maximized,
                None
            );
        });
        assert!(opened_paths.lock_recover().is_empty());

        let canonical_opened = || {
            opened_paths
                .lock_recover()
                .iter()
                .map(|p| std::fs::canonicalize(p).unwrap())
                .collect::<Vec<_>>()
        };

        // 2. Binary/unsupported file inside active project -> opens with OS default app.
        let pdf_path = std::fs::canonicalize(repo_dir.join("doc.pdf")).unwrap();
        window.update(|window, cx| {
            let cb = tv.read(cx).on_open_file_for_test().expect("on_open_file");
            cb(pdf_path.clone(), window, cx);
        });
        window.run_until_parked();
        assert_eq!(canonical_opened(), vec![pdf_path]);

        // 3. File outside active project -> opens with OS default app.
        opened_paths.lock_recover().clear();
        let outside_path = std::fs::canonicalize(&outside_file).unwrap();
        window.update(|window, cx| {
            let cb = tv.read(cx).on_open_file_for_test().expect("on_open_file");
            cb(outside_path.clone(), window, cx);
        });
        window.run_until_parked();
        assert_eq!(canonical_opened(), vec![outside_path]);
    }
}
