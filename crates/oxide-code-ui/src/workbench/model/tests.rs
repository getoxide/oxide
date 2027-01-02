use lsp_types::Position;
use oxide_core::FileContent;
use oxide_ui::preferences::{RenderWhitespaceOption, WordWrapOption};

use super::*;
use crate::preview::FileViewMode;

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
    let mut model = WorkbenchModel::<()>::default();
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
    let mut model = WorkbenchModel::<()>::default();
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
    let mut model = WorkbenchModel::<()>::default();
    model.insert(EditorTab::new("a.rs", true, ()), true);
    assert!(model.apply_text("a.rs", "typed").is_none());
    assert_eq!(model.dirty_count(), 0);
}

#[test]
fn saving_keeps_a_tab_dirty_when_it_was_edited_during_the_write() {
    let mut model = WorkbenchModel::<()>::default();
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
    let mut model = WorkbenchModel::<()>::default();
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
    let mut model = WorkbenchModel::<()>::default();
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
    let mut model = WorkbenchModel::<()>::default();
    for path in ["a.rs", "b.rs", "c.rs"] {
        open(&mut model, path, true, "x");
    }
    model.apply_text("b.rs", "changed");
    assert_eq!(model.clean_paths_except(Some("a.rs")), ["c.rs"]);
    assert_eq!(model.clean_paths_except(None), ["a.rs", "c.rs"]);
}

#[test]
fn next_and_previous_tab_wrap_around() {
    let mut model = WorkbenchModel::<()>::default();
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
    let mut model = WorkbenchModel::<()>::default();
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
    let mut model = WorkbenchModel::<()>::default();
    for path in ["src/a.rs", "src/b.rs", "README.md"] {
        open(&mut model, path, true, "x");
    }
    assert_eq!(model.watched_folders(), ["", "src"]);
}

#[test]
fn files_with_a_preview_open_in_preview_and_split_needs_the_maximized_workspace() {
    let mut model = WorkbenchModel::<()>::default();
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
    let mut model = WorkbenchModel::<()>::default();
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
    let mut model = WorkbenchModel::<()>::default();
    open(&mut model, "notes.md", true, "# one");
    let Some(tab) = model.active_tab_mut() else {
        panic!("open tab");
    };
    tab.set_language("rust");
    assert_eq!(tab.effective_language(), "rust");
    assert_eq!(tab.view_mode, FileViewMode::Code);
}

fn at(path: &str, line: u32) -> NavLocation {
    NavLocation {
        path: path.to_string(),
        line,
        col: 0,
    }
}

#[test]
fn back_and_forward_retrace_the_jumps() {
    let mut model = WorkbenchModel::<()>::default();
    model.record_jump(Some(at("a.rs", 1)), &at("b.rs", 2));
    model.record_jump(Some(at("b.rs", 2)), &at("c.rs", 3));

    assert_eq!(model.go_back(Some(at("c.rs", 3))), Some(at("b.rs", 2)));
    assert_eq!(model.go_back(Some(at("b.rs", 2))), Some(at("a.rs", 1)));
    assert_eq!(model.go_back(Some(at("a.rs", 1))), None);
    assert_eq!(model.go_forward(Some(at("a.rs", 1))), Some(at("b.rs", 2)));
    assert_eq!(model.go_forward(Some(at("b.rs", 2))), Some(at("c.rs", 3)));
    assert_eq!(model.go_forward(Some(at("c.rs", 3))), None);
}

#[test]
fn a_new_jump_forgets_the_forward_history() {
    let mut model = WorkbenchModel::<()>::default();
    model.record_jump(Some(at("a.rs", 1)), &at("b.rs", 2));
    model.go_back(Some(at("b.rs", 2)));
    model.record_jump(Some(at("a.rs", 1)), &at("c.rs", 3));
    assert_eq!(model.go_forward(Some(at("c.rs", 3))), None);
}

#[test]
fn a_jump_to_where_the_cursor_is_keeps_the_history() {
    let mut model = WorkbenchModel::<()>::default();
    model.record_jump(Some(at("a.rs", 1)), &at("a.rs", 1));
    assert_eq!(model.go_back(None), None);
}

#[test]
fn history_keeps_the_latest_64_places() {
    let mut model = WorkbenchModel::<()>::default();
    for line in 0..70 {
        model.record_jump(Some(at("a.rs", line)), &at("b.rs", 0));
    }
    let places: Vec<u32> = std::iter::from_fn(|| model.go_back(None))
        .map(|place| place.line)
        .collect();
    assert_eq!(places.len(), 64);
    assert_eq!((places.first(), places.last()), (Some(&69), Some(&6)));
}

#[test]
fn a_jump_into_a_loading_file_waits_for_that_file() {
    let mut model = WorkbenchModel::<()>::default();
    model.queue_jump(at("a.rs", 4));
    assert_eq!(model.take_pending_jump("b.rs"), None);
    assert_eq!(model.take_pending_jump("a.rs"), Some(at("a.rs", 4)));
    assert_eq!(model.take_pending_jump("a.rs"), None);
}

#[test]
fn a_rename_is_taken_once() {
    let mut model = WorkbenchModel::<(), &str>::default();
    assert!(model.rename().is_none());
    model.open_rename("a.rs".to_string(), Position::new(1, 2), "input");
    assert_eq!(model.rename().map(|rename| rename.input), Some("input"));
    assert!(
        model
            .take_rename()
            .is_some_and(|rename| rename.rel_path == "a.rs")
    );
    assert!(model.take_rename().is_none());
}

#[test]
fn disk_check_silently_reloads_clean_tab_and_conflicts_on_dirty_tab() {
    let mut model = WorkbenchModel::<()>::default();
    open(&mut model, "clean.md", true, "# v1");
    open(&mut model, "dirty.md", true, "# v1");
    model.apply_text("dirty.md", "# local edit");

    // Stale check is ignored.
    assert_eq!(
        model.apply_disk_check("clean.md", "stale", DiskCheckOutcome::Modified),
        DiskReloadAction::None
    );

    // Clean tab requests silent reload without setting externally_modified.
    assert_eq!(
        model.apply_disk_check("clean.md", "# v1", DiskCheckOutcome::Modified),
        DiskReloadAction::SilentReload
    );
    assert!(
        model
            .tab("clean.md")
            .is_some_and(|t| !t.externally_modified && !t.deleted_on_disk)
    );

    // Dirty tab sets externally_modified and keeps edits.
    assert_eq!(
        model.apply_disk_check("dirty.md", "# v1", DiskCheckOutcome::Modified),
        DiskReloadAction::NotifyOnly
    );
    assert_eq!(
        model.apply_disk_check("dirty.md", "# v1", DiskCheckOutcome::Modified),
        DiskReloadAction::None
    );
    assert!(
        model
            .tab("dirty.md")
            .is_some_and(|t| t.externally_modified && t.dirty && !t.deleted_on_disk)
    );
}

#[test]
fn disk_check_marks_deleted_on_disk_and_clears_when_restored_or_saved() {
    let mut model = WorkbenchModel::<()>::default();
    open(&mut model, "gone.rs", true, "fn main() {}");

    assert_eq!(
        model.apply_disk_check("gone.rs", "fn main() {}", DiskCheckOutcome::Deleted),
        DiskReloadAction::NotifyOnly
    );
    assert_eq!(
        model.apply_disk_check("gone.rs", "fn main() {}", DiskCheckOutcome::Deleted),
        DiskReloadAction::None
    );
    assert!(
        model
            .tab("gone.rs")
            .is_some_and(|t| t.deleted_on_disk && !t.externally_modified)
    );
    // Clean deleted tab is included in paths_to_save so Save recreates it.
    assert_eq!(model.paths_to_save(), ["gone.rs"]);

    // Recreated with same content clears banner.
    assert_eq!(
        model.apply_disk_check("gone.rs", "fn main() {}", DiskCheckOutcome::Unchanged),
        DiskReloadAction::NotifyOnly
    );
    assert!(model.tab("gone.rs").is_some_and(|t| !t.deleted_on_disk));
}

#[test]
fn watched_folders_include_embedded_markdown_image_directories() {
    use crate::preview_state::LocalMarkdownImage;

    let mut model = WorkbenchModel::<()>::default();
    open(
        &mut model,
        "docs/guide.md",
        true,
        "![diagram](../assets/a.png)",
    );
    if let Some(tab) = model.tab_mut("docs/guide.md") {
        tab.preview_state
            .markdown_images
            .insert("assets/a.png".to_string(), LocalMarkdownImage::Loading(1));
    }
    assert_eq!(model.watched_folders(), ["assets", "docs"]);
}

#[test]
fn ssh_fallback_poll_runs_every_eight_ticks_only_without_watcher() {
    let mut model = WorkbenchModel::<()>::default();
    assert!(!model.should_poll_ssh_fallback(true, false, 8));

    open(&mut model, "src/lib.rs", true, "pub fn x() {}");
    assert!(!model.should_poll_ssh_fallback(false, false, 8));
    assert!(!model.should_poll_ssh_fallback(true, true, 8));
    assert!(!model.should_poll_ssh_fallback(true, false, 0));
    assert!(!model.should_poll_ssh_fallback(true, false, 7));
    assert!(model.should_poll_ssh_fallback(true, false, 8));
    assert!(model.should_poll_ssh_fallback(true, false, 16));
}

#[test]
fn splitting_a_tab_creates_a_second_group_sharing_the_buffer() {
    let mut model = WorkbenchModel::<()>::default();
    open(&mut model, "a.rs", true, "fn a() {}");
    open(&mut model, "b.rs", true, "fn b() {}");

    assert_eq!(model.group_count(), 1);
    assert!(!model.has_split_groups());
    assert!(!model.focus_next_group());

    assert!(model.split_tab_to_side("a.rs", true));
    assert_eq!(model.group_count(), 2);
    assert!(model.has_split_groups());
    assert_eq!(model.active_group_index(), 1);
    assert_eq!(model.group_tabs(0), ["a.rs", "b.rs"]);
    assert_eq!(model.group_tabs(1), ["a.rs"]);
    assert_eq!(model.group_active_path(0), Some("b.rs"));
    assert_eq!(model.group_active_path(1), Some("a.rs"));
    // Single shared buffer entry for a.rs.
    assert_eq!(model.tabs().len(), 2);
    assert!(model.is_path_open_in_other_group(0, "a.rs"));
    assert!(model.is_path_open_in_other_group(1, "a.rs"));
    assert!(!model.is_path_open_in_other_group(0, "b.rs"));
}

#[test]
fn splitting_to_the_left_inserts_new_group_at_index_zero() {
    let mut model = WorkbenchModel::<()>::default();
    open(&mut model, "a.rs", true, "a");
    open(&mut model, "b.rs", true, "b");

    assert!(model.split_tab_to_side("b.rs", false));
    assert_eq!(model.group_count(), 2);
    assert_eq!(model.active_group_index(), 0);
    assert_eq!(model.group_tabs(0), ["b.rs"]);
    assert_eq!(model.group_tabs(1), ["a.rs", "b.rs"]);
}

#[test]
fn shared_buffer_edits_and_saves_stay_synchronized_across_groups() {
    let mut model = WorkbenchModel::<()>::default();
    open(&mut model, "shared.rs", true, "v1");
    assert!(model.split_tab_to_side("shared.rs", true));

    // Edit through shared buffer; both groups observe dirty state and text.
    let change = model.apply_text("shared.rs", "v2").expect("apply text");
    assert!(change.dirty);
    assert_eq!(model.dirty_count(), 1);
    assert!(
        model
            .group_active_tab(0)
            .is_some_and(|t| t.dirty && t.last_text == "v2")
    );
    assert!(
        model
            .group_active_tab(1)
            .is_some_and(|t| t.dirty && t.last_text == "v2")
    );

    // Save once; clean in both groups without false external modification.
    model
        .tab_mut("shared.rs")
        .expect("tab")
        .mark_saved("v2", "v2");
    assert_eq!(model.dirty_count(), 0);
    assert!(
        model
            .group_active_tab(0)
            .is_some_and(|t| !t.dirty && !t.externally_modified)
    );
    assert!(
        model
            .group_active_tab(1)
            .is_some_and(|t| !t.dirty && !t.externally_modified)
    );
    assert_eq!(
        model.apply_disk_check("shared.rs", "v2", DiskCheckOutcome::Unchanged),
        DiskReloadAction::None
    );
}

#[test]
fn closing_shared_tab_keeps_other_group_alive_and_collapses_empty_group() {
    let mut model = WorkbenchModel::<()>::default();
    open(&mut model, "a.rs", true, "a");
    open(&mut model, "b.rs", true, "b");
    model.split_tab_to_side("a.rs", true);

    // Closing a.rs from group 1 collapses group 1 but keeps a.rs buffer alive in group 0.
    assert!(model.remove_from_group(1, "a.rs").is_none());
    assert_eq!(model.group_count(), 1);
    assert_eq!(model.active_group_index(), 0);
    assert!(model.tab("a.rs").is_some());
    assert_eq!(model.group_tabs(0), ["a.rs", "b.rs"]);

    // Closing a.rs now that no group references it removes the buffer.
    assert!(model.remove_from_group(0, "a.rs").is_some());
    assert!(model.tab("a.rs").is_none());
}

#[test]
fn moving_tabs_between_groups_and_focus_switching_work() {
    let mut model = WorkbenchModel::<()>::default();
    open(&mut model, "a.rs", true, "a");
    // Cannot move the only tab out of a single group.
    assert!(!model.move_active_tab_to_other_group());

    open(&mut model, "b.rs", true, "b");
    assert!(model.move_active_tab_to_other_group());
    assert_eq!(model.group_count(), 2);
    assert_eq!(model.active_group_index(), 1);
    assert_eq!(model.group_tabs(0), ["a.rs"]);
    assert_eq!(model.group_tabs(1), ["b.rs"]);

    assert!(model.focus_previous_group());
    assert_eq!(model.active_group_index(), 0);
    assert_eq!(model.active_path(), Some("a.rs"));

    assert!(model.focus_next_group());
    assert_eq!(model.active_group_index(), 1);
    assert_eq!(model.active_path(), Some("b.rs"));

    // Moving last tab of group 1 into group 0 collapses back to one group.
    assert!(model.move_active_tab_to_other_group());
    assert_eq!(model.group_count(), 1);
    assert_eq!(model.active_group_index(), 0);
    assert_eq!(model.group_tabs(0), ["a.rs", "b.rs"]);
    assert_eq!(model.active_path(), Some("b.rs"));
}

#[test]
fn divider_ratio_clamps_resets_and_narrow_width_collapses_without_losing_tabs() {
    let mut model = WorkbenchModel::<()>::default();
    open(&mut model, "a.rs", true, "a");
    open(&mut model, "b.rs", true, "b");
    model.split_tab_to_side("b.rs", true);

    model.set_editor_split_ratio(0.99);
    assert!((model.editor_split_ratio() - 0.9).abs() < f32::EPSILON);
    model.set_editor_split_ratio(0.01);
    assert!((model.editor_split_ratio() - 0.1).abs() < f32::EPSILON);
    model.reset_editor_split_ratio();
    assert!((model.editor_split_ratio() - 0.5).abs() < f32::EPSILON);

    // Narrowing below 2 * MIN_EDITOR_GROUP_WIDTH visually collapses without dropping tabs.
    assert!(model.update_editor_area_width(MIN_EDITOR_GROUP_WIDTH * 2.0 - 1.0));
    assert!(model.is_editor_split_collapsed());
    assert!(!model.is_split_visually_active());
    assert_eq!(model.group_count(), 2);
    assert_eq!(model.group_tabs(0), ["a.rs", "b.rs"]);
    assert_eq!(model.group_tabs(1), ["b.rs"]);

    // Widening restores side-by-side layout automatically.
    assert!(model.update_editor_area_width(MIN_EDITOR_GROUP_WIDTH * 2.0 + 10.0));
    assert!(!model.is_editor_split_collapsed());
    assert!(model.is_split_visually_active());
}

#[test]
fn opening_an_existing_file_in_another_group_adds_it_to_the_focused_group() {
    let mut model = WorkbenchModel::<()>::default();
    open(&mut model, "a.rs", true, "a");
    open(&mut model, "b.rs", true, "b");
    model.move_tab_to_group(0, "b.rs", 1);
    assert_eq!(model.group_tabs(0), ["a.rs"]);
    assert_eq!(model.group_tabs(1), ["b.rs"]);
    assert_eq!(model.active_group_index(), 1);

    assert!(model.activate_existing("a.rs", true));
    assert_eq!(model.active_group_index(), 1);
    assert_eq!(model.group_tabs(1), ["b.rs", "a.rs"]);
    assert_eq!(model.group_active_path(1), Some("a.rs"));
    assert_eq!(model.tabs().len(), 2);
}

#[test]
fn detect_and_apply_indentation_is_per_tab() {
    let mut model = WorkbenchModel::<()>::default();
    open(
        &mut model,
        "two.ts",
        true,
        "function f() {\n  return 1;\n}\n",
    );
    open(&mut model, "tabs.c", true, "int f() {\n\treturn 1;\n}\n");
    open(&mut model, "plain.txt", true, "hello\nworld\n");

    model
        .tab_mut("two.ts")
        .expect("two.ts")
        .detect_and_apply_indentation(true, 4);
    model
        .tab_mut("tabs.c")
        .expect("tabs.c")
        .detect_and_apply_indentation(true, 4);
    model
        .tab_mut("plain.txt")
        .expect("plain.txt")
        .detect_and_apply_indentation(true, 4);

    let two = model.tab("two.ts").expect("two.ts");
    assert!(two.insert_spaces);
    assert_eq!(two.tab_size, 2);
    assert!(two.indentation_detected);

    let tabs = model.tab("tabs.c").expect("tabs.c");
    assert!(!tabs.insert_spaces);
    assert_eq!(tabs.tab_size, 4);
    assert!(tabs.indentation_detected);

    let plain = model.tab("plain.txt").expect("plain.txt");
    assert!(plain.insert_spaces);
    assert_eq!(plain.tab_size, 4);
    assert!(!plain.indentation_detected);
}

#[test]
fn auto_save_skips_externally_modified_deleted_and_truncated_tabs() {
    let mut model = WorkbenchModel::<()>::default();
    open(&mut model, "clean.rs", true, "ok");
    open(&mut model, "dirty.rs", true, "a");
    open(&mut model, "conflict.rs", true, "a");
    open(&mut model, "deleted.rs", true, "a");
    open(&mut model, "truncated.rs", true, "a");

    model.apply_text("dirty.rs", "b");
    model.apply_text("conflict.rs", "b");
    model.apply_text("deleted.rs", "b");
    model.apply_text("truncated.rs", "b");

    model
        .tab_mut("conflict.rs")
        .expect("conflict")
        .externally_modified = true;
    model
        .tab_mut("deleted.rs")
        .expect("deleted")
        .deleted_on_disk = true;
    model.tab_mut("truncated.rs").expect("truncated").truncated = true;

    let saved: Vec<&str> = [
        "clean.rs",
        "dirty.rs",
        "conflict.rs",
        "deleted.rs",
        "truncated.rs",
    ]
    .into_iter()
    .filter(|path| model.can_auto_save(path))
    .collect();
    assert_eq!(saved, ["dirty.rs"]);
}

#[test]
fn disambiguate_tab_parents_uses_shortest_distinguishing_segment_and_reverts() {
    let paths = vec![
        "src/auth/mod.rs".to_string(),
        "src/users/mod.rs".to_string(),
        "src/main.rs".to_string(),
    ];
    let labels = disambiguate_tab_parents(&paths);
    assert_eq!(
        labels.get("src/auth/mod.rs").map(String::as_str),
        Some("auth")
    );
    assert_eq!(
        labels.get("src/users/mod.rs").map(String::as_str),
        Some("users")
    );
    assert!(!labels.contains_key("src/main.rs"));

    // Deep collisions grow only as many parent segments as needed.
    let deep = vec![
        "services/a/handlers/mod.rs".to_string(),
        "services/b/handlers/mod.rs".to_string(),
    ];
    let deep_labels = disambiguate_tab_parents(&deep);
    assert_eq!(
        deep_labels
            .get("services/a/handlers/mod.rs")
            .map(String::as_str),
        Some("a/handlers")
    );
    assert_eq!(
        deep_labels
            .get("services/b/handlers/mod.rs")
            .map(String::as_str),
        Some("b/handlers")
    );

    // Works with Windows backslash paths too.
    let win = vec![
        r"src\api\index.ts".to_string(),
        r"src\web\index.ts".to_string(),
    ];
    let win_labels = disambiguate_tab_parents(&win);
    assert_eq!(
        win_labels.get(r"src\api\index.ts").map(String::as_str),
        Some("api")
    );
    assert_eq!(
        win_labels.get(r"src\web\index.ts").map(String::as_str),
        Some("web")
    );

    // Closing the duplicate reverts to plain filename.
    let remaining = vec!["src/auth/mod.rs".to_string(), "src/main.rs".to_string()];
    assert!(disambiguate_tab_parents(&remaining).is_empty());
}

#[test]
fn move_tab_to_index_reorders_within_group_and_across_groups() {
    let mut model = WorkbenchModel::<()>::default();
    open(&mut model, "a.rs", true, "a");
    open(&mut model, "b.rs", true, "b");
    open(&mut model, "c.rs", true, "c");

    // Move c.rs to the front.
    assert!(model.move_tab_to_index(0, "c.rs", 0, 0));
    assert_eq!(model.group_tabs(0), ["c.rs", "a.rs", "b.rs"]);

    // Move c.rs to the end.
    assert!(model.move_tab_to_index(0, "c.rs", 0, 3));
    assert_eq!(model.group_tabs(0), ["a.rs", "b.rs", "c.rs"]);

    // Same position is a no-op.
    assert!(!model.move_tab_to_index(0, "b.rs", 0, 1));

    // Split and move across groups at a specific index.
    assert!(model.split_tab_to_side("c.rs", true));
    assert_eq!(model.group_tabs(0), ["a.rs", "b.rs", "c.rs"]);
    assert_eq!(model.group_tabs(1), ["c.rs"]);

    assert!(model.move_tab_to_index(0, "a.rs", 1, 0));
    assert_eq!(model.group_tabs(0), ["b.rs", "c.rs"]);
    assert_eq!(model.group_tabs(1), ["a.rs", "c.rs"]);
    assert_eq!(model.active_group_index(), 1);
    assert_eq!(model.group_active_path(1), Some("a.rs"));

    // Moving the last tab out of group 0 collapses back to one group.
    assert!(model.move_tab_to_index(0, "b.rs", 1, 1));
    assert!(model.move_tab_to_index(0, "c.rs", 1, 2));
    assert_eq!(model.group_count(), 1);
    assert_eq!(model.group_tabs(0), ["a.rs", "b.rs", "c.rs"]);
}

#[test]
fn closed_tabs_stack_is_lifo_bounded_and_deduplicates() {
    let mut model = WorkbenchModel::<()>::default();
    for i in 0..40 {
        model.push_closed_tab(ClosedTabEntry {
            path: format!("f{i}.rs"),
            group: 0,
            index: i,
            unpinned: false,
            state: Some(PersistedTabState {
                line: i as u32,
                col: 2,
                scroll_x: 0.0,
                scroll_y: (i as f32) * 10.0,
            }),
        });
    }
    assert_eq!(model.closed_tabs_len(), CLOSED_TABS_CAP);
    let last = model.pop_closed_tab().expect("last closed");
    assert_eq!(last.path, "f39.rs");
    assert_eq!(last.state.unwrap().line, 39);

    // Re-pushing an existing path moves it to the top.
    model.push_closed_tab(ClosedTabEntry {
        path: "f20.rs".into(),
        group: 1,
        index: 0,
        unpinned: true,
        state: None,
    });
    assert_eq!(model.pop_closed_tab().unwrap().path, "f20.rs");
    assert_eq!(model.pop_closed_tab().unwrap().path, "f38.rs");
}

#[test]
fn persisted_code_session_roundtrips_and_accepts_legacy_string_array() {
    let legacy = serde_json::json!(["src/a.rs", "src/b.rs"]);
    let parsed = PersistedCodeSession::from_storage_value(legacy).expect("parse legacy");
    assert_eq!(parsed.all_paths(), ["src/a.rs", "src/b.rs"]);
    assert_eq!(parsed.active_path.as_deref(), Some("src/a.rs"));
    assert_eq!(parsed.editor_split_ratio, 0.5);

    let mut model = WorkbenchModel::<()>::default();
    open(&mut model, "src/a.rs", true, "a");
    open(&mut model, "src/b.rs", true, "b");
    model.split_tab_to_side("src/b.rs", true);
    model.set_editor_split_ratio(0.65);

    let mut states = BTreeMap::new();
    states.insert(
        "src/b.rs".to_string(),
        PersistedTabState {
            line: 12,
            col: 4,
            scroll_x: 0.0,
            scroll_y: 120.0,
        },
    );
    let snap = model.snapshot_session(states);
    let json = serde_json::to_value(&snap).expect("serialize");
    let restored = PersistedCodeSession::from_storage_value(json).expect("deserialize");
    assert_eq!(restored, snap);

    // Applying restored layout skips missing files gracefully while keeping shared-buffer splits.
    let mut fresh = WorkbenchModel::<()>::default();
    open(&mut fresh, "src/b.rs", true, "b");
    fresh.apply_restored_layout(&restored);
    assert_eq!(fresh.editor_split_ratio(), 0.65);
    assert_eq!(fresh.group_count(), 2);
    assert_eq!(fresh.group_tabs(0), ["src/b.rs"]);
    assert_eq!(fresh.group_tabs(1), ["src/b.rs"]);
    assert_eq!(fresh.active_path(), Some("src/b.rs"));
}

#[test]
fn tabs_to_right_and_other_tabs_return_expected_slices() {
    let mut model = WorkbenchModel::<()>::default();
    open(&mut model, "a.rs", true, "a");
    open(&mut model, "b.rs", true, "b");
    open(&mut model, "c.rs", true, "c");

    assert_eq!(model.tabs_to_right(0, "a.rs"), ["b.rs", "c.rs"]);
    assert_eq!(model.tabs_to_right(0, "c.rs"), Vec::<String>::new());
    assert_eq!(model.other_tabs_in_group(0, "b.rs"), ["a.rs", "c.rs"]);
}

#[test]
fn effective_soft_wrap_forces_wrap_on_for_long_line_tabs() {
    // Without long lines, the setting decides.
    assert!(!effective_soft_wrap(WordWrapOption::Off, false));
    assert!(effective_soft_wrap(WordWrapOption::On, false));
    assert!(effective_soft_wrap(WordWrapOption::WordWrapColumn, false));
    assert!(effective_soft_wrap(WordWrapOption::Bounded, false));
    // With long lines, wrap is forced on whatever the setting says.
    assert!(effective_soft_wrap(WordWrapOption::Off, true));
    assert!(effective_soft_wrap(WordWrapOption::On, true));
    assert!(effective_soft_wrap(WordWrapOption::WordWrapColumn, true));
    assert!(effective_soft_wrap(WordWrapOption::Bounded, true));
}

#[test]
fn effective_show_whitespaces_follows_setting_selection_and_long_lines() {
    // None hides whitespace regardless of selection.
    assert!(!effective_show_whitespaces(
        RenderWhitespaceOption::None,
        false,
        false
    ));
    assert!(!effective_show_whitespaces(
        RenderWhitespaceOption::None,
        true,
        false
    ));
    // Selection shows whitespace only when there is a selection.
    assert!(!effective_show_whitespaces(
        RenderWhitespaceOption::Selection,
        false,
        false
    ));
    assert!(effective_show_whitespaces(
        RenderWhitespaceOption::Selection,
        true,
        false
    ));
    // Boundary, Trailing and All show whitespace regardless of selection.
    for setting in [
        RenderWhitespaceOption::Boundary,
        RenderWhitespaceOption::Trailing,
        RenderWhitespaceOption::All,
    ] {
        assert!(effective_show_whitespaces(setting, false, false));
        assert!(effective_show_whitespaces(setting, true, false));
    }
    // A long-line tab hides whitespace whatever the setting or selection.
    for setting in [
        RenderWhitespaceOption::None,
        RenderWhitespaceOption::Selection,
        RenderWhitespaceOption::Boundary,
        RenderWhitespaceOption::Trailing,
        RenderWhitespaceOption::All,
    ] {
        assert!(!effective_show_whitespaces(setting, false, true));
        assert!(!effective_show_whitespaces(setting, true, true));
    }
}

#[test]
fn has_long_lines_is_tracked_on_load_and_edit() {
    let mut model = WorkbenchModel::<()>::default();
    let long_line = "x".repeat(oxide_code::brackets::LONG_LINE_GUARD_BYTES + 1);
    let short = "fn main() {}\n";

    // Loading a file with an over-guard line flags the tab; a short file does not.
    open(&mut model, "big.log", true, &long_line);
    open(&mut model, "small.rs", true, short);
    assert!(model.tab("big.log").is_some_and(|t| t.has_long_lines));
    assert!(!model.tab("small.rs").is_some_and(|t| t.has_long_lines));

    // Editing a short tab into a long-line one flips the flag and reports the change.
    let grew = model.apply_text("small.rs", &long_line).expect("edit");
    assert!(grew.long_lines_changed);
    assert!(model.tab("small.rs").is_some_and(|t| t.has_long_lines));

    // Editing back under the guard flips it again.
    let shrank = model.apply_text("small.rs", short).expect("edit");
    assert!(shrank.long_lines_changed);
    assert!(!model.tab("small.rs").is_some_and(|t| t.has_long_lines));

    // An edit that stays under the guard reports no change.
    let same = model
        .apply_text("small.rs", "fn main() { let a = 1; }\n")
        .expect("edit");
    assert!(!same.long_lines_changed);
    assert!(!model.tab("small.rs").is_some_and(|t| t.has_long_lines));
}
