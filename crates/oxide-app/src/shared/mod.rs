//! Shared native image inspection and GitHub UI primitives: images/lightbox, avatars, Markdown,
//! composer, reactions, split button, people/labels card, and Activity Timeline.

pub mod avatar;
pub mod back_swipe;
pub mod detail_tabs;
pub mod file_path_drag;
pub mod github_cache;
pub mod github_link_drag;
pub mod image_inspection;
pub mod images;
pub mod links;
pub mod loading;
pub mod markdown;
pub mod markdown_editor;
pub mod menu;
pub mod paths;
pub mod people;
pub mod reactions;
pub mod resize_handle;
pub mod search_field;
pub mod smooth_scroll;
pub mod split_button;
pub mod state_badge;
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

/// Wires `Up` / `Down` arrow keys on a popover or list container to `window.focus_prev` /
/// `window.focus_next`.
pub fn wire_vertical_arrow_focus_nav<E: gpui_kit::InteractiveElement>(el: E) -> E {
    el.on_key_down(
        |ev: &gpui_kit::KeyDownEvent, window, cx| match ev.keystroke.key.as_str() {
            "down" => {
                window.focus_next(cx);
                cx.stop_propagation();
            }
            "up" => {
                window.focus_prev(cx);
                cx.stop_propagation();
            }
            _ => {}
        },
    )
}

/// Callback invoked when a shared control is activated via keyboard or mouse.
pub type UiAction = std::rc::Rc<dyn Fn(&mut gpui_kit::Window, &mut gpui_kit::App)>;

/// Wires plain `Enter`/`Space` key activation and mouse click activation onto a stateful element.
pub fn wire_activatable<E: gpui_kit::StatefulInteractiveElement>(el: E, action: UiAction) -> E {
    let on_key = std::rc::Rc::clone(&action);
    el.on_key_down(move |ev: &gpui_kit::KeyDownEvent, window, cx| {
        let m = &ev.keystroke.modifiers;
        let plain = !m.control && !m.platform && !m.alt && !m.shift;
        if plain && matches!(ev.keystroke.key.as_str(), "enter" | "space") {
            on_key(window, cx);
            cx.stop_propagation();
        }
    })
    .on_click(move |ev, window, cx| {
        if matches!(ev, gpui_kit::ClickEvent::Mouse(_)) {
            action(window, cx);
        }
    })
}

/// Tracks whether the user's most recent interaction was keyboard navigation (true) or a mouse
/// click (false), so focus rings appear only for keyboard navigation (`:focus-visible`).
#[derive(Default)]
pub struct FocusVisibilityGlobal {
    pub keyboard_visible: bool,
}

impl gpui_kit::Global for FocusVisibilityGlobal {}

/// Returns `true` when keyboard focus rings should be visible.
pub fn is_keyboard_focus_visible(cx: &gpui_kit::App) -> bool {
    cx.try_global::<FocusVisibilityGlobal>()
        .is_some_and(|g| g.keyboard_visible)
}

/// Updates whether keyboard focus rings should be visible and refreshes windows if changed.
pub fn set_keyboard_focus_visible(visible: bool, cx: &mut gpui_kit::App) {
    if cx
        .try_global::<FocusVisibilityGlobal>()
        .is_some_and(|g| g.keyboard_visible == visible)
    {
        return;
    }
    cx.set_global(FocusVisibilityGlobal {
        keyboard_visible: visible,
    });
    cx.refresh_windows();
}

/// Wires a keyed tab-stop `FocusHandle`, hover/active/focus-ring styling, and keyboard/mouse
/// activation onto a selectable option row.
#[allow(clippy::too_many_arguments)]
pub fn wire_focusable_option_row<E>(
    el: E,
    focus_key: gpui_kit::SharedString,
    enabled: bool,
    hover_bg: gpui_kit::Hsla,
    active_bg: gpui_kit::Hsla,
    on_activate: UiAction,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) -> E
where
    E: gpui_kit::StatefulInteractiveElement
        + gpui_kit::Styled
        + gpui_kit::ParentElement
        + gpui_kit::component::ThemeStyled,
{
    use gpui_kit::Styled as _;
    use gpui_kit::component::ActiveTheme as _;

    let focus = window
        .use_keyed_state(focus_key, cx, |_, cx| cx.focus_handle().tab_stop(true))
        .read(cx)
        .clone();
    if !enabled {
        return el;
    }
    let focused = is_keyboard_focus_visible(cx) && focus.is_focused(window);
    let el = el
        .track_focus(&focus)
        .border_1()
        .border_color(if focused {
            cx.theme().ring
        } else {
            gpui_kit::transparent_black()
        })
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(active_bg));
    let el = if focused { el.bg(hover_bg) } else { el };
    wire_activatable(el, on_activate)
}
