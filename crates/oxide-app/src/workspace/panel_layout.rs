//! Window-width fitting for the left sidebar, centre workbench, and right tools dock.

use serde::{Deserialize, Serialize};

pub const TOOLS_MIN: f32 = 320.0;
pub const TOOLS_FIT: f32 = 496.0;
pub const CENTRE_MIN: f32 = 360.0;
pub const SIDEBAR_MIN: f32 = 160.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelBounds {
    pub value: f32,
    pub min: f32,
    pub max: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LayoutPriority {
    Sidebar,
    Tools,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorkspaceLayout {
    pub sidebar: PanelBounds,
    pub tools: PanelBounds,
    pub sidebar_visible: bool,
    pub tools_visible: bool,
}

fn panel_bounds(preferred: Option<f32>, fallback: f32, min: f32, max: f32) -> PanelBounds {
    let upper = max.floor().max(min);
    let raw = preferred.unwrap_or(fallback).max(min).min(upper).round();
    PanelBounds {
        value: raw,
        min,
        max: upper,
    }
}

/// Computes panel widths and compact-mode visibility without mutating the user's preferred sizes.
pub fn workspace_layout(
    width: f32,
    preferred_sidebar: Option<f32>,
    preferred_tools: Option<f32>,
    tools_requested: bool,
    sidebar_requested: bool,
    priority: LayoutPriority,
    maximized: bool,
) -> WorkspaceLayout {
    let compact = width < SIDEBAR_MIN + TOOLS_FIT + CENTRE_MIN;
    let maximized = tools_requested && maximized;
    let tools_visible = (tools_requested
        && !(compact && sidebar_requested && priority == LayoutPriority::Sidebar))
        || maximized;
    let sidebar_visible = sidebar_requested && !maximized && !(compact && tools_visible);

    let tools_min = if tools_visible && !maximized {
        TOOLS_FIT
    } else {
        0.0
    };
    let sidebar_fallback = if width <= 1100.0 { 208.0 } else { 240.0 };
    let mut sidebar = panel_bounds(
        preferred_sidebar,
        sidebar_fallback,
        SIDEBAR_MIN,
        (width - tools_min - CENTRE_MIN).min(400.0),
    );
    let tools_fallback = (width * 0.32).clamp(TOOLS_FIT, 600.0);
    let sidebar_used = if sidebar_visible { sidebar.value } else { 0.0 };
    let centre_reserved = if maximized { 32.0 } else { CENTRE_MIN };
    let mut tools = panel_bounds(
        preferred_tools,
        tools_fallback,
        TOOLS_MIN,
        (width - sidebar_used - centre_reserved).min(800.0),
    );
    let tools_used = if tools_visible { tools.value } else { 0.0 };
    sidebar.max = (width - tools_used - CENTRE_MIN)
        .clamp(SIDEBAR_MIN, 400.0)
        .floor();
    if maximized {
        let max_w = (width - 32.0).max(TOOLS_FIT);
        tools.value = max_w;
        tools.max = max_w;
    }

    WorkspaceLayout {
        sidebar,
        tools,
        sidebar_visible,
        tools_visible,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_window_suspends_sidebar_when_tools_have_priority() {
        let layout = workspace_layout(
            900.0,
            Some(240.0),
            Some(496.0),
            true,
            true,
            LayoutPriority::Tools,
            false,
        );
        assert!(layout.tools_visible);
        assert!(!layout.sidebar_visible);
    }

    #[test]
    fn wide_window_shows_both_panels() {
        let layout = workspace_layout(
            1440.0,
            Some(260.0),
            Some(520.0),
            true,
            true,
            LayoutPriority::Tools,
            false,
        );
        assert!(layout.sidebar_visible);
        assert!(layout.tools_visible);
        assert_eq!(layout.sidebar.value, 260.0);
        assert_eq!(layout.tools.value, 520.0);
    }
}
