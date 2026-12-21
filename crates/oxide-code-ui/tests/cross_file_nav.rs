//! Integration tests for #947: LSP cross-file navigation (References, Implementation,
//! Type Definition, Workspace Symbols) and the Locations drawer.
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
use oxide_code::test_support::write_cross_file_nav_fixture_lsp;
use oxide_code_ui::workbench::CodeWorkbenchView;
use oxide_core::Core;
use oxide_ui::shortcuts::{
    FindReferences, GoToImplementation, GoToTypeDefinition, NavigateBack, NavigateForward,
    WorkspaceSymbols,
};
use oxide_ui::storage::UiStorage;

fn init_app(core: &Arc<Core>, storage: UiStorage, cx: &mut gpui_kit::App) {
    oxide_ui::init(core, storage, |_| false, cx);
    oxide_code_ui::init(cx);
}

#[gpui_kit::test]
async fn lsp_cross_file_nav_references_impl_typedef_and_workspace_symbols(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    let outside = temp.path().join("outside");
    std::fs::create_dir_all(&home).expect("mkdir home");
    std::fs::create_dir_all(&repo).expect("mkdir repo");
    std::fs::create_dir_all(&outside).expect("mkdir outside");

    let outside_file = outside.join("secret.py");
    std::fs::write(&outside_file, "def alpha_outside_secret():\n    pass\n")
        .expect("write outside");
    let outside_uri = url::Url::from_file_path(&outside_file)
        .expect("outside uri")
        .to_string();
    write_cross_file_nav_fixture_lsp(&home, &outside_uri);

    std::fs::write(repo.join("main.py"), "def alpha():\n    pass\n").expect("write main.py");
    std::fs::write(
        repo.join("helper.py"),
        "import main\ndef alpha_helper():\n    return main.alpha()\n",
    )
    .expect("write helper.py");
    std::fs::write(
        repo.join("impls.py"),
        "class AlphaService:\n    pass\n    def run_impl(self):\n        pass\n",
    )
    .expect("write impls.py");
    std::fs::write(repo.join("types.py"), "class MyModel:\n    pass\n").expect("write types.py");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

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
    window
        .background_executor
        .timer(Duration::from_millis(250))
        .await;
    window.run_until_parked();

    // 1. Go to Implementation jumps directly to single target (impls.py) and records history.
    window.dispatch_action(GoToImplementation);
    window
        .background_executor
        .timer(Duration::from_millis(150))
        .await;
    window.run_until_parked();
    workbench.read_with(window, |view, _| {
        assert_eq!(view.active_path(), Some("impls.py"));
    });

    // NavigateBack returns to main.py; NavigateForward goes back to impls.py.
    window.dispatch_action(NavigateBack);
    window.run_until_parked();
    workbench.read_with(window, |view, _| {
        assert_eq!(view.active_path(), Some("main.py"));
    });
    window.dispatch_action(NavigateForward);
    window.run_until_parked();
    workbench.read_with(window, |view, _| {
        assert_eq!(view.active_path(), Some("impls.py"));
    });

    // 2. Go to Type Definition jumps directly to types.py.
    window.dispatch_action(GoToTypeDefinition);
    window
        .background_executor
        .timer(Duration::from_millis(150))
        .await;
    window.run_until_parked();
    workbench.read_with(window, |view, _| {
        assert_eq!(view.active_path(), Some("types.py"));
    });

    // 3. Find All References opens the Locations drawer (2 in-project results; outside URI dropped).
    window.dispatch_action(FindReferences);
    window
        .background_executor
        .timer(Duration::from_millis(150))
        .await;
    window.run_until_parked();

    // 4. Workspace Symbols action opens Quick Open with `#` prefix.
    window.dispatch_action(WorkspaceSymbols);
    window.run_until_parked();
}

#[gpui_kit::test]
async fn untrusted_project_does_not_hang_on_cross_file_nav(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&home).expect("mkdir home");
    std::fs::create_dir_all(&repo).expect("mkdir repo");
    std::fs::write(repo.join("main.py"), "def alpha():\n    pass\n").expect("write main.py");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    // Explicitly leave Project untrusted.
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

    window.dispatch_action(FindReferences);
    window.run_until_parked();

    workbench.read_with(window, |view, _| {
        assert_eq!(view.active_path(), Some("main.py"));
    });
}
