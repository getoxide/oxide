//! Top-level [`WorkspaceShell`] view mounted inside `gpui_kit::open_window`.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Selectable as _, Sizable as _, StyledExt as _, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Subscription,
    TestSupportExt as _, Window, div, px,
};

use super::model::{RightTool, WorkspaceModel};
use super::panel_layout::{LayoutPriority, workspace_layout};
use crate::bridge::CoreGlobal;
use crate::platform_ui::{TitlebarProps, render_titlebar};
use crate::shortcuts::{
    CloseTerminal, CloseWindow, NewTerminal, NewTerminalPicker, NextTerminal, OpenFiles,
    OpenIssues, OpenPullRequests, OpenSettings, PreviousTerminal, Quit, ShortcutActionId,
    ShortcutsGlobal, ToggleSidebar, ToggleTools, WORKSPACE_CONTEXT,
};
use crate::theme::{OxideTheme, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT, apply_theme};
use crate::updates::{self, UpdatesGlobal};

/// Main window shell coordinating the titlebar, sidebar, centre workbench, and right tools dock.
pub struct WorkspaceShell {
    model: Entity<WorkspaceModel>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl WorkspaceShell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = cx.new(WorkspaceModel::new);
        let focus_handle = cx.focus_handle();
        let update_model = UpdatesGlobal::read(cx).model.clone();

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
            focus_handle,
            _subscriptions,
        }
    }

    pub fn model(&self) -> &Entity<WorkspaceModel> {
        &self.model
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
        _: &NewTerminalPicker,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.update(cx, |m, cx| m.open_terminal(None, cx));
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
        self.model.update(cx, |m, cx| m.step_terminal(-1, cx));
    }

    fn on_next_terminal(&mut self, _: &NextTerminal, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.step_terminal(1, cx));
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

    fn render_sidebar(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let shortcuts = cx.global::<ShortcutsGlobal>();
        let new_tip =
            shortcuts.title_with_shortcut("New terminal", ShortcutActionId::NewTerminalPicker);
        let hide_tip =
            shortcuts.title_with_shortcut("Hide sidebar", ShortcutActionId::ToggleSidebar);
        let settings_tip =
            shortcuts.title_with_shortcut("Settings", ShortcutActionId::OpenSettings);

        let model_for_new = self.model.clone();
        let model_for_hide = self.model.clone();
        let model_for_settings = self.model.clone();
        let model_for_files_back = self.model.clone();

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
            .child(
                h_flex()
                    .w_full()
                    .h(px(36.))
                    .px_2()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(cx.theme().sidebar_border)
                    .child(if m.files_open {
                        Button::new("sidebar-files-back")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowLeft)
                            .label("Terminals")
                            .on_click(move |_, _, cx| {
                                model_for_files_back.update(cx, |m, cx| m.show_terminals_view(cx));
                            })
                    } else {
                        Button::new("sidebar-new-terminal")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .label("New terminal")
                            .tooltip(new_tip)
                            .on_click(move |_, _, cx| {
                                model_for_new.update(cx, |m, cx| m.open_terminal(None, cx));
                            })
                    })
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
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .gap_1()
                    .overflow_y_scrollbar()
                    .children(m.tabs.iter().map(|tab| {
                        let is_selected = m.selected_tab_id == Some(tab.id);
                        let tab_id = tab.id;
                        let model_select = self.model.clone();
                        let model_close = self.model.clone();
                        h_flex()
                            .id(("sidebar-terminal", tab_id))
                            .w_full()
                            .px_2()
                            .py_1()
                            .rounded(cx.theme().radius)
                            .justify_between()
                            .items_center()
                            .when(is_selected, |row| {
                                row.bg(cx.theme().list_active)
                                    .text_color(cx.theme().list_highlight_foreground)
                            })
                            .when(!is_selected, |row| {
                                row.hover(|s| s.bg(cx.theme().list_hover))
                            })
                            .on_click(move |_, _, cx| {
                                model_select.update(cx, |m, cx| m.select_terminal(tab_id, cx));
                            })
                            .child(div().text_sm().truncate().child(tab.name.clone()))
                            .child(
                                Button::new(("sidebar-close-terminal", tab_id))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        model_close
                                            .update(cx, |m, cx| m.close_terminal(tab_id, cx));
                                    }),
                            )
                    })),
            )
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
                            .selected(m.show_settings)
                            .tooltip(settings_tip)
                            .on_click(move |_, _, cx| {
                                model_for_settings.update(cx, |m, cx| m.toggle_settings(cx));
                            }),
                    ),
            )
    }

    fn render_centre(&self, cx: &mut Context<Self>) -> impl IntoElement {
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

        let active_name = m
            .selected_tab()
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "No Terminal selected".to_string());
        let project_count = m.projects.len();

        v_flex()
            .id("workspace-centre")
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(cx.theme().background)
            .p_4()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(div().text_sm().font_medium().child(active_name))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{project_count} known projects")),
                    ),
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
                    .child(self.render_centre(cx))
                    .when(dock_visible, |row| {
                        row.child(self.render_right_dock(layout.tools.value, cx))
                    }),
            )
    }
}
