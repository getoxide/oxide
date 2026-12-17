//! GitHub UI primitives: avatars, composer, reactions, split button, people/labels card, and
//! Activity Timeline. The generic widgets live in `oxide-ui`.

pub mod avatar;
pub mod back_swipe;
pub mod detail_tabs;
pub mod github_cache;
pub mod github_link_drag;
pub mod markdown_editor;
pub mod people;
pub mod reactions;
pub mod search_field;
pub mod split_button;
pub mod state_badge;
pub mod timeline;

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
