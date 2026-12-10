//! Window-width fitting for the left sidebar, centre workbench, and right tools dock.

use serde::{Deserialize, Serialize};

pub const TOOLS_MIN: f32 = 320.0;
/// The right panel's default width: narrow enough that the Terminal stays the largest region.
pub const TOOLS_FIT: f32 = 400.0;
/// The right panel's default width in a large window.
pub const TOOLS_WIDE: f32 = 480.0;
pub const CENTRE_MIN: f32 = 360.0;
pub const SIDEBAR_MIN: f32 = 160.0;
/// Below this window width the sidebar and the right panel do not share the window: the one
/// opened last is shown, so the Terminal is never squeezed between them.
pub const COMPACT_WIDTH: f32 = 1200.0;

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
    let compact = width < COMPACT_WIDTH;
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
    let tools_fallback = (width * 0.25).clamp(TOOLS_FIT, TOOLS_WIDE);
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

    fn default_layout(width: f32, tools: bool) -> WorkspaceLayout {
        workspace_layout(width, None, None, tools, true, LayoutPriority::Tools, false)
    }

    fn centre_width(width: f32, layout: &WorkspaceLayout) -> f32 {
        let sidebar = if layout.sidebar_visible {
            layout.sidebar.value
        } else {
            0.0
        };
        let tools = if layout.tools_visible {
            layout.tools.value
        } else {
            0.0
        };
        width - sidebar - tools
    }

    #[test]
    fn right_panel_opens_at_about_400_px_and_the_terminal_stays_the_largest_region() {
        let layout = default_layout(1280.0, true);
        assert!(layout.sidebar_visible && layout.tools_visible);
        assert_eq!(layout.tools.value, 400.0);
        assert!(
            centre_width(1280.0, &layout) >= 1.5 * layout.tools.value,
            "centre {} vs panel {}",
            centre_width(1280.0, &layout),
            layout.tools.value
        );
    }

    #[test]
    fn small_window_hides_the_sidebar_when_the_right_panel_opens() {
        let closed = default_layout(1064.0, false);
        assert!(closed.sidebar_visible);
        let open = default_layout(1064.0, true);
        assert!(open.tools_visible);
        assert!(!open.sidebar_visible);
        assert!(centre_width(1064.0, &open) > 480.0);
    }

    #[test]
    fn small_window_keeps_the_sidebar_when_it_was_opened_last() {
        let layout = workspace_layout(
            1064.0,
            None,
            None,
            true,
            true,
            LayoutPriority::Sidebar,
            false,
        );
        assert!(layout.sidebar_visible);
        assert!(!layout.tools_visible);
    }

    #[test]
    fn large_window_shows_both_panels_with_a_wider_default_panel() {
        let layout = default_layout(1920.0, true);
        assert!(layout.sidebar_visible && layout.tools_visible);
        assert_eq!(layout.sidebar.value, 240.0);
        assert_eq!(layout.tools.value, 480.0);
        assert!(centre_width(1920.0, &layout) >= 2.0 * layout.tools.value);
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
