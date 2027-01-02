//! Top-level [`WorkspaceShell`] view mounted inside `gpui_kit::open_window`.

mod commands;
mod hover;
use hover::{PanelHoverState, Side};
mod navigation;
mod sidebar;
mod ssh_hosts;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, InteractiveElementExt as _, Root, Sizable as _,
    StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Axis, Bounds, Context, Empty, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, KeyContext, KeyDownEvent, ParentElement as _, Pixels,
    Render, ScrollHandle, StatefulInteractiveElement as _, StyleRefinement, Styled as _,
    Subscription, TestSupportExt as _, WeakFocusHandle, Window, div, px,
};
use oxide_code_ui::files_view::FilesView;
use oxide_code_ui::workbench::CodeWorkbenchView;
use oxide_ui::widgets::menu::OpenMenuRow;
use oxide_ui::widgets::resize_handle::{HandleEdge, resize_handle};

use super::model::{PullRequestOpened, RightTool, WorkspaceModel};
use super::split_layout::{
    CodeTarget, Half, SplitMode, centre_split, shown_half, split_mode, visible_mode,
};
use crate::platform_ui::{TitlebarProps, render_titlebar};
use navigation::FocusLandmark;
use oxide_core::GithubTarget;
use oxide_footer_ui::{FooterTerminal, FooterView};
use oxide_github_ui::GithubContext;
use oxide_github_ui::github_cache::GithubProjectCache;
use oxide_github_ui::issues::surface::IssuesSurface;
use oxide_github_ui::pull_requests::surface::PullRequestsSurface;
use oxide_settings_ui::view::{SettingsView, navigation_text_width};
use oxide_terminal_ui::picker_dialog::{NewTerminalPicker, PickerCallbacks};
use oxide_terminal_ui::picker_search::PickerSshHost;
use oxide_terminal_ui::picker_search::empty_state_projects;
use oxide_terminal_ui::session_view::{
    GhPrCommandFinished, PullRequestSighting, SshRemoteSessionAttached, SshShellEnded,
    SshUploadChanged, SshUploadStatusSnapshot, TerminalSessionView, TerminalStatusChanged,
};
use oxide_terminal_ui::sidebar_drag::{SidebarDragState, SidebarDropFlash, SidebarLayoutCache};
use oxide_terminal_ui::sidebar_entries::{
    SidebarFocusItem, sidebar_entries, sidebar_order, terminal_display_title,
};
use oxide_terminal_ui::status::TerminalStatus;
use oxide_terminal_ui::tab::TerminalTab;
use oxide_ui::assets::LucideIcon;
use oxide_ui::bridge::run_core;
use oxide_ui::links::open_external_link;
use oxide_ui::paths::readable_path;
use oxide_ui::preferences::{FooterShown, footer_shown};
use oxide_ui::shortcuts::{
    CheckForUpdates, CloseTerminal, DetachTerminal,
    NewRemoteTerminalPicker as NewRemoteTerminalPickerAction, NewTerminal,
    NewTerminalPicker as NewTerminalPickerAction, NextAttentionTerminal, NextTerminal,
    OpenSettings, PreviousTerminal, QuickOpen, Quit, SETTINGS_OPEN_CONTEXT, SaveAllFiles, SaveFile,
    SearchSettings, SelectTerminal1, SelectTerminal2, SelectTerminal3, SelectTerminal4,
    SelectTerminal5, SelectTerminal6, SelectTerminal7, SelectTerminal8, SelectTerminal9,
    ShortcutsGlobal, SwitchTerminalBranch, TerminalZoomIn, TerminalZoomOut, TerminalZoomReset,
    ToggleFocusMode, ToggleMaximizeHalf, ToggleSidebar, ToggleTools, WORKSPACE_CONTEXT,
};
use oxide_ui::theme::{OxidePalette, OxideTheme};
use oxide_ui::updates::{self, UpdatesGlobal};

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

/// How long the window placement must stay unchanged before it is saved.
const WINDOW_SAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(300);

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
    selected_shell_id: Option<u32>,
    selected_is_ssh: bool,
    selected_running: bool,
    selected_remote_folder: Option<String>,
    selected_project_id: Option<u32>,
    selected_project_name: String,
    selected_project_path: String,
    tools_visible: bool,
    active_tool: Option<RightTool>,
    is_max_code: bool,
    github_context: GithubContext,
}

/// What the Footer shows of each Terminal.
fn footer_terminals(model: &WorkspaceModel) -> Vec<FooterTerminal> {
    model
        .tabs
        .iter()
        .map(|tab| FooterTerminal {
            tab_id: tab.id,
            shell_id: tab.shell_id,
            title: terminal_display_title(tab).into(),
            working: tab.status == Some(TerminalStatus::Working),
        })
        .collect()
}

/// The restart hook the shell gives to the update glue: quits through the usual quit flow (which
/// asks about unsaved files and running programs). False when no window could be asked.
///
/// Public so the UI integration tests drive the hook every restart trigger goes through.
pub fn quit_for_restart(cx: &mut App) -> bool {
    cx.windows().into_iter().any(|window| {
        let Some(shell) = workspace_shell_of(&window, cx) else {
            return false;
        };
        let mut asked = false;
        shell.update(cx, |shell, cx| asked = shell.request_quit(cx));
        asked
    })
}

/// The [`WorkspaceShell`] a window shows. `gpui_kit`'s `Root` wraps it in a window opened the
/// production way, so that root is unwrapped first; a window opened straight at the shell (a test
/// harness or a dialog) is the fallback.
fn workspace_shell_of(window: &AnyWindowHandle, cx: &App) -> Option<Entity<WorkspaceShell>> {
    window
        .downcast::<Root>()
        .and_then(|root| {
            root.read(cx)
                .ok()?
                .view()
                .clone()
                .downcast::<WorkspaceShell>()
                .ok()
        })
        .or_else(|| {
            window
                .downcast::<WorkspaceShell>()
                .and_then(|shell| shell.entity(cx).ok())
        })
}

/// Main window shell coordinating the titlebar, sidebar, centre workbench, and right tools dock.
pub struct WorkspaceShell {
    model: Entity<WorkspaceModel>,
    hover: PanelHoverState,
    terminal_views: HashMap<u32, Entity<TerminalSessionView>>,
    code_views: HashMap<CodeTarget, Entity<CodeWorkbenchView>>,
    files_view: Entity<FilesView>,
    issues_view: Entity<IssuesSurface>,
    prs_view: Entity<PullRequestsSurface>,
    settings_view: Option<Entity<SettingsView>>,
    /// What held the focus before Settings opened, to give it back when they close.
    focus_before_settings: Option<WeakFocusHandle>,
    /// What the closing of Settings focused, until the next frame tells whether it is still there.
    returned_focus: Option<WeakFocusHandle>,
    /// What held the focus before the command palette opened.
    focus_before_palette: Option<WeakFocusHandle>,
    menu_bar: Entity<AppMenuBar>,
    footer: Entity<FooterView>,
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
    /// The "Installing oxide-remote…" dialog, closed when the install ends.
    installing_remote_dialog: Option<gpui_kit::component::dialog::DialogId>,
    remote_github_contexts: HashMap<u32, GithubContext>,
    remote_github_query_key: Option<(u32, String, bool)>,
    remote_github_task: Option<gpui_kit::Task<()>>,
    last_synced: Option<LastSyncedChildren>,
    auto_start_terminals: bool,
    focus_handle: FocusHandle,
    terminals_focus_handle: FocusHandle,
    terminals_scroll_handle: ScrollHandle,
    sidebar_focused_item: Option<SidebarFocusItem>,
    /// The Terminals view row a context menu is open for.
    sidebar_menu_row: OpenMenuRow<SidebarFocusItem>,
    sidebar_keyboard_focus_visible: bool,
    sidebar_mouse_clicked: bool,
    right_dock_keyboard_focus_visible: bool,
    sidebar_row_focus_handles: HashMap<SidebarFocusItem, FocusHandle>,
    group_new_focus_handles: HashMap<u32, FocusHandle>,
    ssh_group_new_focus_handles: HashMap<u64, FocusHandle>,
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
                            oxide_core::TerminalFileTarget::Ssh {
                                connection_key,
                                alias,
                                root,
                                path,
                            } => {
                                let endpoint = shell
                                    .model
                                    .read(cx)
                                    .selected_tab()
                                    .and_then(|t| t.ssh.as_ref())
                                    .filter(|s| s.connection_key == connection_key)
                                    .map(|s| s.endpoint.clone())
                                    .unwrap_or_else(|| alias.clone());
                                shell.open_file_in_ssh(
                                    oxide_core::TerminalSshHost {
                                        connection_key,
                                        alias,
                                        endpoint,
                                    },
                                    root,
                                    path,
                                    pin,
                                    window,
                                    cx,
                                );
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

        let shell_weak_git = cx.entity().downgrade();
        files_view.update(cx, |fv, _| {
            fv.set_on_git_statuses_changed(Rc::new(move |statuses, cx| {
                let statuses = statuses.clone();
                let _updated = shell_weak_git.update(cx, |shell, cx| {
                    let Some(target) = shell.model.read(cx).active_code_target() else {
                        return;
                    };
                    if matches!(target, CodeTarget::SshHost(_)) {
                        return;
                    }
                    if let Some(code_view) = shell.code_views.get(&target).cloned() {
                        code_view.update(cx, |cv, cx| {
                            cv.set_git_statuses(statuses, cx);
                        });
                    }
                });
            }));
        });

        let issues_view = cx.new(|cx| IssuesSurface::new(window, cx));
        let prs_view = cx.new(|cx| PullRequestsSurface::new(window, cx));
        {
            let prs_for_issues = prs_view.downgrade();
            let model_for_open_pr = model.clone();
            issues_view.update(cx, |iv, _| {
                iv.set_on_open_pr(Arc::new(move |num, cx| {
                    model_for_open_pr
                        .update(cx, |m, cx| m.switch_tool(RightTool::PullRequests, cx));
                    let _updated = prs_for_issues.update(cx, |pv, cx| pv.open_detail(num, cx));
                }));
            });
            let issues_for_prs = issues_view.downgrade();
            let model_for_open_issue = model.clone();
            prs_view.update(cx, |pv, _| {
                pv.set_on_open_issue(Arc::new(move |num, cx| {
                    model_for_open_issue.update(cx, |m, cx| m.switch_tool(RightTool::Issues, cx));
                    let _updated = issues_for_prs.update(cx, |iv, cx| iv.open_detail(num, cx));
                }));
            });
        }
        let settings_view = None;

        let menu_bar = AppMenuBar::new(cx);
        let menu_bar_for_sub = menu_bar.clone();

        let footer = {
            let shell = cx.entity().downgrade();
            let connect_shell = shell.clone();
            let terminals = footer_terminals(model.read(cx));
            cx.new(|cx| {
                let connect_ssh_host = move |alias, window: &mut Window, cx: &mut App| {
                    let _updated = connect_shell.update(cx, |shell, cx| {
                        shell.connect_ssh_host(alias, window, cx);
                    });
                };
                let select_terminal = move |tab_id, window: &mut Window, cx: &mut App| {
                    let _updated = shell.update(cx, |shell, cx| {
                        shell.show_terminal(tab_id, window, cx);
                    });
                };
                FooterView::new(terminals, select_terminal, connect_ssh_host, cx)
            })
        };

        let _subscriptions = vec![
            cx.subscribe(&model, |this, _, event: &PullRequestOpened, cx| {
                this.prs_view.update(cx, |pv, cx| {
                    // The list is stale too, for going back to it.
                    pv.on_external_pr_mutation(Some(event.project_id), cx);
                    pv.show_pull_request(event.terminal_id, event.project_id, event.number, cx);
                });
            }),
            // The Footer does not read the model, so what it shows of the Terminals is passed on.
            cx.observe(&model, |this, model, cx| {
                let terminals = footer_terminals(model.read(cx));
                this.footer
                    .update(cx, |footer, cx| footer.set_terminals(terminals, cx));
            }),
            cx.observe_in(&model, window, |this, _, window, cx| {
                this.sync_children(window, cx);
                cx.notify();
            }),
            cx.observe(&update_model, |_, _, cx| cx.notify()),
            cx.observe_global::<OxideTheme>(|_, cx| cx.notify()),
            // The *Show footer* switch takes effect at once.
            cx.observe_global::<oxide_ui::preferences::PanelHover>(|_, cx| cx.notify()),
            cx.observe_global::<FooterShown>(|_, cx| cx.notify()),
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
                if !active {
                    this.hover = PanelHoverState::default();
                    this.sync_children(window, cx);
                    cx.notify();
                }
                if active {
                    this.restore_terminal_focus_if_unfocused(window, cx);
                    this.prs_view.update(cx, |pv, cx| pv.poll_if_active(cx));
                }
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                this.schedule_window_save(window, cx);
            }),
            cx.observe_keystrokes(|this, _, window, cx| {
                this.resume_hover_dismissal(window, cx);
                oxide_ui::widgets::set_keyboard_focus_visible(true, cx);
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
            oxide_ui::bridge::bridge_channel(rx, cx, move |this, batches, cx| {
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
            hover: PanelHoverState::default(),
            terminal_views: HashMap::new(),
            code_views: HashMap::new(),
            files_view,
            issues_view,
            prs_view,
            settings_view,
            focus_before_settings: None,
            returned_focus: None,
            focus_before_palette: None,
            menu_bar,
            footer,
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
            installing_remote_dialog: None,
            remote_github_contexts: HashMap::new(),
            remote_github_query_key: None,
            remote_github_task: None,
            last_synced: None,
            auto_start_terminals,
            focus_handle,
            terminals_focus_handle,
            terminals_scroll_handle: ScrollHandle::new(),
            sidebar_focused_item: None,
            sidebar_menu_row: OpenMenuRow::default(),
            sidebar_keyboard_focus_visible: false,
            sidebar_mouse_clicked: false,
            right_dock_keyboard_focus_visible: false,
            sidebar_row_focus_handles: HashMap::new(),
            group_new_focus_handles: HashMap::new(),
            ssh_group_new_focus_handles: HashMap::new(),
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

    /// Saves what must survive a quit: every Code view's session and the window's placement, as
    /// [`Self::on_quit`] does before the quit flow asks about unsaved work.
    fn persist_for_quit(&self, window: &Window, cx: &App) {
        for cv in self.code_views.values() {
            cv.read(cx).persist_session(cx);
        }
        super::window_state::save(window, cx);
    }

    /// Quits Oxide through the same prompt as Cmd-Q, in the window this shell draws in. True only
    /// when this request started the quit flow: false when that window is gone or a quit prompt
    /// is already open, so an in-flight restart quit is not masked as a newly-started one.
    pub fn request_quit(&mut self, cx: &mut Context<Self>) -> bool {
        let model = self.model.clone();
        self.window_handle
            .update(cx, |_, window, cx| {
                self.persist_for_quit(window, cx);
                model.update(cx, |m, cx| m.request_quit(window, cx))
            })
            .unwrap_or(false)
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

    /// Selects a Terminal and brings it in front of Settings and the Code half.
    fn show_terminal(&mut self, tab_id: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| {
            if model.show_settings {
                model.toggle_settings(cx);
            }
            model.select_terminal(tab_id, cx);
            model.reveal_terminal_half(cx);
        });
        if !self.focus_active_terminal(window, cx) {
            self.empty_terminal_focus_handle.focus(window, cx);
        }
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

    pub fn open_file_in_ssh(
        &mut self,
        ssh_host: oxide_core::TerminalSshHost,
        root: String,
        path: String,
        pin: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let code = self.ensure_ssh_code_view(ssh_host, root, cx);
        code.update(cx, |view, cx| {
            view.open_file(path, pin, window, cx);
        });
        self.model.update(cx, |m, cx| m.reveal_code_half(cx));
        cx.notify();
    }

    #[allow(
        clippy::type_complexity,
        reason = "closure matches CodeWorkbenchView::with_reveal_in_files_handler"
    )]
    fn make_reveal_in_files_handler(&self) -> Rc<dyn Fn(String, &mut Window, &mut App)> {
        let model = self.model.clone();
        let files_view = self.files_view.clone();
        Rc::new(move |path, window, cx| {
            model.update(cx, |m, cx| {
                if m.show_settings {
                    m.toggle_settings(cx);
                }
                m.show_sidebar(cx);
            });
            files_view.update(cx, |fv, cx| {
                fv.reveal_file(&path, cx);
                fv.focus(window, cx);
            });
        })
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
        let reveal_model = self.model.clone();
        let reveal_in_files = self.make_reveal_in_files_handler();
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
            .with_external_link_handler(Rc::new(|url, window, cx| {
                open_external_link(&url, window, cx);
            }))
            .with_reveal_code_half_handler(Rc::new(move |cx| {
                reveal_model.update(cx, |m, cx| m.reveal_code_half(cx));
            }))
            .with_reveal_in_files_handler(reveal_in_files)
        });
        self._subscriptions
            .push(cx.observe(&entity, |_, _, cx| cx.notify()));
        self.code_views.insert(key, entity.clone());
        let entity_for_restore = entity.clone();
        let _updated = window_handle.update(cx, |_, window, cx| {
            entity_for_restore.update(cx, |view, cx| {
                view.restore_session(window, cx);
            });
        });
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
        let reveal_model = self.model.clone();
        let reveal_in_files = self.make_reveal_in_files_handler();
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
            .with_external_link_handler(Rc::new(|url, window, cx| {
                open_external_link(&url, window, cx);
            }))
            .with_reveal_code_half_handler(Rc::new(move |cx| {
                reveal_model.update(cx, |m, cx| m.reveal_code_half(cx));
            }))
            .with_reveal_in_files_handler(reveal_in_files)
        });
        self._subscriptions
            .push(cx.observe(&entity, |_, _, cx| cx.notify()));
        self.code_views.insert(key, entity.clone());
        entity
    }

    fn ensure_ssh_code_view(
        &mut self,
        ssh_host: oxide_core::TerminalSshHost,
        root_path: String,
        cx: &mut Context<Self>,
    ) -> Entity<CodeWorkbenchView> {
        let key = CodeTarget::SshHost(ssh_host.connection_key.clone());
        if let Some(existing) = self.code_views.get(&key) {
            existing.update(cx, |v, cx| v.set_root_path(root_path, cx));
            return existing.clone();
        }
        let model = self.model.clone();
        let reveal_model = self.model.clone();
        let reveal_in_files = self.make_reveal_in_files_handler();
        let window_handle = self.window_handle;
        let entity = cx.new(|cx| {
            CodeWorkbenchView::new_ssh(
                ssh_host,
                root_path,
                Rc::new(move |_, cx| {
                    model.update(cx, |m, cx| m.toggle_maximize_half(Half::Code, cx));
                }),
                cx,
            )
            .with_window_handle(window_handle)
            .with_external_link_handler(Rc::new(|url, window, cx| {
                open_external_link(&url, window, cx);
            }))
            .with_reveal_code_half_handler(Rc::new(move |cx| {
                reveal_model.update(cx, |m, cx| m.reveal_code_half(cx));
            }))
            .with_reveal_in_files_handler(reveal_in_files)
        });
        self._subscriptions
            .push(cx.observe(&entity, |_, _, cx| cx.notify()));
        self.code_views.insert(key, entity.clone());
        let entity_for_restore = entity.clone();
        let _updated = window_handle.update(cx, |_, window, cx| {
            entity_for_restore.update(cx, |view, cx| {
                view.restore_session(window, cx);
            });
        });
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

        let auto_start = self.auto_start_terminals && tab.ssh.is_none();
        let tab_ssh = tab.ssh.clone();
        let shell_for_ssh_click = cx.entity().downgrade();
        let entity = cx.new(|cx| {
            let mut view = TerminalSessionView::new(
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
            );
            if tab_ssh.is_some() {
                view.set_ssh(tab_ssh, cx);
            }
            let shell_for_ssh_restart = shell_for_ssh_click.clone();
            view.set_on_ssh_host_click(move |_, window, cx| {
                oxide_core::diag::best_effort(
                    "open ssh hosts from terminal",
                    shell_for_ssh_click.update(cx, |shell, cx| {
                        shell.open_ssh_hosts(window, cx);
                    }),
                );
            });
            view.set_on_restart_ssh_shell(move |connection_key, window, cx| {
                oxide_core::diag::best_effort(
                    "restart ssh shell from terminal",
                    shell_for_ssh_restart.update(cx, |shell, cx| {
                        shell.reconnect_ssh_host(&connection_key, window, cx);
                    }),
                );
            });
            view
        });
        cx.subscribe(
            &entity,
            move |this, _, event: &TerminalStatusChanged, cx| {
                this.model
                    .update(cx, |m, cx| m.set_terminal_status(tab_id, event.0, cx));
            },
        )
        .detach();
        cx.subscribe(&entity, move |this, _, event: &PullRequestSighting, cx| {
            let sighting = event.clone();
            this.model
                .update(cx, |m, cx| m.pull_request_sighted(tab_id, sighting, cx));
        })
        .detach();
        cx.subscribe(&entity, move |this, _, event: &GhPrCommandFinished, cx| {
            this.prs_view.update(cx, |pv, cx| {
                pv.on_external_pr_mutation(event.project_id, cx)
            });
        })
        .detach();
        cx.subscribe(
            &entity,
            move |this, _, event: &SshRemoteSessionAttached, cx| {
                let remote_session_id = event.remote_session_id.clone();
                this.model.update(cx, |m, cx| {
                    m.set_tab_remote_session_id(tab_id, remote_session_id, cx);
                });
            },
        )
        .detach();
        cx.subscribe_in(
            &entity,
            window,
            move |this, _, event: &SshShellEnded, window, cx| {
                this.handle_unexpected_ssh_drop(tab_id, &event.connection_key, window, cx);
            },
        )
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
        let (terminal_id, folder, ssh_host, busy) = {
            let model = self.model.read(cx);
            match model.selected_tab() {
                Some(tab) => {
                    let folder = if tab.ssh.is_some() {
                        model.remote_folder(tab.id).map(str::to_owned)
                    } else {
                        tab.folder.clone()
                    };
                    (
                        tab.shell_id,
                        tab.shell_id.and(folder),
                        tab.ssh.clone(),
                        tab.running.is_some(),
                    )
                }
                None => (None, None, None, false),
            }
        };
        let open: Vec<u32> = self
            .model
            .read(cx)
            .tabs
            .iter()
            .filter_map(|tab| tab.shell_id)
            .collect();
        self.files_view.update(cx, |fv, cx| {
            fv.retain_terminals(&open);
            fv.set_terminal(terminal_id, folder, ssh_host, busy, cx);
        });
    }

    fn sync_children(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.restore_focus_if_hidden(window, cx);
        self.sync_sidebar_focus_handles(window, cx);
        self.sync_files_view(cx);
        let (
            tab_ids,
            selected_tab,
            selected_remote_folder,
            selected_project,
            active_target,
            show_tools,
            show_settings,
            active_tool,
            is_max_code,
        ) = {
            let m = self.model.read(cx);
            let ids: Vec<u32> = m.tabs.iter().map(|t| t.id).collect();
            let sel_tab = m.selected_tab().cloned();
            let remote_folder = sel_tab
                .as_ref()
                .and_then(|t| m.remote_folder(t.id).map(str::to_owned));
            let proj = m.selected_project().cloned();
            let target = m.active_code_target();
            let max_code = target
                .as_ref()
                .is_some_and(|t| m.layout_for_target(t).maximized == Some(Half::Code));
            (
                ids,
                sel_tab,
                remote_folder,
                proj,
                target,
                m.show_tools(),
                m.show_settings,
                m.active_tool(),
                max_code,
            )
        };
        let selected_shell_id = selected_tab.as_ref().and_then(|t| t.shell_id);
        let selected_is_ssh = selected_tab.as_ref().is_some_and(|t| t.ssh.is_some());
        let selected_running = selected_tab.as_ref().is_some_and(|t| t.running.is_some());
        let github_context = if let Some(project) = selected_project.as_ref() {
            self.remote_github_query_key = None;
            self.remote_github_task = None;
            GithubContext::Project(project.id)
        } else if selected_is_ssh {
            if let Some(shell_id) = selected_shell_id {
                let query_key = (
                    shell_id,
                    selected_remote_folder.clone().unwrap_or_default(),
                    selected_running,
                );
                if self.remote_github_query_key.as_ref() != Some(&query_key) {
                    self.remote_github_query_key = Some(query_key);
                    self.resolve_remote_github_context(shell_id, cx);
                }
                self.remote_github_contexts
                    .get(&shell_id)
                    .cloned()
                    .unwrap_or(GithubContext::RemoteUnlinked)
            } else {
                self.remote_github_query_key = None;
                self.remote_github_task = None;
                GithubContext::RemoteUnlinked
            }
        } else {
            self.remote_github_query_key = None;
            self.remote_github_task = None;
            GithubContext::None
        };
        let tools_visible = (show_tools || self.hover.shows(Side::Tools)) && !show_settings;
        let snapshot = LastSyncedChildren {
            tab_ids: tab_ids.clone(),
            selected_tab_id: selected_tab.as_ref().map(|t| t.id),
            selected_shell_id,
            selected_is_ssh,
            selected_running,
            selected_remote_folder,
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
            github_context: github_context.clone(),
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
        let terminal_id = self.model.read(cx).selected_tab_id;
        if let Some(project) = selected_project {
            let pid = project.id;
            let cv = self.ensure_code_view(pid, project.path, cx);
            cv.update(cx, |v, cx| v.set_maximized_code(is_max_code, cx));
        } else if let Some(cv) = active_target.as_ref().and_then(|t| self.code_views.get(t)) {
            cv.update(cx, |v, cx| v.set_maximized_code(is_max_code, cx));
        }
        self.issues_view.update(cx, |iv, cx| {
            iv.set_github_context(terminal_id, &github_context, cx);
        });
        self.prs_view.update(cx, |pv, cx| {
            pv.set_github_context(terminal_id, &github_context, cx);
        });
    }

    fn resolve_remote_github_context(&mut self, shell_id: u32, cx: &mut Context<Self>) {
        if !cx.has_global::<oxide_ui::bridge::CoreGlobal>() {
            return;
        }
        self.remote_github_task = Some(run_core(
            cx,
            move |core| core.terminal_github_repo(shell_id),
            move |this, result, cx| {
                this.remote_github_task = None;
                let next_ctx = match result {
                    Ok(Some(slug)) => {
                        GithubProjectCache::prefetch_for_target(
                            GithubTarget::RemoteRepo(slug.clone()),
                            cx,
                        );
                        GithubContext::RemoteRepo(slug)
                    }
                    Ok(None) | Err(_) => GithubContext::RemoteUnlinked,
                };
                if this.remote_github_contexts.get(&shell_id) == Some(&next_ctx) {
                    return;
                }
                this.remote_github_contexts
                    .insert(shell_id, next_ctx.clone());
                let active_tab = this.model.read(cx).selected_tab().cloned();
                if let Some(tab) = active_tab
                    && tab.ssh.is_some()
                    && tab.shell_id == Some(shell_id)
                {
                    let tab_id = Some(tab.id);
                    this.issues_view.update(cx, |iv, cx| {
                        iv.set_github_context(tab_id, &next_ctx, cx);
                    });
                    this.prs_view.update(cx, |pv, cx| {
                        pv.set_github_context(tab_id, &next_ctx, cx);
                    });
                }
                cx.notify();
            },
        ));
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
        self.open_terminal_picker_with_mode(false, window, cx);
    }

    fn open_new_remote_terminal_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_terminal_picker_with_mode(true, window, cx);
    }

    fn open_terminal_picker_with_mode(
        &mut self,
        remote_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prior_focus = window.focused(cx).filter(|fh| fh != &self.focus_handle);
        let confirmed = Arc::new(AtomicBool::new(false));
        let model = self.model.read(cx);
        let projects = if remote_only {
            Vec::new()
        } else {
            model.projects.clone()
        };
        let current_project = if remote_only {
            None
        } else {
            model.selected_project().map(|p| p.id)
        };
        let current_ssh_key = model
            .selected_tab()
            .and_then(|t| t.ssh.as_ref().map(|s| s.connection_key.clone()));
        let core = Arc::clone(&oxide_ui::bridge::CoreGlobal::read(cx).core);
        let connected_keys: std::collections::HashSet<String> = core
            .connected_ssh_hosts()
            .into_iter()
            .map(|c| c.connection_key)
            .collect();
        let mut ssh_hosts = Vec::new();
        if let Ok(oxide_hosts) = core.oxide_ssh_hosts() {
            for host in oxide_hosts {
                let target = oxide_core::SshHostTarget::Oxide(host.alias.clone());
                let connection_key = target.connection_key();
                let user = host
                    .user
                    .as_deref()
                    .map_or_else(String::new, |u| format!("{u}@"));
                let detail = if host.port == 22 {
                    format!("{user}{}", host.address)
                } else {
                    format!("{user}{}:{}", host.address, host.port)
                };
                ssh_hosts.push(PickerSshHost {
                    connected: connected_keys.contains(&connection_key),
                    target,
                    connection_key,
                    alias: host.alias,
                    detail,
                });
            }
        }
        for host in core.ssh_config_hosts() {
            let target = oxide_core::SshHostTarget::Config(host.alias.clone());
            let connection_key = target.connection_key();
            let detail = match (&host.user, &host.hostname, host.port) {
                (Some(u), Some(h), Some(p)) if p != 22 => format!("{u}@{h}:{p}"),
                (Some(u), Some(h), _) => format!("{u}@{h}"),
                (None, Some(h), Some(p)) if p != 22 => format!("{h}:{p}"),
                (None, Some(h), _) => h.clone(),
                _ => "SSH config".to_string(),
            };
            ssh_hosts.push(PickerSshHost {
                connected: connected_keys.contains(&connection_key),
                target,
                connection_key,
                alias: host.alias,
                detail,
            });
        }
        let current_ssh_info = if remote_only {
            self.model.read(cx).selected_tab().and_then(|t| {
                t.ssh.as_ref().and_then(|s| {
                    connected_keys
                        .contains(&s.connection_key)
                        .then(|| (s.connection_key.clone(), s.alias.clone()))
                })
            })
        } else {
            None
        };
        let model_home = self.model.clone();
        let model_proj = self.model.clone();
        let shell_home_ssh = cx.entity().downgrade();
        let shell_remote_proj = cx.entity().downgrade();
        let shell_ssh = cx.entity().downgrade();
        let home_ssh_key = current_ssh_info.as_ref().map(|(k, _)| k.clone());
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
        let confirmed_remote_proj = Arc::clone(&confirmed);
        let confirmed_ssh = Arc::clone(&confirmed);
        let callbacks = PickerCallbacks {
            on_open_home: Rc::new(move |window, cx| {
                confirmed_home.store(true, Ordering::Relaxed);
                if let Some(ref key) = home_ssh_key {
                    let _updated = shell_home_ssh.update(cx, |shell, cx| {
                        shell.open_ssh_terminal_in_folder(key, None, window, cx);
                    });
                } else {
                    model_home.update(cx, |m, cx| m.open_terminal(None, cx));
                }
            }),
            on_open_project: Rc::new(move |project, _, cx| {
                confirmed_proj.store(true, Ordering::Relaxed);
                model_proj.update(cx, |m, cx| {
                    // A cloned or created Project is not among the picker's Projects.
                    let id = project.id;
                    if let Some(existing) = m.projects.iter_mut().find(|p| p.id == id) {
                        *existing = project;
                    } else {
                        m.projects.push(project);
                    }
                    m.open_terminal_for_project(id, cx);
                });
            }),
            on_open_ssh_host: Rc::new(move |target, window, cx| {
                confirmed_ssh.store(true, Ordering::Relaxed);
                let _updated = shell_ssh.update(cx, |shell, cx| {
                    shell.connect_ssh_host_with_options(
                        target,
                        oxide_core::SshConnectOptions {
                            remote_daemon_install: oxide_core::RemoteDaemonInstallPolicy::Prompt,
                            ..Default::default()
                        },
                        window,
                        cx,
                    );
                });
            }),
            on_cancel: Rc::clone(&restore_on_cancel),
        };
        let picker = cx.new(|cx| {
            let mut p = NewTerminalPicker::new(
                projects,
                ssh_hosts,
                current_project,
                current_ssh_key,
                callbacks,
                window,
                cx,
            );
            if let Some((ref key, ref alias)) = current_ssh_info {
                let key_cb = key.clone();
                p.set_remote_mode(
                    alias.clone(),
                    true,
                    move |project, window, cx| {
                        confirmed_remote_proj.store(true, Ordering::Relaxed);
                        let _updated = shell_remote_proj.update(cx, |shell, cx| {
                            shell.open_ssh_terminal_in_folder(
                                &key_cb,
                                Some(project.path),
                                window,
                                cx,
                            );
                        });
                    },
                    cx,
                );
            }
            p
        });
        if let Some((key, _)) = current_ssh_info {
            let picker_weak = picker.downgrade();
            run_core(
                cx,
                move |core| core.list_remote_ssh_projects(&key),
                move |_, result, cx| {
                    let projects = result.unwrap_or_default();
                    let _updated = picker_weak.update(cx, |p, cx| {
                        p.set_remote_projects(projects, cx);
                    });
                },
            )
            .detach();
        }
        let picker_for_dialog = picker.clone();
        let dialog_id = window.open_dialog(cx, move |dialog, _, _| {
            let on_close_restore = Rc::clone(&restore_on_cancel);
            dialog
                .title("New Terminal")
                .w(px(520.0))
                // `NewTerminalPicker` handles Enter itself and closes via `close_dialog_slot`;
                // suppress GPUI Kit 1.1's host fallback (`confirm_unclaimed_enter`) so pressing
                // Enter in the filter input does not close the dialog mid-navigation.
                .on_ok(|_, _, _| false)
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
        let Some(shown_title) = self
            .model
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(terminal_display_title)
        else {
            return;
        };
        self.rename_from_sidebar = from_sidebar;
        self.rename_was_focused = false;
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Terminal name");
            s.set_value(shown_title, window, cx);
            let len = s.value().len();
            s.set_selected_range(0..len, cx);
            s
        });
        // The single-line input strips line breaks, so compare with what it holds.
        let prefilled = input.read(cx).value();
        let sub = cx.subscribe_in(
            &input,
            window,
            move |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => {
                    let next = state.read(cx).value();
                    // An untouched title is no rename: the row keeps following its program.
                    if next != prefilled {
                        this.model
                            .update(cx, |m, cx| m.rename_terminal(tab_id, &next, cx));
                    }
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

    /// Esc where nothing closer took it: Settings do their own step back, and anything else but a
    /// Terminal gives the focus back to the workspace.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.model.read(cx).show_settings {
            let settings = self.ensure_settings_view(window, cx);
            if !settings.update(cx, |settings, cx| settings.step_back(window, cx)) {
                self.close_settings(window, cx);
            }
            return true;
        }
        let terminal_focused = self
            .active_terminal_view(cx)
            .is_some_and(|terminal| terminal.read(cx).has_input_focus(window, cx));
        if !terminal_focused {
            self.restore_workspace_focus(window, cx);
        }
        !terminal_focused
    }

    fn on_toggle_focus_mode(
        &mut self,
        _: &ToggleFocusMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hover = PanelHoverState::default();
        self.model.update(cx, |m, cx| m.toggle_focus_mode(cx));
        self.restore_workspace_focus(window, cx);
    }

    fn on_toggle_sidebar(
        &mut self,
        _: &ToggleSidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.update(cx, |m, cx| {
            if m.panel_layout(window.viewport_size().width.into())
                .sidebar_visible
            {
                m.toggle_sidebar(cx);
            } else {
                m.show_sidebar(cx);
            }
        });
    }

    fn on_toggle_tools(&mut self, _: &ToggleTools, window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            if m.panel_layout(window.viewport_size().width.into())
                .tools_visible
            {
                m.toggle_tools(cx);
            } else {
                m.select_tool(m.active_tool(), cx);
            }
        });
    }

    pub(super) fn ensure_settings_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SettingsView> {
        if let Some(sv) = &self.settings_view {
            return sv.clone();
        }
        let shell_weak_close = cx.entity().downgrade();
        let shell_weak_code = cx.entity().downgrade();
        let settings_view = cx.new(|cx| {
            SettingsView::new(
                Rc::new(move |window, cx| {
                    let _updated =
                        shell_weak_close.update(cx, |shell, cx| shell.close_settings(window, cx));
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
        let shell_weak_projects = cx.entity().downgrade();
        let footer = self.footer.clone();
        settings_view.update(cx, |sv, _| {
            sv.set_footer(footer.into());
            sv.set_on_projects_changed(Rc::new(move |projects, cx| {
                let _updated = shell_weak_projects.update(cx, |shell, cx| {
                    shell.model.update(cx, |m, cx| {
                        m.projects = projects;
                        cx.notify();
                    });
                });
            }));
        });
        self.settings_view = Some(settings_view.clone());
        settings_view
    }

    fn on_open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).show_settings {
            self.close_settings(window, cx);
        } else {
            self.open_settings(|_, _, _| {}, window, cx);
        }
    }

    /// Opens Settings, if they are not open yet, and lets `show` pick what they show.
    pub(super) fn open_settings(
        &mut self,
        show: impl FnOnce(&mut SettingsView, &mut Window, &mut Context<SettingsView>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = self.ensure_settings_view(window, cx);
        let before_palette = self.focus_before_palette.take();
        if !self.model.read(cx).show_settings {
            self.focus_before_settings = if self.focus_in_workspace(window, cx) {
                window.focused(cx).map(|focus| focus.downgrade())
            } else {
                before_palette
            };
            self.model.update(cx, |model, cx| model.toggle_settings(cx));
            settings.update(cx, |settings, cx| settings.opened(window, cx));
        }
        settings.update(cx, |settings, cx| {
            show(settings, window, cx);
            settings.focus(window, cx);
        });
    }

    /// Closes Settings and gives the focus back to what held it before.
    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| {
            if model.show_settings {
                model.toggle_settings(cx);
            }
        });
        let before = self
            .focus_before_settings
            .take()
            .and_then(|focus| focus.upgrade());
        match before {
            Some(focus) => {
                focus.focus(window, cx);
                self.returned_focus = Some(focus.downgrade());
            }
            None => self.restore_workspace_focus(window, cx),
        }
    }

    /// What held the focus before Settings may be gone by the time they close: a closed Terminal, a
    /// name being edited, a menu. The focus then goes where typing works.
    fn check_returned_focus(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(returned) = self.returned_focus.take() else {
            return;
        };
        // Runs once this frame is drawn, which is when the focus can be found missing.
        cx.defer_in(window, move |this, window, cx| {
            let drawn = returned
                .upgrade()
                .is_some_and(|focus| focus.is_rendered(window));
            if !drawn && !this.model.read(cx).show_settings {
                this.restore_workspace_focus(window, cx);
            }
        });
    }

    fn on_search_settings(
        &mut self,
        _: &SearchSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(settings) = &self.settings_view {
            settings.update(cx, |settings, cx| settings.focus_search(window, cx));
        }
    }

    fn on_check_for_updates(
        &mut self,
        _: &CheckForUpdates,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings(SettingsView::show_updates, window, cx);
        updates::check_now(cx);
    }

    fn on_quick_open(&mut self, _: &QuickOpen, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.model.read(cx).active_code_target();
        let code_view = match target {
            Some(CodeTarget::Project(pid)) => {
                let path = self
                    .model
                    .read(cx)
                    .projects
                    .iter()
                    .find(|p| p.id == pid)
                    .map(|p| p.path.clone());
                path.map(|p| self.ensure_code_view(pid, p, cx))
            }
            Some(CodeTarget::Folder(root)) => Some(self.ensure_folder_code_view(root, cx)),
            Some(CodeTarget::SshHost(key)) => {
                if let Some(existing) = self.code_views.get(&CodeTarget::SshHost(key.clone())) {
                    Some(existing.clone())
                } else {
                    let info = self.model.read(cx).selected_tab().and_then(|tab| {
                        let ssh = tab.ssh.clone()?;
                        if ssh.connection_key != key {
                            return None;
                        }
                        let root = tab.folder.clone().unwrap_or_else(|| ".".to_string());
                        Some((ssh, root))
                    });
                    info.map(|(ssh, root)| self.ensure_ssh_code_view(ssh, root, cx))
                }
            }
            None => None,
        };
        if let Some(cv) = code_view {
            cv.update(cx, |view, cx| view.toggle_quick_open(window, cx));
        }
    }

    fn on_new_terminal(&mut self, _: &NewTerminal, window: &mut Window, cx: &mut Context<Self>) {
        let ssh_key = self
            .model
            .read(cx)
            .selected_tab()
            .and_then(|t| t.ssh.as_ref().map(|s| s.connection_key.clone()));
        if let Some(key) = ssh_key {
            self.open_ssh_terminal_on_host(&key, window, cx);
            return;
        }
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

    fn on_new_remote_terminal_picker(
        &mut self,
        _: &NewRemoteTerminalPickerAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_new_remote_terminal_picker(window, cx);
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

    fn on_detach_terminal(
        &mut self,
        _: &DetachTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_id) = self.model.read(cx).selected_tab_id else {
            return;
        };
        self.detach_terminal_by_id(tab_id, window, cx);
    }

    pub(super) fn detach_terminal_by_id(
        &mut self,
        tab_id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(shell_id) = self
            .terminal_views
            .get(&tab_id)
            .and_then(|view| view.read(cx).shell_id())
        else {
            window.push_notification("This terminal is not a persistent remote session.", cx);
            return;
        };
        let model = self.model.clone();
        oxide_ui::bridge::run_core_in(
            window,
            cx,
            move |core| core.detach_terminal(shell_id),
            move |this: &mut Self, result, window, cx| match result {
                Ok(true) => {
                    this.terminal_views.remove(&tab_id);
                    model.update(cx, |m, cx| {
                        m.tabs.retain(|t| t.id != tab_id);
                        if m.selected_tab_id == Some(tab_id) {
                            m.selected_tab_id = m.tabs.first().map(|t| t.id);
                        }
                        let storage = oxide_ui::bridge::CoreGlobal::read(cx).storage.clone();
                        m.persist_session(&storage);
                        cx.notify();
                    });
                    window.push_notification("Detached from SSH session.", cx);
                }
                Ok(false) => {
                    window.push_notification(
                        "Cannot detach: this terminal is not running under oxide-remote.",
                        cx,
                    );
                }
                Err(err) => window.push_notification(err.to_string(), cx),
            },
        )
        .detach();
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
        self.persist_for_quit(window, cx);
        self.model.update(cx, |m, cx| m.request_quit(window, cx));
    }

    fn on_terminal_zoom_in(&mut self, _: &TerminalZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        oxide_ui::theme::zoom_terminal_font(Some(1), cx);
        cx.notify();
    }

    fn on_terminal_zoom_out(
        &mut self,
        _: &TerminalZoomOut,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        oxide_ui::theme::zoom_terminal_font(Some(-1), cx);
        cx.notify();
    }

    fn on_terminal_zoom_reset(
        &mut self,
        _: &TerminalZoomReset,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        oxide_ui::theme::zoom_terminal_font(None, cx);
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
            .gap_8()
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(
                        Icon::empty()
                            .path("status-icons/oxide-mark.svg")
                            .size(px(64.0))
                            .text_color(palette.text_muted),
                    )
                    .child(
                        gpui_kit::svg()
                            .path("status-icons/oxide-wordmark.svg")
                            .w(px(64.0 * 1138.7 / 576.0))
                            .h(px(64.0))
                            .text_color(palette.text_muted),
                    ),
            )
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
            let content = v_flex()
                .id("workspace-settings-centre")
                .test_support()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(cx.theme().background);
            return match self.settings_view.clone() {
                Some(sv) => content.child(sv.cached(StyleRefinement::default().size_full())),
                None => content,
            };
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
                            .child(render_tool_tab(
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
                            .child(render_tool_tab(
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
        let active_tool = m.active_tool();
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
        let issues_tab_focused = oxide_ui::widgets::is_keyboard_focus_visible(cx)
            && self.issues_tab_focus_handle.is_focused(window);
        let prs_tab_focused = oxide_ui::widgets::is_keyboard_focus_visible(cx)
            && self.prs_tab_focus_handle.is_focused(window);
        let issues_tab_fh_for_prs = self.issues_tab_focus_handle.clone();
        let prs_tab_fh_for_issues = self.prs_tab_focus_handle.clone();
        let show_right_dock_ring = oxide_ui::widgets::is_keyboard_focus_visible(cx)
            && self.right_dock_keyboard_focus_visible
            && match active_tool {
                RightTool::Issues => self.issues_view.read(cx).focus_handle().is_focused(window),
                RightTool::PullRequests => self.prs_view.read(cx).focus_handle().is_focused(window),
            };

        v_flex()
            .id("workspace-tools-dock")
            .test_support()
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .bg(cx.theme().background)
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.right_dock_keyboard_focus_visible {
                        this.right_dock_keyboard_focus_visible = false;
                        cx.notify();
                    }
                }),
            )
            .when(show_right_dock_ring, |dock| {
                dock.child(
                    div()
                        .id("workspace-tools-dock-focus-ring")
                        .absolute()
                        .inset_0()
                        .border_1()
                        .border_color(palette.focus_ring),
                )
            })
            .child(
                h_flex()
                    .w_full()
                    .h(px(36.0))
                    .gap_1()
                    .items_stretch()
                    .bg(cx.theme().tab_bar)
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(render_tool_tab_with(
                        "dock-tab-issues",
                        LucideIcon::CircleDot,
                        RightTool::Issues.label(),
                        active_tool == RightTool::Issues,
                        &palette,
                        cx,
                        Some((
                            self.issues_tab_focus_handle.clone(),
                            issues_tab_focused,
                            Box::new(move |ev: &KeyDownEvent, window, cx| {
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
                                                m.switch_tool(RightTool::Issues, cx)
                                            });
                                        }
                                        issues_view_focus.update(cx, |v, cx| v.focus(window, cx));
                                        cx.stop_propagation();
                                    }
                                    _ => {}
                                }
                            }),
                        )),
                        move |cx| {
                            if active_tool == RightTool::Issues {
                                issues_view_reset.update(cx, |v, cx| v.reset_to_list(cx));
                            } else {
                                model_issues
                                    .update(cx, |m, cx| m.switch_tool(RightTool::Issues, cx));
                            }
                        },
                    ))
                    .child(render_tool_tab_with(
                        "dock-tab-prs",
                        LucideIcon::GitPullRequest,
                        RightTool::PullRequests.label(),
                        active_tool == RightTool::PullRequests,
                        &palette,
                        cx,
                        Some((
                            self.prs_tab_focus_handle.clone(),
                            prs_tab_focused,
                            Box::new(move |ev: &KeyDownEvent, window, cx| {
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
                                                m.switch_tool(RightTool::PullRequests, cx)
                                            });
                                        }
                                        prs_view_focus.update(cx, |v, cx| v.focus(window, cx));
                                        cx.stop_propagation();
                                    }
                                    _ => {}
                                }
                            }),
                        )),
                        move |cx| {
                            if active_tool == RightTool::PullRequests {
                                prs_view_reset.update(cx, |v, cx| v.reset_to_list(cx));
                            } else {
                                model_prs
                                    .update(cx, |m, cx| m.switch_tool(RightTool::PullRequests, cx));
                            }
                        },
                    )),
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
        self.prepare_preview(window, cx);
        self.restore_focus_if_hidden(window, cx);
        self.sync_sidebar_focus_handles(window, cx);
        let viewport_width: f32 = window.viewport_size().width.into();
        let m = self.model.read(cx);
        let layout = m.panel_layout(viewport_width);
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
        let update_restarting = update_state.restarting;
        let update_tooltip = if update_restarting {
            "Oxide is restarting into the update"
        } else if update_restart_ready {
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
        let shell_for_sidebar = cx.entity().downgrade();
        let shell_for_settings_toggle = cx.entity().downgrade();
        let shell_for_dock = cx.entity().downgrade();
        let model_dismiss = self.model.clone();
        let model_close = self.model.clone();
        let model_drag_sidebar = self.model.clone();
        let model_drag_tools = self.model.clone();
        let model_drag_split = self.model.clone();

        if settings_open && self.settings_view.is_none() {
            let _ = self.ensure_settings_view(window, cx);
        }

        if (sidebar_visible || self.hover.shows(Side::Sidebar) || settings_open) && footer_shown(cx)
        {
            let width = if settings_open {
                navigation_text_width(cx)
            } else {
                layout.sidebar.value
            };
            self.footer
                .update(cx, |footer, cx| footer.set_width(width, cx));
        }

        self.check_returned_focus(window, cx);

        let mut key_context = KeyContext::default();
        key_context.add(WORKSPACE_CONTEXT);
        if settings_open {
            key_context.add(SETTINGS_OPEN_CONTEXT);
        }

        v_flex()
            .id("oxide-workspace-root")
            .key_context(key_context)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(Self::on_toggle_focus_mode))
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_toggle_tools))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_search_settings))
            .on_action(cx.listener(Self::on_check_for_updates))
            .on_action(cx.listener(Self::on_quick_open))
            .on_action(cx.listener(Self::on_command_palette))
            .on_action(cx.listener(Self::on_new_terminal))
            .on_action(cx.listener(Self::on_new_terminal_picker))
            .on_action(cx.listener(Self::on_new_remote_terminal_picker))
            .on_action(cx.listener(Self::on_close_terminal))
            .on_action(cx.listener(Self::on_detach_terminal))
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
                    if this.escape(window, cx) {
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
                    if this.escape(window, cx) {
                        cx.stop_propagation();
                    }
                }
            }))
            .child(
                gpui_kit::canvas(
                    |_, _, _| {},
                    |_, _, window, _| {
                        window.on_mouse_event(|_: &gpui_kit::MouseDownEvent, phase, _, cx| {
                            if phase == gpui_kit::DispatchPhase::Capture {
                                oxide_ui::widgets::set_keyboard_focus_visible(false, cx);
                            }
                        });
                    },
                )
                .size_0(),
            )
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
                    update_restarting,
                    update_tooltip: Some(update_tooltip),
                    menu_bar: if cfg!(target_os = "macos") {
                        None
                    } else {
                        Some(self.menu_bar.clone())
                    },
                    on_toggle_sidebar: Box::new(move |window, cx| {
                        let _updated = shell_for_sidebar.update(cx, |shell, cx| {
                            shell.on_toggle_sidebar(&ToggleSidebar, window, cx);
                        });
                    }),
                    on_toggle_settings: Box::new(move |window, cx| {
                        let _updated = shell_for_settings_toggle.update(cx, |shell, cx| {
                            shell.on_open_settings(&OpenSettings, window, cx);
                        });
                    }),
                    on_toggle_dock: Box::new(move |window, cx| {
                        let _updated = shell_for_dock.update(cx, |shell, cx| {
                            shell.on_toggle_tools(&ToggleTools, window, cx);
                        });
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
                    .relative()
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
                    })
                    .when(
                        !settings_open && (!sidebar_visible || !dock_visible),
                        |row| row.child(self.edge_listener(layout, cx)),
                    )
                    .children(self.panel_preview(layout, window, cx)),
            )
    }
}

type ToolTabKeyHandler = Box<dyn Fn(&KeyDownEvent, &mut Window, &mut App) + 'static>;

fn render_tool_tab(
    id: &'static str,
    icon: LucideIcon,
    label: &'static str,
    active: bool,
    palette: &OxidePalette,
    cx: &App,
    on_select: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    render_tool_tab_with(id, icon, label, active, palette, cx, None, on_select)
}

#[allow(clippy::too_many_arguments)]
fn render_tool_tab_with(
    id: &'static str,
    icon: LucideIcon,
    label: &'static str,
    active: bool,
    palette: &OxidePalette,
    cx: &App,
    focus: Option<(FocusHandle, bool, ToolTabKeyHandler)>,
    on_select: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    let element_hover = palette.element_hover;
    let element_active = palette.element_active;
    let focus_ring = palette.focus_ring;
    h_flex()
        .id(id)
        .test_support()
        .px_3()
        .items_center()
        .cursor_pointer()
        .border_b_2()
        .border_color(if active {
            palette.text_accent
        } else {
            cx.theme().transparent
        })
        .when_some(focus, |el, (fh, focused, on_key)| {
            el.track_focus(&fh)
                .tab_index(0)
                .tab_stop(true)
                .when(focused, |s| s.bg(element_hover).border_color(focus_ring))
                .on_key_down(move |ev, window, cx| on_key(ev, window, cx))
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
        .child(
            h_flex()
                .id(gpui_kit::SharedString::from(format!("{id}-content")))
                .test_support()
                .gap_1p5()
                .items_center()
                .child(Icon::new(icon).size(px(16.0)))
                .child(label),
        )
}

/// Returns whether `rel` inside `project_id` can be opened in Oxide's Code pane (text, dual-mode
/// preview, or raster image); binary/unsupported files fall back to the OS default application.
fn is_supported_code_file(core: &oxide_core::Core, project_id: u32, rel: &str) -> bool {
    let cap = oxide_code_ui::preview::preview_capability(rel, None);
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
    #[gpui_kit::test]
    fn a_pull_request_link_printed_in_a_terminal_opens_its_dock(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo_dir = temp.path().join("repo");
        let bin_dir = temp.path().join("bin");
        std::fs::create_dir_all(&repo_dir).expect("create repo");
        std::fs::create_dir_all(&bin_dir).expect("create bin");
        let gh = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide-core/fixtures/gh");
        for file in ["gh", "gh.cmd", "gh.py"] {
            std::fs::copy(gh.join(file), bin_dir.join(file)).expect("copy fake gh");
        }
        std::fs::write(
            bin_dir.join("state.json"),
            r#"{"auth":"ok","prs":{"a":{"number":7,"title":"PR","state":"OPEN","author":{"login":"me"},"createdAt":"2099-01-01T00:00:00Z","url":"https://github.com/fake/repo/pull/7"}}}"#,
        )
        .expect("write gh state");

        let core = Arc::new(Core::open(temp.path().join("home")).expect("open core"));
        core.set_gh_search_path(Some(vec![bin_dir]));
        let project = core
            .add_project(repo_dir.to_str().expect("utf8 path"))
            .expect("add project");
        cx.executor().allow_parking();
        cx.update(|cx| crate::init_app(&core, crate::UiStorage::in_memory(), cx));
        let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
        let model = window.update(|_, cx| shell.read(cx).model().clone());
        let tab = model.update(window, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("tab")
        });
        window.run_until_parked();
        let view = window.update(|_, cx| shell.read(cx).terminal_views[&tab].clone());

        view.update(window, |v, cx| {
            v.run_command_for_test(
                "gh pr create --fill",
                "https://github.com/fake/repo/pull/7\r\n",
                cx,
            );
        });
        window
            .executor()
            .advance_clock(std::time::Duration::from_secs(1));
        window.run_until_parked();

        assert!(model.read_with(window, |m, _| m.show_tools()));
        let prs = window.update(|_, cx| shell.read(cx).prs_view().clone());
        assert_eq!(prs.read_with(window, |p, _| p.open_number()), Some(7));
    }

    /// Opens the shell the way `gpui_kit::open_window` mounts it in production: the component
    /// dialogs the quit flow opens attach to that `Root`-wrapped window.
    fn open_shell_window(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<WorkspaceShell>) {
        use std::future::Future as _;
        let task = cx.update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
            })
        });
        cx.run_until_parked();
        let mut task = std::pin::pin!(task);
        match task
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        {
            std::task::Poll::Ready(res) => res.expect("open test window"),
            std::task::Poll::Pending => panic!("open_window task did not finish"),
        }
    }

    #[gpui_kit::test]
    fn request_quit_persists_code_sessions_and_window_placement(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo_dir = temp.path().join("repo");
        std::fs::create_dir_all(&repo_dir).expect("create repo");
        std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write file");
        let core = Arc::new(Core::open(temp.path().join("home")).expect("open core"));
        let project = core
            .add_project(repo_dir.to_str().expect("utf8 path"))
            .expect("add project");
        let storage = crate::UiStorage::in_memory();
        cx.update(|cx| crate::init_app(&core, storage.clone(), cx));
        cx.executor().allow_parking();
        let (handle, shell) = open_shell_window(cx);
        let mut window = VisualTestContext::from_window(handle, cx);

        // The Code tab gives the session something to persist; the dirty file keeps the quit
        // flow at its confirmation modal instead of quitting outright.
        core.set_editor_dirty("unsaved-file-1".into(), true);
        window.update(|win, cx| {
            shell.update(cx, |s, cx| {
                s.open_file_in_project(project.id, "main.rs".to_string(), false, win, cx);
            });
        });
        cx.run_until_parked();
        window.update(|_, cx| {
            let view = shell
                .read(cx)
                .code_view_for_project(project.id)
                .expect("code view for the project");
            assert!(
                view.read(cx).has_open_tabs(),
                "the Code view has an open tab"
            );
        });

        // `request_quit` updates the window itself, which fails re-entrantly inside one (see
        // `oxide_ui::updates::restart_with`), so it is driven from outside any window update.
        assert!(
            cx.update(|cx| shell.update(cx, |s, cx| s.request_quit(cx))),
            "the first quit request starts the quit flow"
        );
        cx.run_until_parked();

        assert!(
            CodeWorkbenchView::saved_code_session(&storage, &project.id.to_string()).is_some(),
            "quitting persists the Code session"
        );
        let saved = storage
            .read::<crate::workspace::window_state::SavedWindow>(oxide_ui::storage::keys::WINDOW)
            .expect("quitting persists the window placement");
        let bounds = window.update(|w, _| w.window_bounds());
        let gpui_kit::WindowBounds::Windowed(rect) = bounds else {
            panic!("the test window is windowed");
        };
        assert_eq!(
            saved.mode,
            crate::workspace::window_state::WindowMode::Windowed
        );
        assert_eq!(saved.width, rect.size.width.as_f32());
        assert_eq!(saved.height, rect.size.height.as_f32());
    }

    #[gpui_kit::test]
    fn request_quit_reports_false_while_a_quit_prompt_is_open(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(Core::open(temp.path()).expect("open core"));
        let storage = crate::UiStorage::in_memory();
        cx.update(|cx| crate::init_app(&core, storage, cx));
        cx.executor().allow_parking();
        let (_handle, shell) = open_shell_window(cx);

        // The dirty file keeps the quit flow at its confirmation modal.
        core.set_editor_dirty("unsaved-file-1".into(), true);

        assert!(
            cx.update(|cx| shell.update(cx, |s, cx| s.request_quit(cx))),
            "the first quit request starts the quit flow"
        );
        cx.run_until_parked();

        assert!(
            !cx.update(|cx| shell.update(cx, |s, cx| s.request_quit(cx))),
            "a quit request while the prompt is open starts no new quit"
        );
    }

    #[gpui_kit::test]
    fn the_end_of_an_oxide_remote_install_leaves_the_quit_prompt_open(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;

        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(Core::open(temp.path()).expect("open core"));
        let storage = crate::UiStorage::in_memory();
        cx.update(|cx| crate::init_app(&core, storage, cx));
        cx.executor().allow_parking();
        let (handle, shell) = open_shell_window(cx);
        let mut window = VisualTestContext::from_window(handle, cx);
        window.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.open_installing_oxide_remote_dialog("1.0.0", window, cx);
            });
        });
        core.set_editor_dirty("unsaved-file-1".into(), true);
        cx.update(|cx| shell.update(cx, |s, cx| s.request_quit(cx)));
        cx.run_until_parked();

        window.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.close_installing_oxide_remote_dialog(window, cx);
            });
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(300));
        cx.run_until_parked();

        window.update(|window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("quit-oxide-prompt").is_some(),
                "the prompt still waits for its answer"
            );
            assert!(window.try_find("oxide-remote-install-progress").is_none());
        });
    }
}
