//! Shared native image inspection and GitHub UI primitives: images/lightbox, avatars, Markdown,
//! composer, reactions, split button, people/labels card, and Activity Timeline.

pub mod avatar;
pub mod github_cache;
pub mod github_link_drag;
pub mod image_inspection;
pub mod images;
pub mod loading;
pub mod markdown;
pub mod markdown_editor;
pub mod menu;
pub mod people;
pub mod reactions;
pub mod resize_handle;
pub mod smooth_scroll;
pub mod split_button;
pub mod timeline;

/// Returns `true` when the platform primary modifier (`Cmd` on macOS, `Ctrl` elsewhere)
/// is pressed without the opposite modifier.
pub fn is_mod_key(modifiers: &gpui_kit::Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        modifiers.platform && !modifiers.control
    } else {
        modifiers.control && !modifiers.platform
    }
}

/// Steps a list selection index by `delta`, clamping within `0..len`.
/// Returns `None` when `len == 0`.
pub fn step_list_index(current: usize, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let cur = current.min(len - 1);
    let next = if delta >= 0 {
        cur.saturating_add(delta as usize).min(len - 1)
    } else {
        cur.saturating_sub(delta.unsigned_abs())
    };
    Some(next)
}

macro_rules! numbered_selection_handlers {
    ($target:ident, $( ($fn_name:ident, $action:ty, $idx:expr) ),+ $(,)?) => {
        $(
            fn $fn_name(
                &mut self,
                _: &$action,
                window: &mut gpui_kit::Window,
                cx: &mut gpui_kit::Context<Self>,
            ) {
                self.$target($idx, window, cx);
            }
        )+
    };
}
pub(crate) use numbered_selection_handlers;
