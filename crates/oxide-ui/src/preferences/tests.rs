use serde_json::{Value, json};

use super::*;
use crate::shortcuts::ShortcutActionId;

/// A `ui-state.json` as the released version writes it.
fn previous_file() -> Value {
    json!({
        "oxide:appearance:v1": {
            "themeName": "Oxide Light",
            "fonts": {"ui": "Inter", "code": "Fira Code", "terminal": "Menlo"},
            "typography": {
                "ui": {"size": 14, "weight": 500},
                "code": {"size": 15, "weight": 400},
                "terminal": {"size": 16, "weight": 700}
            }
        },
        "oxide:code-editor:v1": {
            "tabSize": 2, "insertSpaces": false, "wordWrap": "wordWrapColumn",
            "lineNumbers": "relative", "renderWhitespace": "all",
            "bracketPairColorization": false, "indentGuides": false, "autoIndent": "keep",
            "autoClosingBrackets": false, "autoClosingQuotes": false, "formatOnPaste": false,
            "formatOnSave": true, "scrollBeyondLastLine": true, "lineHeight": 1.5
        },
        "oxide:shortcuts:v1": {"openSettings": "Mod+Shift+P"},
        "oxide:auto-open-pull-requests:v1": false,
        "oxide:merged-pr-linger-secs:v1": 15,
        "oxide:restore-session:v1": false,
        "oxide:show-footer:v1": false,
        "oxide:oxygen:v1": "while-working",
        "oxide:local-servers-others:v1": true,
        "oxide.layout.sidebar": 312.0,
        "oxide.layout.tools": 420.0,
        "oxide.layout.sidebar-files": 0.25,
        "oxide:split-layouts:v1": {"3": {"divider": 512.0, "maximized": "code"}}
    })
}

#[test]
fn a_preferences_file_from_the_previous_version_loads_unchanged() {
    let home = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        home.path().join("ui-state.json"),
        previous_file().to_string(),
    )
    .expect("write ui-state.json");
    let storage = UiStorage::open(home.path());

    let appearance = appearance(&storage);
    assert_eq!(appearance.theme_name, "Oxide Light");
    assert_eq!(appearance.fonts.terminal, "Menlo");
    assert_eq!(appearance.typography.terminal.size, 16);
    let editor = code_editor(&storage);
    assert_eq!(editor.tab_size, 2);
    assert_eq!(editor.word_wrap, WordWrapOption::WordWrapColumn);
    assert!(editor.format_on_save);
    assert_eq!(editor.line_height, 1.5);
    assert_eq!(
        shortcut_overrides(&storage).get(&ShortcutActionId::OpenSettings),
        Some(&"Mod+Shift+P".to_string())
    );
    assert!(!auto_open_pull_requests(&storage));
    assert_eq!(merged_pr_linger_secs(&storage), 15);
    assert!(!restore_session(&storage));
    assert_eq!(oxygen_mode(&storage), OxygenMode::WhileWorking);
    assert!(servers_outside_oxide(&storage));
    assert_eq!(sidebar_width(&storage), Some(312.0));
    assert_eq!(tools_width(&storage), Some(420.0));
    assert_eq!(files_fraction(&storage), Some(0.25));
    assert_eq!(
        split_layouts(&storage).get(&3),
        Some(&ProjectLayout {
            divider: Some(512.0),
            maximized: Some(Half::Code),
        })
    );
}

#[test]
fn every_preference_is_written_under_the_same_key_and_format() {
    let expected = previous_file();
    let source = UiStorage::in_memory();
    for (key, value) in expected.as_object().expect("an object") {
        source.write(key, value);
    }
    let written = UiStorage::in_memory();

    set_appearance(&written, &appearance(&source)).expect("a valid appearance");
    set_code_editor(&written, &code_editor(&source));
    set_shortcut_overrides(&written, &shortcut_overrides(&source));
    set_auto_open_pull_requests(&written, auto_open_pull_requests(&source));
    set_merged_pr_linger_secs(&written, merged_pr_linger_secs(&source));
    set_restore_session(&written, restore_session(&source));
    set_oxygen_mode(&written, oxygen_mode(&source));
    set_servers_outside_oxide(&written, servers_outside_oxide(&source));
    set_sidebar_width(&written, sidebar_width(&source));
    set_tools_width(&written, tools_width(&source));
    set_files_fraction(&written, files_fraction(&source));
    set_split_layouts(&written, &split_layouts(&source));

    // *Show footer* is written through the app, not the storage.
    for (key, value) in expected.as_object().expect("an object") {
        if key == keys::SHOW_FOOTER {
            continue;
        }
        if key == keys::CODE_EDITOR {
            let actual = written
                .read_value(key)
                .expect("oxide:code-editor:v1 written");
            let actual_obj = actual.as_object().expect("an object");
            for (field, expected_val) in value.as_object().expect("an object") {
                assert_eq!(actual_obj.get(field), Some(expected_val), "{key}.{field}");
            }
            continue;
        }
        assert_eq!(written.read_value(key).as_ref(), Some(value), "{key}");
    }
}

#[gpui_kit::test]
fn show_footer_is_read_at_start_up_and_remembered(cx: &mut gpui_kit::TestAppContext) {
    let home = tempfile::tempdir().expect("tempdir");
    let core = std::sync::Arc::new(oxide_core::Core::open(home.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    storage.write(keys::SHOW_FOOTER, &false);

    cx.update(|cx| {
        cx.set_global(CoreGlobal {
            core,
            storage: storage.clone(),
        });
        init_footer_shown(&storage, cx);
        assert!(!footer_shown(cx));
        set_footer_shown(true, cx);
        assert!(footer_shown(cx));
    });
    assert_eq!(storage.read_value(keys::SHOW_FOOTER), Some(json!(true)));
}

#[gpui_kit::test]
fn oxygen_and_outside_servers_are_read_at_start_up_and_remembered(
    cx: &mut gpui_kit::TestAppContext,
) {
    let home = tempfile::tempdir().expect("tempdir");
    let core = std::sync::Arc::new(oxide_core::Core::open(home.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    storage.write(keys::OXYGEN, &"always");
    storage.write(keys::LOCAL_SERVERS_OTHERS, &true);

    cx.update(|cx| {
        cx.set_global(CoreGlobal {
            core,
            storage: storage.clone(),
        });
        init_shared(&storage, cx);
        assert_eq!(oxygen(cx), OxygenMode::Always);
        assert!(servers_outside(cx));
        set_oxygen(OxygenMode::WhileWorking, cx);
        set_servers_outside(false, cx);
        assert_eq!(oxygen(cx), OxygenMode::WhileWorking);
        assert!(!servers_outside(cx));
    });
    assert_eq!(
        storage.read_value(keys::OXYGEN),
        Some(json!("while-working"))
    );
    assert_eq!(
        storage.read_value(keys::LOCAL_SERVERS_OTHERS),
        Some(json!(false))
    );
}

#[test]
fn cursor_movements_are_listed_with_their_explanations() {
    let listed = CursorMovement::ALL.map(|movement| (movement.label(), movement.description()));
    assert_eq!(
        listed,
        [
            ("Instant", "Goes straight to the next position."),
            ("Smooth", "Slides on every move, like VS Code's editor."),
            ("Elastic", "Stretches towards where it is going."),
            ("Snappy", "Instant while you type, slides on longer moves."),
        ]
    );
}

#[gpui_kit::test]
fn cursor_movement_is_smooth_unless_a_known_value_says_otherwise(
    cx: &mut gpui_kit::TestAppContext,
) {
    let home = tempfile::tempdir().expect("tempdir");
    let core = std::sync::Arc::new(oxide_core::Core::open(home.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| {
        cx.set_global(CoreGlobal {
            core,
            storage: storage.clone(),
        });
        for (stored, expected) in [
            (None, CursorMovement::Smooth),
            (Some(json!("instant")), CursorMovement::Instant),
            (Some(json!("warp")), CursorMovement::Smooth),
            (Some(json!(3)), CursorMovement::Smooth),
        ] {
            if let Some(value) = stored {
                storage.write(keys::CURSOR_MOVEMENT, &value);
            }
            init_cursor_movement(&storage, cx);
            assert_eq!(cursor_movement(cx), expected);
        }
        set_cursor_movement(CursorMovement::Instant, cx);
        assert_eq!(cursor_movement(cx), CursorMovement::Instant);
    });
    assert_eq!(
        storage.read_value(keys::CURSOR_MOVEMENT),
        Some(json!("instant"))
    );
}

#[test]
fn an_invalid_appearance_is_not_stored_and_reads_as_the_default() {
    let storage = UiStorage::in_memory();
    let mut invalid = Appearance::default();
    invalid.typography.ui.size = 9;
    assert!(set_appearance(&storage, &invalid).is_err());
    assert_eq!(storage.read_value(keys::APPEARANCE), None);
    storage.write(keys::APPEARANCE, &invalid);
    assert_eq!(appearance(&storage), Appearance::default());
}

#[test]
fn turning_session_restore_off_forgets_the_saved_session() {
    let storage = UiStorage::in_memory();
    storage.write(keys::SESSION, &"session");
    storage.write(&keys::terminal_session("1"), &"blocks");
    storage.write(&keys::terminal_history("1"), &"one");
    storage.write(keys::TERMINAL_HISTORY, &"all");
    storage.write(&keys::code_tabs("1"), &vec!["src/main.rs"]);
    storage.write(&keys::code_tabs("ssh:prod"), &vec!["app.py"]);

    set_restore_session(&storage, false);

    assert_eq!(storage.read_value(keys::SESSION), None);
    assert_eq!(storage.read_value(&keys::terminal_session("1")), None);
    assert_eq!(storage.read_value(&keys::terminal_history("1")), None);
    assert_eq!(storage.read_value(&keys::code_tabs("1")), None);
    assert_eq!(storage.read_value(&keys::code_tabs("ssh:prod")), None);
    assert_eq!(
        storage.read_value(keys::TERMINAL_HISTORY),
        Some(json!("all"))
    );
}

#[test]
fn defaults_apply_when_nothing_is_stored() {
    let storage = UiStorage::in_memory();
    assert_eq!(appearance(&storage), Appearance::default());
    assert_eq!(code_editor(&storage), CodeEditorSettings::default());
    assert!(auto_open_pull_requests(&storage));
    assert!(restore_session(&storage));
    assert_eq!(oxygen_mode(&storage), OxygenMode::Off);
    assert!(!servers_outside_oxide(&storage));
    assert_eq!(sidebar_width(&storage), None);
    assert_eq!(files_fraction(&storage), None);
}

#[test]
fn an_unsupported_linger_duration_reads_and_writes_as_the_default() {
    let storage = UiStorage::in_memory();
    assert_eq!(merged_pr_linger_duration(&storage), Duration::from_secs(5));
    storage.write(keys::MERGED_PR_LINGER_SECS, &999_u64);
    assert_eq!(merged_pr_linger_secs(&storage), 5);
    set_merged_pr_linger_secs(&storage, 30);
    assert_eq!(merged_pr_linger_secs(&storage), 30);
    set_merged_pr_linger_secs(&storage, 7);
    assert_eq!(
        storage.read_value(keys::MERGED_PR_LINGER_SECS),
        Some(json!(5))
    );
}
