use oxide_core::FileContent;

use super::*;
use crate::editor::preview::FileViewMode;

fn file(content: &str) -> FileContent {
    FileContent {
        content: content.to_string(),
        binary: false,
        truncated: false,
        size: content.len() as u64,
    }
}

/// Opens `path` and loads `content` into it, the way the view does.
fn open(model: &mut WorkbenchModel, path: &str, pin: bool, content: &str) {
    if !model.activate_existing(path, pin) {
        model.insert(EditorTab::new(path, pin, ()), pin);
        if let Some(tab) = model.tab_mut(path) {
            tab.load(&file(content));
        }
    }
}

fn paths(model: &WorkbenchModel) -> Vec<&str> {
    model.tabs().iter().map(|tab| tab.path.as_str()).collect()
}

#[test]
fn a_preview_tab_is_replaced_in_place_until_it_is_pinned_or_edited() {
    let mut model = WorkbenchModel::default();
    open(&mut model, "a.rs", false, "a");
    open(&mut model, "keep.rs", true, "k");
    open(&mut model, "b.rs", false, "b");
    assert_eq!(paths(&model), ["b.rs", "keep.rs"]);
    assert_eq!(model.active_path(), Some("b.rs"));

    open(&mut model, "b.rs", true, "b");
    open(&mut model, "c.rs", false, "c");
    assert_eq!(paths(&model), ["b.rs", "keep.rs", "c.rs"]);

    model.apply_text("c.rs", "edited");
    open(&mut model, "d.rs", false, "d");
    assert_eq!(paths(&model), ["b.rs", "keep.rs", "c.rs", "d.rs"]);
}

#[test]
fn a_tab_is_dirty_while_its_text_differs_from_the_saved_one() {
    let mut model = WorkbenchModel::default();
    open(&mut model, "a.rs", false, "one");

    let Some(change) = model.apply_text("a.rs", "two") else {
        panic!("a loaded tab accepts edits");
    };
    assert_eq!(change.previous, "one");
    assert!(change.dirty && change.dirty_changed && change.was_unpinned);
    assert_eq!(model.dirty_count(), 1);
    assert!(model.active_tab().is_some_and(|tab| !tab.unpinned));

    let Some(back) = model.apply_text("a.rs", "one") else {
        panic!("a loaded tab accepts edits");
    };
    assert!(!back.dirty && back.dirty_changed);
    assert_eq!(model.dirty_count(), 0);
}

#[test]
fn a_loading_tab_ignores_edits() {
    let mut model = WorkbenchModel::default();
    model.insert(EditorTab::new("a.rs", true, ()), true);
    assert!(model.apply_text("a.rs", "typed").is_none());
    assert_eq!(model.dirty_count(), 0);
}

#[test]
fn saving_keeps_a_tab_dirty_when_it_was_edited_during_the_write() {
    let mut model = WorkbenchModel::default();
    open(&mut model, "a.rs", true, "one");
    model.apply_text("a.rs", "two");

    let Some(tab) = model.tab_mut("a.rs") else {
        panic!("open tab");
    };
    tab.mark_saved("two", "three");
    assert!(tab.dirty);
    tab.mark_saved("three", "three");
    assert!(!tab.dirty);
}

#[test]
fn save_all_takes_only_dirty_text_files() {
    let mut model = WorkbenchModel::default();
    open(&mut model, "clean.rs", true, "a");
    open(&mut model, "dirty.rs", true, "a");
    open(&mut model, "huge.rs", true, "a");
    model.apply_text("dirty.rs", "b");
    model.apply_text("huge.rs", "b");
    if let Some(tab) = model.tab_mut("huge.rs") {
        tab.truncated = true;
    }
    assert_eq!(model.paths_to_save(), ["dirty.rs"]);
}

#[test]
fn closing_the_active_tab_activates_the_one_that_takes_its_place() {
    let mut model = WorkbenchModel::default();
    for path in ["a.rs", "b.rs", "c.rs"] {
        open(&mut model, path, true, "x");
    }
    model.activate("b.rs");

    assert!(model.remove("b.rs").is_some());
    assert_eq!(model.active_path(), Some("c.rs"));
    model.remove("c.rs");
    assert_eq!(model.active_path(), Some("a.rs"));
    model.remove("a.rs");
    assert_eq!(model.active_path(), None);
    assert!(model.remove("a.rs").is_none());
}

#[test]
fn closing_other_or_all_tabs_leaves_the_dirty_ones() {
    let mut model = WorkbenchModel::default();
    for path in ["a.rs", "b.rs", "c.rs"] {
        open(&mut model, path, true, "x");
    }
    model.apply_text("b.rs", "changed");
    assert_eq!(model.clean_paths_except(Some("a.rs")), ["c.rs"]);
    assert_eq!(model.clean_paths_except(None), ["a.rs", "c.rs"]);
}

#[test]
fn next_and_previous_tab_wrap_around() {
    let mut model = WorkbenchModel::default();
    open(&mut model, "a.rs", true, "x");
    assert_eq!(model.adjacent_index(true), None);
    open(&mut model, "b.rs", true, "x");
    open(&mut model, "c.rs", true, "x");
    assert_eq!(model.adjacent_index(true), Some(0));
    assert_eq!(model.adjacent_index(false), Some(1));
    model.activate("a.rs");
    assert_eq!(model.adjacent_index(false), Some(2));
}

#[test]
fn a_disk_check_only_applies_to_the_content_it_compared() {
    let mut model = WorkbenchModel::default();
    open(&mut model, "a.rs", true, "v1");
    assert_eq!(
        model.tabs_to_check(),
        [("a.rs".to_string(), "v1".to_string())]
    );

    assert!(!model.set_externally_modified("a.rs", "stale", true));
    assert!(model.set_externally_modified("a.rs", "v1", true));
    assert!(!model.set_externally_modified("a.rs", "v1", true));
    assert!(
        model
            .active_tab()
            .is_some_and(|tab| tab.externally_modified)
    );
}

#[test]
fn watched_folders_are_listed_once() {
    let mut model = WorkbenchModel::default();
    for path in ["src/a.rs", "src/b.rs", "README.md"] {
        open(&mut model, path, true, "x");
    }
    assert_eq!(model.watched_folders(), ["", "src"]);
}

#[test]
fn files_with_a_preview_open_in_preview_and_split_needs_the_maximized_workspace() {
    let mut model = WorkbenchModel::default();
    open(&mut model, "a.rs", true, "x");
    assert!(!model.accepts_view_mode(FileViewMode::Preview));

    open(&mut model, "notes.md", true, "# one");
    assert_eq!(
        model.active_tab().map(|tab| tab.view_mode),
        Some(FileViewMode::Preview)
    );
    assert!(!model.accepts_view_mode(FileViewMode::Split));
    model.set_maximized_code(true);
    assert!(model.accepts_view_mode(FileViewMode::Split));

    if let Some(tab) = model.active_tab_mut() {
        tab.set_view_mode(FileViewMode::Split, || "# two".to_string());
        assert_eq!(tab.preview_state.content, "# two");
    }
    model.set_maximized_code(false);
    assert_eq!(
        model.active_tab().map(|tab| tab.view_mode),
        Some(FileViewMode::Preview)
    );
    model.set_maximized_code(true);
    assert_eq!(
        model.active_tab().map(|tab| tab.view_mode),
        Some(FileViewMode::Split)
    );
}

#[test]
fn a_debounced_split_preview_drops_a_stale_update() {
    let mut model = WorkbenchModel::default();
    open(&mut model, "notes.md", true, "# one");
    model.set_maximized_code(true);
    let Some(tab) = model.active_tab_mut() else {
        panic!("open tab");
    };
    tab.set_view_mode(FileViewMode::Split, || "# one".to_string());
    let stale = tab.next_preview_generation();
    let current = tab.next_preview_generation();
    assert!(!tab.apply_debounced_preview(stale, "# stale".to_string()));
    assert!(tab.apply_debounced_preview(current, "# fresh".to_string()));
    assert_eq!(tab.preview_state.content, "# fresh");
}

#[test]
fn choosing_a_language_without_a_preview_returns_the_tab_to_code() {
    let mut model = WorkbenchModel::default();
    open(&mut model, "notes.md", true, "# one");
    let Some(tab) = model.active_tab_mut() else {
        panic!("open tab");
    };
    tab.set_language("rust");
    assert_eq!(tab.effective_language(), "rust");
    assert_eq!(tab.view_mode, FileViewMode::Code);
}
