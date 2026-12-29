//! Window focus landmark model, region cycling, and focus restoration for [`WorkspaceShell`].

use gpui_kit::{App, Context, Window};

use super::WorkspaceShell;
use crate::workspace::model::RightTool;
use crate::workspace::panel_layout::{LayoutPriority, workspace_layout};
use crate::workspace::split_layout::{Half, SplitMode, shown_half, split_mode, visible_mode};
use oxide_ui::preferences::footer_shown;
use oxide_ui::shortcuts::{
    FocusCodeHalf, FocusNextRegion, FocusPreviousRegion, FocusTerminalHalf, FocusTerminalsView,
    OpenFiles, OpenIssues, OpenPullRequests, ToggleCentreHalf,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FocusLandmark {
    TerminalsView,
    FilesView,
    TerminalHalf,
    CodeHalf,
    RightDock,
    Settings,
    Footer,
}

impl WorkspaceShell {
    pub fn restore_terminal_focus_if_unfocused(&self, window: &mut Window, cx: &mut App) {
        if window.focused(cx).is_none() || self.focus_handle.is_focused(window) {
            self.focus_active_terminal(window, cx);
        }
    }

    fn has_open_code_tabs(&self, cx: &App) -> bool {
        self.active_code_view(cx)
            .is_some_and(|cv| cv.read(cx).has_open_tabs())
    }

    fn is_terminal_visible(&self, cx: &App) -> bool {
        let m = self.model.read(cx);
        if m.show_settings {
            return false;
        }
        // The layout remembers a maximized Code half after its last file closes, when the
        // half is no longer on screen and hides nothing.
        let code_open = self.has_open_code_tabs(cx);
        let maximized = m
            .active_code_target()
            .and_then(|t| m.layout_for_target(&t).maximized);
        visible_mode(split_mode(true, code_open), maximized) != SplitMode::Code
    }

    pub(super) fn focus_active_terminal(&self, window: &mut Window, cx: &mut App) -> bool {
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
            m.show_sidebar && !m.show_settings,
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
            if footer_shown(cx) {
                landmarks.push(FocusLandmark::Footer);
            }
            return landmarks;
        }

        let terminals_open = self.active_terminal_view(cx).is_some();
        let code_open = self.has_open_code_tabs(cx);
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
        if layout.sidebar_visible && footer_shown(cx) {
            landmarks.push(FocusLandmark::Footer);
        }
        landmarks
    }

    fn current_landmark(&self, window: &Window, cx: &App) -> Option<FocusLandmark> {
        if self.footer.read(cx).contains_focused(window, cx) {
            Some(FocusLandmark::Footer)
        } else if self.terminals_focus_handle.contains_focused(window, cx) {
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
            .as_ref()
            .is_some_and(|sv| sv.read(cx).focus_handle().contains_focused(window, cx))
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

    /// Whether the focus is in one of the workspace's regions.
    pub(super) fn focus_in_workspace(&self, window: &Window, cx: &App) -> bool {
        self.current_landmark(window, cx).is_some()
    }

    pub(super) fn focus_landmark(
        &mut self,
        landmark: FocusLandmark,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        oxide_ui::widgets::set_keyboard_focus_visible(true, cx);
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
            FocusLandmark::RightDock => {
                self.right_dock_keyboard_focus_visible = true;
                match self.model.read(cx).active_tool() {
                    RightTool::Issues => self.issues_view.update(cx, |iv, cx| iv.focus(window, cx)),
                    RightTool::PullRequests => {
                        self.prs_view.update(cx, |pv, cx| pv.focus(window, cx))
                    }
                }
            }
            FocusLandmark::Footer => {
                self.footer
                    .update(cx, |footer, cx| footer.focus(window, cx));
            }
            FocusLandmark::Settings => {
                let sv = self.ensure_settings_view(window, cx);
                sv.update(cx, |sv, cx| sv.focus(window, cx));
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

    pub(super) fn on_open_files(
        &mut self,
        _: &OpenFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.update(cx, |m, cx| {
            if m.show_settings {
                m.toggle_settings(cx);
            }
            m.show_sidebar(cx);
        });
        let files_view = self.files_view.clone();
        files_view.update(cx, |fv, cx| fv.focus(window, cx));
    }

    pub(super) fn on_open_issues(
        &mut self,
        _: &OpenIssues,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model
            .update(cx, |m, cx| m.select_tool(RightTool::Issues, cx));
        self.right_dock_keyboard_focus_visible = true;
        self.issues_view.update(cx, |iv, cx| iv.focus(window, cx));
    }

    pub(super) fn on_open_pull_requests(
        &mut self,
        _: &OpenPullRequests,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model
            .update(cx, |m, cx| m.select_tool(RightTool::PullRequests, cx));
        self.right_dock_keyboard_focus_visible = true;
        self.prs_view.update(cx, |pv, cx| pv.focus(window, cx));
    }

    pub(super) fn on_focus_next_region(
        &mut self,
        _: &FocusNextRegion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_landmark(1, window, cx);
    }

    pub(super) fn on_focus_previous_region(
        &mut self,
        _: &FocusPreviousRegion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_landmark(-1, window, cx);
    }

    pub(super) fn on_focus_terminals_view(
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

    pub(super) fn on_focus_terminal_half(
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

    pub(super) fn on_focus_code_half(
        &mut self,
        _: &FocusCodeHalf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let code_open = self.has_open_code_tabs(cx);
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

    pub(super) fn on_toggle_centre_half(
        &mut self,
        _: &ToggleCentreHalf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let code_open = self.has_open_code_tabs(cx);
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

    pub(super) fn restore_workspace_focus(&self, window: &mut Window, cx: &mut App) {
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

    pub(super) fn restore_focus_if_hidden(&self, window: &mut Window, cx: &mut App) {
        if let Some(cur) = self.current_landmark(window, cx)
            && !self.visible_landmarks(window, cx).contains(&cur)
        {
            self.restore_workspace_focus(window, cx);
        }
    }
}
