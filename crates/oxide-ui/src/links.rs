//! Opening web links from anywhere in the UI. Core decides which hosts open straight away;
//! a link to any other host asks first, and a link Core refuses is reported (ADR-0016).

use std::sync::Arc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::{App, Window};

use crate::bridge::CoreGlobal;

/// Opens `url` in the system browser, asking first when its host is not on Core's list.
pub fn open_external_link(url: &str, window: &mut Window, cx: &mut App) {
    let core = Arc::clone(&CoreGlobal::read(cx).core);
    match core.open_link(url) {
        Ok(()) => {}
        Err(oxide_core::Error::UnlistedLinkHost { host }) => {
            let url_for_ok = url.to_string();
            window.open_alert_dialog(cx, move |alert, _, _| {
                let core = Arc::clone(&core);
                let url_inner = url_for_ok.clone();
                alert
                    .title(format!("Open external link to {host}?"))
                    .description(url_for_ok.clone())
                    .confirm()
                    .ok_text("Open")
                    .on_ok(move |_, _, _| {
                        oxide_core::diag::best_effort(
                            "open confirmed link",
                            core.open_confirmed_link(&url_inner),
                        );
                        true
                    })
            });
        }
        Err(err) => {
            window.push_notification(err.to_string(), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{AppContext as _, Empty, TestAppContext};
    use oxide_core::Core;

    use super::*;

    fn window(cx: &mut TestAppContext) -> (tempfile::TempDir, gpui_kit::AnyWindowHandle) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(Core::open(temp.path()).expect("open core"));
        let task = cx.update(|cx| {
            crate::init(&core, crate::storage::UiStorage::in_memory(), |_| false, cx);
            gpui_kit::open_window(Default::default(), cx, |_, cx| cx.new(|_| Empty))
        });
        cx.run_until_parked();
        let mut task = std::pin::pin!(task);
        let std::task::Poll::Ready(opened) = Future::poll(
            task.as_mut(),
            &mut std::task::Context::from_waker(std::task::Waker::noop()),
        ) else {
            panic!("open_window task did not finish");
        };
        (temp, opened.expect("open window").0)
    }

    #[gpui_kit::test]
    fn a_link_to_an_unlisted_host_asks_before_opening(cx: &mut TestAppContext) {
        let (_temp, window) = window(cx);

        cx.update_window(window, |_, window, cx| {
            open_external_link("https://example.com/page", window, cx);
            assert!(window.has_active_dialog(cx));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_link_that_is_not_https_is_reported_instead_of_opened(cx: &mut TestAppContext) {
        let (_temp, window) = window(cx);

        cx.update_window(window, |_, window, cx| {
            open_external_link("http://example.com/page", window, cx);
            assert!(!window.has_active_dialog(cx));
            assert_eq!(window.notifications(cx).len(), 1);
        })
        .unwrap();
    }
}
