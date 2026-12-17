//! Helpers for the UI tests of the crates above (enabled by the `test-support` feature).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "test support: a failed unwrap or panic is a test failure; fixtures start their own processes"
)]

use gpui_kit::TestAppContext;

pub fn wait_until(
    cx: &mut TestAppContext,
    label: &str,
    mut pred: impl FnMut(&mut TestAppContext) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(15));
        cx.run_until_parked();
        if pred(cx) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    panic!("timed out waiting for condition: {label}");
}

pub fn mod_dot_keystroke() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-."
    } else {
        "ctrl-."
    }
}
