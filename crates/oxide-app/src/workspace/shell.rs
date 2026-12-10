//! Top-level [`WorkspaceShell`] view mounted inside `gpui_kit::open_window`.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crate::shared::resize_handle::{HandleEdge, resize_handle};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{AppMenuBar, ContextMenuExt as _};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, InteractiveElementExt as _, Sizable as _, StyledExt as _,
    WindowExt as _, h_flex, scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Axis, ClipboardItem, Context, Empty, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, Role,
    SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled as _, Subscription,
    TestSupportExt as _, Window, div, img, px, relative,
};

use super::model::{RightTool, TerminalTab, WorkspaceModel};
use super::panel_layout::{WorkspaceLayout, workspace_layout};
use super::split_layout::{
    CodeTarget, Half, SplitMode, centre_split, shown_half, split_mode, visible_mode,
};
use crate::assets::LucideIcon;
use crate::editor::files_view::FilesView;
use crate::editor::workbench::CodeWorkbenchView;
use crate::issues::surface::IssuesSurface;
use crate::platform_ui::{TitlebarLocation, TitlebarProps, render_titlebar, window_title};
use crate::projects::picker_dialog::{NewTerminalPicker, PickerCallbacks};
use crate::pull_requests::surface::PullRequestsSurface;
use crate::settings::view::{SettingsSectionId, SettingsView};
use crate::shared::menu::context_menu_item;
use crate::shortcuts::{
    AboutOxide, CheckForUpdates, CloseTerminal, MinimizeWindow, NewTerminal,
    NewTerminalPicker as NewTerminalPickerAction, NextTerminal, OpenFiles, OpenIssues,
    OpenPullRequests, OpenSettings, PreviousTerminal, QuickOpen, Quit, REPORT_ISSUE_URL,
    ReportIssue, SaveAllFiles, SaveFile, ShortcutActionId, ShortcutsGlobal, ShowShortcuts,
    SwitchHalf, TerminalZoomIn, TerminalZoomOut, TerminalZoomReset, ToggleMaximizeHalf,
    ToggleSidebar, ToggleTools, WORKSPACE_CONTEXT, ZoomWindow,
};
use crate::terminal::session_view::{
    TerminalBranchChanged, TerminalSessionView, TerminalStatusChanged,
};
use crate::terminal::sidebar_entries::{
    SidebarEntry, readable_path, sidebar_entries, sidebar_order, terminal_display_title,
};
use crate::terminal::status::TerminalStatus;
use crate::terminal::status_mark::{status_color, status_mark};
use crate::theme::scale::{ButtonRole, space, text};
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
/// The most of the sidebar's height the Terminals view takes for its rows before it scrolls.
const MAX_TERMINALS_SHARE: f32 = 0.6;
/// Width of the list of places offered in the centre when no Terminal is open.
const CENTRE_EMPTY_WIDTH: f32 = 400.0;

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
    show_settings: bool,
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
    /// The Terminal whose sidebar row is under the pointer.
    hovered_terminal: Option<u32>,
    last_synced: Option<LastSyncedChildren>,
    /// What the OS window title was last set to.
    window_title: String,
    auto_start_terminals: bool,
    focus_handle: FocusHandle,
    _drop_task: Option<gpui_kit::Task<()>>,
    /// Saves the window placement once it stops changing (see [`Self::schedule_window_save`]).
    _window_save_task: Option<gpui_kit::Task<()>>,
    _subscriptions: Vec<Subscription>,
}

type FocusCallback = Arc<dyn Fn(&mut Window, &mut App)>;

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
        let update_model = UpdatesGlobal::read(cx).model.clone();

        let shell_weak = cx.entity().downgrade();
        let files_view = cx.new(|cx| {
            FilesView::new(
                Rc::new(move |target, pin, window, cx| {
                    let _updated = shell_weak.update(cx, |shell, cx| match target {
                        oxide_core::TerminalFileTarget::Project { project_id, path } => {
                            shell.open_file_in_project(project_id, path, pin, window, cx);
                        }
                        oxide_core::TerminalFileTarget::Folder { root, path } => {
                            shell.open_file_in_folder(root, path, pin, window, cx);
                        }
                    });
                }),
                cx,
            )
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
        let model_for_settings_close = model.clone();
        let settings_view = cx.new(|cx| {
            SettingsView::new(
                Rc::new(move |_, cx| {
                    model_for_settings_close.update(cx, |m, cx| m.toggle_settings(cx));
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
                if let Some(target) = window.focus_lost_restore_target(cx) {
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
            hovered_terminal: None,
            last_synced: None,
            window_title: String::new(),
            auto_start_terminals,
            focus_handle,
            _drop_task: drop_task,
            _window_save_task: None,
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

    pub fn restore_terminal_focus_if_unfocused(&self, window: &mut Window, cx: &mut App) {
        if window.focused(cx).is_none() || self.focus_handle.is_focused(window) {
            self.focus_active_terminal(window, cx);
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn active_terminal_view(&self, cx: &App) -> Option<Entity<TerminalSessionView>> {
        let tab_id = self.model.read(cx).selected_tab_id?;
        self.terminal_views.get(&tab_id).cloned()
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
        self.model
            .update(cx, |m, cx| m.set_last_half(Half::Code, cx));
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
        self.model
            .update(cx, |m, cx| m.set_last_half(Half::Code, cx));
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
        let entity = cx.new(|cx| {
            CodeWorkbenchView::new(
                project_id,
                root_path,
                Rc::new(move |_, cx| {
                    model.update(cx, |m, cx| m.toggle_maximize_half(Half::Code, cx));
                }),
                cx,
            )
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
        let entity = cx.new(|cx| {
            CodeWorkbenchView::new_folder(
                root_path,
                Rc::new(move |_, cx| {
                    model.update(cx, |m, cx| m.toggle_maximize_half(Half::Code, cx));
                }),
                cx,
            )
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
        cx.subscribe_in(
            &entity,
            window,
            |this, _, _: &TerminalBranchChanged, window, cx| {
                this.sync_window_title(window, cx);
                cx.notify();
            },
        )
        .detach();
        cx.subscribe(
            &entity,
            move |this, _, event: &TerminalStatusChanged, cx| {
                this.model
                    .update(cx, |m, cx| m.set_terminal_status(tab_id, event.0, cx));
            },
        )
        .detach();
        let typed = self.model.update(cx, |m, _| m.take_typed_command(tab_id));
        if let Some(command) = typed {
            entity.update(cx, |view, cx| view.type_command(&command, window, cx));
        }
        let title = terminal_display_title(tab);
        entity.update(cx, |view, cx| view.set_title(title, cx));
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

    /// Where the window is: the selected Terminal, its Project and its branch.
    fn titlebar_location(&self, cx: &App) -> Option<TitlebarLocation> {
        let m = self.model.read(cx);
        let tab = m.selected_tab()?;
        let project = tab
            .project_id
            .and_then(|pid| m.projects.iter().find(|p| p.id == pid))
            .map(|p| SharedString::from(p.name.clone()));
        Some(TitlebarLocation {
            terminal: terminal_display_title(tab).into(),
            project,
            branch: self
                .terminal_views
                .get(&tab.id)
                .and_then(|view| view.read(cx).branch_label()),
        })
    }

    /// Keeps the OS window title (Mission Control, the Window menu) on what the titlebar shows.
    fn sync_window_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = window_title(self.titlebar_location(cx).as_ref());
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
    }

    /// Names each Terminal view's header as its sidebar row is named.
    fn sync_terminal_titles(&mut self, cx: &mut Context<Self>) {
        let titles: Vec<(u32, String)> = self
            .model
            .read(cx)
            .tabs
            .iter()
            .map(|tab| (tab.id, terminal_display_title(tab)))
            .collect();
        for (tab_id, title) in titles {
            if let Some(view) = self.terminal_views.get(&tab_id) {
                view.update(cx, |view, cx| view.set_title(title, cx));
            }
        }
    }

    fn sync_children(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_files_view(cx);
        self.sync_window_title(window, cx);
        self.sync_terminal_titles(cx);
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
                m.show_tools,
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
            show_settings,
        };
        if self.last_synced.as_ref() == Some(&snapshot) {
            return;
        }
        let selected_tab_changed =
            self.last_synced.as_ref().and_then(|s| s.selected_tab_id) != snapshot.selected_tab_id;
        let settings_toggled = self
            .last_synced
            .as_ref()
            .is_some_and(|s| s.show_settings != show_settings);
        self.last_synced = Some(snapshot);
        // Settings takes the keyboard while open and gives it back to the Terminal when closed.
        if settings_toggled {
            if show_settings {
                let settings_focus = self.settings_view.read(cx).focus_handle().clone();
                settings_focus.focus(window, cx);
            } else {
                self.focus_active_terminal(window, cx);
            }
        }

        self.issues_view.update(cx, |iv, cx| {
            iv.set_active(tools_visible && active_tool == RightTool::Issues, cx);
        });
        self.prs_view.update(cx, |pv, cx| {
            pv.set_active(tools_visible && active_tool == RightTool::PullRequests, cx);
        });
        self.terminal_views.retain(|id, _| tab_ids.contains(id));

        if let Some(tab) = selected_tab {
            let _ = self.ensure_terminal_view(&tab, window, cx);
            if selected_tab_changed {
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
        Arc::new(move |window: &mut Window, cx: &mut App| {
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
        let model = self.model.read(cx);
        let projects = model.projects.clone();
        let current_project = model.selected_project().map(|p| p.id);
        let model_home = self.model.clone();
        let model_proj = self.model.clone();
        let restore_terminal_focus = self.restore_terminal_focus_callback(cx);
        let callbacks = PickerCallbacks {
            on_open_home: Arc::new(move |_, cx| {
                model_home.update(cx, |m, cx| m.open_terminal(None, cx));
            }),
            on_open_project: Arc::new(move |project, _, cx| {
                model_proj.update(cx, |m, cx| m.open_terminal_for_project(project.id, cx));
            }),
            on_cancel: restore_terminal_focus.clone(),
        };
        let picker =
            cx.new(|cx| NewTerminalPicker::new(projects, current_project, callbacks, window, cx));
        let picker_for_dialog = picker.clone();
        let dialog_id = window.open_dialog(cx, move |dialog, _, _| {
            let on_close_restore = Arc::clone(&restore_terminal_focus);
            dialog
                .title("New Terminal")
                .w(px(520.0))
                .on_close(move |_, window, cx| {
                    let restore = Arc::clone(&on_close_restore);
                    window.defer(cx, move |window, cx| restore(window, cx));
                })
                .child(picker_for_dialog.clone())
        });
        picker.read(cx).set_dialog_id(dialog_id);
        picker.update(cx, |p, cx| p.focus_search(window, cx));
    }

    pub fn start_rename_tab(&mut self, tab_id: u32, window: &mut Window, cx: &mut Context<Self>) {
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
        let len = current_name.len();
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Terminal name");
            s.set_value(current_name, window, cx);
            s.set_selected_range(0..len, cx);
            s.focus(window, cx);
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
                    this.renaming_tab = None;
                    this.focus_active_terminal(window, cx);
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.renaming_tab = None;
                    cx.notify();
                }
                _ => {}
            },
        );
        self.renaming_tab = Some((tab_id, input, sub));
        cx.notify();
    }

    /// Where the sidebar and the right panel are on screen for this window's width.
    fn current_layout(&self, window: &Window, cx: &App) -> WorkspaceLayout {
        let m = self.model.read(cx);
        workspace_layout(
            window.viewport_size().width.into(),
            m.sidebar_width,
            m.tools_width,
            m.show_tools && !m.show_settings,
            m.show_sidebar,
            m.layout_priority,
            false,
        )
    }

    fn on_toggle_sidebar(
        &mut self,
        _: &ToggleSidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let visible = self.current_layout(window, cx).sidebar_visible;
        self.model.update(cx, |m, cx| m.toggle_sidebar(visible, cx));
    }

    fn on_toggle_tools(&mut self, _: &ToggleTools, window: &mut Window, cx: &mut Context<Self>) {
        let visible = self.current_layout(window, cx).tools_visible;
        self.model.update(cx, |m, cx| m.toggle_tools(visible, cx));
    }

    fn on_open_settings(&mut self, _: &OpenSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.toggle_settings(cx));
    }

    fn on_check_for_updates(
        &mut self,
        _: &CheckForUpdates,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_section(SettingsSectionId::Updates, window, cx);
        updates::check_now(cx);
    }

    fn open_settings_section(
        &mut self,
        section: SettingsSectionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_view.update(cx, |settings, cx| {
            settings.select_section(section, window, cx);
        });
        self.model.update(cx, |model, cx| {
            if !model.show_settings {
                model.toggle_settings(cx);
            }
        });
    }

    fn on_show_shortcuts(
        &mut self,
        _: &ShowShortcuts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_section(SettingsSectionId::Shortcuts, window, cx);
    }

    fn on_about(&mut self, _: &AboutOxide, window: &mut Window, cx: &mut Context<Self>) {
        window.open_alert_dialog(cx, |alert, _, _| {
            alert
                .title("Oxide")
                .description(format!("Version {}", env!("CARGO_PKG_VERSION")))
        });
    }

    fn on_minimize_window(
        &mut self,
        _: &MinimizeWindow,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.minimize_window();
    }

    fn on_zoom_window(&mut self, _: &ZoomWindow, window: &mut Window, _: &mut Context<Self>) {
        window.zoom_window();
    }

    fn on_report_issue(&mut self, _: &ReportIssue, _: &mut Window, cx: &mut Context<Self>) {
        let core = Arc::clone(&crate::bridge::CoreGlobal::read(cx).core);
        oxide_core::diag::best_effort(
            "open the issue tracker",
            core.open_confirmed_link(REPORT_ISSUE_URL),
        );
    }

    fn on_quick_open(&mut self, _: &QuickOpen, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.model.read(cx).selected_project() {
            let pid = project.id;
            let path = project.path.clone();
            let cv = self.ensure_code_view(pid, path, cx);
            cv.update(cx, |view, cx| view.toggle_quick_open(window, cx));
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

    fn on_open_files(&mut self, _: &OpenFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.show_sidebar(cx));
        let files_view = self.files_view.clone();
        files_view.update(cx, |fv, cx| fv.focus(window, cx));
    }

    fn on_open_issues(&mut self, _: &OpenIssues, _: &mut Window, cx: &mut Context<Self>) {
        self.model
            .update(cx, |m, cx| m.select_tool(RightTool::Issues, cx));
    }

    fn on_open_pull_requests(
        &mut self,
        _: &OpenPullRequests,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model
            .update(cx, |m, cx| m.select_tool(RightTool::PullRequests, cx));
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

    /// Moves focus from the Code half to the Terminal half and back, restoring a maximized half.
    fn on_switch_half(&mut self, _: &SwitchHalf, window: &mut Window, cx: &mut Context<Self>) {
        let code_view = self
            .model
            .read(cx)
            .active_code_target()
            .and_then(|target| self.code_views.get(&target).cloned())
            .filter(|cv| cv.read(cx).has_open_tabs());
        let to_code = code_view
            .as_ref()
            .is_some_and(|cv| !cv.read(cx).has_focus(window, cx));
        let (half, other) = if to_code {
            (Half::Code, Half::Terminal)
        } else {
            (Half::Terminal, Half::Code)
        };
        self.model.update(cx, |m, cx| {
            let maximized = m
                .active_code_target()
                .and_then(|t| m.layout_for_target(&t).maximized);
            if maximized == Some(other) {
                m.toggle_maximize_half(other, cx);
            }
            m.set_last_half(half, cx);
        });
        match code_view.filter(|_| to_code) {
            Some(cv) => cv.update(cx, |cv, cx| cv.focus_active_editor(window, cx)),
            None => {
                self.focus_active_terminal(window, cx);
            }
        }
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

    fn render_terminal_row(
        &self,
        tab: &TerminalTab,
        subtitle: Option<String>,
        indented: bool,
        project_id: Option<u32>,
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

        let model_select = self.model.clone();
        let model_close = self.model.clone();
        let model_ctx_new = self.model.clone();
        let model_ctx_add = self.model.clone();
        let model_ctx_close = self.model.clone();
        let folder_ctx = tab.folder.clone();
        let shell_weak = cx.entity().downgrade();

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
                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "escape" {
                            this.renaming_tab = None;
                            this.focus_active_terminal(window, cx);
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
            .on_click(
                cx.listener(move |this, ev: &gpui_kit::ClickEvent, window, cx| {
                    if ev.click_count() >= 2 {
                        this.start_rename_tab(tab_id, window, cx);
                    } else {
                        model_select.update(cx, |m, cx| m.select_terminal(tab_id, cx));
                    }
                }),
            )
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
                                .ghost()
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
    }

    fn render_sidebar(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let (files_fraction, folded_projects, entries, active_project_id) = {
            let m = self.model.read(cx);
            (
                m.files_fraction,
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

        let sidebar_items: Vec<gpui_kit::AnyElement> = {
            entries
                .into_iter()
                .map(|entry| match entry {
                    SidebarEntry::Terminal { tab, project } => {
                        let subtitle = project
                            .as_ref()
                            .map(|p| p.name.clone())
                            .or_else(|| tab.folder.as_deref().map(readable_path))
                            // A Terminal outside any Project starts in the home folder.
                            .or_else(|| Some("~".to_string()));
                        self.render_terminal_row(&tab, subtitle, false, project.map(|p| p.id), cx)
                            .into_any_element()
                    }
                    SidebarEntry::Group { project, tabs } => {
                        let pid = project.id;
                        let folded = folded_projects.contains(&pid);
                        let is_active_project = active_project_id == Some(pid);
                        let count = tabs.len();
                        // Folded, the group speaks for the rows it hides.
                        let group_status = folded
                            .then(|| {
                                TerminalStatus::most_urgent(tabs.iter().filter_map(|t| t.status))
                            })
                            .flatten();
                        let group_name: SharedString = format!("sidebar-group-{pid}").into();
                        let model_fold = self.model.clone();
                        let model_new = self.model.clone();
                        let model_ctx_new = self.model.clone();
                        let model_ctx_close_all = self.model.clone();
                        let proj_path = project.path.clone();
                        let proj_missing = project.missing;
                        let child_rows: Vec<gpui_kit::AnyElement> = if folded {
                            Vec::new()
                        } else {
                            tabs.iter()
                                .map(|tab| {
                                    self.render_terminal_row(tab, None, true, Some(pid), cx)
                                        .into_any_element()
                                })
                                .collect()
                        };

                        v_flex()
                            .w_full()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .id(("sidebar-group", pid))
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
                                                    .opacity(0.0)
                                                    .group_hover(group_name, |s| s.opacity(1.0))
                                                    .child(
                                                        Button::new(("group-new", pid))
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
                                    ),
                            )
                            .when(!child_rows.is_empty(), |col| {
                                col.child(
                                    v_flex()
                                        .ml(px(14.0))
                                        .my(px(2.0))
                                        .pl(px(8.0))
                                        .gap_0p5()
                                        .border_l_1()
                                        .border_color(palette.element_border)
                                        .children(child_rows),
                                )
                            })
                            .into_any_element()
                    }
                })
                .collect()
        };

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
                    .w_full()
                    .min_h(px(SIDEBAR_PANE_MIN_HEIGHT))
                    .map(|pane| match files_fraction {
                        Some(_) => pane.flex_1(),
                        // Until the divider is dragged, the Terminals take the height their rows
                        // need, up to a share of the sidebar, and the Files view the rest.
                        None => pane.flex_shrink_1().max_h(relative(MAX_TERMINALS_SHARE)),
                    })
                    .child(
                        div()
                            .id("sidebar-new-terminal")
                            .test_support()
                            .w_full()
                            .p(space::MD)
                            .child(
                                Button::new("sidebar-new-terminal-btn")
                                    .outline()
                                    .w_full()
                                    .with_size(ButtonRole::Command.size())
                                    .text_size(text::SM)
                                    .font_medium()
                                    .icon(IconName::Plus)
                                    .label("New terminal")
                                    .tooltip(new_tip)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_new_terminal_picker(window, cx);
                                    })),
                            ),
                    )
                    // With no Terminal the centre offers where to open one: the list stays empty.
                    .when(!sidebar_items.is_empty(), |pane| {
                        pane.child(
                            v_flex()
                                .id("sidebar-terminals-list")
                                .flex_1()
                                .min_h_0()
                                .px_2()
                                .pb_2()
                                .gap_0p5()
                                .overflow_y_scrollbar()
                                .children(sidebar_items),
                        )
                    }),
            )
            .child(
                div()
                    .id("sidebar-files")
                    .test_support()
                    .relative()
                    .w_full()
                    .map(|pane| match files_fraction {
                        Some(fraction) => pane.flex_shrink_0().h(relative(fraction)),
                        None => pane.flex_1(),
                    })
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
                            self.render_centre_empty(cx).into_any_element()
                        };
                        if show_code {
                            row.child(
                                div()
                                    .w(px(split_bounds.value))
                                    .min_w(px(split_bounds.min))
                                    .h_full()
                                    .min_h_0()
                                    .when(code_focused && !terminal_focused, |el| el.opacity(0.72))
                                    .child(term_el),
                            )
                        } else {
                            row.child(div().flex_1().min_w_0().h_full().min_h_0().child(term_el))
                        }
                    })
                    .when(show_code, |row| {
                        if let Some(cv) = code_view {
                            let m_reset_split = self.model.clone();
                            row.child(
                                div()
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

    /// The centre with no Terminal open: the places to open one, Home and the known Projects.
    /// It is the window's only empty message.
    fn render_centre_empty(&self, cx: &App) -> impl IntoElement {
        let projects = self.model.read(cx).projects.clone();
        let muted = cx.theme().muted_foreground;
        let model_home = self.model.clone();

        let place =
            |id: gpui_kit::ElementId, icon: LucideIcon, name: SharedString, path: SharedString| {
                Button::new(id)
                    .ghost()
                    .w_full()
                    .with_size(ButtonRole::Command.size())
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap(space::SM)
                            .child(Icon::new(icon).small().text_color(muted))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(text::SM)
                                    .font_medium()
                                    .child(name),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_right()
                                    .text_size(text::XS)
                                    .text_color(muted)
                                    .truncate()
                                    .child(path),
                            ),
                    )
            };

        v_flex()
            .id("centre-empty")
            .test_support()
            .size_full()
            .items_center()
            .justify_center()
            .p(space::XL)
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CENTRE_EMPTY_WIDTH))
                    .max_h_full()
                    .gap(space::MD)
                    .child(
                        div()
                            .text_size(text::MD)
                            .font_semibold()
                            .text_color(cx.theme().foreground)
                            .child("Open a terminal"),
                    )
                    .child(
                        v_flex()
                            .id("centre-empty-places")
                            .test_support()
                            .min_h_0()
                            .gap(space::XXS)
                            .overflow_y_scroll()
                            .child(
                                place(
                                    "centre-open-home".into(),
                                    LucideIcon::House,
                                    "Home".into(),
                                    "~".into(),
                                )
                                .on_click(move |_, _, cx| {
                                    model_home.update(cx, |m, cx| m.open_terminal(None, cx));
                                }),
                            )
                            .children(projects.into_iter().map(|project| {
                                let model = self.model.clone();
                                let project_id = project.id;
                                place(
                                    ("centre-open-project", project_id).into(),
                                    LucideIcon::FolderGit2,
                                    project.name.clone().into(),
                                    readable_path(&project.path).into(),
                                )
                                .on_click(move |_, _, cx| {
                                    model.update(cx, |m, cx| {
                                        m.open_terminal_for_project(project_id, cx)
                                    });
                                })
                            })),
                    ),
            )
    }

    fn render_right_dock(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let active_tool = m.active_tool;
        let palette = OxideTheme::read(cx).palette;
        let model_issues = self.model.clone();
        let model_prs = self.model.clone();
        let model_reset_tools = self.model.clone();
        let issues_view_reset = self.issues_view.clone();
        let prs_view_reset = self.prs_view.clone();

        v_flex()
            .id("workspace-tools-dock")
            .test_support()
            .role(Role::Group)
            .aria_label("Issues and pull requests")
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .w_full()
                    .h(px(36.0))
                    .px_2()
                    .gap_1()
                    .items_stretch()
                    .bg(cx.theme().tab_bar)
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .id("dock-tab-issues")
                            .test_support()
                            .role(Role::Tab)
                            .aria_label(RightTool::Issues.label())
                            .aria_selected(active_tool == RightTool::Issues)
                            .px_3()
                            .gap_1p5()
                            .items_center()
                            .cursor_pointer()
                            .border_b_2()
                            .border_color(if active_tool == RightTool::Issues {
                                palette.text_accent
                            } else {
                                cx.theme().transparent
                            })
                            .text_sm()
                            .font_medium()
                            .text_color(if active_tool == RightTool::Issues {
                                palette.text_bright
                            } else {
                                cx.theme().muted_foreground
                            })
                            .hover(|s| {
                                s.bg(palette.element_hover)
                                    .text_color(cx.theme().foreground)
                            })
                            .active(|s| s.bg(palette.element_active))
                            .on_click(move |_, _, cx| {
                                if active_tool == RightTool::Issues {
                                    issues_view_reset.update(cx, |v, cx| v.reset_to_list(cx));
                                } else {
                                    model_issues
                                        .update(cx, |m, cx| m.select_tool(RightTool::Issues, cx));
                                }
                            })
                            .child(Icon::new(LucideIcon::CircleDot).size(px(16.0)))
                            .child(RightTool::Issues.label()),
                    )
                    .child(
                        h_flex()
                            .id("dock-tab-prs")
                            .test_support()
                            .role(Role::Tab)
                            .aria_label(RightTool::PullRequests.label())
                            .aria_selected(active_tool == RightTool::PullRequests)
                            .px_3()
                            .gap_1p5()
                            .items_center()
                            .cursor_pointer()
                            .border_b_2()
                            .border_color(if active_tool == RightTool::PullRequests {
                                palette.text_accent
                            } else {
                                cx.theme().transparent
                            })
                            .text_sm()
                            .font_medium()
                            .text_color(if active_tool == RightTool::PullRequests {
                                palette.text_bright
                            } else {
                                cx.theme().muted_foreground
                            })
                            .hover(|s| {
                                s.bg(palette.element_hover)
                                    .text_color(cx.theme().foreground)
                            })
                            .active(|s| s.bg(palette.element_active))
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
        let viewport_width: f32 = window.viewport_size().width.into();
        let layout = self.current_layout(window, cx);
        let m = self.model.read(cx);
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
        let settings_view_for_update = self.settings_view.clone();
        let model_for_update = self.model.clone();

        let model_sidebar = self.model.clone();
        let model_settings = self.model.clone();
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
            .on_action(cx.listener(Self::on_show_shortcuts))
            .on_action(cx.listener(Self::on_about))
            .on_action(cx.listener(Self::on_minimize_window))
            .on_action(cx.listener(Self::on_zoom_window))
            .on_action(cx.listener(Self::on_report_issue))
            .on_action(cx.listener(Self::on_quick_open))
            .on_action(cx.listener(Self::on_new_terminal))
            .on_action(cx.listener(Self::on_new_terminal_picker))
            .on_action(cx.listener(Self::on_close_terminal))
            .on_action(cx.listener(Self::on_previous_terminal))
            .on_action(cx.listener(Self::on_next_terminal))
            .on_action(cx.listener(Self::on_open_files))
            .on_action(cx.listener(Self::on_open_issues))
            .on_action(cx.listener(Self::on_open_pull_requests))
            .on_action(cx.listener(Self::on_save_file))
            .on_action(cx.listener(Self::on_save_all_files))
            .on_action(cx.listener(Self::on_toggle_maximize_half))
            .on_action(cx.listener(Self::on_switch_half))
            .on_action(cx.listener(Self::on_quit))
            .on_action(cx.listener(Self::on_terminal_zoom_in))
            .on_action(cx.listener(Self::on_terminal_zoom_out))
            .on_action(cx.listener(Self::on_terminal_zoom_reset))
            .child(render_titlebar(
                TitlebarProps {
                    sidebar_visible,
                    location: self.titlebar_location(cx),
                    settings_open,
                    dock_visible,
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
                        model_sidebar.update(cx, |m, cx| m.toggle_sidebar(sidebar_visible, cx));
                    }),
                    on_toggle_settings: Box::new(move |_, cx| {
                        model_settings.update(cx, |m, cx| m.toggle_settings(cx));
                    }),
                    on_toggle_dock: Box::new(move |_, cx| {
                        model_dock.update(cx, |m, cx| m.toggle_tools(dock_visible, cx));
                    }),
                    on_click_update: Box::new(move |window, cx| {
                        if update_restart_ready {
                            updates::restart_to_apply(cx);
                        } else if update_in_app_allowed {
                            updates::install_now(cx);
                        } else {
                            settings_view_for_update.update(cx, |settings, cx| {
                                settings.select_section(SettingsSectionId::Updates, window, cx);
                            });
                            model_for_update.update(cx, |m, cx| {
                                if !m.show_settings {
                                    m.toggle_settings(cx);
                                }
                            });
                        }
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
                        row.child(self.render_sidebar(layout.sidebar.value, cx))
                    })
                    .child(self.render_centre(centre_width, window, cx))
                    .when(dock_visible, |row| {
                        row.child(self.render_right_dock(layout.tools.value, cx))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::UiStorage;
    use gpui_kit::test::TestWindowExt as _;

    fn branch(name: &str) -> oxide_core::TerminalBranch {
        oxide_core::TerminalBranch {
            name: Some(name.to_string()),
            commit: Some("1a2b3c4".to_string()),
            default_branch: Some("main".to_string()),
            upstream: None,
            upstream_gone: false,
            ahead: 0,
            behind: 0,
            behind_default: 0,
            dirty: false,
            added: 0,
            removed: 0,
            operation: None,
        }
    }

    #[gpui_kit::test]
    async fn the_titlebar_and_the_window_title_follow_the_terminals_branch(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        cx.update(|cx| crate::init_app(&core, UiStorage::in_memory(), cx));
        let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
        let tab_id = shell.update(window, |s, cx| {
            s.model.update(cx, |m, cx| {
                m.open_terminal(None, cx);
                let tab_id = m.selected_tab_id.expect("active terminal tab");
                m.rename_terminal(tab_id, "Deploy", cx);
                tab_id
            })
        });
        window.run_until_parked();

        shell.update(window, |s, cx| {
            let view = s
                .terminal_views
                .get(&tab_id)
                .expect("terminal view")
                .clone();
            view.update(cx, |v, cx| v.set_branch(Some(branch("feat/login")), cx));
        });
        window.run_until_parked();

        window.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("titlebar-branch").label(), Some("feat/login"));
        });
        assert_eq!(
            window.window_title().as_deref(),
            Some("Deploy — feat/login")
        );
    }
}
