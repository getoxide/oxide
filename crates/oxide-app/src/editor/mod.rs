//! Files view, multi-tab Code workbench, editor settings, and native LSP integration.

pub mod completions;
pub mod diagnostics;
pub mod editing;
pub mod file_icons;
pub mod files_view;
pub mod indentation;
pub mod language_rules;
pub mod languages;
pub mod lsp;
mod mermaid;
pub mod navigation;
pub mod preview;
mod preview_render;
mod preview_state;
pub mod scroll_filter;
pub mod settings;
pub mod snippets;
pub mod visuals;
pub mod workbench;
pub mod workspace_edit;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{AnyWindowHandle, AppContext as _, Context, Task};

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
