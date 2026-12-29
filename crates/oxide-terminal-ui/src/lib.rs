//! The Terminal capability of the native app: what a sidebar Terminal tab shows and does, and how
//! one is opened.
//!
//! Owns: the Terminal session (its model and view), the grid element, its cursor view and Command
//! block drawing,
//! the completion and history menus, the sidebar entries and their drag and drop, status marks,
//! agent icons, the branch chip, SSH recognition and upload status, the Terminal's saved session,
//! and the New Terminal picker (`Mod+N`) with its Project search, creation and cloning.
//!
//! Does not own: the workspace model, the window layout and sidebar rows, the title bar (all in the
//! shell, `oxide-app`), the theme, shortcuts, UI storage and generic widgets (`oxide-ui`), or the
//! shells, Git and Projects themselves (`oxide-core`). It depends on no sibling capability
//! (ADR-0036): whatever another one gives a Terminal arrives as plain data, such as
//! `oxide_ui::drag` payloads.
//!
//! Public entry points: [`session_view::TerminalSessionView`] with its events,
//! [`sidebar_entries::sidebar_entries`] and [`sidebar_drag`] for the sidebar, [`tab::TerminalTab`],
//! [`status::TerminalStatus`] and [`picker_dialog::NewTerminalPicker`].

pub mod agent_icons;
pub mod box_drawing;
pub mod branch_chip;
mod command_cursor;
pub mod completion_menu;
mod cursor_motion;
mod cursor_view;
pub mod grid_element;
pub mod history;
pub mod history_modal;
mod model;
pub mod picker_dialog;
pub mod picker_search;
pub mod saved_session;
pub mod session_view;
pub mod sidebar_drag;
pub mod sidebar_entries;
pub mod ssh;
pub mod status;
pub mod status_mark;
pub mod tab;

/// Initializes what the app initializes before it opens a Terminal.
#[cfg(test)]
fn init_app(
    core: &std::sync::Arc<oxide_core::Core>,
    storage: oxide_ui::storage::UiStorage,
    cx: &mut gpui_kit::App,
) {
    oxide_ui::init(core, storage, |_| false, cx);
}
