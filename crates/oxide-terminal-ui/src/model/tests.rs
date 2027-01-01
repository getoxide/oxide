//! The model's rules, with no window.

use gpui_kit::KeyDownEvent;
use oxide_core::LockExt as _;

use super::block::{CommandBlock, nz};
use super::history::{load_terminal_history, record_shared_history_entry};
use super::query::KITTY_STACK_LIMIT;
use super::query::TerminalQueryHandler;
use super::*;
use crate::agent_icons::detect_cli_agent;
use crate::saved_session::TerminalSessionBlock;
use oxide_ui::storage::keys;

fn model() -> TerminalModel {
    TerminalModel::new(UiStorage::in_memory(), 7, None, Some("/tmp"), None)
}

const COLORS: TerminalColors = TerminalColors {
    fg: (255, 255, 255),
    bg: (0, 0, 0),
};

/// What the shell prints when it starts the block `token`.
fn started(token: &str) -> String {
    format!("\x1b]633;Oxide;{token};start\x07")
}

/// What the shell prints when the block `token` ends.
fn ended(token: &str, exit_code: i32) -> String {
    format!("\x1b]633;Oxide;{token};end;{exit_code};/work\x07")
}

fn statuses(effects: &[Effect]) -> Vec<Option<TerminalStatus>> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::StatusChanged(status) => Some(*status),
            _ => None,
        })
        .collect()
}

fn written(effects: &[Effect]) -> Vec<u8> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Write(bytes) => Some(bytes.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn a_command_is_a_block_from_the_moment_it_is_entered_until_the_shell_ends_it() {
    let mut model = model();

    let token = model.begin_block("make".into());
    assert!(model.running);
    assert_eq!(model.blocks.len(), 1);
    assert!(!model.blocks[0].started);
    assert_eq!(
        model.history.last().map(|e| e.command.as_str()),
        Some("make")
    );

    model.process_output(
        format!("{}building\r\n", started(&token)).as_bytes(),
        COLORS,
    );
    assert!(model.blocks[0].started);
    assert!(model.blocks[0].has_visible_output);
    model.take_effects();

    model.process_output(ended(&token, 2).as_bytes(), COLORS);

    let block = &model.blocks[0];
    assert!(block.ended);
    assert_eq!(block.exit_code, Some(2));
    assert_eq!(block.output, "building\r\n");
    assert!(!model.running);
    assert_eq!(model.active_token, None);
    assert_eq!(model.cwd, "/work");
    assert_eq!(model.history.last().and_then(|e| e.exit_code), Some(2));
    let effects = model.take_effects();
    assert!(effects.iter().any(|e| matches!(e, Effect::CommandEnded)));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::RunningChanged(None)))
    );
    assert_eq!(statuses(&effects), [Some(TerminalStatus::Failed)]);
}

#[test]
fn visible_block_output_is_recomputed_after_clear_screen() {
    let mut model = model();
    let token = model.begin_block("clear".into());
    model.process_output(format!("{}first\r\n", started(&token)).as_bytes(), COLORS);
    assert!(model.blocks[0].has_visible_output);

    model.process_output(b"\x1b[2J\x1b[H", COLORS);
    assert!(!model.blocks[0].has_visible_output);
}

#[test]
fn a_command_that_lasts_is_working_and_then_done() {
    let mut model = model();
    let token = model.begin_block("sleep 9".into());
    assert!(statuses(&model.take_effects()).is_empty());

    assert!(model.show_running_command());
    assert_eq!(
        statuses(&model.take_effects()),
        [Some(TerminalStatus::Working)]
    );

    model.process_output(
        format!("{}{}", started(&token), ended(&token, 0)).as_bytes(),
        COLORS,
    );
    assert_eq!(
        statuses(&model.take_effects()),
        [Some(TerminalStatus::Done)]
    );
    assert!(!model.show_running_command(), "nothing runs any more");
}

#[test]
fn a_shell_that_exits_ends_its_block_without_an_exit_status() {
    let mut model = model();
    model.attach_shell(1, PtyWriteQueue::new(|_| {}));
    let token = model.begin_block("exit".into());
    model.process_output(started(&token).as_bytes(), COLORS);

    model.shell_exited();

    assert!(model.closed);
    assert!(!model.running);
    assert!(model.blocks[0].ended);
    assert_eq!(model.blocks[0].exit_code, None);
    assert!(
        model.write(b"ls".to_vec()).is_none(),
        "an exited shell takes no more writes"
    );
}

#[test]
fn a_command_stopped_before_it_ran_frees_the_terminal_without_an_error() {
    let mut model = model();
    model.begin_block("make".into());

    model.command_failed_to_start(&oxide_core::Error::CommandBlockStopped);

    assert_eq!(model.error, None);
    assert!(!model.running);
    assert_eq!(model.active_token, None);
    // It ended as a Ctrl+C ends one, so neither a shell exit nor a restore makes it a failure.
    model.shell_exited();
    assert!(model.blocks[0].ended);
    assert_eq!(model.blocks[0].exit_code, Some(130));
    let restored = TerminalModel::new(model.storage.clone(), 7, None, Some("/tmp"), None);
    assert_eq!(restored.blocks[0].command, "make");
    assert_eq!(restored.blocks[0].exit_code, Some(130));
}

#[test]
fn a_command_the_shell_could_not_take_shows_why() {
    let mut model = model();
    model.begin_block("make".into());

    model.command_failed_to_start(&oxide_core::Error::Terminal("broken pipe".into()));

    assert_eq!(model.error.as_deref(), Some("terminal error: broken pipe"));
    assert!(!model.running);
    assert_eq!(model.active_token, None);
}

#[test]
fn a_running_programs_terminal_query_is_answered() {
    let mut model = model();
    let token = model.begin_block("vim".into());
    model.process_output(started(&token).as_bytes(), COLORS);
    model.take_effects();

    model.process_output(b"ab\x1b[6n", COLORS);

    assert_eq!(written(&model.take_effects()), b"\x1b[1;3R");
}

#[test]
fn a_running_programs_keyboard_protocol_lasts_as_long_as_its_block() {
    let mut model = model();
    let token = model.begin_block("tui".into());
    model.process_output(format!("{}\x1b[>1u", started(&token)).as_bytes(), COLORS);

    // ConPTY takes no Kitty input, so Windows never turns it on.
    let expected = u8::from(!cfg!(windows));
    assert_eq!(model.active_kitty_keyboard_flags(), expected);

    model.process_output(ended(&token, 0).as_bytes(), COLORS);
    assert_eq!(model.active_kitty_keyboard_flags(), 0);
}

#[test]
fn history_steps_back_from_the_typed_line_and_returns_to_it() {
    let mut model = model();
    for command in ["ls", "git status"] {
        let token = model.begin_block(command.into());
        model.process_output(
            format!("{}{}", started(&token), ended(&token, 0)).as_bytes(),
            COLORS,
        );
    }
    assert_eq!(model.history_down(), None, "not in the history yet");

    assert_eq!(model.history_up("gi").as_deref(), Some("git status"));
    assert_eq!(model.history_up("git status").as_deref(), Some("ls"));
    assert_eq!(model.history_up("ls").as_deref(), Some("ls"), "the oldest");
    assert_eq!(model.history_down().as_deref(), Some("git status"));
    assert_eq!(model.history_down().as_deref(), Some("gi"));
    assert!(!model.is_navigating_history());

    assert_eq!(model.suggestion("git").as_deref(), Some("git status"));
    assert_eq!(model.suggestion("git status"), None);
    assert_eq!(model.suggestion(""), None);
}

#[test]
fn a_new_shell_is_taken_back_to_the_folder_the_old_one_was_in() {
    let mut model = model();
    model.attach_shell(1, PtyWriteQueue::new(|_| {}));
    model.enter_place(&TerminalPlace {
        folder: "/work".into(),
        project_id: None,
        repository: None,
    });

    assert_eq!(model.forget_shell(), Some(1));

    let line = model.take_return_line().expect("a cd back");
    assert!(line.contains("/work"), "{line}");
    assert!(
        model.write(b"ls".to_vec()).is_none(),
        "no shell to write to"
    );
}

#[test]
fn translates_pty_keys_with_app_cursor_and_modifiers() {
    let make_event_with_char =
        |key: &str, key_char: Option<&str>, control: bool, alt: bool, shift: bool| KeyDownEvent {
            keystroke: gpui_kit::Keystroke {
                modifiers: gpui_kit::Modifiers {
                    control,
                    alt,
                    shift,
                    platform: false,
                    function: false,
                },
                key: key.to_string(),
                key_char: key_char.map(str::to_string),
            },
            is_held: false,
            prefer_character_input: false,
        };
    let make_event = |key: &str, control: bool, alt: bool, shift: bool| {
        make_event_with_char(key, None, control, alt, shift)
    };

    assert_eq!(
        translate_pty_key(&make_event("c", true, false, false), false, false, 0),
        Some(vec![0x03])
    );
    assert_eq!(
        translate_pty_key(&make_event("r", true, false, false), false, false, 0),
        Some(vec![0x12])
    );
    assert_eq!(
        translate_pty_key(&make_event("up", false, false, false), false, false, 0),
        Some(b"\x1b[A".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("up", false, false, false), true, false, 0),
        Some(b"\x1bOA".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("up", true, false, false), false, false, 0),
        Some(b"\x1b[1;5A".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("enter", false, false, true), false, false, 0),
        Some(b"\x1b\r".to_vec())
    );
    // Italian macOS Option++ produces ']', Option+Shift++ produces '}';
    // on Windows/Linux Alt+Shift+key keeps the ESC prefix (Meta+shifted char).
    let expected_alt_plus = if cfg!(target_os = "macos") {
        b"]".to_vec()
    } else {
        b"\x1b]".to_vec()
    };
    let expected_alt_shift_plus = if cfg!(target_os = "macos") {
        b"}".to_vec()
    } else {
        b"\x1b}".to_vec()
    };
    assert_eq!(
        translate_pty_key(
            &make_event_with_char("+", Some("]"), false, true, false),
            false,
            false,
            0
        ),
        Some(expected_alt_plus)
    );
    assert_eq!(
        translate_pty_key(
            &make_event_with_char("+", Some("}"), false, true, true),
            false,
            false,
            0
        ),
        Some(expected_alt_shift_plus)
    );
    // US macOS Option+b produces non-ASCII '∫' in key_char; keep sending Meta+b (ESC b).
    assert_eq!(
        translate_pty_key(
            &make_event_with_char("b", Some("∫"), false, true, false),
            false,
            false,
            0
        ),
        Some(b"\x1bb".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("b", false, true, false), false, false, 0),
        Some(b"\x1bb".to_vec())
    );
    // Caps Lock uppercases letters when Shift/Ctrl/Alt are not held (macOS key_char stays lowercase).
    assert_eq!(
        translate_pty_key(
            &make_event_with_char("a", Some("a"), false, false, false),
            false,
            true,
            0
        ),
        Some(b"A".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event_with_char("è", Some("è"), false, false, false),
            false,
            true,
            0
        ),
        Some("È".as_bytes().to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event_with_char("1", Some("1"), false, false, false),
            false,
            true,
            0
        ),
        Some(b"1".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event_with_char("a", Some("a"), false, false, true),
            false,
            true,
            0
        ),
        Some(b"a".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("c", true, false, false), false, true, 0),
        Some(vec![0x03])
    );
    // Extended Ctrl combos.
    assert_eq!(
        translate_pty_key(&make_event("/", true, false, false), false, false, 0),
        Some(vec![0x1f])
    );
    assert_eq!(
        translate_pty_key(&make_event("space", true, false, false), false, false, 0),
        Some(vec![0x00])
    );
    assert_eq!(
        translate_pty_key(&make_event("[", true, false, false), false, false, 0),
        Some(vec![0x1b])
    );
    assert_eq!(
        translate_pty_key(&make_event("\\", true, false, false), false, false, 0),
        Some(vec![0x1c])
    );
    assert_eq!(
        translate_pty_key(&make_event("]", true, false, false), false, false, 0),
        Some(vec![0x1d])
    );
    assert_eq!(
        translate_pty_key(&make_event("^", true, false, true), false, false, 0),
        Some(vec![0x1e])
    );
    assert_eq!(
        translate_pty_key(&make_event("_", true, false, true), false, false, 0),
        Some(vec![0x1f])
    );
    assert_eq!(
        translate_pty_key(
            &make_event("backspace", true, false, false),
            false,
            false,
            0
        ),
        Some(vec![0x08])
    );
    // Modified Delete / Insert / PageUp / PageDown.
    assert_eq!(
        translate_pty_key(&make_event("delete", false, true, false), false, false, 0),
        Some(b"\x1b[3;3~".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("delete", true, false, false), false, false, 0),
        Some(b"\x1b[3;5~".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("delete", false, false, true), false, false, 0),
        Some(b"\x1b[3;2~".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("pageup", false, false, true), false, false, 0),
        Some(b"\x1b[5;2~".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("pagedown", true, false, false), false, false, 0),
        Some(b"\x1b[6;5~".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("insert", false, true, false), false, false, 0),
        Some(b"\x1b[2;3~".to_vec())
    );
    // Modified F1-F12.
    assert_eq!(
        translate_pty_key(&make_event("f1", false, false, true), false, false, 0),
        Some(b"\x1b[1;2P".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("f2", false, true, false), false, false, 0),
        Some(b"\x1b[1;3Q".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("f3", true, false, false), false, false, 0),
        Some(b"\x1b[1;5R".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("f4", true, false, true), false, false, 0),
        Some(b"\x1b[1;6S".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("f5", false, false, true), false, false, 0),
        Some(b"\x1b[15;2~".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("f6", false, true, false), false, false, 0),
        Some(b"\x1b[17;3~".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("f7", true, false, false), false, false, 0),
        Some(b"\x1b[18;5~".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("f8", true, true, false), false, false, 0),
        Some(b"\x1b[19;7~".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("f9", false, false, true), false, false, 0),
        Some(b"\x1b[20;2~".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("f10", false, true, false), false, false, 0),
        Some(b"\x1b[21;3~".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("f11", true, false, false), false, false, 0),
        Some(b"\x1b[23;5~".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("f12", true, false, true), false, false, 0),
        Some(b"\x1b[24;6~".to_vec())
    );
    // Modified arrows / Home / End & Tab / Shift+Tab.
    assert_eq!(
        translate_pty_key(&make_event("down", false, true, false), false, false, 0),
        Some(b"\x1b[1;3B".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("home", false, false, true), false, false, 0),
        Some(b"\x1b[1;2H".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("end", true, false, false), false, false, 0),
        Some(b"\x1b[1;5F".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("tab", false, false, false), false, false, 0),
        Some(b"\t".to_vec())
    );
    assert_eq!(
        translate_pty_key(&make_event("tab", false, false, true), false, false, 0),
        Some(b"\x1b[Z".to_vec())
    );
}

#[test]
fn translates_pty_keys_with_kitty_disambiguate() {
    let make_event_with_char =
        |key: &str, key_char: Option<&str>, control: bool, alt: bool, shift: bool| KeyDownEvent {
            keystroke: gpui_kit::Keystroke {
                modifiers: gpui_kit::Modifiers {
                    control,
                    alt,
                    shift,
                    platform: false,
                    function: false,
                },
                key: key.to_string(),
                key_char: key_char.map(str::to_string),
            },
            is_held: false,
            prefer_character_input: false,
        };
    let make_event = |key: &str, control: bool, alt: bool, shift: bool| {
        make_event_with_char(key, None, control, alt, shift)
    };

    // Escape is always disambiguated as CSI 27 u.
    assert_eq!(
        translate_pty_key(
            &make_event("escape", false, false, false),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\x1b[27u".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event("escape", false, false, true),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\x1b[27;2u".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event("escape", true, false, false),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\x1b[27;5u".to_vec())
    );

    // Unmodified Enter, Tab, Backspace, and plain text remain legacy under flag 1.
    assert_eq!(
        translate_pty_key(
            &make_event("enter", false, false, false),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\r".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event("tab", false, false, false),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\t".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event("backspace", false, false, false),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(vec![0x7f])
    );
    assert_eq!(
        translate_pty_key(
            &make_event_with_char("a", Some("a"), false, false, false),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"a".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event_with_char("a", Some("A"), false, false, true),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"A".to_vec())
    );

    // Modified Enter, Tab, Backspace, and F3 use Kitty disambiguated encodings.
    assert_eq!(
        translate_pty_key(
            &make_event("enter", false, false, true),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\x1b[13;2u".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event("enter", true, false, false),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\x1b[13;5u".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event("tab", false, false, true),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\x1b[9;2u".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event("backspace", true, false, false),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\x1b[127;5u".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event("backspace", false, true, false),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\x1b[127;3u".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event("f3", false, false, true),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\x1b[13;2~".to_vec())
    );

    // Ctrl and Alt combos use CSI u with Unicode codepoint.
    assert_eq!(
        translate_pty_key(
            &make_event("c", true, false, false),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\x1b[99;5u".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event("c", true, false, true),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\x1b[99;6u".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event("[", true, false, false),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\x1b[91;5u".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event("space", true, false, false),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\x1b[32;5u".to_vec())
    );
    assert_eq!(
        translate_pty_key(
            &make_event("b", false, true, false),
            false,
            false,
            KITTY_DISAMBIGUATE
        ),
        Some(b"\x1b[98;3u".to_vec())
    );
    if cfg!(target_os = "macos") {
        assert_eq!(
            translate_pty_key(
                &make_event_with_char("+", Some("]"), false, true, false),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"]".to_vec())
        );
    }
}

#[test]
fn kitty_keyboard_protocol_query_push_pop_set_and_alt_screen_stacks() {
    if cfg!(windows) {
        return;
    }
    let mut parser =
        vt100::Parser::new_with_callbacks(nz(24), nz(80), 0, TerminalQueryHandler::default());
    let feed_and_take_replies =
        |parser: &mut vt100::Parser<TerminalQueryHandler>, bytes: &[u8]| -> Vec<u8> {
            parser.process(bytes);
            std::mem::take(&mut parser.callbacks_mut().replies)
        };

    // Initial query reports 0.
    assert_eq!(feed_and_take_replies(&mut parser, b"\x1b[?u"), b"\x1b[?0u");

    // Push flag 1 -> query replies 1.
    assert_eq!(
        feed_and_take_replies(&mut parser, b"\x1b[>1u\x1b[?u"),
        b"\x1b[?1u"
    );

    // Unsupported bits are masked off (31 -> 1).
    assert_eq!(
        feed_and_take_replies(&mut parser, b"\x1b[>31u\x1b[?u"),
        b"\x1b[?1u"
    );

    // Push 0 disables until popped.
    assert_eq!(
        feed_and_take_replies(&mut parser, b"\x1b[>0u\x1b[?u"),
        b"\x1b[?0u"
    );
    assert_eq!(
        feed_and_take_replies(&mut parser, b"\x1b[<u\x1b[?u"),
        b"\x1b[?1u"
    );

    // Pop remaining entries and over-pop safely floors at 0.
    assert_eq!(
        feed_and_take_replies(&mut parser, b"\x1b[<10u\x1b[?u"),
        b"\x1b[?0u"
    );

    // Set mode 1 (replace), mode 2 (union), mode 3 (clear), omitted mode (defaults to 1).
    assert_eq!(
        feed_and_take_replies(&mut parser, b"\x1b[=1;1u\x1b[?u"),
        b"\x1b[?1u"
    );
    assert_eq!(
        feed_and_take_replies(&mut parser, b"\x1b[=1;3u\x1b[?u"),
        b"\x1b[?0u"
    );
    assert_eq!(
        feed_and_take_replies(&mut parser, b"\x1b[=1;2u\x1b[?u"),
        b"\x1b[?1u"
    );
    assert_eq!(
        feed_and_take_replies(&mut parser, b"\x1b[=0u\x1b[?u"),
        b"\x1b[?0u"
    );

    // Separate stacks for main screen vs alternate screen.
    assert_eq!(
        feed_and_take_replies(&mut parser, b"\x1b[?1049h\x1b[>1u\x1b[?u"),
        b"\x1b[?1u"
    );
    assert_eq!(
        feed_and_take_replies(&mut parser, b"\x1b[?1049l\x1b[?u"),
        b"\x1b[?0u"
    );
    assert_eq!(
        feed_and_take_replies(&mut parser, b"\x1b[?1049h\x1b[?u"),
        b"\x1b[?1u"
    );

    // DECSTR soft reset clears the current screen's stack.
    assert_eq!(
        feed_and_take_replies(&mut parser, b"\x1b[!p\x1b[?u"),
        b"\x1b[?0u"
    );

    // Stack depth cap does not grow unboundedly.
    for _ in 0..100 {
        parser.process(b"\x1b[>1u");
    }
    assert!(parser.callbacks().kitty_keyboard.alt.len() <= KITTY_STACK_LIMIT);
}

#[test]
fn ansi_cursor_save_restore_works_on_main_and_alt_without_colliding_with_kitty() {
    let mut parser =
        vt100::Parser::new_with_callbacks(nz(24), nz(80), 0, TerminalQueryHandler::default());
    let colors = TerminalColors {
        fg: (255, 255, 255),
        bg: (0, 0, 0),
    };

    // Main screen: save at (row 3, col 5) with bold, move away and reset attrs, restore & write.
    let replies = query::feed_parser_with_callbacks(
        &mut parser,
        b"\x1b[4;6H\x1b[1m\x1b[s\x1b[0m\x1b[10;1H\x1b[uX",
        colors,
        false,
    )
    .replies;
    assert!(replies.is_empty());
    assert_eq!(parser.screen().cursor_position(), (3, 6));
    let cell = parser.screen().cell(3, 5).expect("cell at restored pos");
    assert_eq!(cell.contents(), "X");
    assert!(cell.bold());

    // Alternate screen: interleave Kitty keyboard protocol push/query with CSI s / CSI u.
    let replies = query::feed_parser_with_callbacks(
        &mut parser,
        b"\x1b[?1049h\x1b[>1u\x1b[2;4H\x1b[3m\x1b[s\x1b[?u\x1b[0m\x1b[8;1H\x1b[uY\x1b[<1u\x1b[?u",
        colors,
        false,
    )
    .replies;
    // ConPTY takes no Kitty input, so Windows never engages the protocol and ignores the
    // Kitty push/pop/query there; cursor save/restore still works on every platform.
    let expected_replies: &[u8] = if cfg!(windows) {
        b""
    } else {
        b"\x1b[?1u\x1b[?0u"
    };
    assert_eq!(replies, expected_replies);
    assert_eq!(parser.screen().cursor_position(), (1, 4));
    let alt_cell = parser
        .screen()
        .cell(1, 3)
        .expect("alt cell at restored pos");
    assert_eq!(alt_cell.contents(), "Y");
    assert!(alt_cell.italic());
}

#[test]
fn synchronized_output_reads_the_previous_complete_frame_until_termination() {
    let mut parser =
        vt100::Parser::new_with_callbacks(nz(4), nz(40), 0, TerminalQueryHandler::default());
    query::feed_parser_with_callbacks(&mut parser, b"OLD\r\n", COLORS, false);
    let outcome = query::feed_parser_with_callbacks(
        &mut parser,
        b"\x1b[?2026h\x1b[2J\x1b[HNEW\r\n",
        COLORS,
        false,
    );
    assert!(outcome.replies.is_empty());
    assert!(outcome.sync_output);
    let visible = visible_screen(&parser);
    assert_eq!(visible.contents(), "OLD");
    assert_ne!(visible.contents(), parser.screen().contents());

    let sync =
        query::feed_parser_with_callbacks(&mut parser, b"\x1b[?2026l", COLORS, true).sync_output;
    assert!(!sync);
    assert_eq!(visible_screen(&parser).contents(), "NEW");
}

#[test]
fn unterminated_synchronized_output_flushes_on_the_byte_cap() {
    let mut parser =
        vt100::Parser::new_with_callbacks(nz(4), nz(40), 0, TerminalQueryHandler::default());
    query::feed_parser_with_callbacks(&mut parser, b"OLD\r\n", COLORS, false);
    let mut bytes = b"\x1b[?2026h\x1b[2J\x1b[HNEW\r\n".to_vec();
    bytes.resize(SYNC_OUTPUT_MAX_BYTES, b'x');
    let sync = query::feed_parser_with_callbacks(&mut parser, &bytes, COLORS, false).sync_output;
    assert!(!sync);
    assert!(parser.callbacks().sync_screen.is_none());
    assert_eq!(
        visible_screen(&parser).contents(),
        parser.screen().contents()
    );
}

#[test]
fn model_safety_flush_releases_frozen_frames_and_invalidates_block_caches() {
    let mut model = model();
    let token = model.begin_block("sync-test".into());
    model.process_output(format!("{}OLD\r\n", started(&token)).as_bytes(), COLORS);
    model.process_output(b"\x1b[?2026h\x1b[2J\x1b[HNEW\r\n", COLORS);
    assert!(model.sync_output);
    assert!(
        model
            .active_block_parser()
            .expect("active block parser")
            .lock_recover()
            .callbacks()
            .sync_screen
            .is_some()
    );

    model.flush_sync_output();
    assert!(!model.sync_output);
    assert!(
        model
            .active_block_parser()
            .expect("active block parser")
            .lock_recover()
            .callbacks()
            .sync_screen
            .is_none()
    );
    assert_eq!(
        model.blocks[0].line_cache.borrow().cached_row_count(),
        0,
        "safety flush must invalidate cached rows"
    );
}

/// Asserts two parsers ended their stream in the same grid, cursor and screen state.
fn assert_same_screen_state(
    a: &vt100::Parser<TerminalQueryHandler>,
    b: &vt100::Parser<TerminalQueryHandler>,
) {
    assert_eq!(a.screen().contents(), b.screen().contents());
    assert_eq!(a.screen().cursor_position(), b.screen().cursor_position());
    assert_eq!(a.screen().alternate_screen(), b.screen().alternate_screen());
}

#[test]
fn sequences_split_across_reads_match_a_whole_read() {
    // Cursor save/restore (`\x1b[s` / `\x1b[u`) and the alternate-screen mode 1047, cut at
    // every possible boundary by feeding one byte at a time, including the split
    // `\x1b[?104` + `7h`.
    let payload: &[u8] = b"AB\x1b[s\r\nXXXX\x1b[uCD\x1b[?1047h";

    // The fullscreen parser, with no command running.
    let mut whole = model();
    whole.process_output(payload, COLORS);
    let mut split = model();
    for &byte in payload {
        split.process_output(&[byte], COLORS);
    }
    assert_same_screen_state(
        &whole.fullscreen_parser.lock_recover(),
        &split.fullscreen_parser.lock_recover(),
    );

    // The same stream through an interactive SSH session's fullscreen viewport.
    let mut whole_ssh = model();
    whole_ssh.set_running(true, "ssh build-host".into());
    whole_ssh.process_output(payload, COLORS);
    let mut split_ssh = model();
    split_ssh.set_running(true, "ssh build-host".into());
    for &byte in payload {
        split_ssh.process_output(&[byte], COLORS);
    }
    assert_same_screen_state(
        &whole_ssh.fullscreen_parser.lock_recover(),
        &split_ssh.fullscreen_parser.lock_recover(),
    );

    // The same stream inside a normal-screen Command block.
    let mut whole_block = model();
    let whole_token = whole_block.begin_block("split".into());
    let mut chunk = started(&whole_token).into_bytes();
    chunk.extend_from_slice(payload);
    whole_block.process_output(&chunk, COLORS);
    let mut split_block = model();
    let split_token = split_block.begin_block("split".into());
    for &byte in started(&split_token).as_bytes() {
        split_block.process_output(&[byte], COLORS);
    }
    for &byte in payload {
        split_block.process_output(&[byte], COLORS);
    }
    assert_same_screen_state(
        &whole_block
            .active_block_parser()
            .expect("whole block parser")
            .lock_recover(),
        &split_block
            .active_block_parser()
            .expect("split block parser")
            .lock_recover(),
    );
}

#[test]
fn colon_sgr_subparameters_resolve_to_the_semicolon_form() {
    let mut parser =
        vt100::Parser::new_with_callbacks(nz(24), nz(80), 0, TerminalQueryHandler::default());
    query::feed_parser_with_callbacks(
        &mut parser,
        b"\x1b[38:2::255:100:50mA\x1b[0m\x1b[4:3mB\x1b[0m",
        COLORS,
        false,
    );
    let a = parser.screen().cell(0, 0).expect("cell A");
    assert_eq!(a.fgcolor(), vt100::Color::Rgb(255, 100, 50));
    let b = parser.screen().cell(0, 1).expect("cell B");
    assert!(b.underline());
}

#[test]
fn flush_sync_output_resets_sync_state_on_every_parser() {
    let mut model = model();
    let token = model.begin_block("sync-test".into());
    model.process_output(format!("{}OLD\r\n", started(&token)).as_bytes(), COLORS);
    model.process_output(b"\x1b[?2026h\x1b[2J\x1b[HNEW\r\n", COLORS);
    {
        let parser = model
            .active_block_parser()
            .expect("active block parser")
            .lock_recover();
        let cb = parser.callbacks();
        assert!(cb.sync_output);
        assert!(cb.sync_output_bytes > 0);
    }

    model.flush_sync_output();

    let fs = model.fullscreen_parser.lock_recover();
    let cb = fs.callbacks();
    assert!(!cb.sync_output);
    assert_eq!(cb.sync_output_bytes, 0);
    assert!(cb.sync_screen.is_none());
    let parser = model
        .active_block_parser()
        .expect("active block parser")
        .lock_recover();
    let cb = parser.callbacks();
    assert!(!cb.sync_output);
    assert_eq!(cb.sync_output_bytes, 0);
    assert!(cb.sync_screen.is_none());
    assert!(!model.sync_output);
}

#[test]
fn back_to_back_sync_close_and_open_completes_the_frame() {
    let mut parser =
        vt100::Parser::new_with_callbacks(nz(4), nz(40), 0, TerminalQueryHandler::default());
    query::feed_parser_with_callbacks(
        &mut parser,
        b"\x1b[?2026h\x1b[2J\x1b[HNEW\r\n",
        COLORS,
        false,
    );
    // `?2026l` ends the frame and `?2026h` opens a new one within the same chunk.
    let outcome =
        query::feed_parser_with_callbacks(&mut parser, b"\x1b[?2026l\x1b[?2026h", COLORS, true);
    assert!(outcome.completed_sync_frame);
    assert!(outcome.sync_output);
    assert!(parser.callbacks().sync_screen.is_some());

    // The model accumulates the flag until the view takes it.
    let mut model = model();
    let token = model.begin_block("sync-test".into());
    model.process_output(format!("{}OLD\r\n", started(&token)).as_bytes(), COLORS);
    model.process_output(b"\x1b[?2026h\x1b[2J\x1b[HNEW\r\n", COLORS);
    assert!(!model.take_completed_sync_frame());
    model.process_output(b"\x1b[?2026l\x1b[?2026h", COLORS);
    assert!(model.take_completed_sync_frame());
    assert!(!model.take_completed_sync_frame());
}

#[test]
fn encode_pty_paste_sanitizes_escape_sequences_in_bracketed_mode() {
    assert_eq!(encode_pty_paste("hello", true), b"\x1b[200~hello\x1b[201~");
    assert_eq!(encode_pty_paste("hello\x1b[201~", false), b"hello\x1b[201~");

    for malicious in [
        "safe\x1b[201~id\r",
        "safe\u{009b}201~id\r",
        "\x1b[\x1b[201~201~id\r",
    ] {
        let encoded = encode_pty_paste(malicious, true);
        assert!(encoded.starts_with(b"\x1b[200~"));
        assert!(encoded.ends_with(b"\x1b[201~"));
        let payload = &encoded[b"\x1b[200~".len()..encoded.len() - b"\x1b[201~".len()];
        let payload_str = std::str::from_utf8(payload).unwrap();
        assert!(!payload_str.contains('\x1b'));
        assert!(!payload_str.contains('\u{009b}'));
        assert!(!payload_str.contains("\x1b[201~"));
        assert!(!payload_str.contains("\u{009b}201~"));
    }
}

#[test]
fn block_copy_extracts_command_and_output() {
    let mut block = CommandBlock::new("t-1".into(), "echo hello".into(), 4, 40);
    assert_eq!(block_output_text(&block), "");
    assert_eq!(block_command_and_output(&block), "echo hello");

    oxide_core::LockExt::lock_recover(&*block.parser).process(b"hello\r\nworld");
    block.has_visible_output = true;

    assert_eq!(block_output_text(&block), "hello\nworld");
    assert_eq!(block_command_and_output(&block), "echo hello\nhello\nworld");
}

#[test]
fn the_status_query_is_answered_so_agents_report() {
    let mut parser =
        vt100::Parser::new_with_callbacks(nz(24), nz(80), 0, TerminalQueryHandler::default());
    parser.process(b"\x1b]7501;?\x1b\\");
    assert!(
        parser
            .callbacks()
            .replies
            .starts_with(b"\x1b]7501;?:states=")
    );
}

#[test]
fn dec_1004_toggles_focus_reporting_in_query_handler() {
    let mut parser =
        vt100::Parser::new_with_callbacks(nz(24), nz(80), 0, TerminalQueryHandler::default());
    assert!(!parser.callbacks().focus_reporting);
    parser.process(b"\x1b[?1004h");
    assert!(parser.callbacks().focus_reporting);
    parser.process(b"\x1b[?1004l");
    assert!(!parser.callbacks().focus_reporting);
    parser.process(b"\x1b[?2026;1004h");
    assert!(parser.callbacks().focus_reporting);
    assert!(parser.callbacks().sync_output);
    parser.process(b"\x1b[?1004;2026l");
    assert!(!parser.callbacks().focus_reporting);
    assert!(!parser.callbacks().sync_output);
}

#[test]
fn load_terminal_history_prefers_per_tab_key_and_falls_back_to_restored_blocks() {
    let storage = UiStorage::in_memory();
    let restored = PersistedTerminalSession {
        cwd: None,
        blocks: vec![TerminalSessionBlock {
            command: "echo block".into(),
            output: String::new(),
            exit_code: Some(0),
            at: 100,
            completed_at: 110,
        }],
    };

    let from_blocks = load_terminal_history(&storage, "401", Some(&restored));
    assert_eq!(from_blocks.len(), 1);
    assert_eq!(from_blocks[0].command, "echo block");

    record_shared_history_entry(
        &storage,
        CommandHistory {
            command: "echo shared".into(),
            at: 150,
            exit_code: Some(0),
        },
    );
    let from_shared = load_terminal_history(&storage, "402", None);
    assert_eq!(from_shared.len(), 1);
    assert_eq!(from_shared[0].command, "echo shared");

    storage.write(
        &keys::terminal_history("401"),
        &vec![CommandHistory {
            command: "echo dedicated".into(),
            at: 200,
            exit_code: Some(0),
        }],
    );
    let from_key = load_terminal_history(&storage, "401", Some(&restored));
    assert_eq!(from_key.len(), 1);
    assert_eq!(from_key[0].command, "echo dedicated");
}

#[test]
fn detects_gh_pr_mutating_commands() {
    assert!(is_gh_pr_mutation("gh pr create --fill"));
    assert!(is_gh_pr_mutation("git push && gh pr create --base main"));
    assert!(is_gh_pr_mutation(
        "GH_HOST=github.com /opt/homebrew/bin/gh pr merge 42 --squash"
    ));
    assert!(is_gh_pr_mutation("gh pr close 10"));
    assert!(is_gh_pr_mutation("gh pr review 42 --approve"));
    assert!(!is_gh_pr_mutation("gh pr list"));
    assert!(!is_gh_pr_mutation("gh pr view 42"));
    assert!(!is_gh_pr_mutation("echo gh pr create"));
}

#[test]
fn ended_agent_banner_only_replaces_empty_output() {
    let agy = detect_cli_agent(Some("agy --dangerously-skip-permissions"));
    assert!(agy.is_some());
    // When the agent left no main-screen output, show the "session ended" line.
    assert_eq!(ended_agent_banner(agy, true, true, false), agy);
    // When the agent printed output (such as a resume command), keep the output visible.
    assert_eq!(ended_agent_banner(agy, true, true, true), None);
    // While running, no ended banner.
    assert_eq!(ended_agent_banner(agy, false, true, false), None);
}

#[test]
fn oxide_remote_foreground_and_offline_status_replay_update_model_immediately() {
    let mut model = TerminalModel::new(UiStorage::in_memory(), 901, None, None, None);
    model.is_persistent_ssh = true;

    // Out-of-band foreground process detection for wrapped/aliased agents without Command blocks.
    model.apply_remote_foreground_programs(&["node".to_owned(), "claude".to_owned()]);
    assert_eq!(
        model.running_program().and_then(|p| p.agent).map(|a| a.id),
        Some("claude")
    );
    model.apply_remote_foreground_programs(&["python3".to_owned(), "antigravity".to_owned()]);
    assert_eq!(
        model.running_program().and_then(|p| p.agent).map(|a| a.id),
        Some("antigravity")
    );
    model.apply_remote_foreground_programs(&["codex".to_owned()]);
    assert_eq!(
        model.running_program().and_then(|p| p.agent).map(|a| a.id),
        Some("codex")
    );
    model.apply_remote_foreground_programs(&["opencode".to_owned()]);
    assert_eq!(
        model.running_program().and_then(|p| p.agent).map(|a| a.id),
        Some("opencode")
    );
    model.apply_remote_foreground_programs(&[]);
    assert!(model.running_program().is_none());

    // Offline OSC 7501 status replayed on reattach surfaces immediately even when !running.
    let _ = model.take_effects();
    model.apply_remote_status(Some(oxide_core::RemoteTerminalStatus::Done));
    let effects = model.take_effects();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::StatusChanged(Some(TerminalStatus::Done))))
    );

    model.apply_remote_status(Some(oxide_core::RemoteTerminalStatus::NeedsInput));
    let effects = model.take_effects();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::StatusChanged(Some(TerminalStatus::NeedsInput))))
    );

    model.apply_remote_status(Some(oxide_core::RemoteTerminalStatus::Failed));
    let effects = model.take_effects();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::StatusChanged(Some(TerminalStatus::Failed))))
    );
}

#[test]
fn ssh_terminal_never_emits_return_cd_line() {
    let mut model = TerminalModel::new(
        UiStorage::in_memory(),
        902,
        None,
        None,
        Some("/home/alice/repo".into()),
    );
    model.ssh = Some(TerminalSshHost {
        connection_key: "oxide:prod".into(),
        alias: "prod".into(),
        endpoint: "alice@prod".into(),
    });
    assert_eq!(model.take_return_line(), None);
    // Consumed once.
    assert_eq!(model.take_restore_cwd(), None);

    let mut local = TerminalModel::new(
        UiStorage::in_memory(),
        903,
        None,
        None,
        Some("/home/alice/repo".into()),
    );
    let line = local.take_return_line().expect("local return line");
    assert!(line.contains("/home/alice/repo"));
}

#[test]
fn oxide_remote_replay_suppresses_stale_replies_and_osc52_then_resumes() {
    let mut model = TerminalModel::new(UiStorage::in_memory(), 904, None, None, None);
    model.is_persistent_ssh = true;
    // Historical chunk containing DSR, DA, OSC 52, and synchronized output start.
    let replay = b"\x1b[?2026h\x1b[6n\x1b[c\x1b]52;c;c3RhbGU=\x07hi";
    model.replay_bytes_remaining = replay.len();
    let _ = model.process_output(
        replay,
        TerminalColors {
            fg: (255, 255, 255),
            bg: (0, 0, 0),
        },
    );
    let effects = model.take_effects();
    assert!(
        !effects.iter().any(|e| matches!(e, Effect::Write(_))),
        "replay must not emit query replies"
    );
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::CopyToClipboard(_))),
        "replay must not overwrite clipboard via OSC 52"
    );
    assert!(
        !model.sync_output,
        "sync_output must be cleared at end of replay"
    );

    // Live output after replay responds to DSR normally.
    let _ = model.process_output(
        b"\x1b[6n",
        TerminalColors {
            fg: (255, 255, 255),
            bg: (0, 0, 0),
        },
    );
    let live_effects = model.take_effects();
    assert!(live_effects.iter().any(|e| matches!(e, Effect::Write(_))));
}

#[test]
fn reattached_primary_screen_foreground_program_activates_fullscreen_viewport() {
    let mut model = TerminalModel::new(UiStorage::in_memory(), 905, None, None, None);
    model.is_persistent_ssh = true;
    assert!(!model.is_fullscreen_viewport());
    assert!(!model.fullscreen_parser_active());

    model.apply_remote_foreground_programs(&["agy".to_owned()]);
    assert!(model.remote_foreground_active);
    assert!(model.is_fullscreen_viewport());
    assert!(model.fullscreen_parser_active());
    assert!(model.allows_fullscreen_scrollback());

    let _ = model.take_effects();
    model.apply_remote_foreground_programs(&[]);
    assert!(!model.remote_foreground_active);
    assert!(!model.is_fullscreen_viewport());
    assert!(!model.fullscreen_parser_active());
    assert!(
        model
            .take_effects()
            .iter()
            .any(|e| matches!(e, Effect::CommandEnded))
    );
}
