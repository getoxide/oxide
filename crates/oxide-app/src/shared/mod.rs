//! What the shell and the Code workspace share. The GitHub widgets are in `oxide-github-ui`, the
//! generic ones in `oxide-ui`.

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
