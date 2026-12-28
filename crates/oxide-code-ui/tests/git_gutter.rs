#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::TestAppContext;
use oxide_code::git_diff::DiffHunkKind;
use oxide_code_ui::files_view::FilesView;
use oxide_code_ui::workbench::CodeWorkbenchView;
use oxide_core::{Core, GitFileStatus};
use oxide_ui::preferences::{self, CodeEditorSettings};
use oxide_ui::storage::UiStorage;

fn init_app(core: &Arc<Core>, storage: UiStorage, cx: &mut gpui_kit::App) {
    oxide_ui::init(core, storage, |_| false, cx);
    oxide_code_ui::init(cx);
}

#[gpui_kit::test]
fn git_gutter_renders_hunks_and_respects_setting_toggle(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::open(tmp.path().join("oxide.db")).unwrap());
    let storage = UiStorage::in_memory();
    let project_dir = tempfile::tempdir().unwrap();
    let file_path = project_dir.path().join("main.rs");
    std::fs::write(&file_path, "line1\nLINE2\nline3\nline4\n").unwrap();
    let project = core
        .add_project(project_dir.path().to_str().unwrap())
        .unwrap();

    cx.update(|cx| init_app(&core, storage.clone(), cx));

    let window = cx.add_window(|_, cx| {
        CodeWorkbenchView::new(
            project.id,
            project_dir.path().to_str().unwrap().to_string(),
            Rc::new(|_, _| {}),
            cx,
        )
    });

    let _res = window.update(cx, |v, window, cx| {
        v.open_file("main.rs".to_string(), true, window, cx);
        v.set_active_editor_text("line1\nLINE2\nline3\nline4\n", window, cx);
        v.set_active_git_head_content(Some("line1\nline2\nline3\nline4\nline5\n".to_string()), cx);
        assert_eq!(v.active_git_hunks().len(), 2);
        assert_eq!(v.active_git_hunks()[0].kind, DiffHunkKind::Modified);
        assert_eq!(v.active_git_hunks()[1].kind, DiffHunkKind::Deleted);
        assert_eq!(v.active_git_gutter_ranges(cx).len(), 2);

        // Toggle Git Gutter off via settings.
        let mut settings = CodeEditorSettings {
            git_gutter: false,
            ..CodeEditorSettings::default()
        };
        preferences::set_code_editor(&storage, &settings);
        v.reload_settings(window, cx);
        assert!(v.active_git_gutter_ranges(cx).is_empty());

        // Toggle back on.
        settings.git_gutter = true;
        preferences::set_code_editor(&storage, &settings);
        v.reload_settings(window, cx);
        assert_eq!(v.active_git_gutter_ranges(cx).len(), 2);
    });
}

#[gpui_kit::test]
fn git_hunk_recompute_defers_edits_and_runs_for_baseline_loads(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::open(tmp.path().join("oxide.db")).unwrap());
    let storage = UiStorage::in_memory();
    let project_dir = tempfile::tempdir().unwrap();
    let root = project_dir.path().to_str().unwrap().to_string();
    std::fs::write(
        project_dir.path().join("main.rs"),
        "line1\nLINE2\nline3\nline4\n",
    )
    .unwrap();

    cx.update(|cx| init_app(&core, storage, cx));

    // A Folder workbench has no Project, so nothing refreshes the HEAD baseline behind our back.
    let window =
        cx.add_window(|_, cx| CodeWorkbenchView::new_folder(root.clone(), Rc::new(|_, _| {}), cx));

    window
        .update(cx, |v, window, cx| {
            v.open_file("main.rs".to_string(), true, window, cx);
        })
        .unwrap();

    // Let the asynchronous read finish first, so nothing overwrites the buffer mid-test.
    let mut loaded = false;
    for _ in 0..100 {
        cx.run_until_parked();
        loaded = cx.read(|app| window.read(app).is_ok_and(|v| v.is_active_tab_loaded()));
        if loaded {
            break;
        }
    }
    assert!(loaded);

    let _res = window.update(cx, |v, window, cx| {
        // A baseline load recomputes inline.
        v.set_active_git_head_content(Some("line1\nline2\nline3\nline4\nline5\n".to_string()), cx);
        assert_eq!(v.active_git_hunks().len(), 2);

        // An edit only schedules the recompute, leaving the cached hunks untouched.
        v.set_active_editor_text("line1\nLINE2\nline3\nline4\nline5\n", window, cx);
        assert_eq!(v.active_git_hunks().len(), 2);
    });

    cx.background_executor
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();

    let _res = window.update(cx, |v, _window, _cx| {
        assert_eq!(v.active_git_hunks().len(), 1);
    });
}

#[gpui_kit::test]
fn diff_peek_opens_and_reverts_single_hunk(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::open(tmp.path().join("oxide.db")).unwrap());
    let storage = UiStorage::in_memory();
    let project_dir = tempfile::tempdir().unwrap();
    std::fs::write(project_dir.path().join("demo.txt"), "a\nB\nc\nD\n").unwrap();
    let project = core
        .add_project(project_dir.path().to_str().unwrap())
        .unwrap();

    cx.update(|cx| init_app(&core, storage, cx));

    let window = cx.add_window(|_, cx| {
        CodeWorkbenchView::new(
            project.id,
            project_dir.path().to_str().unwrap().to_string(),
            Rc::new(|_, _| {}),
            cx,
        )
    });

    let _res = window.update(cx, |v, window, cx| {
        v.open_file("demo.txt".to_string(), true, window, cx);
        v.set_active_editor_text("a\nB\nc\nD\n", window, cx);
        v.set_active_git_head_content(Some("a\nb\nc\nd\n".to_string()), cx);
        assert_eq!(v.active_git_hunks().len(), 2);

        assert!(v.open_diff_peek_at_line("demo.txt", 1, window, cx));
        assert!(v.active_diff_peek().is_some());
        assert!(v.revert_diff_hunk("demo.txt", 0, window, cx));
        assert_eq!(v.active_git_hunks().len(), 1);
        assert_eq!(v.active_git_hunks()[0].new_start, 3);
    });
}

#[gpui_kit::test]
fn files_view_bubbles_git_statuses_and_dims_ignored(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::open(tmp.path().join("oxide.db")).unwrap());
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    let window = cx.add_window(|_, cx| FilesView::new(Rc::new(|_, _, _, _| {}), cx));

    let _res = window.update(cx, |v, _window, cx| {
        let mut statuses = HashMap::new();
        statuses.insert("src/lib.rs".to_string(), GitFileStatus::Modified);
        statuses.insert("src/new.rs".to_string(), GitFileStatus::Untracked);
        statuses.insert("target".to_string(), GitFileStatus::Ignored);
        v.set_git_statuses(statuses, cx);

        assert_eq!(v.git_status_for("src", true), Some(GitFileStatus::Modified));
        assert_eq!(
            v.git_status_for("src/new.rs", false),
            Some(GitFileStatus::Untracked)
        );
        assert_eq!(
            v.git_status_for("target", true),
            Some(GitFileStatus::Ignored)
        );
        // Children of an ignored directory are not dimmed; only direct `Ignored` matches are.
        assert_eq!(v.git_status_for("target/debug/oxide", false), None);
    });
}

#[gpui_kit::test]
fn files_view_git_statuses_propagate_to_code_workbench_tabs(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::open(tmp.path().join("oxide.db")).unwrap());
    let storage = UiStorage::in_memory();
    let project_dir = tempfile::tempdir().unwrap();
    std::fs::write(project_dir.path().join("new.rs"), "fn main() {}\n").unwrap();
    let project = core
        .add_project(project_dir.path().to_str().unwrap())
        .unwrap();

    cx.update(|cx| init_app(&core, storage, cx));

    let code_window = cx.add_window(|_, cx| {
        CodeWorkbenchView::new(
            project.id,
            project_dir.path().to_str().unwrap().to_string(),
            Rc::new(|_, _| {}),
            cx,
        )
    });
    let code_view = code_window
        .update(cx, |v, window, cx| {
            v.open_file("new.rs".to_string(), true, window, cx);
            v.set_active_editor_text("fn main() {}\n", window, cx);
            cx.entity()
        })
        .unwrap();

    let files_window = cx.add_window(|_, cx| {
        let mut fv = FilesView::new(Rc::new(|_, _, _, _| {}), cx);
        let code_weak = code_view.downgrade();
        fv.set_on_git_statuses_changed(Rc::new(move |statuses, cx| {
            let statuses = statuses.clone();
            let _updated = code_weak.update(cx, |cv, cx| {
                cv.set_git_statuses(statuses, cx);
            });
        }));
        fv
    });

    let mut statuses = HashMap::new();
    statuses.insert("new.rs".to_string(), GitFileStatus::Untracked);
    files_window
        .update(cx, |fv, _window, cx| {
            fv.set_git_statuses(statuses, cx);
        })
        .unwrap();

    code_window
        .update(cx, |cv, _window, cx| {
            assert_eq!(cv.git_status_for("new.rs"), Some(GitFileStatus::Untracked));
            assert_eq!(cv.active_git_hunks().len(), 1);
            assert_eq!(cv.active_git_gutter_ranges(cx).len(), 1);
        })
        .unwrap();
}
