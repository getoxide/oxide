//! Every icon-only button has an accessible name (spec #770, ticket #792): a scan of the main
//! window, Settings, both Surfaces and the Code workspace finds no button, link, tab or menu
//! item that a screen reader would announce without a name.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test support: a failed unwrap is a test failure"
)]

mod common;

use common::{Fixture, issue_json, issues_state, open_issue, open_panel, open_pr, pr_json};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Role, TestAppContext, Window};
use oxide_app_lib::shortcuts::OpenSettings;

/// Roles a pointer or keyboard user activates; each needs a name.
const ACTIONABLE: [Role; 5] = [
    Role::Button,
    Role::Link,
    Role::Tab,
    Role::MenuItem,
    Role::Switch,
];

/// The find bar of the Code workspace is gpui-kit's own search panel (`gpui-kit` 0.13): its icon
/// buttons (match case, replace, previous, next, close) have tooltips at most and no accessible
/// name, and the panel is private to the editor, so Oxide cannot name them. Everything else in
/// the window must be named.
const GPUI_KIT_FIND_BAR: &str = "search-panel";

/// The visible actionable elements of the last frame that have no accessible name.
fn unnamed(window: &Window, screen: &str) -> Vec<String> {
    window
        .elements()
        .into_iter()
        .filter(|element| element.visible())
        .filter(|element| {
            !element
                .path()
                .iter()
                .any(|id| format!("{id:?}").contains(GPUI_KIT_FIND_BAR))
        })
        .filter(|element| {
            element
                .role()
                .is_some_and(|role| ACTIONABLE.contains(&role))
        })
        .filter(|element| element.label().is_none_or(|label| label.trim().is_empty()))
        .map(|element| {
            let id = element
                .path()
                .last()
                .map(|id| format!("{id:?}"))
                .unwrap_or_default();
            let parent = element
                .path()
                .iter()
                .rev()
                .nth(3)
                .map(|id| format!("{id:?}"))
                .unwrap_or_default();
            format!("{screen}: {:?} {id} in {parent}", element.role())
        })
        .collect()
}

/// The visible actionable elements of the last frame smaller than 24×24 px.
fn too_small(window: &Window, screen: &str) -> Vec<String> {
    window
        .elements()
        .into_iter()
        .filter(|element| element.visible())
        .filter(|element| {
            element
                .role()
                .is_some_and(|role| ACTIONABLE.contains(&role))
        })
        .filter(|element| {
            let size = element.bounds().size;
            size.width < gpui_kit::px(24.) || size.height < gpui_kit::px(24.)
        })
        .map(|element| {
            let id = element
                .path()
                .last()
                .map(|id| format!("{id:?}"))
                .unwrap_or_default();
            format!(
                "{screen}: {:?} {id} {:?} {:?}",
                element.role(),
                element.label(),
                element.bounds().size
            )
        })
        .collect()
}

fn scan(f: &Fixture, cx: &mut TestAppContext, screen: &str, found: &mut Vec<String>) {
    cx.run_until_parked();
    found.extend(f.update(cx, |window, _| unnamed(window, screen)));
    let small = f.update(cx, |window, _| too_small(window, screen));
    for s in small {
        eprintln!("SMALL {s}");
    }
}

fn state() -> serde_json::Value {
    let mut state = issues_state(&[issue_json(7, "Crash on start")]);
    let pr = pr_json(12, "Faster start", "fast-start", "CLEAN");
    state["prs"] = serde_json::json!({ "fast-start": pr });
    state
}

#[gpui_kit::test]
fn every_actionable_element_has_an_accessible_name(cx: &mut TestAppContext) {
    let f = open_panel(cx, &state());
    let mut found = Vec::new();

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
        let in_find_bar = |element: &gpui_kit::test::ElementSnapshot| {
            element
                .path()
                .iter()
                .any(|id| format!("{id:?}").contains(GPUI_KIT_FIND_BAR))
        };
        assert!(
            window.elements().iter().any(in_find_bar),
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

    found.dedup();
    assert!(
        found.is_empty(),
        "{} actionable elements have no accessible name:\n{}",
        found.len(),
        found.join("\n")
    );
}
