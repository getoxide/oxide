//! Contract tests for `oxide_platform::system`: they run unchanged on macOS, Linux and Windows
//! (ADR-0019).
#![allow(
    clippy::expect_used,
    reason = "integration tests: a failed expect is a test failure"
)]

use std::collections::HashSet;

/// What `pmset` lists as held by this process.
fn power_assertions_of_this_process() -> Vec<String> {
    let listed = oxide_platform::command::resolved_command("/usr/bin/pmset")
        .args(["-g", "assertions"])
        .output()
        .expect("pmset");
    let own = format!("pid {}(", std::process::id());
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter(|line| line.contains(&own))
        .map(str::to_string)
        .collect()
}

#[test]
fn idle_sleep_is_prevented_until_the_assertion_is_dropped() {
    if !oxide_platform::system::idle_sleep_preventable() {
        return;
    }
    let assertion = oxide_platform::system::prevent_idle_sleep();
    // Only macOS lets a test read what is held without administrator rights; a Linux session may
    // also be refused the lock.
    if !cfg!(target_os = "macos") {
        return;
    }
    let assertion = assertion.expect("assertion");

    let held = power_assertions_of_this_process();
    assert_eq!(held.len(), 1, "{held:?}");
    assert!(held[0].contains("PreventUserIdleSystemSleep"), "{held:?}");
    assert!(held[0].contains("Oxide"), "{held:?}");

    drop(assertion);
    assert_eq!(power_assertions_of_this_process(), Vec::<String>::new());
}

#[test]
fn system_fonts_returns_sorted_deduplicated_non_empty_names() {
    let fonts = oxide_platform::system::system_fonts();
    let mut seen = HashSet::new();
    for font in &fonts {
        assert!(!font.is_empty(), "font name must not be empty");
        assert_eq!(font, font.trim(), "font name `{font}` must be trimmed");
        assert!(
            !font.starts_with('@'),
            "vertical GDI font `{font}` must be filtered out"
        );
        assert!(seen.insert(font.clone()), "duplicate font `{font}`");
    }
    let mut expected = fonts.clone();
    expected.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
    assert_eq!(fonts, expected, "fonts must be sorted case-insensitively");
}

#[test]
fn subscribe_dropped_files_returns_live_channel() {
    let rx = oxide_platform::system::subscribe_dropped_files();
    assert!(
        matches!(rx.try_recv(), Err(crossbeam_channel::TryRecvError::Empty)),
        "subscribe_dropped_files must return a live channel, not a disconnected no-op"
    );
}
