//! Root workspace state, layout geometry, session persistence, and main shell view.

/// Height of the terminal bottom prompt/status bar and of the other bottom bars that line up
/// with it.
pub const WORKSPACE_FOOTER_HEIGHT: f32 = 41.0;

pub mod command_palette;
pub mod model;
pub mod panel_layout;
pub mod session;
pub mod shell;
pub mod split_layout;
pub mod window_state;
