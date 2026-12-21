//! Integration tests for #948: Inlay Hints, Document Highlights (with lexical fallback),
//! Format Selection, and the Editor context menu.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::TestAppContext;
use oxide_code::test_support::write_inline_intelligence_fixture_lsp;
use oxide_code_ui::lsp::LanguageServerStatus;
use oxide_code_ui::workbench::CodeWorkbenchView;
use oxide_core::Core;
use oxide_ui::preferences::CodeEditorSettings;
use oxide_ui::shortcuts::FormatSelection;
use oxide_ui::storage::{UiStorage, keys};

fn init_app(core: &Arc<Core>, storage: UiStorage, cx: &mut gpui_kit::App) {
    oxide_ui::init(core, storage, |_| false, cx);
    oxide_code_ui::init(cx);
}

#[gpui_kit::test]
async fn lsp_inline_intelligence_inlay_hints_highlights_and_format_selection(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&home).expect("mkdir home");
    std::fs::create_dir_all(&repo).expect("mkdir repo");

    write_inline_intelligence_fixture_lsp(&home);
    std::fs::write(repo.join("main.py"), "alpha = 1+2\nprint(alpha)\n").expect("write main.py");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    let storage_for_test = storage.clone();
    cx.update(|cx| init_app(&core, storage, cx));

    let (workbench, window) = cx.add_window_view(|_, cx| {
        CodeWorkbenchView::new(
            project.id,
            repo.to_string_lossy().to_string(),
            Rc::new(|_, _| {}),
            cx,
        )
    });

    workbench.update_in(window, |view, window, cx| {
        view.open_file("main.py".to_string(), true, window, cx);
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        window
            .background_executor
            .advance_clock(Duration::from_millis(15));
        window.run_until_parked();
        let ready = workbench.read_with(window, |view, _| {
            view.language_server_status("python") == LanguageServerStatus::Ready
        });
        if ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }

    // 1. Inlay hint provider is wired when Settings › Code › Inlay Hints is enabled (default true).
    workbench.read_with(window, |view, cx| {
        assert!(view.settings().inlay_hints);
        let editor = view.active_editor_state().expect("active editor").read(cx);
        assert!(editor.lsp().inlay_hint_provider.is_some());
    });

    // Turning Inlay Hints off clears the provider immediately on reload_settings.
    let settings = CodeEditorSettings {
        inlay_hints: false,
        ..CodeEditorSettings::default()
    };
    storage_for_test.write(keys::CODE_EDITOR, &settings);
    workbench.update_in(window, |view, window, cx| {
        view.reload_settings(window, cx);
    });
    workbench.read_with(window, |view, cx| {
        assert!(!view.settings().inlay_hints);
        let editor = view.active_editor_state().expect("active editor").read(cx);
        assert!(editor.lsp().inlay_hint_provider.is_none());
    });

    // 2. Document highlights are fetched (debounced) when cursor moves onto a symbol.
    workbench.update_in(window, |view, window, cx| {
        let editor = view.active_editor_state().expect("active editor").clone();
        editor.update(cx, |s, cx| {
            s.set_selected_range(1..1, cx);
            s.focus(window, cx);
        });
    });
    window
        .background_executor
        .timer(Duration::from_millis(200))
        .await;
    window.run_until_parked();
    workbench.read_with(window, |view, cx| {
        let ranges = view.active_word_occurrence_ranges(cx);
        assert_eq!(ranges.len(), 2);
    });

    // 3. FormatSelection formats only the selected range in one atomic undo step.
    workbench.update_in(window, |view, window, cx| {
        let editor = view.active_editor_state().expect("active editor").clone();
        editor.update(cx, |s, cx| {
            s.set_selected_range(8..11, cx); // "1+2"
            s.focus(window, cx);
        });
    });
    window.dispatch_action(FormatSelection);
    window
        .background_executor
        .timer(Duration::from_millis(150))
        .await;
    window.run_until_parked();
    workbench.read_with(window, |view, cx| {
        let text = view
            .active_editor_state()
            .expect("active editor")
            .read(cx)
            .value()
            .to_string();
        assert_eq!(text, "alpha = 1 + 2\nprint(alpha)\n");
    });
}

#[gpui_kit::test]
async fn untrusted_project_falls_back_to_lexical_word_highlights(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&home).expect("mkdir home");
    std::fs::create_dir_all(&repo).expect("mkdir repo");
    std::fs::write(repo.join("main.py"), "alpha = 1\nbeta = alpha + 2\n").expect("write main.py");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("untrust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    let (workbench, window) = cx.add_window_view(|_, cx| {
        CodeWorkbenchView::new(
            project.id,
            repo.to_string_lossy().to_string(),
            Rc::new(|_, _| {}),
            cx,
        )
    });

    workbench.update_in(window, |view, window, cx| {
        view.open_file("main.py".to_string(), true, window, cx);
    });
    window.run_until_parked();

    workbench.update_in(window, |view, _window, cx| {
        let editor = view.active_editor_state().expect("active editor").clone();
        editor.update(cx, |s, cx| {
            s.set_selected_range(2..2, cx); // inside `alpha`
        });
    });
    window.run_until_parked();

    workbench.read_with(window, |view, cx| {
        let ranges = view.active_word_occurrence_ranges(cx);
        assert_eq!(ranges.len(), 2);
        let editor = view.active_editor_state().expect("active editor").read(cx);
        assert!(editor.lsp().inlay_hint_provider.is_none());
    });
}
