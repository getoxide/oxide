//! The Code workspace of the Oxide desktop app (ADR-0036): the Files view, the multi-tab Code
//! workbench, the language server adapter and the previews.
//!
//! # Owns
//!
//! - [`files_view`]: the Files view of a Project and its folder watcher.
//! - [`workbench`]: the tabs, the editor, quick open, go to line and symbol, code actions and the
//!   Markdown, image, SVG, Mermaid and delimited-file previews, split into a model and its views.
//! - [`lsp`], [`completions`] and [`diagnostics`]: the adapter that connects the editor component
//!   to the language server client in `oxide-code`.
//! - [`language_rules`]: hands `oxide-code`'s per-language editing rules to the editor component.
//!
//! # Does not own
//!
//! The window, the docks and the Terminals: the shell places the Code workspace and connects it to
//! them. The language server protocol, the editing rules and the file operations are `oxide-code`'s
//! and Core's, and the generic widgets, the theme and the drag payloads are `oxide-ui`'s. It
//! depends on `gpui-kit`, `oxide-ui`, `oxide-code` and Core only, never on another capability or on
//! `oxide-app`.
//!
//! # Entry points
//!
//! [`init`] once at start-up, after `oxide_ui::init`; then [`files_view::FilesView`] and
//! [`workbench::CodeWorkbenchView`].

pub mod completions;
pub mod diagnostics;
pub mod files_view;
pub mod language_rules;
pub mod lsp;
mod mermaid;
pub mod outline;
pub mod preview;
mod preview_render;
mod preview_state;
pub mod scroll_filter;
pub mod visuals;
pub mod workbench;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{AnyWindowHandle, App, AppContext as _, Context, Task};

/// Makes the `n`-th item of a list selectable by one action each.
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

/// Registers what the Code workspace adds to the UI foundation: the editing rules of every
/// supported language.
pub fn init(cx: &mut App) {
    language_rules::register_language_rules(cx);
}

/// Polls a view's folder watcher on a fixed interval without panicking if `App` is
/// temporarily borrowed by a re-entrant platform loop (such as a Win32 modal loop
/// inside `Window::dispatch_event`).
pub(crate) fn spawn_watch_poll<T: 'static>(
    interval: Duration,
    window_handle: Rc<Cell<Option<AnyWindowHandle>>>,
    cx: &mut Context<T>,
    mut on_tick: impl FnMut(&mut T, &mut Context<T>) + 'static,
) -> Task<()> {
    cx.spawn(async move |weak, cx| {
        loop {
            cx.background_executor().timer(interval).await;
            if weak.upgrade().is_none() {
                break;
            }
            if let Some(handle) = window_handle.get() {
                // `AsyncApp::update_window` uses `try_borrow_mut()`, so a re-entrant
                // `RefCell` borrow skips this tick instead of panicking.
                let _ = cx
                    .update_window(handle, |_, _, app| {
                        let _ = weak.update(app, |this, cx| on_tick(this, cx)).ok();
                    })
                    .ok();
            } else if weak.update(cx, |this, cx| on_tick(this, cx)).is_err() {
                break;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Empty, IntoElement, Render, TestAppContext, Window};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestWatchView {
        ticks: Rc<AtomicUsize>,
        _task: Task<()>,
    }

    impl Render for TestWatchView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    #[gpui_kit::test]
    fn spawn_watch_poll_ticks_through_window_handle_and_stops_on_drop(cx: &mut TestAppContext) {
        let ticks = Rc::new(AtomicUsize::new(0));
        let window_handle = Rc::new(Cell::new(None));
        let wh = window_handle.clone();
        let t = ticks.clone();

        let window = cx.add_window(|_, cx| {
            let ticks = t.clone();
            TestWatchView {
                ticks,
                _task: spawn_watch_poll(
                    Duration::from_millis(100),
                    wh.clone(),
                    cx,
                    move |this: &mut TestWatchView, _| {
                        this.ticks.fetch_add(1, Ordering::Relaxed);
                    },
                ),
            }
        });
        window_handle.set(Some(window.into()));

        cx.executor().advance_clock(Duration::from_millis(100));
        cx.executor().run_until_parked();
        assert_eq!(ticks.load(Ordering::Relaxed), 1);

        cx.executor().advance_clock(Duration::from_millis(100));
        cx.executor().run_until_parked();
        assert_eq!(ticks.load(Ordering::Relaxed), 2);
    }
}

/// What the crate's tests start from.
#[cfg(test)]
mod test_support {
    use std::sync::Arc;

    use gpui_kit::App;
    use oxide_core::Core;
    use oxide_ui::storage::UiStorage;

    pub(crate) fn init_app(core: &Arc<Core>, storage: UiStorage, cx: &mut App) {
        oxide_ui::init(core, storage, |_| false, cx);
        crate::init(cx);
    }
}
