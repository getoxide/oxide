//! Root workspace state, layout geometry, session persistence, and main shell view.

/// Shared height for the sidebar Settings footer and the terminal bottom prompt/status bar so
/// their top border rules align across the sidebar-to-terminal seam.
pub const WORKSPACE_FOOTER_HEIGHT: f32 = 41.0;

pub mod model;
pub mod panel_layout;
pub mod session;
pub mod shell;
pub mod split_layout;
