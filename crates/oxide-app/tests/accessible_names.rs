//! Accessibility scan (spec #770, ticket #792) of the main window, both Surfaces, the Code
//! workspace and every Settings section: every button, link, tab, menu item and switch has an
//! accessible name and a pointer target of at least 24×24 px.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test support: a failed unwrap is a test failure"
)]

mod common;

use common::{Fixture, issue_json, issues_state, open_issue, open_panel, open_pr, pr_json};
use gpui_kit::test::{ElementSnapshot, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Role, TestAppContext, Window, px};
use oxide_app_lib::shortcuts::OpenSettings;

/// Roles a pointer or keyboard user activates.
const ACTIONABLE: [Role; 5] = [
    Role::Button,
    Role::Link,
    Role::Tab,
    Role::MenuItem,
    Role::Switch,
];

/// The find bar of the Code workspace is gpui-kit's own search panel (`gpui-kit` 0.13): its icon
/// buttons (match case, replace, previous, next, close) have no accessible name and are 20 px or
/// less, and the panel is private to the editor, so Oxide can neither name nor size them.
const GPUI_KIT_FIND_BAR: &str = "search-panel";

/// The Code workspace, whose dense bars (tab row, status bar) use 20 px buttons (ADR-0030).
const DENSE_CODE_WORKSPACE: &str = "code-workbench";

fn within(element: &ElementSnapshot, id: &str) -> bool {
    element
        .path()
        .iter()
        .any(|segment| format!("{segment:?}").contains(id))
}

fn describe(screen: &str, element: &ElementSnapshot) -> String {
    let id = element
        .path()
        .last()
        .map(|id| format!("{id:?}"))
        .unwrap_or_default();
    format!(
        "{screen}: {:?} {id} named {:?}, {:?}",
        element.role(),
        element.label(),
        element.bounds().size
    )
}

/// What a scan of one screen found.
#[derive(Default)]
struct Findings {
    unnamed: Vec<String>,
    too_small: Vec<String>,
}

fn scan(f: &Fixture, cx: &mut TestAppContext, screen: &str, found: &mut Findings) {
    cx.run_until_parked();
    f.update(cx, |window: &mut Window, _| {
        for element in window.elements() {
            let actionable = element
                .role()
                .is_some_and(|role| ACTIONABLE.contains(&role));
            if !element.visible() || !actionable || within(&element, GPUI_KIT_FIND_BAR) {
                continue;
            }
            if element.label().is_none_or(|label| label.trim().is_empty()) {
                found.unnamed.push(describe(screen, &element));
            }
            let min = if within(&element, DENSE_CODE_WORKSPACE) {
                px(20.)
            } else {
                px(24.)
            };
            let size = element.bounds().size;
            if size.width < min || size.height < min {
                found.too_small.push(describe(screen, &element));
            }
        }
    });
}

fn state() -> serde_json::Value {
    let mut state = issues_state(&[issue_json(7, "Crash on start")]);
    let pr = pr_json(12, "Faster start", "fast-start", "CLEAN");
    state["prs"] = serde_json::json!({ "fast-start": pr });
    state
}

#[gpui_kit::test]
fn every_actionable_element_is_named_and_big_enough(cx: &mut TestAppContext) {
    let f = open_panel(cx, &state());
    let mut found = Findings::default();

    // The main window with a Terminal, the sidebar and the Issues Surface.
    scan(&f, cx, "main window and issues", &mut found);
    open_issue(&f, cx, 7);
    scan(&f, cx, "issue detail", &mut found);
    // A name says what the button does, not the picker's heading.
    f.update(cx, |window, _| {
        assert!(window.try_find_by_label("Edit assignees").is_some());
        assert!(window.try_find_by_label("Edit labels").is_some());
    });

    // The Pull requests Surface, its list and a detail.
    open_pr(&f, cx, 12);
    scan(&f, cx, "pull request detail", &mut found);
    f.update(cx, |window, _| {
        assert!(window.try_find_by_label("Edit reviewers").is_some());
    });
    f.update(cx, |window, cx| window.press("escape", cx));
    scan(&f, cx, "pull request list", &mut found);

    // The Code workspace with a file open.
    f.update(cx, |window, cx| {
        let project = f.shell.read(cx).model().read(cx).projects[0].clone();
        std::fs::write(
            std::path::Path::new(&project.path).join("notes.txt"),
            "one\ntwo\n",
        )
        .unwrap();
        f.shell.update(cx, |shell, cx| {
            shell.open_file_in_project(project.id, "notes.txt".into(), true, window, cx);
        });
    });
    scan(&f, cx, "code workspace", &mut found);
    f.update(cx, |window, cx| {
        let project = f.shell.read(cx).model().read(cx).projects[0].id;
        let code = f
            .shell
            .read(cx)
            .code_view_for_project(project)
            .unwrap()
            .clone();
        code.update(cx, |view, cx| view.focus_active_editor(window, cx));
    });
    cx.run_until_parked();
    f.update(cx, |window, cx| {
        window.dispatch_action(Box::new(oxide_app_lib::shortcuts::FindInFile), cx)
    });
    cx.run_until_parked();
    f.update(cx, |window, _| {
        assert!(
            window
                .elements()
                .iter()
                .any(|element| within(element, GPUI_KIT_FIND_BAR)),
            "the find bar opens"
        );
    });
    scan(&f, cx, "code workspace find bar", &mut found);
    f.update(cx, |window, cx| window.press("escape", cx));

    // Every Settings section.
    f.update(cx, |window, cx| {
        window.dispatch_action(Box::new(OpenSettings), cx)
    });
    for section in [
        "appearance",
        "terminal",
        "code",
        "shortcuts",
        "github",
        "updates",
    ] {
        f.update(cx, |window, cx| {
            window.click(format!("settings-tab-{section}"), cx)
        });
        scan(&f, cx, &format!("settings {section}"), &mut found);
    }

    found.unnamed.dedup();
    found.too_small.dedup();
    assert!(
        found.unnamed.is_empty(),
        "{} actionable elements have no accessible name:\n{}",
        found.unnamed.len(),
        found.unnamed.join("\n")
    );
    assert!(
        found.too_small.is_empty(),
        "{} actionable elements are smaller than 24×24 px (20 px in the Code workspace):\n{}",
        found.too_small.len(),
        found.too_small.join("\n")
    );
}

/// The shortcut recorder of a Settings row is reachable with Tab, starts recording on Enter, and
/// is announced with the action it binds.
#[gpui_kit::test]
fn the_shortcut_recorder_is_reached_with_tab_and_started_with_enter(cx: &mut TestAppContext) {
    let f = open_panel(cx, &state());
    f.update(cx, |window, cx| {
        window.dispatch_action(Box::new(OpenSettings), cx)
    });
    cx.run_until_parked();
    f.update(cx, |window, cx| window.click("settings-tab-shortcuts", cx));
    cx.run_until_parked();

    let recorder = "sc-bind-NewTerminalPicker";
    let reached = f.update(cx, |window, cx| {
        for _ in 0..80 {
            window.press("tab", cx);
            window.render_frame(cx);
            if window.find(recorder).focused() == Some(true) {
                return true;
            }
        }
        false
    });
    assert!(reached, "Tab reaches the recorder");
    f.update(cx, |window, _| {
        let label = window.find(recorder).label().map(str::to_string);
        assert!(
            label
                .as_deref()
                .is_some_and(|l| l.starts_with("New terminal")),
            "the recorder is named after its action, got {label:?}"
        );
    });
    f.update(cx, |window, cx| window.press("enter", cx));
    cx.run_until_parked();
    f.update(cx, |window, _| {
        assert!(
            window.try_find("sc-recording").is_some(),
            "Enter starts recording"
        );
    });
}
