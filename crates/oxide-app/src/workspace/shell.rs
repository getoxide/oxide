//! Top-level [`WorkspaceShell`] view mounted inside `gpui_kit::open_window`.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Selectable as _, Sizable as _, StyledExt as _, WindowExt as _,
    h_flex, scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, ClipboardItem, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, StatefulInteractiveElement as _,
    Styled as _, Subscription, TestSupportExt as _, Window, div, px,
};

use super::model::{RightTool, TerminalTab, WorkspaceModel};
use super::panel_layout::{LayoutPriority, workspace_layout};
use super::split_layout::{Half, SplitMode, centre_split, shown_half, split_mode, visible_mode};
use crate::bridge::{CoreGlobal, run_core};
use crate::editor::files_view::FilesView;
use crate::editor::workbench::CodeWorkbenchView;
use crate::platform_ui::{TitlebarProps, render_titlebar};
use crate::projects::picker_dialog::{NewTerminalPicker, PickerCallbacks};
use crate::shortcuts::{
    CloseTerminal, CloseWindow, NewTerminal, NewTerminalPicker as NewTerminalPickerAction,
    NextTerminal, OpenFiles, OpenIssues, OpenPullRequests, OpenSettings, PreviousTerminal, Quit,
    SaveAllFiles, SaveFile, ShortcutActionId, ShortcutsGlobal, ToggleMaximizeHalf, ToggleSidebar,
    ToggleTools, WORKSPACE_CONTEXT,
};
use crate::terminal::session_view::TerminalSessionView;
use crate::terminal::sidebar_entries::{
    SidebarEntry, readable_path, sidebar_entries, sidebar_order, terminal_display_title,
};
use crate::theme::{OxideTheme, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT, apply_theme};
use crate::updates::{self, UpdatesGlobal};

/// Main window shell coordinating the titlebar, sidebar, centre workbench, and right tools dock.
pub struct WorkspaceShell {
    model: Entity<WorkspaceModel>,
    terminal_views: HashMap<u32, Entity<TerminalSessionView>>,
    code_views: HashMap<u32, Entity<CodeWorkbenchView>>,
    files_view: Entity<FilesView>,
    renaming_tab: Option<(u32, Entity<InputState>, Subscription)>,
    auto_start_terminals: bool,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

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
        let model_for_back = model.clone();
        let files_view = cx.new(|cx| {
            FilesView::new(
                None,
                String::new(),
                None,
                Rc::new(move |_, cx| {
                    model_for_back.update(cx, |m, cx| m.show_terminals_view(cx));
                }),
                Rc::new(move |path, pin, window, cx| {
                    let _updated = shell_weak.update(cx, |shell, cx| {
                        shell.open_file_in_active_project(path, pin, window, cx);
                    });
                }),
                cx,
            )
        });

        let _subscriptions = vec![
            cx.observe(&model, |_, _, cx| cx.notify()),
            cx.observe(&update_model, |_, _, cx| cx.notify()),
            cx.observe_global::<OxideTheme>(|_, cx| cx.notify()),
            cx.on_focus_lost(window, |this, window, cx| {
                let target = window
                    .focus_lost_restore_target(cx)
                    .unwrap_or_else(|| this.focus_handle.clone());
                target.focus(window, cx);
            }),
        ];

        Self {
            model,
            terminal_views: HashMap::new(),
            code_views: HashMap::new(),
            files_view,
            renaming_tab: None,
            auto_start_terminals,
            focus_handle,
            _subscriptions,
        }
    }

    pub fn model(&self) -> &Entity<WorkspaceModel> {
        &self.model
    }

    pub fn code_view_for_project(&self, project_id: u32) -> Option<&Entity<CodeWorkbenchView>> {
        self.code_views.get(&project_id)
    }

    pub fn files_view(&self) -> &Entity<FilesView> {
        &self.files_view
    }

    fn open_file_in_active_project(
        &mut self,
        path: String,
        pin: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.model.read(cx).selected_project().cloned() else {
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

    fn ensure_code_view(
        &mut self,
        project_id: u32,
        root_path: String,
        cx: &mut Context<Self>,
    ) -> Entity<CodeWorkbenchView> {
        if let Some(existing) = self.code_views.get(&project_id) {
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
        self.code_views.insert(project_id, entity.clone());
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
        self.terminal_views.insert(tab_id, entity.clone());
        entity
    }

    fn sync_children(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (tab_ids, selected_tab, selected_project) = {
            let m = self.model.read(cx);
            let ids: Vec<u32> = m.tabs.iter().map(|t| t.id).collect();
            (
                ids,
                m.selected_tab().cloned(),
                m.selected_project().cloned(),
            )
        };
        self.terminal_views.retain(|id, _| tab_ids.contains(id));

        if let Some(tab) = selected_tab {
            let _ = self.ensure_terminal_view(&tab, window, cx);
        }
        if let Some(project) = selected_project {
            let _ = self.ensure_code_view(project.id, project.path.clone(), cx);
            self.files_view.update(cx, |fv, cx| {
                fv.set_project(Some(project.id), project.name, Some(project.path), cx);
            });
        } else {
            self.files_view.update(cx, |fv, cx| {
                fv.set_project(None, String::new(), None, cx);
            });
        }
    }

    fn open_new_terminal_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let projects = self.model.read(cx).projects.clone();
        let model_home = self.model.clone();
        let model_proj = self.model.clone();
        let callbacks = PickerCallbacks {
            on_open_home: Arc::new(move |_, cx| {
                model_home.update(cx, |m, cx| m.open_terminal(None, cx));
            }),
            on_open_project: Arc::new(move |project, _, cx| {
                model_proj.update(cx, |m, cx| m.open_terminal_for_project(project.id, cx));
            }),
        };
        let picker = cx.new(|cx| NewTerminalPicker::new(projects, callbacks, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("New Terminal")
                .w(px(520.0))
                .child(picker.clone())
        });
    }

    fn start_rename_tab(&mut self, tab_id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let current_name = self
            .model
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.name.clone())
            .unwrap_or_default();
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value(current_name, window, cx);
            s.focus(window, cx);
            s
        });
        let sub = cx.subscribe(&input, move |this, state, ev: &InputEvent, cx| match ev {
            InputEvent::PressEnter { .. } => {
                let next = state.read(cx).value().to_string();
                this.model
                    .update(cx, |m, cx| m.rename_terminal(tab_id, &next, cx));
                this.renaming_tab = None;
                cx.notify();
            }
            InputEvent::Blur => {
                this.renaming_tab = None;
                cx.notify();
            }
            _ => {}
        });
        self.renaming_tab = Some((tab_id, input, sub));
        cx.notify();
    }

    fn on_toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.toggle_sidebar(cx));
    }

    fn on_toggle_tools(&mut self, _: &ToggleTools, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.toggle_tools(cx));
    }

    fn on_open_settings(&mut self, _: &OpenSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.toggle_settings(cx));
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

    fn on_close_terminal(&mut self, _: &CloseTerminal, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            if let Some(id) = m.selected_tab_id {
                m.close_terminal(id, cx);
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

    fn on_open_files(&mut self, _: &OpenFiles, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.open_files_view(cx));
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

    fn on_save_file(&mut self, _: &SaveFile, _: &mut Window, cx: &mut Context<Self>) {
        let pid = self.model.read(cx).selected_project().map(|p| p.id);
        if let Some(pid) = pid
            && let Some(cv) = self.code_views.get(&pid)
        {
            cv.update(cx, |view, cx| view.save_active(cx));
        }
    }

    fn on_save_all_files(&mut self, _: &SaveAllFiles, _: &mut Window, cx: &mut Context<Self>) {
        let views: Vec<Entity<CodeWorkbenchView>> = self.code_views.values().cloned().collect();
        for cv in views {
            cv.update(cx, |view, cx| view.save_all(cx));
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
        self.model.update(cx, |m, cx| m.request_quit(window, cx));
    }

    fn on_close_window(&mut self, _: &CloseWindow, window: &mut Window, cx: &mut Context<Self>) {
        if cfg!(target_os = "macos") {
            window.remove_window();
        } else {
            self.model.update(cx, |m, cx| m.request_quit(window, cx));
        }
    }

    fn render_terminal_row(
        &self,
        tab: &TerminalTab,
        subtitle: Option<String>,
        indented: bool,
        project_id: Option<u32>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_selected = self.model.read(cx).selected_tab_id == Some(tab.id);
        let tab_id = tab.id;
        let is_renaming = self
            .renaming_tab
            .as_ref()
            .is_some_and(|(id, _, _)| *id == tab_id);
        let title = terminal_display_title(tab);
        let folder_for_copy = tab.folder.clone();
        let can_add_project = project_id.is_none() && tab.shell_id.is_some();

        let model_select = self.model.clone();
        let model_close = self.model.clone();
        let model_add_proj = self.model.clone();
        let model_files = self.model.clone();

        h_flex()
            .id(("sidebar-terminal", tab_id))
            .w_full()
            .pl(if indented { px(20.0) } else { px(8.0) })
            .pr(px(6.0))
            .py(px(5.0))
            .gap(px(6.0))
            .rounded(cx.theme().radius)
            .justify_between()
            .items_center()
            .cursor_pointer()
            .when(is_selected, |row| {
                row.bg(cx.theme().list_active)
                    .text_color(cx.theme().list_highlight_foreground)
            })
            .when(!is_selected, |row| {
                row.hover(|s| s.bg(cx.theme().list_hover))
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
            .child(if is_renaming {
                if let Some((_, input, _)) = &self.renaming_tab {
                    div()
                        .flex_1()
                        .min_w_0()
                        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                            if ev.keystroke.key == "escape" {
                                this.renaming_tab = None;
                                cx.notify();
                                cx.stop_propagation();
                            }
                        }))
                        .child(Input::new(input).xsmall())
                        .into_any_element()
                } else {
                    div().into_any_element()
                }
            } else {
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.0))
                    .child(div().text_xs().font_medium().truncate().child(title))
                    .when_some(subtitle, |col, sub| {
                        col.child(
                            div()
                                .text_xs()
                                .truncate()
                                .text_color(cx.theme().muted_foreground)
                                .child(sub),
                        )
                    })
                    .into_any_element()
            })
            .child(
                h_flex()
                    .gap(px(2.0))
                    .items_center()
                    .when(can_add_project, |el| {
                        el.child(
                            Button::new(("sidebar-add-proj", tab_id))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Folder)
                                .tooltip("Add as Project")
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    model_add_proj
                                        .update(cx, |m, cx| m.add_terminal_as_project(tab_id, cx));
                                }),
                        )
                    })
                    .when(project_id.is_some() && !indented, |el| {
                        el.child(
                            Button::new(("sidebar-open-files", tab_id))
                                .ghost()
                                .xsmall()
                                .icon(IconName::FolderOpen)
                                .tooltip("Files")
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    model_files.update(cx, |m, cx| {
                                        m.select_terminal(tab_id, cx);
                                        m.open_files_view(cx);
                                    });
                                }),
                        )
                    })
                    .when_some(folder_for_copy, |el, folder| {
                        el.child(
                            Button::new(("sidebar-copy-folder", tab_id))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Copy)
                                .tooltip("Copy folder path")
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        folder.clone(),
                                    ));
                                }),
                        )
                    })
                    .child(
                        Button::new(("sidebar-close-terminal", tab_id))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                model_close.update(cx, |m, cx| m.close_terminal(tab_id, cx));
                            }),
                    ),
            )
    }

    fn render_sidebar(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let (files_open, show_settings, folded_projects, entries) = {
            let m = self.model.read(cx);
            (
                m.files_open,
                m.show_settings,
                m.folded_projects.clone(),
                sidebar_entries(&m.tabs, &m.projects),
            )
        };
        let shortcuts = cx.global::<ShortcutsGlobal>();
        let new_tip =
            shortcuts.title_with_shortcut("New terminal", ShortcutActionId::NewTerminalPicker);
        let hide_tip =
            shortcuts.title_with_shortcut("Hide sidebar", ShortcutActionId::ToggleSidebar);
        let settings_tip =
            shortcuts.title_with_shortcut("Settings", ShortcutActionId::OpenSettings);

        let model_for_hide = self.model.clone();
        let model_for_settings = self.model.clone();

        let sidebar_items: Vec<gpui_kit::AnyElement> = if files_open {
            Vec::new()
        } else {
            entries
                .into_iter()
                .map(|entry| match entry {
                    SidebarEntry::Terminal { tab, project } => {
                        let subtitle = project
                            .as_ref()
                            .map(|p| p.name.clone())
                            .or_else(|| tab.folder.as_deref().map(readable_path));
                        self.render_terminal_row(&tab, subtitle, false, project.map(|p| p.id), cx)
                            .into_any_element()
                    }
                    SidebarEntry::Group { project, tabs } => {
                        let pid = project.id;
                        let folded = folded_projects.contains(&pid);
                        let count = tabs.len();
                        let model_fold = self.model.clone();
                        let model_new = self.model.clone();
                        let model_files = self.model.clone();
                        let model_close_all = self.model.clone();
                        let proj_path = project.path.clone();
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
                            .gap(px(2.0))
                            .child(
                                h_flex()
                                    .id(("sidebar-group", pid))
                                    .w_full()
                                    .px(px(6.0))
                                    .py(px(4.0))
                                    .gap(px(4.0))
                                    .items_center()
                                    .justify_between()
                                    .rounded(cx.theme().radius)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(cx.theme().list_hover))
                                    .on_click(move |_, _, cx| {
                                        model_fold.update(cx, |m, cx| {
                                            m.toggle_project_fold(pid, cx);
                                        });
                                    })
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(5.0))
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(if folded { "▸" } else { "▾" }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .child(project.name),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(format!("{count}")),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .gap(px(2.0))
                                            .child(
                                                Button::new(("group-new", pid))
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(IconName::Plus)
                                                    .tooltip("New terminal")
                                                    .on_click(move |_, _, cx| {
                                                        cx.stop_propagation();
                                                        model_new.update(cx, |m, cx| {
                                                            m.open_terminal_for_project(pid, cx);
                                                        });
                                                    }),
                                            )
                                            .child(
                                                Button::new(("group-files", pid))
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(IconName::FolderOpen)
                                                    .tooltip("Files")
                                                    .on_click(move |_, _, cx| {
                                                        cx.stop_propagation();
                                                        model_files.update(cx, |m, cx| {
                                                            if let Some(first) = m
                                                                .tabs
                                                                .iter()
                                                                .find(|t| t.project_id == Some(pid))
                                                                .map(|t| t.id)
                                                            {
                                                                m.select_terminal(first, cx);
                                                            }
                                                            m.open_files_view(cx);
                                                        });
                                                    }),
                                            )
                                            .child(
                                                Button::new(("group-reveal", pid))
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(IconName::ExternalLink)
                                                    .tooltip("Reveal folder")
                                                    .on_click(cx.listener(move |_, _, _, cx| {
                                                        cx.stop_propagation();
                                                        let _ = &proj_path;
                                                        run_core(
                                                            cx,
                                                            move |core| core.reveal_in_finder(pid),
                                                            |_, _, _| {},
                                                        )
                                                        .detach();
                                                    })),
                                            )
                                            .child(
                                                Button::new(("group-close-all", pid))
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(IconName::Close)
                                                    .tooltip("Close all terminals")
                                                    .on_click(move |_, _, cx| {
                                                        cx.stop_propagation();
                                                        model_close_all.update(cx, |m, cx| {
                                                            m.close_project_terminals(pid, cx);
                                                        });
                                                    }),
                                            ),
                                    ),
                            )
                            .children(child_rows)
                            .into_any_element()
                    }
                })
                .collect()
        };

        v_flex()
            .id("workspace-sidebar")
            .test_support()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .when(!files_open, |this| {
                this.child(
                    h_flex()
                        .w_full()
                        .h(px(36.))
                        .px_2()
                        .justify_between()
                        .items_center()
                        .border_b_1()
                        .border_color(cx.theme().sidebar_border)
                        .child(
                            div().id("sidebar-new-terminal").test_support().child(
                                Button::new("sidebar-new-terminal-btn")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .label("New terminal")
                                    .tooltip(new_tip)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_new_terminal_picker(window, cx);
                                    })),
                            ),
                        )
                        .child(
                            Button::new("sidebar-collapse")
                                .ghost()
                                .xsmall()
                                .icon(IconName::PanelLeftClose)
                                .tooltip(hide_tip)
                                .on_click(move |_, _, cx| {
                                    model_for_hide.update(cx, |m, cx| m.toggle_sidebar(cx));
                                }),
                        ),
                )
            })
            .child(if files_open {
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.files_view.clone())
                    .into_any_element()
            } else {
                v_flex()
                    .id("sidebar-terminals-list")
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .gap_1()
                    .overflow_y_scrollbar()
                    .children(sidebar_items)
                    .into_any_element()
            })
            .child(
                h_flex()
                    .w_full()
                    .px_2()
                    .py_2()
                    .border_t_1()
                    .border_color(cx.theme().sidebar_border)
                    .justify_between()
                    .items_center()
                    .child(
                        Button::new("sidebar-settings")
                            .ghost()
                            .small()
                            .icon(IconName::Settings)
                            .label("Settings")
                            .selected(show_settings)
                            .tooltip(settings_tip)
                            .on_click(move |_, _, cx| {
                                model_for_settings.update(cx, |m, cx| m.toggle_settings(cx));
                            }),
                    ),
            )
    }

    fn render_centre(&self, centre_width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let is_dark = OxideTheme::read(cx).palette.is_dark;
        let model_close_settings = self.model.clone();

        if m.show_settings {
            return v_flex()
                .id("workspace-settings-centre")
                .test_support()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(cx.theme().background)
                .p_6()
                .gap_4()
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .child(div().text_lg().font_semibold().child("Settings"))
                        .child(
                            Button::new("settings-close")
                                .ghost()
                                .small()
                                .icon(IconName::Close)
                                .on_click(move |_, _, cx| {
                                    model_close_settings.update(cx, |m, cx| m.toggle_settings(cx));
                                }),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child("Theme:")
                        .child(
                            Button::new("theme-oxide-dark")
                                .small()
                                .selected(is_dark)
                                .label(THEME_OXIDE_DARK)
                                .on_click(|_, _, cx| {
                                    let storage = CoreGlobal::read(cx).storage.clone();
                                    let mut next = OxideTheme::read(cx).appearance.clone();
                                    next.theme_name = THEME_OXIDE_DARK.to_string();
                                    oxide_core::diag::best_effort(
                                        "save appearance",
                                        next.save(&storage),
                                    );
                                    apply_theme(next, cx);
                                }),
                        )
                        .child(
                            Button::new("theme-oxide-light")
                                .small()
                                .selected(!is_dark)
                                .label(THEME_OXIDE_LIGHT)
                                .on_click(|_, _, cx| {
                                    let storage = CoreGlobal::read(cx).storage.clone();
                                    let mut next = OxideTheme::read(cx).appearance.clone();
                                    next.theme_name = THEME_OXIDE_LIGHT.to_string();
                                    oxide_core::diag::best_effort(
                                        "save appearance",
                                        next.save(&storage),
                                    );
                                    apply_theme(next, cx);
                                }),
                        ),
                );
        }

        let active_tab_id = m.selected_tab_id;
        let selected_project_id = m.selected_project().map(|p| p.id);
        let terminal_view = active_tab_id.and_then(|id| self.terminal_views.get(&id).cloned());
        let code_view = selected_project_id.and_then(|pid| self.code_views.get(&pid).cloned());

        let terminals_open = terminal_view.is_some();
        let code_open = code_view.is_some();
        let raw_mode = split_mode(terminals_open, code_open);
        let layout_for_project = selected_project_id
            .and_then(|pid| m.layouts.get(&pid).copied())
            .unwrap_or_default();
        let last_half = selected_project_id
            .and_then(|pid| m.last_half.get(&pid).copied())
            .unwrap_or(Half::Terminal);
        let forced = shown_half(centre_width, layout_for_project.maximized, last_half);
        let effective_mode = visible_mode(raw_mode, forced);
        let split_bounds = centre_split(centre_width, layout_for_project.divider);

        let show_terminal = matches!(effective_mode, SplitMode::Terminal | SplitMode::Split);
        let show_code = matches!(effective_mode, SplitMode::Code | SplitMode::Split);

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
                    let m_term = self.model.clone();
                    let m_code = self.model.clone();
                    col.child(
                        h_flex()
                            .w_full()
                            .h(px(28.0))
                            .px(px(8.0))
                            .gap(px(4.0))
                            .items_center()
                            .border_b_1()
                            .border_color(cx.theme().border)
                            .child(
                                Button::new("narrow-half-terminal")
                                    .xsmall()
                                    .selected(effective_mode == SplitMode::Terminal)
                                    .label("Terminal")
                                    .on_click(move |_, _, cx| {
                                        m_term.update(cx, |m, cx| {
                                            m.set_last_half(Half::Terminal, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("narrow-half-code")
                                    .xsmall()
                                    .selected(effective_mode == SplitMode::Code)
                                    .label("Code")
                                    .on_click(move |_, _, cx| {
                                        m_code.update(cx, |m, cx| m.set_last_half(Half::Code, cx));
                                    }),
                            ),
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
                            div().size_full().child(tv).into_any_element()
                        } else {
                            v_flex()
                                .size_full()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("No Terminal selected"),
                                )
                                .into_any_element()
                        };
                        if show_code {
                            row.child(
                                div()
                                    .w(px(split_bounds.value))
                                    .min_w(px(split_bounds.min))
                                    .h_full()
                                    .min_h_0()
                                    .child(term_el),
                            )
                        } else {
                            row.child(div().flex_1().min_w_0().h_full().min_h_0().child(term_el))
                        }
                    })
                    .when(show_terminal && show_code, |row| {
                        row.child(
                            div()
                                .id("split-centre-divider")
                                .w(px(4.0))
                                .h_full()
                                .flex_shrink_0()
                                .bg(cx.theme().border),
                        )
                    })
                    .when(show_code, |row| {
                        if let Some(cv) = code_view {
                            row.child(div().flex_1().min_w_0().h_full().min_h_0().child(cv))
                        } else {
                            row
                        }
                    }),
            )
    }

    fn render_right_dock(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let model_issues = self.model.clone();
        let model_prs = self.model.clone();

        v_flex()
            .id("workspace-tools-dock")
            .test_support()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .bg(cx.theme().sidebar)
            .border_l_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .w_full()
                    .h(px(36.))
                    .px_2()
                    .gap_1()
                    .items_center()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        Button::new("dock-tab-issues")
                            .ghost()
                            .xsmall()
                            .selected(m.active_tool == RightTool::Issues)
                            .label(RightTool::Issues.label())
                            .on_click(move |_, _, cx| {
                                model_issues
                                    .update(cx, |m, cx| m.select_tool(RightTool::Issues, cx));
                            }),
                    )
                    .child(
                        Button::new("dock-tab-prs")
                            .ghost()
                            .xsmall()
                            .selected(m.active_tool == RightTool::PullRequests)
                            .label(RightTool::PullRequests.label())
                            .on_click(move |_, _, cx| {
                                model_prs
                                    .update(cx, |m, cx| m.select_tool(RightTool::PullRequests, cx));
                            }),
                    ),
            )
            .child(
                v_flex().flex_1().p_4().child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{} surface", m.active_tool.label())),
                ),
            )
    }
}

impl Render for WorkspaceShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_children(window, cx);

        let viewport_width: f32 = window.viewport_size().width.into();
        let m = self.model.read(cx);
        let layout = workspace_layout(
            viewport_width,
            m.sidebar_width,
            m.tools_width,
            m.show_tools && !m.show_settings,
            m.show_sidebar,
            LayoutPriority::Tools,
            false,
        );
        let sidebar_visible = layout.sidebar_visible;
        let dock_visible = layout.tools_visible;
        let centre_width = (viewport_width
            - if sidebar_visible {
                layout.sidebar.value
            } else {
                0.0
            }
            - if dock_visible {
                layout.tools.value
            } else {
                0.0
            })
        .max(0.0);
        let error_text = m.open_error.clone();
        let update_version = UpdatesGlobal::read(cx)
            .model
            .read(cx)
            .state()
            .available
            .as_ref()
            .map(|u| u.version.clone());

        let model_sidebar = self.model.clone();
        let model_dock = self.model.clone();
        let model_close = self.model.clone();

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
            .on_action(cx.listener(Self::on_quit))
            .on_action(cx.listener(Self::on_close_window))
            .child(render_titlebar(
                TitlebarProps {
                    sidebar_visible,
                    dock_visible,
                    error_text: error_text.as_deref(),
                    update_available_version: update_version.as_deref(),
                    on_toggle_sidebar: Box::new(move |_, cx| {
                        model_sidebar.update(cx, |m, cx| m.toggle_sidebar(cx));
                    }),
                    on_toggle_dock: Box::new(move |_, cx| {
                        model_dock.update(cx, |m, cx| m.toggle_tools(cx));
                    }),
                    on_click_update: Box::new(|_, cx| {
                        updates::install_now(cx);
                    }),
                    on_close_window: Box::new(move |window, cx| {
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
                    .when(sidebar_visible, |row| {
                        row.child(self.render_sidebar(layout.sidebar.value, cx))
                    })
                    .child(self.render_centre(centre_width, cx))
                    .when(dock_visible, |row| {
                        row.child(self.render_right_dock(layout.tools.value, cx))
                    }),
            )
    }
}
