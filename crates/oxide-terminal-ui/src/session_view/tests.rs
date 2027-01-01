use std::time::SystemTime;

use gpui_kit::component::h_flex;
use gpui_kit::{
    ClipboardEntry, ExternalPaths, Image, ImageFormat, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, ParentElement as _, Render, ScrollEvent, Styled as _,
    TestSupportExt as _, div, point, px,
};
use oxide_core::{LockExt as _, SshUploadCancel, SshUploadItem, SshUploadProgress};

use super::clipboard::{
    PTY_PASTE_CHUNK_BYTES, PasteShortcut, TerminalOs, classify_paste_keystroke,
    clipboard_paths_from_entries, format_dropped_paths_text, is_bare_ctrl_v,
    merge_composer_dropped_text,
};
use super::composer::history_popup_layout;
use super::input::set_command_line;
use super::links::LINK_SCAN_DELAY;
use super::scroll::REWRAP_DEBOUNCE;
use super::*;
use crate::cursor_view::{CURSOR_RENDERS, painted_cursor};
use crate::grid_element::{GRID_LAYOUTS, GRID_PAINTS};
use crate::grid_element::{TerminalGridScroll, TerminalMouseKind, selected_text};
use crate::history::CommandHistory;
use crate::model::{
    CommandBlock, FINISHED_BLOCK_SCROLLBACK, KITTY_DISAMBIGUATE, OSC52_MAX_DECODED_BYTES,
    compact_finished_block, decode_osc52_clipboard, encode_pty_paste, load_shared_history,
    record_shared_history_entry, visible_screen,
};
use gpui_kit::StatefulInteractiveElement as _;
use oxide_ui::drag::DraggedGithubLink;
use oxide_ui::storage::UiStorage;

mod command_line;
mod movement;

/// A view whose sidebar callback records the last running program it was told about.
fn view_reporting_running(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    Entity<TerminalSessionView>,
    &mut gpui_kit::VisualTestContext,
    Arc<std::sync::Mutex<Option<RunningProgram>>>,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    cx.update(|cx| crate::init_app(&core, UiStorage::in_memory(), cx));
    let seen = Arc::new(std::sync::Mutex::new(None));
    let record = Arc::clone(&seen);
    let (view, window) = cx.add_window_view(move |window, cx| {
        TerminalSessionView::new(
            104,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(move |running, _| *record.lock_recover() = running),
            Arc::new(|_, _| {}),
            window,
            cx,
        )
    });
    (view, window, seen)
}

fn start_block(v: &mut TerminalSessionView, command: &str, cx: &mut Context<TerminalSessionView>) {
    let token = format!("blk-{command}");
    let mut block = CommandBlock::new(token.clone(), command.into(), 24, 80);
    block.started = true;
    v.model.blocks.push(block);
    v.model.active_token = Some(token);
    v.set_running(true, command.into(), cx);
}

/// Every status the view emits, in order.
fn recorded_statuses(
    view: &Entity<TerminalSessionView>,
    window: &mut gpui_kit::VisualTestContext,
) -> Arc<std::sync::Mutex<Vec<Option<TerminalStatus>>>> {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    window.update(|_, cx| {
        cx.subscribe(view, move |_, event: &TerminalStatusChanged, _| {
            record.lock_recover().push(event.0);
        })
        .detach();
    });
    seen
}

fn feed(view: &Entity<TerminalSessionView>, window: &mut gpui_kit::VisualTestContext, bytes: &str) {
    view.update(window, |v, cx| v.process_pty_bytes(bytes.as_bytes(), cx));
    window.run_until_parked();
}

fn report(state: &str) -> String {
    format!("\x1b]7501;state={state}:app=claude-code\x1b\\")
}

fn start_and_wait(
    view: &Entity<TerminalSessionView>,
    window: &mut gpui_kit::VisualTestContext,
    command: &str,
) {
    view.update(window, |v, cx| start_block(v, command, cx));
    window.executor().advance_clock(RUNNING_INDICATOR_DELAY * 2);
    window.run_until_parked();
}

fn end_block(
    view: &Entity<TerminalSessionView>,
    window: &mut gpui_kit::VisualTestContext,
    command: &str,
    exit_code: i32,
) {
    feed(
        view,
        window,
        &format!("\x1b]633;Oxide;blk-{command};end;{exit_code};\x07"),
    );
}

#[gpui_kit::test]
async fn an_idle_agent_has_no_status_until_it_starts_working(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    let seen = recorded_statuses(&view, window);
    start_and_wait(&view, window, "claude");
    feed(&view, window, &report("idle"));
    assert!(seen.lock_recover().is_empty());

    feed(&view, window, &report("working"));
    feed(&view, window, &report("done"));
    feed(&view, window, &report("idle"));
    feed(&view, window, &report("working"));
    feed(&view, window, &report("error"));
    assert_eq!(
        *seen.lock_recover(),
        [
            Some(TerminalStatus::Working),
            Some(TerminalStatus::Done),
            Some(TerminalStatus::Working),
            Some(TerminalStatus::Failed),
        ]
    );
}

/// OpenCode never says `done`: it withdraws the session's record and goes back to `idle`.
#[gpui_kit::test]
async fn a_turn_that_ends_in_idle_is_done(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    let seen = recorded_statuses(&view, window);
    start_and_wait(&view, window, "opencode");
    feed(&view, window, "\x1b]7501;state=idle:app=opencode\x07");
    feed(&view, window, "\x1b]7501;state=working:app=opencode\x07");
    feed(
        &view,
        window,
        "\x1b]7501;state=working:id=ses_1:app=opencode\x07",
    );
    feed(&view, window, "\x1b]7501;state=clear:id=ses_1\x07");
    feed(&view, window, "\x1b]7501;state=idle:app=opencode\x07");
    assert_eq!(
        *seen.lock_recover(),
        [Some(TerminalStatus::Working), Some(TerminalStatus::Done)]
    );
}

/// Antigravity reports `blocked` for a moment while it signs in, before any work.
#[gpui_kit::test]
async fn a_blocked_agent_needs_input_and_idle_before_any_work_is_not_done(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let seen = recorded_statuses(&view, window);
    start_and_wait(&view, window, "agy");
    feed(&view, window, &report("blocked"));
    feed(&view, window, &report("idle"));
    assert_eq!(
        *seen.lock_recover(),
        [Some(TerminalStatus::NeedsInput), None]
    );
}

#[gpui_kit::test]
async fn a_plain_command_works_then_ends_done_or_failed(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    let seen = recorded_statuses(&view, window);
    for (command, exit_code) in [("make", 0), ("false", 1), ("sleep", 130)] {
        start_and_wait(&view, window, command);
        end_block(&view, window, command, exit_code);
    }
    assert_eq!(
        *seen.lock_recover(),
        [
            Some(TerminalStatus::Working),
            Some(TerminalStatus::Done),
            None,
            Some(TerminalStatus::Working),
            Some(TerminalStatus::Failed),
            None,
            Some(TerminalStatus::Working),
            // 130: the user interrupted it, so there is nothing to tell them.
            None,
        ]
    );
}

const CLAUDE_TITLE: &[u8] = "\x1b]0;\u{2733} Claude Code\x07\x1b[?25l".as_bytes();

fn reported_agent(seen: &std::sync::Mutex<Option<RunningProgram>>) -> Option<&'static str> {
    seen.lock_recover()
        .as_ref()
        .and_then(|p| p.agent)
        .map(|a| a.id)
}

fn reported_session(seen: &std::sync::Mutex<Option<RunningProgram>>) -> Option<String> {
    seen.lock_recover().as_ref().and_then(|p| p.session.clone())
}

#[gpui_kit::test]
async fn the_sidebar_follows_the_session_name_in_the_window_title(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, seen) = view_reporting_running(cx);
    view.update(window, |v, cx| start_block(v, "claude", cx));
    window.executor().advance_clock(RUNNING_INDICATOR_DELAY * 2);
    window.run_until_parked();
    let mut title = |bytes: &str| {
        view.update(window, |v, cx| v.process_pty_bytes(bytes.as_bytes(), cx));
        window.run_until_parked();
        reported_session(&seen)
    };

    assert_eq!(title("\x1b]0;\u{2733} Claude Code\x07"), None);
    assert_eq!(
        title("\x1b]0;\u{25d0} Login button color\x07").as_deref(),
        Some("Login button color")
    );
    // Full-screen interfaces set it from the alternate screen.
    assert_eq!(
        title("\x1b[?1049h\x1b]0;\u{2733} Fix the footer\x07").as_deref(),
        Some("Fix the footer")
    );
    // The parser splits a title at every `;`; the name keeps them.
    assert_eq!(
        title("\x1b]0;\u{2733} Fix a; then b\x07").as_deref(),
        Some("Fix a; then b")
    );
    // A title is program output of any length: only its start is kept.
    assert_eq!(
        title(&format!("\x1b]2;{}\x07", "x".repeat(100_000))).map(|name| name.len()),
        Some(80)
    );
    // `/clear` starts a new session.
    assert_eq!(title("\x1b]0;\u{2733} Claude Code\x07"), None);
}

#[gpui_kit::test]
async fn a_full_screen_program_is_not_working_while_it_is_open(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    let seen = recorded_statuses(&view, window);
    view.update(window, |v, cx| start_block(v, "nvim", cx));
    feed(&view, window, "\x1b[?1049h");
    window.executor().advance_clock(RUNNING_INDICATOR_DELAY * 2);
    window.run_until_parked();
    assert_eq!(*seen.lock_recover(), []);

    end_block(&view, window, "nvim", 0);
    assert_eq!(*seen.lock_recover(), [Some(TerminalStatus::Done)]);
}

#[gpui_kit::test]
async fn a_program_that_takes_the_screen_later_stops_counting_as_working(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let seen = recorded_statuses(&view, window);
    start_and_wait(&view, window, "man ls");
    feed(&view, window, "\x1b[?1049h");
    assert_eq!(*seen.lock_recover(), [Some(TerminalStatus::Working), None]);

    // It gives the screen back and keeps running.
    feed(&view, window, "\x1b[?1049l");
    // A full-screen program that reports is still believed.
    feed(&view, window, "\x1b[?1049h");
    feed(&view, window, &report("working"));
    assert_eq!(
        *seen.lock_recover(),
        [
            Some(TerminalStatus::Working),
            None,
            Some(TerminalStatus::Working),
            None,
            Some(TerminalStatus::Working),
        ]
    );
}

#[gpui_kit::test]
async fn an_agent_recognised_late_stops_counting_as_working(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    let seen = recorded_statuses(&view, window);
    start_and_wait(&view, window, "cx");
    view.update(window, |v, cx| {
        v.learn_foreground_programs("blk-cx", &["codex".into()], cx)
    });
    window.run_until_parked();
    assert_eq!(*seen.lock_recover(), [Some(TerminalStatus::Working), None]);
}

/// `cx` for `codex` prints nothing that names Codex, so its process does.
#[gpui_kit::test]
async fn the_sidebar_learns_an_aliased_agent_from_its_process(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, seen) = view_reporting_running(cx);
    view.update(window, |v, cx| {
        start_block(v, "cx", cx);
        // A thread about another agent must not pass for that agent.
        v.process_pty_bytes(b"\x1b]0;Fix claude hooks | repo\x07", cx);
    });
    window.executor().advance_clock(RUNNING_INDICATOR_DELAY * 2);
    window.run_until_parked();

    view.update(window, |v, cx| {
        v.learn_foreground_programs("blk-cx", &["codex".into(), "node".into()], cx)
    });
    // Two other agents at once say nothing about which one the command is.
    view.update(window, |v, cx| {
        v.learn_foreground_programs("blk-cx", &["aider".into(), "goose".into()], cx)
    });

    assert_eq!(reported_agent(&seen), Some("codex"));
    assert_eq!(reported_session(&seen).as_deref(), Some("Fix claude hooks"));
}

/// An agent started through an alias (`cc` for `claude`) is only recognised once it prints
/// its window title; the sidebar row must learn it then, not only from the typed command.
#[gpui_kit::test]
async fn the_sidebar_learns_an_aliased_agent_from_its_output(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, seen) = view_reporting_running(cx);
    view.update(window, |v, cx| start_block(v, "cc", cx));
    window.executor().advance_clock(RUNNING_INDICATOR_DELAY * 2);
    window.run_until_parked();
    assert_eq!(
        seen.lock_recover().as_ref().map(|p| p.command.as_str()),
        Some("cc")
    );
    assert_eq!(reported_agent(&seen), None);

    view.update(window, |v, cx| v.process_pty_bytes(CLAUDE_TITLE, cx));
    window.run_until_parked();
    assert_eq!(
        reported_agent(&seen),
        Some("claude"),
        "the row should show the agent once its output names it"
    );

    view.update(window, |v, cx| v.set_running(false, String::new(), cx));
    assert_eq!(
        *seen.lock_recover(),
        None,
        "an ended command clears the row"
    );
}

#[gpui_kit::test]
async fn the_sidebar_shows_an_agent_recognised_before_the_row_appears(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, seen) = view_reporting_running(cx);
    view.update(window, |v, cx| {
        start_block(v, "cc", cx);
        v.process_pty_bytes(CLAUDE_TITLE, cx);
    });
    window.executor().advance_clock(RUNNING_INDICATOR_DELAY * 2);
    window.run_until_parked();
    assert_eq!(reported_agent(&seen), Some("claude"));
}

#[gpui_kit::test]
async fn the_sidebar_recognises_a_title_split_across_two_reads(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, seen) = view_reporting_running(cx);
    view.update(window, |v, cx| start_block(v, "cc", cx));
    window.executor().advance_clock(RUNNING_INDICATOR_DELAY * 2);
    window.run_until_parked();
    let (first, second) = CLAUDE_TITLE.split_at(8);
    view.update(window, |v, cx| {
        v.process_pty_bytes(first, cx);
        v.process_pty_bytes(second, cx);
    });
    window.run_until_parked();
    assert_eq!(reported_agent(&seen), Some("claude"));
}

#[gpui_kit::test]
async fn only_an_ended_output_shows_the_shell_exited(cx: &mut gpui_kit::TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    cx.update(|cx| crate::init_app(&core, UiStorage::in_memory(), cx));
    let (view, window) = cx.add_window_view(|window, cx| {
        TerminalSessionView::new(
            104,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            window,
            cx,
        )
    });

    // The view's channel ended because it fell behind, while its shell still runs.
    if !cfg!(windows) {
        let live = core.start_block_terminal(None).expect("start a shell");
        view.update_in(window, |v, _, cx| {
            v.model.shell_id = Some(live.id);
            v.output_channel_ended(live.id, cx);
        });
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert!(!v.model.closed, "the shell still runs")
        });
        core.close_terminal(live.id).unwrap();
    }

    // A shell whose output ended, or that Core no longer has, has exited.
    view.update_in(window, |v, _, cx| {
        v.model.shell_id = Some(999);
        v.output_channel_ended(999, cx);
    });
    window.run_until_parked();
    view.read_with(window, |v, _| assert!(v.model.closed));
}

#[gpui_kit::test]
async fn a_new_shell_goes_back_to_the_folder_the_old_shell_was_in(
    cx: &mut gpui_kit::TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    cx.update(|cx| crate::init_app(&core, UiStorage::in_memory(), cx));
    let (view, window) = cx.add_window_view(|window, cx| {
        TerminalSessionView::new(
            103,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            window,
            cx,
        )
    });

    // The old shell exited in /work/app; "Start a new shell" lets go of it first. (Starting
    // the real one would wake the view from Core's threads, which the test scheduler refuses.)
    view.update_in(window, |v, _, cx| {
        v.model.shell_id = Some(41);
        v.model.shell_cwd = Some("/work/app".into());
        v.model.closed = true;
        assert_eq!(v.forget_shell(cx), Some(41));
    });

    // The new shell is sent there by the same `cd` a restored Terminal gets, once.
    view.update_in(window, |v, _, _| {
        assert!(!v.model.closed);
        let expected = if cfg!(windows) {
            " Set-Location -LiteralPath '/work/app'\r"
        } else {
            " cd -- '/work/app' 2>/dev/null\n"
        };
        assert_eq!(v.model.take_return_line().as_deref(), Some(expected));
        assert_eq!(v.model.take_return_line(), None);
    });
}

#[test]
fn formats_clipboard_image_path_unquoted_when_shell_safe() {
    assert_eq!(
        clipboard::format_clipboard_image_path_for_pty(
            std::path::Path::new("/home/user/.oxide-drops/oxide-1-shot.png"),
            false
        ),
        "/home/user/.oxide-drops/oxide-1-shot.png"
    );
    assert_eq!(
        clipboard::format_clipboard_image_path_for_pty(
            std::path::Path::new("/home/user/my drops/shot.png"),
            false
        ),
        "'/home/user/my drops/shot.png'"
    );
}

#[gpui_kit::test]
async fn ssh_clipboard_with_url_text_and_image_uploads_image_not_url(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);
    let runner = Arc::new(FakeSshRunner {
        mode: FakeSshMode::Complete(vec!["/home/alice/.oxide-drops/oxide-1-pasted.png".into()]),
        seen_commands: Arc::new(std::sync::Mutex::new(Vec::new())),
        seen_max_bytes: Arc::new(std::sync::Mutex::new(Vec::new())),
    });
    window.update(|_, cx| {
        CoreGlobal::read(cx).core.set_ssh_transfer_runner(runner);
    });

    view.update_in(window, |v, window, cx| {
        start_block(v, "ssh user@prod", cx);
        v.focus_handle.focus(window, cx);
    });
    feed(&view, window, "\x1b[?2004h");

    let img = Image::from_bytes(ImageFormat::Png, vec![1, 2, 3, 4]);
    window.write_to_clipboard(ClipboardItem {
        entries: vec![
            ClipboardEntry::String(gpui_kit::ClipboardString::new(
                "https://example.com/image.png".into(),
            )),
            ClipboardEntry::Image(img),
        ],
    });
    view.update_in(window, |v, window, cx| {
        assert!(v.paste_from_clipboard(window, cx, true));
    });
    window.executor().advance_clock(Duration::from_millis(50));
    window.run_until_parked();

    let all_writes = String::from_utf8_lossy(&writes.lock_recover().concat()).to_string();
    assert_eq!(
        all_writes,
        "\x1b[200~/home/alice/.oxide-drops/oxide-1-pasted.png\x1b[201~"
    );
}

#[gpui_kit::test]
async fn ssh_upload_while_idle_inserts_into_composer_not_pty(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);
    let runner = Arc::new(FakeSshRunner {
        mode: FakeSshMode::Complete(vec!["/home/alice/.oxide-drops/oxide-2-pasted.png".into()]),
        seen_commands: Arc::new(std::sync::Mutex::new(Vec::new())),
        seen_max_bytes: Arc::new(std::sync::Mutex::new(Vec::new())),
    });
    window.update(|_, cx| {
        CoreGlobal::read(cx).core.set_ssh_transfer_runner(runner);
    });

    view.update_in(window, |v, window, cx| {
        v.model.ssh = Some(oxide_core::TerminalSshHost {
            connection_key: "oxide:prod".into(),
            alias: "prod".into(),
            endpoint: "alice@prod".into(),
        });
        v.focus_composer(window, cx);
    });

    let img = Image::from_bytes(ImageFormat::Png, vec![1, 2, 3, 4]);
    window.write_to_clipboard(ClipboardItem {
        entries: vec![
            ClipboardEntry::String(gpui_kit::ClipboardString::new(
                "https://example.com/ignored.png".into(),
            )),
            ClipboardEntry::Image(img),
        ],
    });
    view.update_in(window, |v, window, cx| {
        assert!(v.paste_from_clipboard(window, cx, true));
        assert!(
            v.model.ssh_upload.is_some(),
            "idle SSH composer image paste must start ssh_upload instead of pasting URL text"
        );
        v.cancel_ssh_upload(cx);
    });
    assert!(
        writes.lock_recover().is_empty(),
        "idle SSH composer paste must not write raw PTY bytes"
    );
    view.update_in(window, |v, window, cx| {
        v.insert_dropped_text("'/home/alice/.oxide-drops/oxide-2-pasted.png' ", window, cx);
    });
    view.read_with(window, |v, cx| {
        assert_eq!(
            v.composer.read(cx).value().to_string(),
            "'/home/alice/.oxide-drops/oxide-2-pasted.png' "
        );
    });
}

#[test]
fn formats_dropped_paths_with_shell_quoting_and_trailing_space() {
    let paths = vec![
        PathBuf::from("/tmp/simple.rs"),
        PathBuf::from("/tmp/my folder/it's file.txt"),
    ];
    let posix = format_dropped_paths_text(&paths, false);
    assert_eq!(
        posix.as_deref(),
        Some("'/tmp/simple.rs' '/tmp/my folder/it'\\''s file.txt' ")
    );
    let win = format_dropped_paths_text(&[PathBuf::from("C:\\my dir\\a.txt")], true);
    assert_eq!(win.as_deref(), Some("'C:\\my dir\\a.txt' "));
    assert!(format_dropped_paths_text(&[], false).is_none());
}

#[test]
fn merges_dropped_text_into_composer_preserving_word_boundary() {
    assert_eq!(
        merge_composer_dropped_text("", "'/tmp/a b.rs' "),
        "'/tmp/a b.rs' "
    );
    assert_eq!(
        merge_composer_dropped_text("cat", "'/tmp/a b.rs' "),
        "cat '/tmp/a b.rs' "
    );
    assert_eq!(
        merge_composer_dropped_text("cat ", "'/tmp/a b.rs' "),
        "cat '/tmp/a b.rs' "
    );
}

#[gpui_kit::test]
async fn up_and_down_arrows_cycle_command_history_and_restore_draft(
    cx: &mut gpui_kit::TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| {
        crate::init_app(&core, storage, cx);
    });

    let (view, window) = cx.add_window_view(|window, cx| {
        let mut v = TerminalSessionView::new(
            99,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            window,
            cx,
        );
        v.model.history = vec![
            CommandHistory {
                command: "echo one".into(),
                at: 100,
                exit_code: Some(0),
            },
            CommandHistory {
                command: "echo two".into(),
                at: 200,
                exit_code: Some(0),
            },
        ];
        v.composer.update(cx, |input, cx| {
            set_command_line(input, "draft cmd", window, cx);
        });
        v.focus_composer(window, cx);
        v
    });

    window.run_until_parked();
    window.simulate_keystrokes("up");
    window.run_until_parked();
    view.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "echo two");
    });

    window.simulate_keystrokes("up");
    window.run_until_parked();
    view.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "echo one");
    });

    window.simulate_keystrokes("down");
    window.run_until_parked();
    view.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "echo two");
    });

    window.simulate_keystrokes("down");
    window.run_until_parked();
    view.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "draft cmd");
    });

    // Cancelling a recalled command must also discard the draft saved by Up.
    window.simulate_keystrokes("up ctrl-c down");
    window.run_until_parked();
    view.read_with(window, |v, cx| {
        assert!(v.composer.read(cx).value().is_empty());
        assert!(!v.model.is_navigating_history());
    });

    window.simulate_keystrokes("up");
    window.run_until_parked();
    view.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "echo two");
    });
}

#[test]
fn history_popup_layout_anchors_at_cursor_and_clamps_to_pane() {
    // Empty composer: aligns with composer text origin (34px).
    let (left, width) = history_popup_layout(900.0, 0, 7.8);
    assert_eq!(left, 34.0);
    assert_eq!(width, 520.0);

    // Mid-line cursor shifts popup right to follow the caret.
    let (left_mid, width_mid) = history_popup_layout(900.0, 20, 7.8);
    assert!((left_mid - (34.0 + 20.0 * 7.8)).abs() < 0.01);
    assert_eq!(width_mid, 520.0);

    // Long line clamps so the popup stays inside the right edge margin.
    let (left_far, width_far) = history_popup_layout(900.0, 120, 7.8);
    assert_eq!(left_far, 900.0 - 520.0 - 14.0);
    assert_eq!(width_far, 520.0);

    // Narrow split pane shrinks popup width and stays within margins.
    let (left_narrow, width_narrow) = history_popup_layout(360.0, 10, 7.8);
    assert_eq!(width_narrow, 360.0 - 28.0);
    assert_eq!(left_narrow, 14.0);
}

#[gpui_kit::test]
async fn ctrl_r_opens_anchored_history_modal_and_handles_navigation_and_escape(
    cx: &mut gpui_kit::TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| {
        crate::init_app(&core, storage, cx);
    });

    let (view, window) = cx.add_window_view(|window, cx| {
        let mut v = TerminalSessionView::new(
            101,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            window,
            cx,
        );
        v.model.history = vec![
            CommandHistory {
                command: "echo alpha".into(),
                at: 100,
                exit_code: Some(0),
            },
            CommandHistory {
                command: "echo beta".into(),
                at: 200,
                exit_code: Some(0),
            },
        ];
        v.composer.update(cx, |input, cx| {
            set_command_line(input, "keep", window, cx);
        });
        v.focus_composer(window, cx);
        v
    });

    window.run_until_parked();
    let history_key = if cfg!(target_os = "macos") {
        "cmd-r"
    } else {
        "ctrl-r"
    };
    if cfg!(target_os = "macos") {
        window.simulate_keystrokes("ctrl-r");
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert!(v.history_modal.is_none());
        });
    }
    window.simulate_keystrokes(history_key);
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(v.history_modal.is_some());
    });

    // Escape dismisses the anchored popover and leaves composer untouched.
    window.simulate_keystrokes("escape");
    window.run_until_parked();
    view.read_with(window, |v, cx| {
        assert!(v.history_modal.is_none());
        assert_eq!(v.composer.read(cx).value(), "keep");
    });

    // Reopen with history shortcut, move down to the second entry ("echo alpha"), and press Enter.
    window.simulate_keystrokes(history_key);
    window.run_until_parked();
    window.simulate_keystrokes("down enter");
    window.run_until_parked();
    view.read_with(window, |v, cx| {
        assert!(v.history_modal.is_none());
        assert_eq!(v.composer.read(cx).value(), "echo alpha");
    });
}

#[gpui_kit::test]
async fn history_persists_across_sessions_and_tabs_even_with_restore_disabled(
    cx: &mut gpui_kit::TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::open(temp.path());
    oxide_ui::preferences::set_restore_session(&storage, false);
    cx.update(|cx| {
        crate::init_app(&core, storage.clone(), cx);
    });

    let (tab1, window1) = cx.add_window_view(|window, cx| {
        TerminalSessionView::new(
            201,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            window,
            cx,
        )
    });
    window1.run_until_parked();

    record_shared_history_entry(
        &storage,
        CommandHistory {
            command: "cargo test --workspace".into(),
            at: 500,
            exit_code: Some(0),
        },
    );
    // Re-toggling restore_session off must preserve command history.
    oxide_ui::preferences::set_restore_session(&storage, false);

    // An already-open second tab sees shared history via the modal without polluting its own Up/Down history.
    tab1.update(window1, |v, _| {
        assert!(
            v.model
                .shared_history()
                .iter()
                .any(|entry| entry.command == "cargo test --workspace")
        );
        assert!(
            !v.model
                .history
                .iter()
                .any(|entry| entry.command == "cargo test --workspace")
        );
    });

    // A fresh UiStorage reopened from disk (simulating app restart) also restores it.
    storage.flush_sync();
    let reopened = UiStorage::open(temp.path());
    let loaded = load_shared_history(&reopened);
    assert!(
        loaded
            .iter()
            .any(|entry| entry.command == "cargo test --workspace")
    );
}

#[gpui_kit::test]
async fn up_arrow_history_is_isolated_per_terminal_and_survives_shared_modal(
    cx: &mut gpui_kit::TestAppContext,
) {
    struct TwoTerminals {
        active: Entity<TerminalSessionView>,
        tab1: Entity<TerminalSessionView>,
        tab2: Entity<TerminalSessionView>,
    }
    impl Render for TwoTerminals {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.active.clone())
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::open(temp.path());
    cx.update(|cx| {
        crate::init_app(&core, storage.clone(), cx);
    });

    let (tabs, window) = cx.add_window_view(|window, cx| {
        let tab1 = cx.new(|cx| {
            let mut v = TerminalSessionView::new(
                301,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            );
            v.model.shell_id = Some(901);
            v
        });
        let tab2 = cx.new(|cx| {
            let mut v = TerminalSessionView::new(
                302,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            );
            v.model.shell_id = Some(902);
            v
        });
        TwoTerminals {
            active: tab1.clone(),
            tab1,
            tab2,
        }
    });
    window.run_until_parked();

    let (tab1, tab2) = tabs.read_with(window, |t, _| (t.tab1.clone(), t.tab2.clone()));

    tab1.update_in(window, |v, window, cx| {
        v.submit_command("echo from-first", window, cx);
    });
    window.run_until_parked();

    tabs.update_in(window, |t, window, cx| {
        t.active = t.tab2.clone();
        t.tab2.update(cx, |v, cx| {
            v.submit_command("echo from-second", window, cx);
            v.focus_composer(window, cx);
        });
        cx.notify();
    });
    window.run_until_parked();

    window.simulate_keystrokes("up");
    window.run_until_parked();
    tab2.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "echo from-second");
    });

    // Switch back to the first terminal and press Up: must recall its own command.
    tabs.update_in(window, |t, window, cx| {
        t.active = t.tab1.clone();
        t.tab1.update(cx, |v, cx| {
            v.focus_composer(window, cx);
        });
        cx.notify();
    });
    window.run_until_parked();
    window.simulate_keystrokes("up");
    window.run_until_parked();
    tab1.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "echo from-first");
    });
    window.simulate_keystrokes("up");
    window.run_until_parked();
    tab1.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "echo from-first");
    });

    // Opening the shared history modal in tab1 exposes both commands without mutating tab1's Up/Down history.
    let history_key = if cfg!(target_os = "macos") {
        "cmd-r"
    } else {
        "ctrl-r"
    };
    window.simulate_keystrokes(history_key);
    window.run_until_parked();
    tab1.read_with(window, |v, _| {
        assert!(v.history_modal.is_some());
        let shared = v.model.shared_history();
        assert!(shared.iter().any(|e| e.command == "echo from-first"));
        assert!(shared.iter().any(|e| e.command == "echo from-second"));
    });
    window.simulate_keystrokes("escape");
    window.run_until_parked();
    tab1.update_in(window, |v, window, cx| {
        v.composer.update(cx, |input, cx| {
            set_command_line(input, "", window, cx);
        });
        v.focus_composer(window, cx);
    });
    window.run_until_parked();
    window.simulate_keystrokes("up");
    window.run_until_parked();
    tab1.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "echo from-first");
    });

    // A brand-new tab starts with the merged chronological history from earlier terminals,
    // supporting both Up/Down navigation and inline autocomplete.
    let tab3 = window.update(|window, cx| {
        cx.new(|cx| {
            TerminalSessionView::new(
                303,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            )
        })
    });
    tab3.read_with(window, |v, _| {
        assert_eq!(
            v.model
                .history
                .iter()
                .map(|e| e.command.as_str())
                .collect::<Vec<_>>(),
            vec!["echo from-first", "echo from-second"]
        );
        let shared = v.model.shared_history();
        assert!(shared.iter().any(|e| e.command == "echo from-first"));
        assert!(shared.iter().any(|e| e.command == "echo from-second"));
    });
    tabs.update_in(window, |t, window, cx| {
        t.active = tab3.clone();
        tab3.update(cx, |v, cx| {
            v.focus_composer(window, cx);
        });
        cx.notify();
    });
    window.run_until_parked();
    window.simulate_keystrokes("up");
    window.run_until_parked();
    tab3.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "echo from-second");
    });
    window.simulate_keystrokes("up");
    window.run_until_parked();
    tab3.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "echo from-first");
    });
    tab3.update_in(window, |v, window, cx| {
        v.composer.update(cx, |input, cx| {
            set_command_line(input, "e", window, cx);
        });
    });
    window.run_until_parked();
    tab3.read_with(window, |v, cx| {
        assert_eq!(v.inline_suggestion(cx).as_deref(), Some("echo from-second"));
    });

    // Reopening from disk restores each terminal's own history.
    storage.flush_sync();
    let reopened = UiStorage::open(temp.path());
    cx.update(|cx| {
        crate::init_app(&core, reopened, cx);
    });
    let (tab1_restored, window1_restored) = cx.add_window_view(|window, cx| {
        let v = TerminalSessionView::new(
            301,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            window,
            cx,
        );
        v.focus_composer(window, cx);
        v
    });
    window1_restored.run_until_parked();
    window1_restored.simulate_keystrokes("up");
    window1_restored.run_until_parked();
    tab1_restored.read_with(window1_restored, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "echo from-first");
    });

    let (tab2_restored, window2_restored) = cx.add_window_view(|window, cx| {
        let v = TerminalSessionView::new(
            302,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            window,
            cx,
        );
        v.focus_composer(window, cx);
        v
    });
    window2_restored.run_until_parked();
    window2_restored.simulate_keystrokes("up");
    window2_restored.run_until_parked();
    tab2_restored.read_with(window2_restored, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "echo from-second");
    });
}

#[gpui_kit::test]
async fn block_start_resets_fullscreen_parser_cursor_for_dsr(cx: &mut gpui_kit::TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| {
        crate::init_app(&core, storage, cx);
    });

    let (view, window) = cx.add_window_view(|window, cx| {
        TerminalSessionView::new(
            102,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            window,
            cx,
        )
    });

    window.run_until_parked();
    view.update(window, |v, cx| {
        // Simulate prior command output pushing the cursor down to row 10.
        v.process_pty_bytes(b"\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\nhello", cx);
        assert!(
            v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .cursor_position()
                .0
                >= 9
        );

        // New block starts: fullscreen_parser resets to (0, 0), so DSR \x1b[6n reports row 1, col 1.
        v.process_pty_bytes(b"\x1b]633;Oxide;tok-next;start\x07\x1b[6n", cx);
        assert_eq!(
            v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .cursor_position(),
            (0, 0)
        );
    });
}

#[gpui_kit::test]
async fn tab_and_arrows_keep_the_chosen_completion_in_view(cx: &mut gpui_kit::TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    cx.update(|cx| crate::init_app(&core, UiStorage::in_memory(), cx));
    let (view, window) = cx.add_window_view(|window, cx| {
        TerminalSessionView::new(
            104,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            window,
            cx,
        )
    });
    window.run_until_parked();
    let items: Vec<String> = (0..40).map(|ix| format!("tools/file{ix:02}.py")).collect();
    view.update(window, |this, cx| {
        this.completion = CompletionMenu::new("tools/", 0, 6, items);
        cx.notify();
    });
    window.run_until_parked();

    let assert_visible = |window: &mut gpui_kit::VisualTestContext, when: &str| {
        let menu = window.debug_bounds("completion-menu").expect("menu drawn");
        let row = window
            .debug_bounds("completion-selected")
            .expect("row drawn");
        assert!(
            row.top() >= menu.top() && row.bottom() <= menu.bottom(),
            "{when}: the chosen row {row:?} is outside the menu {menu:?}"
        );
    };
    let selected = |window: &mut gpui_kit::VisualTestContext| {
        view.update(window, |this, _| {
            this.completion.as_ref().and_then(|m| m.selected)
        })
    };
    view.update_in(window, |this, window, cx| this.focus_composer(window, cx));
    window.run_until_parked();
    // Tab down past the rows the menu first shows.
    for _ in 0..30 {
        window.simulate_keystrokes("tab");
        window.run_until_parked();
    }
    assert_eq!(selected(window), Some(29));
    assert_visible(window, "after Tab");
    // Shift+Tab wraps to the last row.
    for _ in 0..30 {
        window.simulate_keystrokes("shift-tab");
        window.run_until_parked();
    }
    assert_eq!(selected(window), Some(39));
    assert_visible(window, "after Shift+Tab");
    // The Up arrow back to the top rows.
    for _ in 0..38 {
        window.simulate_keystrokes("up");
        window.run_until_parked();
    }
    assert_eq!(selected(window), Some(1));
    assert_visible(window, "after Up");
}

#[gpui_kit::test]
async fn clicking_empty_terminal_area_focuses_composer(cx: &mut gpui_kit::TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| {
        crate::init_app(&core, storage, cx);
    });

    let (view, window) = cx.add_window_view(|window, cx| {
        TerminalSessionView::new(
            103,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            window,
            cx,
        )
    });
    window.run_until_parked();

    // Click in the empty scroll area above the composer.
    window.simulate_mouse_down(
        point(px(100.), px(100.)),
        MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    window.simulate_mouse_up(
        point(px(100.), px(100.)),
        MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    window.run_until_parked();

    let focused = window.update(|window, cx| {
        view.read(cx)
            .composer
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    });
    assert!(
        focused,
        "clicking an empty area of an idle terminal should focus the composer"
    );
}

#[gpui_kit::test]
async fn bench_terminal_burst(cx: &mut gpui_kit::TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| {
        crate::init_app(&core, storage, cx);
    });

    let (view, window) = cx.add_window_view(|window, cx| {
        let mut v = TerminalSessionView::new(
            104,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            window,
            cx,
        );
        let mut block = CommandBlock::new("blk-burst".into(), "cat 25mb".into(), 40, 140);
        block.started = true;
        v.model.blocks.push(block);
        v.model.active_token = Some("blk-burst".into());
        v.model.running = true;
        v
    });
    window.run_until_parked();

    let line = "\x1b[32mINFO\x1b[0m │ 2026-12-04T17:00:00Z worker_pool::dispatch \
                processed batch_id=00042 status=ok latency_us=184 \
                box=┌───┬───┐ payload=0123456789abcdef0123456789abcdef\
                0123456789abcdef0123456789abcdef0123456789abcdef\r\n";
    let mut chunk_64k = Vec::with_capacity(64 * 1024 + line.len());
    while chunk_64k.len() < 64 * 1024 {
        chunk_64k.extend_from_slice(line.as_bytes());
    }

    let total_target: usize = if cfg!(debug_assertions) {
        512 * 1024
    } else {
        25 * 1024 * 1024
    };
    let chunks_needed = total_target.div_ceil(chunk_64k.len());
    let total_bytes = chunks_needed * chunk_64k.len();

    let t0 = Instant::now();
    view.update(window, |v, cx| {
        for _ in 0..chunks_needed {
            v.process_pty_bytes(&chunk_64k, cx);
        }
    });
    let elapsed = t0.elapsed();
    let mb_per_sec = (total_bytes as f64 / (1024.0 * 1024.0)) / elapsed.as_secs_f64();
    eprintln!(
        "PERF-02 single-pass process_pty_bytes ({:.2} MiB): {:.2} ms ({:.1} MB/s)",
        total_bytes as f64 / (1024.0 * 1024.0),
        elapsed.as_secs_f64() * 1000.0,
        mb_per_sec
    );
    view.read_with(window, |v, _| {
        assert_eq!(
            v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .cursor_position(),
            (0, 0)
        );
        assert!(v.model.blocks[0].has_visible_output);
    });
    #[cfg(not(debug_assertions))]
    assert!(
        mb_per_sec >= 45.0,
        "single-pass ingestion throughput was {mb_per_sec:.1} MB/s, expected >= 45.0 MB/s"
    );

    // Part B: live byte bridge turn latency under a 20 MiB burst.
    let bridge_target = if cfg!(debug_assertions) {
        512 * 1024
    } else {
        20 * 1024 * 1024
    };
    let slab_count = bridge_target / chunk_64k.len();
    let slabs: std::collections::VecDeque<Vec<u8>> =
        (0..slab_count).map(|_| chunk_64k.clone()).collect();
    let ended = Rc::new(Cell::new(false));
    let ended_cb = Rc::clone(&ended);
    let max_turn = Rc::new(Cell::new(Duration::ZERO));
    let max_turn_cb = Rc::clone(&max_turn);
    view.update(window, |v, cx| {
        v._bridge_tasks.push(oxide_ui::bridge::deliver_queued_bytes(
            slabs,
            cx,
            move |this, chunk, cx| {
                let turn_start = Instant::now();
                this.process_pty_bytes(chunk, cx);
                let d = turn_start.elapsed();
                if d > max_turn_cb.get() {
                    max_turn_cb.set(d);
                }
            },
            move |_, _| ended_cb.set(true),
        ));
    });
    window.run_until_parked();
    while !ended.get() {
        window.executor().advance_clock(Duration::from_millis(2));
        window.run_until_parked();
    }
    assert!(ended.get(), "byte bridge did not finish");
    let max_turn_ms = max_turn.get().as_secs_f64() * 1000.0;
    eprintln!(
        "PERF-02 byte_bridge ({:.2} MiB) max single UI turn: {max_turn_ms:.2} ms",
        (slab_count * chunk_64k.len()) as f64 / (1024.0 * 1024.0)
    );
    #[cfg(not(debug_assertions))]
    assert!(
        max_turn_ms < 16.0,
        "max single UI turn was {max_turn_ms:.2} ms, expected < 16.0 ms"
    );
}

#[gpui_kit::test]
async fn resize_pty_rewrap_does_not_stall_ui(cx: &mut gpui_kit::TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| {
        crate::init_app(&core, storage, cx);
    });

    let block_output_target = if cfg!(debug_assertions) {
        16 * 1024
    } else {
        256 * 1024
    };
    let line = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
    let mut block_output = String::with_capacity(block_output_target + line.len());
    while block_output.len() < block_output_target {
        block_output.push_str(line);
    }

    let (view, window) = cx.add_window_view(|window, cx| {
        let mut v = TerminalSessionView::new(
            105,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            window,
            cx,
        );
        v.model.pty_rows = 40;
        v.model.pty_cols = 140;
        for i in 0..24 {
            let mut block = CommandBlock::new(format!("fin-{i}"), format!("cmd-{i}"), 40, 140);
            block.started = true;
            block.ended = true;
            block.output = block_output.clone();
            compact_finished_block(&mut block, 40, 140);
            v.model.blocks.push(block);
        }
        v
    });
    window.run_until_parked();

    let mut max_resize = Duration::ZERO;
    for cols in [130u16, 125, 120, 115, 110] {
        view.update(window, |v, cx| {
            let t0 = Instant::now();
            v.resize_pty(40, cols, cx);
            max_resize = max_resize.max(t0.elapsed());
        });
    }
    eprintln!(
        "PERF-03 5 rapid resize_pty calls over 24 finished blocks: max_single={:.3} ms",
        max_resize.as_secs_f64() * 1000.0
    );
    #[cfg(not(debug_assertions))]
    assert!(
        max_resize < Duration::from_millis(5),
        "resize_pty stalled UI for {max_resize:?}, expected < 5ms"
    );

    window
        .executor()
        .advance_clock(REWRAP_DEBOUNCE + Duration::from_millis(20));
    window.run_until_parked();

    view.read_with(window, |v, _| {
        assert_eq!(v.model.blocks.len(), 24);
        for block in &v.model.blocks {
            assert_eq!(block.wrapped_cols, 110);
            let cached = block.screen_cache.as_ref().expect("screen_cache populated");
            let screen = cached.borrow();
            assert_eq!(screen.size().1.get(), 110);
            assert!(screen.scrollback_len() <= FINISHED_BLOCK_SCROLLBACK);
            let parser_sb = oxide_core::LockExt::lock_recover(&*block.parser)
                .screen()
                .scrollback_len();
            assert_eq!(parser_sb, 0);
        }
    });
}

#[gpui_kit::test]
async fn enter_without_shift_does_not_insert_newline_in_composer(
    cx: &mut gpui_kit::TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| {
        crate::init_app(&core, storage, cx);
    });

    let (view, window) = cx.add_window_view(|window, cx| {
        TerminalSessionView::new(
            104,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            window,
            cx,
        )
    });
    window.run_until_parked();
    window.update(|window, cx| {
        view.update(cx, |v, cx| v.focus_composer(window, cx));
    });
    window.run_until_parked();

    // Plain Enter must not insert a newline even when shell_id is None (submit returns early).
    window.simulate_input("./start.sh");
    window.simulate_keystrokes("enter");
    window.simulate_input(" q8-1m");
    window.run_until_parked();

    window.read_entity(&view, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "./start.sh q8-1m");
    });

    // Shift+Enter still inserts a newline for intentional multi-line commands.
    window.simulate_keystrokes("shift-enter");
    window.simulate_input("echo next");
    window.run_until_parked();

    window.read_entity(&view, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "./start.sh q8-1m\necho next");
    });
}

#[test]
fn clipboard_paths_prefers_external_paths_and_images_over_companion_text() {
    let png = Image::from_bytes(ImageFormat::Png, vec![0x89, b'P', b'N', b'G']);
    let mut entries: Vec<_> = ClipboardItem::new_string("photo.png".to_string())
        .into_entries()
        .collect();
    entries.push(ClipboardEntry::ExternalPaths(ExternalPaths(
        vec![PathBuf::from("/tmp/photo.png")].into(),
    )));
    entries.push(ClipboardEntry::Image(png.clone()));
    assert_eq!(
        clipboard_paths_from_entries(&entries),
        vec![PathBuf::from("/tmp/photo.png")]
    );

    let mut image_with_name: Vec<_> = ClipboardItem::new_string("image.png".to_string())
        .into_entries()
        .collect();
    image_with_name.push(ClipboardEntry::Image(png));
    let materialized = clipboard_paths_from_entries(&image_with_name);
    assert_eq!(materialized.len(), 1);
    assert!(materialized[0].extension().is_some_and(|e| e == "png"));
    std::fs::remove_file(&materialized[0]).expect("remove materialized temp image");

    let text_only: Vec<_> = ClipboardItem::new_string("just text".to_string())
        .into_entries()
        .collect();
    assert!(clipboard_paths_from_entries(&text_only).is_empty());
}

fn recorded_sightings(
    view: &Entity<TerminalSessionView>,
    window: &mut gpui_kit::VisualTestContext,
) -> Arc<std::sync::Mutex<Vec<PullRequestSighting>>> {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    window.update(|_, cx| {
        cx.subscribe(view, move |_, event: &PullRequestSighting, _| {
            record.lock_recover().push(event.clone());
        })
        .detach();
    });
    seen
}

/// Feeds output and lets the link scan run.
fn show(view: &Entity<TerminalSessionView>, window: &mut gpui_kit::VisualTestContext, bytes: &str) {
    feed(view, window, bytes);
    window.executor().advance_clock(LINK_SCAN_DELAY * 2);
    window.run_until_parked();
}

fn linked(seen: &std::sync::Mutex<Vec<PullRequestSighting>>) -> Vec<String> {
    seen.lock_recover()
        .iter()
        .filter_map(|sighting| match sighting {
            PullRequestSighting::Link { url, .. } => Some(url.clone()),
            PullRequestSighting::TurnEnded { .. } => None,
        })
        .collect()
}

#[gpui_kit::test]
async fn a_pull_request_link_in_a_commands_output_is_sighted_once(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let seen = recorded_sightings(&view, window);
    start_and_wait(&view, window, "gh pr create --fill");

    show(
        &view,
        window,
        "Creating pull request\r\nhttps://github.com/Octo/Repo/pull/7\r\n",
    );
    show(&view, window, "https://github.com/octo/repo/pull/7\r\n");

    assert_eq!(linked(&seen), ["https://github.com/octo/repo/pull/7"]);
}

#[gpui_kit::test]
async fn links_an_agent_wraps_or_hides_behind_text_are_sighted(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    let seen = recorded_sightings(&view, window);
    start_and_wait(&view, window, "claude");

    // A full-screen interface cuts the link itself and indents the rest.
    show(
        &view,
        window,
        "\x1b[?1049h\x1b[2J\x1b[3;1H  Opened the pull request: https://github.com/an-organisation/a-long-repo\x1b[4;1H  sitory-name/pull/12",
    );
    // Clickable text in place of the URL.
    show(
        &view,
        window,
        "\x1b[8;1H\x1b]8;;https://github.com/octo/repo/pull/8\x07PR #8\x1b]8;;\x07",
    );

    let seen = linked(&seen);
    assert!(
        seen.contains(&"https://github.com/an-organisation/a-long-repository-name/pull/12".into()),
        "{seen:?}"
    );
    assert!(
        seen.contains(&"https://github.com/octo/repo/pull/8".into()),
        "{seen:?}"
    );
}

#[gpui_kit::test]
async fn a_link_scrolled_away_within_one_read_is_still_sighted(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    let seen = recorded_sightings(&view, window);
    start_and_wait(&view, window, "gh pr create --fill && make");

    let noise = "building\r\n".repeat(200);
    show(
        &view,
        window,
        &format!("https://github.com/octo/repo/pull/7\r\n{noise}"),
    );

    assert_eq!(linked(&seen), ["https://github.com/octo/repo/pull/7"]);
}

#[gpui_kit::test]
async fn a_link_scrolled_away_is_sighted_when_the_scrollback_is_full(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let seen = recorded_sightings(&view, window);
    start_and_wait(&view, window, "make && gh pr create --fill");
    show(&view, window, &"building\r\n".repeat(6000));

    let noise = "testing\r\n".repeat(200);
    show(
        &view,
        window,
        &format!("https://github.com/octo/repo/pull/7\r\n{noise}"),
    );

    assert_eq!(linked(&seen), ["https://github.com/octo/repo/pull/7"]);
}

#[gpui_kit::test]
async fn a_remote_session_sights_nothing(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    let seen = recorded_sightings(&view, window);
    start_and_wait(&view, window, "ssh user@prod");

    show(&view, window, "https://github.com/octo/repo/pull/7\r\n");

    assert!(seen.lock_recover().is_empty());
}

#[gpui_kit::test]
async fn a_reporting_agents_turn_is_sighted_when_it_ends(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    let seen = recorded_sightings(&view, window);
    let before = SystemTime::now();
    start_and_wait(&view, window, "claude");

    feed(&view, window, &report("working"));
    feed(&view, window, &report("blocked"));
    assert!(
        seen.lock_recover().is_empty(),
        "waiting for input is not the end"
    );
    show(&view, window, "https://github.com/octo/repo/pull/7\r\n");
    feed(&view, window, &report("done"));

    let seen = seen.lock_recover().clone();
    let [
        PullRequestSighting::Link { since, .. },
        PullRequestSighting::TurnEnded { since: ended },
    ] = seen.as_slice()
    else {
        panic!("a link, then the end of the turn: {seen:?}");
    };
    assert_eq!(since, ended, "both count from the start of the turn");
    assert!(*since >= before);
}

fn attach_write_sink(
    view: &Entity<TerminalSessionView>,
    window: &mut gpui_kit::VisualTestContext,
) -> Arc<std::sync::Mutex<Vec<Vec<u8>>>> {
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&writes);
    view.update(window, |v, _| {
        v.set_pty_write_sink(move |bytes| {
            sink.lock_recover().push(bytes.to_vec());
        });
    });
    writes
}

fn attach_resize_sink(
    view: &Entity<TerminalSessionView>,
    window: &mut gpui_kit::VisualTestContext,
) -> Arc<std::sync::Mutex<Vec<(u16, u16)>>> {
    let resizes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&resizes);
    view.update(window, |v, _| {
        v.set_pty_resize_sink(move |rows, cols| {
            sink.lock_recover().push((rows, cols));
        });
    });
    resizes
}

#[gpui_kit::test]
async fn ssh_interactive_command_enters_fullscreen_and_resizes_immediately(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let resizes = attach_resize_sink(&view, window);

    for cmd in [
        "ssh user@host",
        "ssh -p 2222 -i key prod",
        "ssh -t host tmux attach",
        "ssh -o RequestTTY=force host cmd",
        "mosh user@box",
        "slogin alice@bastion",
        "et dev@server",
    ] {
        view.update(window, |v, cx| start_block(v, cmd, cx));
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert!(
                v.model.is_fullscreen_viewport(),
                "expected fullscreen for {cmd}"
            );
            assert!(
                v.model.ssh_session.is_some(),
                "expected ssh_session for {cmd}"
            );
        });
        end_block(&view, window, cmd, 0);
    }

    resizes.lock_recover().clear();
    view.update(window, |v, cx| start_block(v, "ssh user@host", cx));
    window.run_until_parked();
    view.update(window, |v, cx| v.resize_pty(42, 120, cx));
    window.run_until_parked();

    assert!(resizes.lock_recover().contains(&(42, 120)));
    view.read_with(window, |v, _| {
        let (rows, cols) = v.model.fullscreen_parser.lock_recover().screen().size();
        assert_eq!((rows.get(), cols.get()), (42, 120));
    });
}

#[gpui_kit::test]
async fn ssh_aliased_command_promoted_by_foreground_process_probe(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    view.update(window, |v, cx| start_block(v, "prod-box", cx));
    feed(&view, window, "Welcome to prod\r\n");

    view.read_with(window, |v, _| {
        assert!(!v.model.is_fullscreen_viewport());
        assert!(v.model.ssh_session.is_none());
    });

    view.update(window, |v, cx| {
        v.learn_foreground_programs("blk-prod-box", &["ssh".to_string()], cx);
    });
    window.run_until_parked();

    view.read_with(window, |v, _| {
        assert!(v.model.is_fullscreen_viewport());
        let ssh = v.model.ssh_session.as_ref().expect("promoted ssh session");
        assert_eq!(ssh.target, "prod-box");
        assert!(
            v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .contents()
                .contains("Welcome to prod")
        );
    });
}

#[gpui_kit::test]
async fn ssh_oneshot_commands_stay_inline_in_command_block(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    for cmd in [
        "ssh host 'ls -la'",
        "ssh -T host uptime",
        "ssh -N -L 8080:localhost:80 host",
        "ssh -G host",
        "ssh -V",
        "scp local.txt user@host:/tmp/",
        "rsync -avz src/ user@host:/dst/",
    ] {
        view.update(window, |v, cx| start_block(v, cmd, cx));
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert!(
                !v.model.is_fullscreen_viewport(),
                "expected inline for {cmd}"
            );
            assert!(
                v.model.ssh_session.is_none(),
                "expected no ssh_session for {cmd}"
            );
        });
        end_block(&view, window, cmd, 0);
    }
}

#[gpui_kit::test]
async fn scp_foreground_process_with_ssh_child_stays_inline(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    view.update(window, |v, cx| start_block(v, "mycp", cx));
    feed(&view, window, "local.txt 100% 128KB\r\n");

    view.update(window, |v, cx| {
        v.learn_foreground_programs("blk-mycp", &["scp".to_string(), "ssh".to_string()], cx);
    });
    window.run_until_parked();

    view.read_with(window, |v, _| {
        assert!(!v.model.is_fullscreen_viewport());
        assert!(v.model.ssh_session.is_none());
    });
}

#[gpui_kit::test]
async fn ssh_bar_displays_sanitized_target_and_title_and_toggles_inline_blocks(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    view.update(window, |v, cx| start_block(v, "ssh user@prod.example", cx));
    feed(&view, window, "\x1b]0;vim \u{202e}— remote\x07");

    view.read_with(window, |v, _| {
        let ssh = v.model.ssh_session.as_ref().expect("active ssh");
        assert_eq!(ssh.target, "user@prod.example");
        assert_eq!(ssh.title.as_deref(), Some("vim — remote"));
        assert!(v.model.is_fullscreen_viewport());
    });

    view.update(window, |v, cx| v.toggle_ssh_peek_blocks(cx));
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(v.model.ssh_session.is_some());
        assert!(!v.model.is_fullscreen_viewport());
    });

    view.update(window, |v, cx| v.toggle_ssh_peek_blocks(cx));
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(v.model.ssh_session.is_some());
        assert!(v.model.is_fullscreen_viewport());
    });
}

#[gpui_kit::test]
async fn ctrl_c_cancels_only_the_idle_command_line(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);
    view.update(window, |v, cx| start_block(v, "echo hi", cx));
    end_block(&view, window, "echo hi", 0);
    view.update_in(window, |v, window, cx| {
        v.composer.update(cx, |input, cx| {
            set_command_line(input, "echo one\necho two", window, cx);
        });
        v.focus_composer(window, cx);
    });
    window.run_until_parked();
    view.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value().as_str(), "echo one\necho two");
    });
    window.simulate_keystrokes("ctrl-c");
    window.run_until_parked();

    view.read_with(window, |v, cx| {
        assert!(v.composer.read(cx).value().is_empty());
        assert_eq!(v.model.blocks.len(), 1);
    });
    assert!(writes.lock_recover().is_empty());
}

#[gpui_kit::test]
async fn ctrl_l_sends_0x0c_to_pty_when_running_or_ssh_and_clears_blocks_when_idle(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);

    // Idle: Ctrl+L clears local blocks without writing to PTY.
    view.update(window, |v, cx| {
        start_block(v, "echo hi", cx);
    });
    end_block(&view, window, "echo hi", 0);
    view.read_with(window, |v, _| assert_eq!(v.model.blocks.len(), 1));

    view.update_in(window, |v, window, cx| v.focus_handle.focus(window, cx));
    window.simulate_keystrokes("ctrl-l");
    window.run_until_parked();

    view.read_with(window, |v, _| assert_eq!(v.model.blocks.len(), 0));
    assert!(writes.lock_recover().is_empty());

    // Normal running command: Ctrl+L sends 0x0c to PTY and keeps blocks.
    view.update(window, |v, cx| start_block(v, "cat", cx));
    view.update_in(window, |v, window, cx| v.focus_handle.focus(window, cx));
    window.simulate_keystrokes("ctrl-l");
    window.run_until_parked();

    view.read_with(window, |v, _| assert_eq!(v.model.blocks.len(), 1));
    assert_eq!(writes.lock_recover().as_slice(), &[vec![0x0c]]);
    end_block(&view, window, "cat", 0);
    writes.lock_recover().clear();

    // Full-screen SSH: Ctrl+L sends 0x0c to PTY and keeps blocks.
    view.update(window, |v, cx| start_block(v, "ssh prod", cx));
    view.update_in(window, |v, window, cx| v.focus_handle.focus(window, cx));
    window.simulate_keystrokes("ctrl-l");
    window.run_until_parked();

    view.read_with(window, |v, _| assert_eq!(v.model.blocks.len(), 2));
    assert_eq!(writes.lock_recover().as_slice(), &[vec![0x0c]]);
}

#[gpui_kit::test]
async fn ssh_active_modes_read_from_fullscreen_parser_and_reset_on_clean_exit(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);

    view.update_in(window, |v, window, cx| {
        start_block(v, "ssh user@prod", cx);
        v.focus_handle.focus(window, cx);
    });
    feed(&view, window, "\x1b[?2004h\x1b[?1h\x1b[?1000h\x1b[?1006h");

    view.read_with(window, |v, _| {
        assert!(v.model.active_bracketed_paste());
        assert!(v.model.active_application_cursor());
        assert_eq!(
            v.model.active_mouse_protocol(),
            (
                vt100::MouseProtocolMode::PressRelease,
                vt100::MouseProtocolEncoding::Sgr
            )
        );
    });

    // Simulate user interaction, then exit cleanly.
    window.simulate_keystrokes("a");
    window.run_until_parked();
    assert!(writes.lock_recover().iter().any(|b| b == b"a"));

    end_block(&view, window, "ssh user@prod", 0);
    window.run_until_parked();

    window.update(|window, cx| {
        let v = view.read(cx);
        assert!(!v.model.is_fullscreen_viewport());
        assert!(v.model.ssh_session.is_none());
        assert!(!v.model.active_bracketed_paste());
        assert!(!v.model.active_application_cursor());
        assert_eq!(
            v.model.active_mouse_protocol().0,
            vt100::MouseProtocolMode::None
        );
        assert!(
            !v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .alternate_screen()
        );
        assert!(v.composer.read(cx).focus_handle(cx).is_focused(window));
        let last = v.model.blocks.last().expect("ssh summary block");
        assert_eq!(last.ssh_ended_target.as_deref(), Some("user@prod"));
        assert!(!last.has_visible_output);
    });
}

#[gpui_kit::test]
async fn ssh_quick_failure_preserves_visible_error_output_in_block(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    view.update(window, |v, cx| start_block(v, "ssh bad@host", cx));
    feed(
        &view,
        window,
        "ssh: connect to host bad port 22: Connection refused\r\n",
    );
    end_block(&view, window, "ssh bad@host", 255);
    window.run_until_parked();

    view.read_with(window, |v, _| {
        assert!(!v.model.is_fullscreen_viewport());
        assert!(v.model.ssh_session.is_none());
        let last = v.model.blocks.last().expect("failed ssh block");
        assert!(last.ssh_ended_target.is_none());
        assert!(last.has_visible_output);
        assert!(last.output.contains("Connection refused"));
    });
}

#[gpui_kit::test]
async fn dec_1004_focus_reporting_writes_focus_events_until_disabled_or_command_ends(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);

    // Activate and render once so `track_focus` is mounted and `window.is_window_active()` is true.
    window.update(|window, cx| {
        use gpui_kit::test::TestWindowExt as _;
        window.activate_window();
        window.render_frame(cx);
    });
    window.run_until_parked();

    // Start an interactive SSH command and enable DEC 1004 focus reporting.
    view.update(window, |v, cx| start_block(v, "ssh prod", cx));
    feed(&view, window, "\x1b[?1004h");
    writes.lock_recover().clear();

    // Focusing the terminal writes \x1b[I; blurring to composer writes \x1b[O.
    view.update_in(window, |v, window, cx| v.focus_handle.focus(window, cx));
    window.run_until_parked();
    view.update_in(window, |v, window, cx| v.focus_composer(window, cx));
    window.run_until_parked();
    view.update_in(window, |v, window, cx| v.focus_handle.focus(window, cx));
    window.run_until_parked();

    assert_eq!(
        *writes.lock_recover(),
        vec![b"\x1b[I".to_vec(), b"\x1b[O".to_vec(), b"\x1b[I".to_vec()]
    );

    // Disabling DEC 1004 stops focus reporting.
    writes.lock_recover().clear();
    feed(&view, window, "\x1b[?1004l");
    view.update_in(window, |v, window, cx| v.focus_composer(window, cx));
    window.run_until_parked();
    view.update_in(window, |v, window, cx| v.focus_handle.focus(window, cx));
    window.run_until_parked();
    assert!(writes.lock_recover().is_empty());

    // Re-enabling DEC 1004 and ending the command resets focus reporting.
    feed(&view, window, "\x1b[?1004h");
    end_block(&view, window, "ssh prod", 0);
    window.run_until_parked();
    writes.lock_recover().clear();

    view.update_in(window, |v, window, cx| v.focus_handle.focus(window, cx));
    window.run_until_parked();
    view.update_in(window, |v, window, cx| v.focus_composer(window, cx));
    window.run_until_parked();
    assert!(writes.lock_recover().is_empty());
}

#[gpui_kit::test]
async fn ssh_fullscreen_cmd_click_opens_osc8_and_wrapped_http_links_and_rejects_unsafe_schemes(
    cx: &mut gpui_kit::TestAppContext,
) {
    struct RecordingSystem(Arc<std::sync::Mutex<Vec<String>>>);
    impl oxide_core::System for RecordingSystem {
        fn open_url(&self, url: &str) {
            self.0.lock_recover().push(url.to_string());
        }
    }

    let (view, window, _) = view_reporting_running(cx);
    let opened = Arc::new(std::sync::Mutex::new(Vec::new()));
    let system = Arc::new(RecordingSystem(Arc::clone(&opened)));
    window.update(|_, cx| {
        CoreGlobal::read(cx).core.set_system(system);
    });

    view.update(window, |v, cx| start_block(v, "ssh user@prod", cx));
    window.run_until_parked();

    // Render once first so `fullscreen_parser` is sized to the test viewport width before we wrap a URL.
    let origin = window.update(|window, cx| {
        use gpui_kit::test::TestWindowExt as _;
        window.render_frame(cx);
        window
            .find(("terminal-alt-container", 104u32))
            .bounds()
            .origin
    });

    // Feed an OSC 8 link, several disallowed OSC 8 links, and a soft-wrapped plain HTTPS URL.
    let cols = view.read_with(window, |v, _| {
        v.model
            .fullscreen_parser
            .lock_recover()
            .screen()
            .size()
            .1
            .get()
    });
    let pad = "a".repeat(usize::from(cols).saturating_add(4));
    let wrapped_url = format!("https://example.com/{pad}");
    feed(
        &view,
        window,
        &format!(
            "\x1b]8;;https://oxide.dev/osc8\x07click here\x1b]8;;\x07\r\n\
             \x1b]8;;javascript:alert(1)\x07bad js\x1b]8;;\x07 \
             \x1b]8;;file:///etc/passwd\x07bad file\x1b]8;;\x07 \
             \x1b]8;;ssh://user@host\x07bad ssh\x1b]8;;\x07\r\n\
             {wrapped_url}\r\n"
        ),
    );
    window.update(|window, cx| {
        use gpui_kit::test::TestWindowExt as _;
        window.render_frame(cx);
    });
    window.run_until_parked();
    let line_h = px(view.read_with(window, |v, cx| v.current_terminal_line_height(cx)));
    let cell_w = px(8.0);
    let mods = crate::grid_element::link_modifiers();

    let click_cell = |window: &mut gpui_kit::VisualTestContext, row: u32, col: u16| {
        let pt = point(
            origin.x + cell_w * f32::from(col) + px(2.0),
            origin.y + line_h * (row as f32) + px(6.0),
        );
        window.simulate_mouse_down(pt, MouseButton::Left, mods);
        window.simulate_mouse_up(pt, MouseButton::Left, mods);
        window.run_until_parked();
    };

    // Row 0, col 2: OSC 8 https:// link.
    click_cell(&mut *window, 0, 2);
    // Row 1: disallowed schemes (javascript:, file://, ssh://) are ignored.
    click_cell(&mut *window, 1, 2);
    click_cell(&mut *window, 1, 9);
    click_cell(&mut *window, 1, 18);
    // Row 3, col 2: continuation row of the soft-wrapped plain https:// URL.
    click_cell(&mut *window, 3, 2);

    assert_eq!(
        *opened.lock_recover(),
        vec!["https://oxide.dev/osc8".to_string(), wrapped_url,]
    );
}

#[gpui_kit::test]
async fn ssh_plain_click_shows_link_hint_popover_and_escape_or_open_dismisses(
    cx: &mut gpui_kit::TestAppContext,
) {
    struct RecordingSystem(Arc<std::sync::Mutex<Vec<String>>>);
    impl oxide_core::System for RecordingSystem {
        fn open_url(&self, url: &str) {
            self.0.lock_recover().push(url.to_string());
        }
    }

    let (view, window, _) = view_reporting_running(cx);
    let opened = Arc::new(std::sync::Mutex::new(Vec::new()));
    let system = Arc::new(RecordingSystem(Arc::clone(&opened)));
    window.update(|_, cx| {
        CoreGlobal::read(cx).core.set_system(system);
    });

    view.update_in(window, |v, window, cx| {
        v.focus_handle.focus(window, cx);
        start_block(v, "ssh user@prod", cx);
    });
    window.run_until_parked();

    let origin = window.update(|window, cx| {
        use gpui_kit::test::TestWindowExt as _;
        window.render_frame(cx);
        window
            .find(("terminal-alt-container", 104u32))
            .bounds()
            .origin
    });

    feed(
        &view,
        window,
        "PR: https://github.com/getoxide/oxide/pull/807\r\n",
    );
    window.update(|window, cx| {
        use gpui_kit::test::TestWindowExt as _;
        window.render_frame(cx);
    });
    window.run_until_parked();

    let cell_w = px(8.0);
    let url_pt = point(origin.x + cell_w * 8.0 + px(2.0), origin.y + px(6.0));
    let drag_end = point(origin.x + cell_w * 14.0 + px(2.0), origin.y + px(6.0));

    // 1. Dragging across cells starting on a URL selects text without showing the hint popover.
    window.simulate_mouse_down(url_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.simulate_mouse_move(drag_end, MouseButton::Left, gpui_kit::Modifiers::none());
    window.simulate_mouse_up(drag_end, MouseButton::Left, gpui_kit::Modifiers::none());
    window.run_until_parked();
    assert!(
        view.read_with(window, |v, _| v.link_hint.is_none()),
        "dragging over a link must not open link hint popover"
    );
    assert!(opened.lock_recover().is_empty());

    // 2. Plain single click on the URL shows the hint popover without opening the browser.
    window.simulate_mouse_down(url_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.simulate_mouse_up(url_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.run_until_parked();
    assert!(opened.lock_recover().is_empty());
    let hint_url = view.read_with(window, |v, _| {
        v.link_hint.as_ref().map(|h| h.display.clone())
    });
    assert_eq!(
        hint_url.as_deref(),
        Some("https://github.com/getoxide/oxide/pull/807")
    );

    // 3. Escape dismisses the popover without opening the URL.
    window.simulate_keystrokes("escape");
    window.run_until_parked();
    assert!(view.read_with(window, |v, _| v.link_hint.is_none()));
    assert!(opened.lock_recover().is_empty());

    // 4. Plain click again, then click the "Open" button inside the popover to open the URL.
    window.simulate_mouse_down(url_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.simulate_mouse_up(url_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.run_until_parked();
    window.update(|window, cx| {
        use gpui_kit::test::TestWindowExt as _;
        window.render_frame(cx);
    });
    let open_center = window.update(|window, _| {
        use gpui_kit::test::TestWindowExt as _;
        window
            .find(("terminal-link-hint-open", 104u32))
            .bounds()
            .center()
    });
    window.simulate_mouse_down(open_center, MouseButton::Left, gpui_kit::Modifiers::none());
    window.simulate_mouse_up(open_center, MouseButton::Left, gpui_kit::Modifiers::none());
    window.run_until_parked();

    assert!(view.read_with(window, |v, _| v.link_hint.is_none()));
    assert_eq!(
        *opened.lock_recover(),
        vec!["https://github.com/getoxide/oxide/pull/807".to_string()]
    );
}

#[gpui_kit::test]
async fn mouse_reporting_hover_and_plain_click_shows_link_hint_without_forwarding_click(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    view.update_in(window, |v, window, cx| {
        v.focus_handle.focus(window, cx);
        start_block(v, "agy", cx);
    });
    window.run_until_parked();

    // Enable alt-screen + AnyMotion mouse reporting (as TUI apps like `agy` do).
    feed(
        &view,
        window,
        "\x1b[?1049h\x1b[?1003h\x1b[?1006hPR: https://github.com/getoxide/oxide/pull/810\r\n",
    );
    window.update(|window, cx| {
        use gpui_kit::test::TestWindowExt as _;
        window.render_frame(cx);
    });
    window.run_until_parked();

    let origin = window.update(|window, _| {
        use gpui_kit::test::TestWindowExt as _;
        window
            .find(("terminal-alt-container", 104u32))
            .bounds()
            .origin
    });
    let cell_w = px(8.0);
    let non_link_pt = point(origin.x + px(2.0), origin.y + px(6.0));
    let url_pt = point(origin.x + cell_w * 8.0 + px(2.0), origin.y + px(6.0));

    // 1. Hovering onto a URL sets `link_hover_state` even while mouse reporting is active.
    window.simulate_mouse_move(url_pt, None, gpui_kit::Modifiers::none());
    window.run_until_parked();
    assert!(view.read_with(window, |v, _| v.link_hover_state.get()));

    // Moving off the URL clears `link_hover_state`.
    window.simulate_mouse_move(non_link_pt, None, gpui_kit::Modifiers::none());
    window.run_until_parked();
    assert!(!view.read_with(window, |v, _| v.link_hover_state.get()));

    // 2. Plain click on the URL opens the hint popover without forwarding a click to the PTY.
    window.simulate_mouse_move(url_pt, None, gpui_kit::Modifiers::none());
    window.simulate_mouse_down(url_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    assert!(
        view.read_with(window, |v, _| v.mouse_track.borrow().pressed.is_none()),
        "plain click on link must not record PTY mouse press"
    );
    window.simulate_mouse_up(url_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.run_until_parked();

    let hint_url = view.read_with(window, |v, _| {
        v.link_hint.as_ref().map(|h| h.display.clone())
    });
    assert_eq!(
        hint_url.as_deref(),
        Some("https://github.com/getoxide/oxide/pull/810")
    );
}

#[gpui_kit::test]
async fn local_block_resolves_local_files_for_cmd_click_and_ssh_ignores_them(
    cx: &mut gpui_kit::TestAppContext,
) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let target_file = tmp.path().join("notes.md");
    std::fs::write(&target_file, "# hi").expect("write file");
    let canonical = dunce::canonicalize(&target_file).expect("canonicalize");

    let (view, window, _) = view_reporting_running(cx);
    view.update(window, |v, _| {
        v.model.shell_cwd = Some(tmp.path().to_string_lossy().into_owned());
    });

    let resolved_local = view.read_with(window, |v, _| v.resolve_local_path_candidate("notes.md"));
    assert_eq!(resolved_local.as_ref(), Some(&canonical));
    let rendered = canonical.to_string_lossy();
    assert!(!rendered.starts_with(r"\\?\") && !rendered.starts_with("//?/"));

    if cfg!(windows) {
        let forward_verbatim = format!("//?/{}", rendered.replace('\\', "/"));
        let resolved_verbatim = view.read_with(window, |v, _| {
            v.resolve_local_path_candidate(&forward_verbatim)
        });
        assert_eq!(resolved_verbatim.as_ref(), Some(&canonical));
    }

    view.update(window, |v, cx| start_block(v, "ssh prod.example", cx));
    let resolved_ssh = view.read_with(window, |v, _| v.resolve_local_path_candidate("notes.md"));
    assert_eq!(resolved_ssh, None);
}

#[gpui_kit::test]
async fn hover_marks_only_existing_local_files_and_urls(cx: &mut gpui_kit::TestAppContext) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let target_file = tmp.path().join("notes.md");
    std::fs::write(&target_file, "# hi").expect("write file");
    let canonical = dunce::canonicalize(&target_file).expect("canonicalize");

    let (view, window, _) = view_reporting_running(cx);
    view.update(window, |v, _| {
        v.set_on_open_file(Rc::new(|_, _, _| {}));
        v.model.shell_cwd = Some(tmp.path().to_string_lossy().into_owned());
    });
    view.update_in(window, |v, window, cx| {
        v.focus_handle.focus(window, cx);
        start_block(v, "agy", cx);
    });
    window.run_until_parked();

    // `notes.md` (0-7) `foo/bar` (9-15) `10/20` (17-21) `text/plain` (23-32) `https://…` (34-52)
    feed(
        &view,
        window,
        "\x1b[?1049hnotes.md foo/bar 10/20 text/plain https://example.com\r\n",
    );
    window.update(|window, cx| {
        use gpui_kit::test::TestWindowExt as _;
        window.render_frame(cx);
    });
    window.run_until_parked();

    let origin = window.update(|window, _| {
        use gpui_kit::test::TestWindowExt as _;
        window
            .find(("terminal-alt-container", 104u32))
            .bounds()
            .origin
    });
    let cell_w = px(8.0);
    let cell_point = |col: f32| point(origin.x + cell_w * col + px(2.0), origin.y + px(6.0));
    let mut hover = |col: f32| {
        window.simulate_mouse_move(cell_point(col), None, gpui_kit::Modifiers::none());
        window.run_until_parked();
        view.read_with(window, |v, _| v.link_hover_state.get())
    };

    // Hovering the middle of each token.
    assert!(hover(3.0), "an existing local file is a link");
    assert!(
        !hover(12.0),
        "`foo/bar` names no file here, so it must not be a link"
    );
    assert!(!hover(19.0), "`10/20` is a ratio, not a link");
    assert!(!hover(27.0), "`text/plain` is a MIME type, not a link");
    assert!(hover(43.0), "a URL is a link");

    // A plain click shows the hint only for a link that resolves.
    let slash = cell_point(12.0);
    window.simulate_mouse_down(slash, MouseButton::Left, gpui_kit::Modifiers::none());
    window.simulate_mouse_up(slash, MouseButton::Left, gpui_kit::Modifiers::none());
    window.run_until_parked();
    assert!(
        view.read_with(window, |v, _| v.link_hint.is_none()),
        "`foo/bar` must not show a link hint"
    );
    let file = cell_point(3.0);
    window.simulate_mouse_down(file, MouseButton::Left, gpui_kit::Modifiers::none());
    window.simulate_mouse_up(file, MouseButton::Left, gpui_kit::Modifiers::none());
    window.run_until_parked();
    let hinted = view.read_with(window, |v, _| {
        v.link_hint
            .as_ref()
            .and_then(|hint| hint.resolved_path.clone())
    });
    assert_eq!(hinted, Some(canonical));
}

#[gpui_kit::test]
async fn idle_ssh_session_shows_sanitized_target_with_no_working_status(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, running_seen) = view_reporting_running(cx);
    let statuses = recorded_statuses(&view, window);

    start_and_wait(
        &view,
        window,
        "ssh -i ~/.ssh/id_ed25519 -p 2222 user@prod.example",
    );
    feed(&view, window, "user@prod:~$ ");

    let running = running_seen
        .lock_recover()
        .clone()
        .expect("running program for SSH");
    assert_eq!(running.command, "user@prod.example");
    assert!(running.agent.is_none());
    assert!(
        statuses.lock_recover().is_empty(),
        "idle SSH without OSC 7501 must not show Working"
    );
}

#[gpui_kit::test]
async fn remote_agent_inside_ssh_updates_row_name_and_osc_7501_statuses(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, running_seen) = view_reporting_running(cx);
    let statuses = recorded_statuses(&view, window);

    start_and_wait(&view, window, "ssh user@prod");
    // Remote Claude Code sets window title and emits OSC 7501 reports.
    feed(&view, window, "\x1b]0;✳ Claude: Fix SSH links\x07");

    let running = running_seen
        .lock_recover()
        .clone()
        .expect("running program");
    assert_eq!(running.agent.map(|a| a.id), Some("claude"));
    assert_eq!(running.session.as_deref(), Some("Claude: Fix SSH links"));

    feed(&view, window, &report("working"));
    feed(&view, window, &report("blocked"));
    feed(&view, window, &report("done"));
    feed(&view, window, &report("working"));
    feed(&view, window, &report("error"));

    assert_eq!(
        *statuses.lock_recover(),
        [
            Some(TerminalStatus::Working),
            Some(TerminalStatus::NeedsInput),
            Some(TerminalStatus::Done),
            Some(TerminalStatus::Working),
            Some(TerminalStatus::Failed),
        ]
    );
}

struct FakeSshRunner {
    mode: FakeSshMode,
    seen_commands: Arc<std::sync::Mutex<Vec<String>>>,
    seen_max_bytes: Arc<std::sync::Mutex<Vec<u64>>>,
}

enum FakeSshMode {
    Complete(Vec<String>),
    Fail(String),
    WaitForCancel,
}

impl oxide_core::SshTransferRunner for FakeSshRunner {
    fn upload_files(
        &self,
        ssh_command: &str,
        items: &[SshUploadItem],
        max_bytes: u64,
        cancel: &SshUploadCancel,
        on_progress: &mut dyn FnMut(SshUploadProgress),
    ) -> oxide_core::Result<Vec<String>> {
        self.seen_commands
            .lock_recover()
            .push(ssh_command.to_string());
        self.seen_max_bytes.lock_recover().push(max_bytes);
        if oxide_core::parse_ssh_upload_target(ssh_command).is_err() {
            return Err(oxide_core::Error::Terminal(
                "Cannot infer SSH target from this command.".into(),
            ));
        }
        on_progress(SshUploadProgress {
            file_index: 0,
            file_count: items.len(),
            file_name: items[0]
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string(),
            bytes_sent: 512,
            total_bytes: 1024,
        });
        match &self.mode {
            FakeSshMode::Complete(paths) => {
                on_progress(SshUploadProgress {
                    file_index: items.len().saturating_sub(1),
                    file_count: items.len(),
                    file_name: items
                        .last()
                        .and_then(|i| i.path.file_name())
                        .and_then(|n| n.to_str())
                        .unwrap_or("file")
                        .to_string(),
                    bytes_sent: 1024,
                    total_bytes: 1024,
                });
                Ok(paths.clone())
            }
            FakeSshMode::Fail(msg) => Err(oxide_core::Error::Terminal(msg.clone())),
            FakeSshMode::WaitForCancel => {
                let deadline = Instant::now() + Duration::from_secs(2);
                while !cancel.is_cancelled() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(oxide_core::Error::Terminal("SSH upload cancelled.".into()))
            }
        }
    }
}

#[gpui_kit::test]
async fn ssh_clipboard_image_paste_streams_and_inserts_bracketed_remote_path(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);
    let seen_cmds = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_limits = Arc::new(std::sync::Mutex::new(Vec::new()));
    let runner = Arc::new(FakeSshRunner {
        mode: FakeSshMode::Complete(vec![
            "/run/user/1000/oxide-drops-1000/oxide-1-shot.png".into(),
        ]),
        seen_commands: Arc::clone(&seen_cmds),
        seen_max_bytes: Arc::clone(&seen_limits),
    });
    window.update(|_, cx| {
        let core = &CoreGlobal::read(cx).core;
        core.set_ssh_transfer_runner(runner);
        core.set_terminal_settings(oxide_core::TerminalSettings {
            shell: oxide_core::ShellKind::Default,
            load_user_config: true,
            ssh_upload_max_mb: 12,
        })
        .unwrap();
    });

    view.update_in(window, |v, window, cx| {
        start_block(v, "ssh user@prod", cx);
        v.focus_handle.focus(window, cx);
    });
    feed(&view, window, "\x1b[?2004h");

    let img = Image::from_bytes(ImageFormat::Png, vec![1, 2, 3, 4]);
    window.write_to_clipboard(ClipboardItem::new_image(&img));
    view.update_in(window, |v, window, cx| {
        assert!(v.paste_from_clipboard(window, cx, false));
    });
    window.executor().advance_clock(Duration::from_millis(50));
    window.run_until_parked();

    assert_eq!(seen_cmds.lock_recover().as_slice(), &["ssh user@prod"]);
    assert_eq!(seen_limits.lock_recover().as_slice(), &[12 * 1024 * 1024]);
    let all_writes: Vec<u8> = writes.lock_recover().concat();
    assert_eq!(
        String::from_utf8_lossy(&all_writes),
        "\x1b[200~/run/user/1000/oxide-drops-1000/oxide-1-shot.png\x1b[201~"
    );
    view.read_with(window, |v, _| {
        assert!(v.model.ssh_upload.is_none());
        assert!(v.model.ssh_upload_error.is_none());
    });
}

#[gpui_kit::test]
async fn ssh_multifile_drop_quotes_remote_paths_and_leaves_local_terminals_unchanged(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);
    let runner = Arc::new(FakeSshRunner {
        mode: FakeSshMode::Complete(vec![
            "/tmp/oxide-drops-1000/a.png".into(),
            "/tmp/oxide-drops-1000/b name.txt".into(),
        ]),
        seen_commands: Arc::new(std::sync::Mutex::new(Vec::new())),
        seen_max_bytes: Arc::new(std::sync::Mutex::new(Vec::new())),
    });
    window.update(|_, cx| {
        CoreGlobal::read(cx).core.set_ssh_transfer_runner(runner);
    });

    // 1. Local terminal: dropped paths insert local paths unchanged.
    view.update_in(window, |v, window, cx| {
        start_block(v, "cat", cx);
        v.insert_dropped_paths(&[PathBuf::from("/local/file.txt")], window, cx);
    });
    window.run_until_parked();
    let local_writes = String::from_utf8_lossy(&writes.lock_recover().concat()).to_string();
    assert!(local_writes.contains("/local/file.txt"));
    writes.lock_recover().clear();
    end_block(&view, window, "cat", 0);

    // 2. Active SSH terminal: dropped paths upload and insert POSIX-quoted remote paths.
    view.update_in(window, |v, window, cx| {
        start_block(v, "ssh prod", cx);
        v.insert_dropped_paths(
            &[PathBuf::from("/local/a.png"), PathBuf::from("/local/b.txt")],
            window,
            cx,
        );
    });
    window.executor().advance_clock(Duration::from_millis(50));
    window.run_until_parked();

    let ssh_writes = String::from_utf8_lossy(&writes.lock_recover().concat()).to_string();
    assert_eq!(
        ssh_writes,
        "'/tmp/oxide-drops-1000/a.png' '/tmp/oxide-drops-1000/b name.txt' "
    );
}

/// A stand-in for an Issues or pull request row, beside the Terminal it is dropped on.
struct LinkRowBesideTerminal {
    link: DraggedGithubLink,
    terminal: Entity<TerminalSessionView>,
}

impl Render for LinkRowBesideTerminal {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .size_full()
            .items_start()
            .child(
                div()
                    .id("link-row")
                    .on_drag(self.link.clone(), |_, _, _, cx| cx.new(|_| gpui_kit::Empty))
                    .test_support()
                    .size(px(100.))
                    .flex_none(),
            )
            .child(
                div()
                    .id("terminal-host")
                    .test_support()
                    .flex_1()
                    .h_full()
                    .child(self.terminal.clone()),
            )
    }
}

fn drag_link_onto_terminal(
    view: &Entity<TerminalSessionView>,
    window: &mut gpui_kit::VisualTestContext,
    url: &str,
) {
    use gpui_kit::test::TestWindowExt as _;

    let link = DraggedGithubLink::issue(12, "Crash on start", url);
    let terminal = view.clone();
    window.update(|window, cx| {
        window.replace_root(cx, move |_, _| LinkRowBesideTerminal { link, terminal });
        window.drag_to("link-row", "terminal-host", cx);
    });
    window.run_until_parked();
}

#[gpui_kit::test]
async fn dropping_a_github_link_on_a_running_program_pastes_the_url(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);
    view.update(window, |v, cx| start_block(v, "claude", cx));
    feed(&view, window, "\x1b[?2004h");

    drag_link_onto_terminal(&view, window, "https://github.com/o/r/issues/12");

    assert_eq!(
        String::from_utf8_lossy(&writes.lock_recover().concat()),
        "\x1b[200~https://github.com/o/r/issues/12 \x1b[201~"
    );
}

#[gpui_kit::test]
async fn dropping_a_github_link_at_the_prompt_adds_it_to_the_command_line(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);
    view.update_in(window, |v, window, cx| {
        v.composer
            .update(cx, |input, cx| set_command_line(input, "open", window, cx));
    });

    drag_link_onto_terminal(&view, window, "https://github.com/o/r/pull/12");

    view.read_with(window, |v, cx| {
        assert_eq!(
            v.composer.read(cx).value().to_string(),
            "open https://github.com/o/r/pull/12 "
        );
    });
    assert!(writes.lock_recover().is_empty());
}

#[gpui_kit::test]
async fn ssh_upload_cancel_aborts_with_zero_pty_bytes(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);
    let runner = Arc::new(FakeSshRunner {
        mode: FakeSshMode::WaitForCancel,
        seen_commands: Arc::new(std::sync::Mutex::new(Vec::new())),
        seen_max_bytes: Arc::new(std::sync::Mutex::new(Vec::new())),
    });
    window.update(|_, cx| {
        CoreGlobal::read(cx).core.set_ssh_transfer_runner(runner);
    });

    view.update_in(window, |v, window, cx| {
        start_block(v, "ssh user@prod", cx);
        v.insert_dropped_paths(&[PathBuf::from("/local/big.bin")], window, cx);
        assert!(v.model.ssh_upload.is_some());
        v.cancel_ssh_upload(cx);
        assert!(v.model.ssh_upload.is_none());
    });
    window.run_until_parked();

    assert!(
        writes.lock_recover().is_empty(),
        "cancelled upload must write zero bytes to PTY"
    );
    view.read_with(window, |v, _| {
        assert!(v.model.ssh_upload.is_none());
        assert!(v.model.ssh_upload_error.is_none());
    });
}

#[gpui_kit::test]
async fn ssh_upload_error_and_uninferable_target_show_dismissible_card_with_zero_pty_bytes(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);
    let runner = Arc::new(FakeSshRunner {
        mode: FakeSshMode::Fail("Permission denied (publickey)".into()),
        seen_commands: Arc::new(std::sync::Mutex::new(Vec::new())),
        seen_max_bytes: Arc::new(std::sync::Mutex::new(Vec::new())),
    });
    window.update(|_, cx| {
        CoreGlobal::read(cx).core.set_ssh_transfer_runner(runner);
    });

    // 1. Runner failure shows dismissible error card and writes zero bytes.
    view.update_in(window, |v, window, cx| {
        start_block(v, "ssh user@prod", cx);
        v.insert_dropped_paths(&[PathBuf::from("/local/shot.png")], window, cx);
    });
    window.executor().advance_clock(Duration::from_millis(50));
    window.run_until_parked();
    assert!(writes.lock_recover().is_empty());
    view.update(window, |v, cx| {
        assert!(
            v.model
                .ssh_upload_error
                .as_deref()
                .is_some_and(|e| e.contains("Permission denied"))
        );
        v.dismiss_ssh_upload_error(cx);
        assert!(v.model.ssh_upload_error.is_none());
    });
    end_block(&view, window, "ssh user@prod", 0);

    // 2. Opaque wrapper promoted via process probe fails honestly with zero PTY bytes.
    view.update_in(window, |v, window, cx| {
        start_block(v, "prod-box", cx);
        v.learn_foreground_programs("blk-prod-box", &["ssh".to_string()], cx);
        assert!(v.model.ssh_session.is_some());
        v.insert_dropped_paths(&[PathBuf::from("/local/shot.png")], window, cx);
    });
    window.executor().advance_clock(Duration::from_millis(50));
    window.run_until_parked();
    assert!(writes.lock_recover().is_empty());
    view.read_with(window, |v, _| {
        assert!(
            v.model
                .ssh_upload_error
                .as_deref()
                .is_some_and(|e| e.contains("Cannot infer SSH target"))
        );
    });
}

#[gpui_kit::test]
async fn ssh_fullscreen_retains_10k_scrollback_and_scrolls_subpixel_with_jump_and_snap(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);

    view.update_in(window, |v, window, cx| {
        start_block(v, "ssh user@prod", cx);
        v.focus_handle.focus(window, cx);
    });
    window.run_until_parked();

    // Feed > 10,000 lines to verify primary-screen scrollback retention.
    let mut bulk = String::with_capacity(10_500 * 12);
    for i in 0..10_500 {
        use std::fmt::Write as _;
        writeln!(bulk, "line-{i:05}\r").unwrap();
    }
    feed(&view, window, &bulk);

    view.read_with(window, |v, _| {
        assert!(
            v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .scrollback_len()
                >= 10_000,
            "expected >= 10,000 scrollback lines, got {}",
            v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .scrollback_len()
        );
        assert!(!v.is_fullscreen_scrolled_up());
    });

    // Sub-pixel trackpad scroll tracks 1:1 and exposes Jump to bottom.
    view.update(window, |v, cx| {
        v.scroll_fullscreen(
            TerminalGridScroll {
                delta_px: 37.5,
                line_height: 16.0,
                is_pixels: true,
                row: 0,
                col: 0,
            },
            cx,
        );
    });
    window.run_until_parked();

    view.read_with(window, |v, _| {
        assert!((v.fullscreen_scroll_offset_px - 37.5).abs() < 1e-4);
        assert!(v.is_fullscreen_scrolled_up());
    });

    // Clicking Jump to bottom returns to live bottom.
    view.update(window, |v, cx| v.snap_fullscreen_to_bottom(cx));
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert_eq!(v.fullscreen_scroll_offset_px, 0.0);
        assert!(!v.is_fullscreen_scrolled_up());
    });

    // Scroll up again, then type a keystroke -> snaps back to bottom and writes key to PTY.
    view.update(window, |v, cx| {
        v.scroll_fullscreen(
            TerminalGridScroll {
                delta_px: 22.25,
                line_height: 16.0,
                is_pixels: true,
                row: 0,
                col: 0,
            },
            cx,
        );
    });
    window.run_until_parked();
    view.read_with(window, |v, _| assert!(v.is_fullscreen_scrolled_up()));

    window.simulate_keystrokes("a");
    window.run_until_parked();

    view.read_with(window, |v, _| {
        assert_eq!(v.fullscreen_scroll_offset_px, 0.0);
        assert!(!v.is_fullscreen_scrolled_up());
    });
    assert!(writes.lock_recover().iter().any(|b| b == b"a"));
}

#[gpui_kit::test]
async fn ssh_nested_alternate_screen_preserves_scrollback_and_routes_mouse_and_wheel(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);

    view.update_in(window, |v, window, cx| {
        start_block(v, "ssh user@prod", cx);
        v.focus_handle.focus(window, cx);
    });
    let mut primary = String::new();
    for i in 0..120 {
        use std::fmt::Write as _;
        writeln!(primary, "primary-{i:03}\r").unwrap();
    }
    feed(&view, window, &primary);

    let sb_before = view.read_with(window, |v, _| {
        v.model
            .fullscreen_parser
            .lock_recover()
            .screen()
            .scrollback_len()
    });
    assert!(sb_before >= 50);

    view.update(window, |v, cx| {
        v.scroll_fullscreen(
            TerminalGridScroll {
                delta_px: 48.0,
                line_height: 16.0,
                is_pixels: true,
                row: 0,
                col: 0,
            },
            cx,
        );
    });
    window.run_until_parked();

    // Enter nested alternate-screen TUI (1049h): primary scrollback is hidden, wheel sends arrows.
    feed(&view, window, "\x1b[?1049hTUI-SCREEN\r\n");
    view.read_with(window, |v, _| {
        assert!(
            v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .alternate_screen()
        );
        assert!(!v.is_fullscreen_scrolled_up());
    });

    writes.lock_recover().clear();
    view.update(window, |v, cx| {
        v.scroll_fullscreen(
            TerminalGridScroll {
                delta_px: 32.0,
                line_height: 16.0,
                is_pixels: false,
                row: 2,
                col: 3,
            },
            cx,
        );
    });
    window.run_until_parked();
    assert_eq!(
        writes.lock_recover().as_slice(),
        &[b"\x1b[A\x1b[A".to_vec()]
    );

    // Enable SGR mouse reporting (AnyMotion 1003h + SGR 1006h): clicks, drags, and wheel forward.
    feed(&view, window, "\x1b[?1003h\x1b[?1006h");
    writes.lock_recover().clear();
    view.update_in(window, |v, window, cx| {
        v.handle_mouse_event(
            TerminalMouseKind::Down(MouseButton::Left),
            4,
            9,
            gpui_kit::Modifiers::default(),
            window,
            cx,
        );
        v.handle_mouse_event(
            TerminalMouseKind::Move(Some(MouseButton::Left)),
            5,
            10,
            gpui_kit::Modifiers::default(),
            window,
            cx,
        );
        v.handle_mouse_event(
            TerminalMouseKind::Up(MouseButton::Left),
            5,
            10,
            gpui_kit::Modifiers::default(),
            window,
            cx,
        );
        v.scroll_fullscreen(
            TerminalGridScroll {
                delta_px: 16.0,
                line_height: 16.0,
                is_pixels: false,
                row: 5,
                col: 10,
            },
            cx,
        );
    });
    window.run_until_parked();
    assert_eq!(
        writes.lock_recover().as_slice(),
        &[
            b"\x1b[<0;10;5M".to_vec(),
            b"\x1b[<32;11;6M".to_vec(),
            b"\x1b[<0;11;6m".to_vec(),
            b"\x1b[<64;11;6M".to_vec(),
        ]
    );

    // Exit nested alternate-screen TUI (1049l): stays in full-screen SSH and restores scrollback.
    feed(&view, window, "\x1b[?1003l\x1b[?1006l\x1b[?1049l");
    view.read_with(window, |v, _| {
        assert!(
            !v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .alternate_screen()
        );
        assert!(v.model.is_fullscreen_viewport());
        assert!(v.model.ssh_session.is_some());
        assert_eq!(
            v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .scrollback_len(),
            sb_before
        );
        assert!(
            v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .contents()
                .contains("primary-079")
        );
    });
}

#[gpui_kit::test]
async fn keyboard_scroll_jumps_ease_and_cancel_on_reversal_or_typing_in_both_modes(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let _writes = attach_write_sink(&view, window);

    // 1. Full-screen SSH mode: Shift+PageUp / Shift+PageDown / Shift+Home / Shift+End.
    view.update_in(window, |v, window, cx| {
        start_block(v, "ssh user@prod", cx);
        v.focus_handle.focus(window, cx);
    });
    let mut bulk = String::new();
    for i in 0..200 {
        use std::fmt::Write as _;
        writeln!(bulk, "row-{i:03}\r").unwrap();
    }
    feed(&view, window, &bulk);

    window.simulate_keystrokes("shift-pageup");
    view.read_with(window, |v, _| {
        assert!(!v.fullscreen_scroll_ease.is_idle());
    });
    for _ in 0..4 {
        window.executor().advance_clock(Duration::from_millis(16));
        window.update(|w, cx| {
            w.simulate_next_frame(cx);
        });
        window.run_until_parked();
    }
    view.read_with(window, |v, _| {
        assert!(v.fullscreen_scroll_offset_px > 0.0);
    });

    // Direction reversal cancels prior ease and scrolls back down.
    let before_rev = view.read_with(window, |v, _| v.fullscreen_scroll_offset_px);
    window.simulate_keystrokes("shift-pagedown");
    for _ in 0..4 {
        window.executor().advance_clock(Duration::from_millis(16));
        window.update(|w, cx| {
            w.simulate_next_frame(cx);
        });
        window.run_until_parked();
    }
    view.read_with(window, |v, _| {
        assert!(v.fullscreen_scroll_offset_px < before_rev);
    });

    // Shift+Home eases to top, typing cancels and snaps to live bottom.
    window.simulate_keystrokes("shift-home");
    view.read_with(window, |v, _| {
        assert!(!v.fullscreen_scroll_ease.is_idle());
    });
    window.simulate_keystrokes("x");
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(v.fullscreen_scroll_ease.is_idle());
        assert_eq!(v.fullscreen_scroll_offset_px, 0.0);
    });

    // 2. Normal inline mode: Shift+PageUp eases inline_scroll_ease and cancels on typing.
    end_block(&view, window, "ssh user@prod", 0);
    window.run_until_parked();
    for i in 0..40 {
        let cmd = format!("echo {i}");
        view.update(window, |v, cx| start_block(v, &cmd, cx));
        feed(&view, window, &format!("output-{i}\r\noutput-{i}-b\r\n"));
        end_block(&view, window, &cmd, 0);
    }
    window.run_until_parked();

    view.update_in(window, |v, window, cx| {
        v.scroll_handle.scroll_to_bottom();
        v.focus_handle.focus(window, cx);
    });
    window.run_until_parked();

    window.simulate_keystrokes("shift-pageup");
    view.read_with(window, |v, _| {
        assert!(!v.inline_scroll_ease.is_idle());
    });
    window.simulate_keystrokes("z");
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(v.inline_scroll_ease.is_idle());
    });
}

#[gpui_kit::test]
async fn fullscreen_ssh_scrollback_drag_selection_and_copy_at_fractional_offset(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);

    view.update_in(window, |v, window, cx| {
        v.focus_handle.focus(window, cx);
        start_block(v, "ssh prod.example.com", cx);
    });
    let mut out = String::new();
    for i in 0..80 {
        out.push_str(&format!("ssh-row-{i:02} payload\r\n"));
    }
    feed(&view, window, &out);

    let (line_h, sb_len) = view.read_with(window, |v, cx| {
        assert!(v.model.is_fullscreen_viewport());
        assert!(
            !v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .alternate_screen()
        );
        (
            v.current_terminal_line_height(cx),
            v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .scrollback_len(),
        )
    });
    assert!(sb_len > 10);

    // Scroll up to a fractional sub-pixel offset (3.5 lines above bottom).
    view.update(window, |v, cx| {
        v.fullscreen_scroll_offset_px = line_h * 3.5;
        cx.notify();
    });
    window.run_until_parked();

    // Drag-select across the visible top scrollback row.
    let start_pt = point(px(2.), px(8.));
    let end_pt = point(px(160.), px(8.));
    window.simulate_mouse_down(start_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.simulate_mouse_move(end_pt, Some(MouseButton::Left), gpui_kit::Modifiers::none());
    window.simulate_mouse_up(end_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.run_until_parked();

    let sel = view.read_with(window, |v, _| v.fullscreen_selection);
    assert!(
        sel.is_some(),
        "drag in scrolled SSH viewport should set selection"
    );
    let (start_cell, _) = sel.unwrap();
    assert!(
        (start_cell.0 as usize) < sb_len,
        "selection row {} should be in scrollback (< {})",
        start_cell.0,
        sb_len
    );

    // Copy with Ctrl+Shift+C.
    window.simulate_keystrokes("ctrl-shift-c");
    window.run_until_parked();

    let copied = cx
        .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap_or_default();
    assert!(
        copied.contains("ssh-row-"),
        "copied text from scrolled-back SSH viewport should contain row text, got {copied:?}"
    );
}

#[gpui_kit::test]
async fn double_and_triple_click_select_word_and_line_in_fullscreen_and_block_grids(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);

    // 1. Full-screen SSH grid: double-click selects word, triple-click selects full line.
    view.update_in(window, |v, window, cx| {
        v.focus_handle.focus(window, cx);
        start_block(v, "ssh prod.example.com", cx);
    });
    feed(
        &view,
        window,
        "commit a1b2c3d /var/log/syslog 192.168.1.10\r\n",
    );

    // Double-click inside `a1b2c3d` on row 0.
    let sha_pt = point(px(72.), px(8.));
    window.simulate_event(MouseDownEvent {
        position: sha_pt,
        modifiers: gpui_kit::Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    window.simulate_mouse_up(sha_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.run_until_parked();

    window.simulate_keystrokes("ctrl-shift-c");
    window.run_until_parked();
    let word = window
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap_or_default();
    assert_eq!(word, "a1b2c3d");

    // Triple-click on row 0 selects the full logical line.
    window.simulate_event(MouseDownEvent {
        position: sha_pt,
        modifiers: gpui_kit::Modifiers::none(),
        button: MouseButton::Left,
        click_count: 3,
        first_mouse: false,
    });
    window.simulate_mouse_up(sha_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.run_until_parked();

    window.simulate_keystrokes("ctrl-shift-c");
    window.run_until_parked();
    let line = window
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap_or_default();
    assert_eq!(line, "commit a1b2c3d /var/log/syslog 192.168.1.10");

    // 2. Inline Command block grid: double-click and triple-click also work.
    end_block(&view, window, "ssh prod.example.com", 0);
    view.update(window, |v, cx| start_block(v, "echo test", cx));
    feed(&view, window, "hello_world 10.0.0.1\r\n");
    end_block(&view, window, "echo test", 0);
    window.run_until_parked();

    let block_sel = view.update(window, |v, _| {
        use crate::grid_element::{logical_line_selection_at, word_selection_at};
        let block = v.model.blocks.last_mut().expect("block");
        let mut screen = block
            .screen_cache
            .as_ref()
            .expect("compacted block screen_cache")
            .borrow()
            .clone();
        let word_sel = word_selection_at(&mut screen, 0, 14).expect("block word");
        let word_txt = selected_text(&mut screen, word_sel);
        let line_sel = logical_line_selection_at(&mut screen, 0).expect("block line");
        let line_txt = selected_text(&mut screen, line_sel);
        (word_txt, line_txt)
    });
    assert_eq!(block_sel.0, "10.0.0.1");
    assert_eq!(block_sel.1, "hello_world 10.0.0.1");
}

#[gpui_kit::test]
async fn shift_bypass_mouse_reporting_and_fullscreen_context_menu_actions(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);

    view.update_in(window, |v, window, cx| {
        v.focus_handle.focus(window, cx);
        start_block(v, "ssh prod.example.com", cx);
    });
    let mut out = String::new();
    for i in 0..40 {
        out.push_str(&format!("mouse-row-{i:02} content\r\n"));
    }
    // Enable SGR mouse reporting (1003 + 1006).
    out.push_str("\x1b[?1003h\x1b[?1006h");
    feed(&view, window, &out);

    // Shift+Click & Shift+Drag bypasses remote mouse reporting and selects locally.
    let p1 = point(px(12.), px(8.));
    let p2 = point(px(120.), px(8.));
    window.simulate_mouse_down(p1, MouseButton::Left, gpui_kit::Modifiers::shift());
    window.simulate_mouse_move(p2, Some(MouseButton::Left), gpui_kit::Modifiers::shift());
    window.simulate_mouse_up(p2, MouseButton::Left, gpui_kit::Modifiers::shift());
    window.run_until_parked();

    assert!(
        oxide_core::LockExt::lock_recover(&*writes).is_empty(),
        "Shift+Click/Drag must not forward mouse events to PTY"
    );
    assert!(
        view.read_with(window, |v, _| v.fullscreen_selection.is_some()),
        "Shift+Drag should set local fullscreen_selection"
    );

    // Shift+Right-Click does not forward to PTY (opens Oxide's context menu instead).
    window.simulate_mouse_down(p1, MouseButton::Right, gpui_kit::Modifiers::shift());
    window.simulate_mouse_up(p1, MouseButton::Right, gpui_kit::Modifiers::shift());
    window.run_until_parked();
    assert!(
        oxide_core::LockExt::lock_recover(&*writes).is_empty(),
        "Shift+Right-Click must not forward mouse events to PTY"
    );

    // Context menu actions: Jump to bottom & Clear scrollback.
    view.update(window, |v, cx| {
        v.fullscreen_scroll_offset_px = 40.0;
        v.snap_fullscreen_to_bottom(cx);
        assert_eq!(v.fullscreen_scroll_offset_px, 0.0);

        v.fullscreen_scroll_offset_px = 40.0;
        v.clear_fullscreen_scrollback(cx);
        assert_eq!(v.fullscreen_scroll_offset_px, 0.0);
        assert_eq!(
            v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .scrollback_len(),
            0
        );
        assert!(v.fullscreen_selection.is_none());
    });
}

#[gpui_kit::test]
async fn a_command_block_stays_marked_while_its_context_menu_is_open(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;

    let (view, window, _) = view_reporting_running(cx);
    for command in ["first", "second"] {
        start_and_wait(&view, window, command);
        end_block(&view, window, command, 0);
    }
    // The tops of the 2px rails painted with the hover colour.
    let marked_rails = |window: &mut gpui_kit::VisualTestContext| {
        window.update(|window, cx| {
            window.render_frame(cx);
            let fill: gpui_kit::Background = OxideTheme::read(cx).palette.element_border.into();
            let width = 2.0 * window.scale_factor();
            window
                .painted_quads()
                .iter()
                .filter(|quad| quad.background == fill && quad.bounds.size.width.0 == width)
                .map(|quad| quad.bounds.origin.y.0)
                .collect::<Vec<_>>()
        })
    };
    let (block, scale) = window.update(|window, cx| {
        window.render_frame(cx);
        (
            window.find(("terminal-block", 0usize)).bounds(),
            window.scale_factor(),
        )
    });

    window.simulate_mouse_down(block.center(), MouseButton::Right, Default::default());
    window.simulate_mouse_up(block.center(), MouseButton::Right, Default::default());
    window.run_until_parked();
    let item = window.update(|window, cx| {
        window.render_frame(cx);
        window
            .find(("ctx-blk-copy-output", 0usize))
            .bounds()
            .center()
    });
    window.simulate_mouse_move(item, None, Default::default());
    let rails = marked_rails(window);
    assert_eq!(rails.len(), 1, "only the menu's block is marked: {rails:?}");
    let (top, bottom) = (
        f32::from(block.top()) * scale,
        f32::from(block.bottom()) * scale,
    );
    assert!((top..bottom).contains(&rails[0]));

    window.simulate_keystrokes("escape");
    window.run_until_parked();
    window.simulate_mouse_move(point(px(0.), px(0.)), None, Default::default());
    assert!(
        marked_rails(window).is_empty(),
        "closing the menu clears the mark"
    );
}

#[gpui_kit::test]
async fn paste_shortcuts_middle_click_bracketed_normalization_and_chunking(
    cx: &mut gpui_kit::TestAppContext,
) {
    // Unit check: line ending normalization & ESC/C1 stripping.
    assert_eq!(encode_pty_paste("a\r\nb\nc", false), b"a\rb\rc");
    assert_eq!(
        encode_pty_paste("a\x1b[201~\u{0085}\u{009b}b\r\nc", true),
        b"\x1b[200~a[201~b\rc\x1b[201~"
    );

    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);

    view.update_in(window, |v, window, cx| {
        v.focus_handle.focus(window, cx);
        start_block(v, "ssh prod.example.com", cx);
    });
    // Enable bracketed paste on primary-screen SSH parser.
    feed(&view, window, "\x1b[?2004hready\r\n");

    // 1. Shift+Insert pastes with bracketed markers & normalized line endings.
    window.update(|_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("line1\r\nline2".into()));
    });
    window.simulate_keystrokes("shift-insert");
    window.run_until_parked();
    {
        let guard = oxide_core::LockExt::lock_recover(&*writes);
        assert_eq!(
            guard.concat(),
            b"\x1b[200~line1\rline2\x1b[201~",
            "Shift+Insert should paste with bracketed markers"
        );
    }

    // 2. Middle-click pastes when mouse reporting is off.
    oxide_core::LockExt::lock_recover(&*writes).clear();
    window.update(|_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("mid".into()));
    });
    let pt = point(px(40.), px(40.));
    window.simulate_mouse_down(pt, MouseButton::Middle, gpui_kit::Modifiers::none());
    window.simulate_mouse_up(pt, MouseButton::Middle, gpui_kit::Modifiers::none());
    window.run_until_parked();
    {
        let guard = oxide_core::LockExt::lock_recover(&*writes);
        assert_eq!(guard.concat(), b"\x1b[200~mid\x1b[201~");
    }

    // 3. Large paste (> 4 KiB) is chunked into bounded <= 4096-byte chunks in FIFO order.
    oxide_core::LockExt::lock_recover(&*writes).clear();
    let large = "X".repeat(10_000);
    window.update(|_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(large.clone()));
    });
    window.simulate_keystrokes("ctrl-shift-v");
    window.run_until_parked();
    {
        let guard = oxide_core::LockExt::lock_recover(&*writes);
        assert!(
            guard.len() >= 3,
            "10 KiB paste should be split into >= 3 chunks, got {}",
            guard.len()
        );
        assert!(
            guard.iter().all(|c| c.len() <= PTY_PASTE_CHUNK_BYTES),
            "every chunk must be <= {PTY_PASTE_CHUNK_BYTES} bytes"
        );
        let expected = encode_pty_paste(&large, true);
        assert_eq!(guard.concat(), expected);
    }
}

#[gpui_kit::test]
async fn osc52_write_only_updates_clipboard_and_rejects_reads_and_oversized(
    cx: &mut gpui_kit::TestAppContext,
) {
    use base64::Engine as _;

    // Unit checks on decode_osc52_clipboard:
    assert_eq!(
        decode_osc52_clipboard(b"SGVsbG8=").as_deref(),
        Some("Hello")
    );
    assert_eq!(decode_osc52_clipboard(b"SGVsbG8").as_deref(), Some("Hello"));
    assert_eq!(decode_osc52_clipboard(b"!!!invalid!!!"), None);
    // Invalid UTF-8 (`0xff, 0xfe`) -> `/+4=`
    assert_eq!(decode_osc52_clipboard(b"/+4="), None);
    // Oversized (> 1 MiB decoded) is rejected.
    let over = vec![b'A'; OSC52_MAX_DECODED_BYTES + 1];
    let over_b64 = base64::engine::general_purpose::STANDARD.encode(&over);
    assert_eq!(decode_osc52_clipboard(over_b64.as_bytes()), None);

    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);

    view.update(window, |v, cx| start_block(v, "ssh prod.example.com", cx));

    // 1. BEL-terminated OSC 52 write updates local OS clipboard.
    feed(&view, window, "\x1b]52;c;dG11eC1jb3B5\x07");
    let clip_bel = window
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap_or_default();
    assert_eq!(clip_bel, "tmux-copy");

    // 2. ST-terminated OSC 52 write updates local OS clipboard.
    feed(&view, window, "\x1b]52;p;bmVvdmltLXN0\x1b\\");
    let clip_st = window
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap_or_default();
    assert_eq!(clip_st, "neovim-st");

    // 3. OSC 52 read queries (`?`) are unconditionally rejected with 0 bytes written to PTY.
    feed(&view, window, "\x1b]52;c;?\x07\x1b]52;;?\x1b\\");
    assert!(
        oxide_core::LockExt::lock_recover(&*writes).is_empty(),
        "OSC 52 read queries must write zero bytes back to PTY"
    );
    // Clipboard remains unchanged after read queries or oversized payloads.
    let over_seq = format!("\x1b]52;c;{over_b64}\x07");
    feed(&view, window, &over_seq);
    let clip_after = cx
        .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap_or_default();
    assert_eq!(clip_after, "neovim-st");
}

#[gpui_kit::test]
async fn ssh_session_supports_kitty_keyboard_disambiguate_and_resets_on_exit(
    cx: &mut gpui_kit::TestAppContext,
) {
    if cfg!(windows) {
        return;
    }
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);

    view.update_in(window, |v, window, cx| {
        start_block(v, "ssh prod.example.com", cx);
        v.focus_handle.focus(window, cx);
    });

    // Program queries Kitty keyboard support and DA1.
    feed(&view, window, "\x1b[?u\x1b[c");
    assert_eq!(
        oxide_core::LockExt::lock_recover(&*writes).concat(),
        b"\x1b[?0u\x1b[?62;22c"
    );
    oxide_core::LockExt::lock_recover(&*writes).clear();

    // Program enables Kitty disambiguate mode (e.g. Antigravity CLI `>5u` + `?u`).
    feed(
        &view,
        window,
        "\x1b[?2026$p\x1b[?2027$p\x1b]7501;?\x07\x1b[?25l\x1b[?5W\x1b[?2004h\x1b[>4;2m\x1b[>5u\x1b[?u",
    );
    assert!(
        oxide_core::LockExt::lock_recover(&*writes)
            .concat()
            .ends_with(b"\x1b[?1u")
    );
    oxide_core::LockExt::lock_recover(&*writes).clear();
    window.simulate_keystrokes("escape shift-enter shift-tab ctrl-c");
    window.run_until_parked();
    assert_eq!(
        oxide_core::LockExt::lock_recover(&*writes).concat(),
        b"\x1b[27u\x1b[13;2u\x1b[9;2u\x1b[99;5u"
    );
    oxide_core::LockExt::lock_recover(&*writes).clear();

    // Program pops Kitty mode -> Escape returns to legacy 0x1b.
    feed(&view, window, "\x1b[<u");
    window.simulate_keystrokes("escape");
    window.run_until_parked();
    assert_eq!(
        oxide_core::LockExt::lock_recover(&*writes).concat(),
        vec![0x1b]
    );
    oxide_core::LockExt::lock_recover(&*writes).clear();

    // Alt-screen exit without popping clears the alt stack and restores legacy Escape.
    feed(&view, window, "\x1b[?1049h\x1b[>1u");
    window.simulate_keystrokes("escape");
    window.run_until_parked();
    assert_eq!(
        oxide_core::LockExt::lock_recover(&*writes).concat(),
        b"\x1b[27u"
    );
    oxide_core::LockExt::lock_recover(&*writes).clear();

    feed(&view, window, "\x1b[?1049l");
    window.simulate_keystrokes("escape");
    window.run_until_parked();
    assert_eq!(
        oxide_core::LockExt::lock_recover(&*writes).concat(),
        vec![0x1b]
    );
    oxide_core::LockExt::lock_recover(&*writes).clear();

    // `leave_fullscreen` clears any active main-screen Kitty stack as well.
    feed(&view, window, "\x1b[>1u");
    view.update(window, |v, cx| {
        assert_eq!(v.model.active_kitty_keyboard_flags(), KITTY_DISAMBIGUATE);
        v.model.leave_fullscreen();
        v.apply_effects(cx);
        assert_eq!(v.model.active_kitty_keyboard_flags(), 0);
    });
}

#[gpui_kit::test]
async fn windows_conpty_ignores_kitty_keyboard_protocol_and_sends_legacy_ctrl_c(
    cx: &mut gpui_kit::TestAppContext,
) {
    if !cfg!(windows) {
        return;
    }
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);

    view.update_in(window, |v, window, cx| {
        start_block(v, "agy", cx);
        v.focus_handle.focus(window, cx);
    });

    // Program queries Kitty keyboard support and tries to enable disambiguate mode.
    // Windows ConPTY does not forward Kitty `CSI u` sequences, so Oxide must not advertise it
    // or switch Ctrl+C / Escape away from legacy bytes.
    feed(&view, window, "\x1b[?u\x1b[>1u\x1b[c");
    assert_eq!(
        oxide_core::LockExt::lock_recover(&*writes).concat(),
        b"\x1b[?62;22c"
    );
    oxide_core::LockExt::lock_recover(&*writes).clear();

    window.simulate_keystrokes("escape shift-enter shift-tab ctrl-c");
    window.run_until_parked();
    assert_eq!(
        oxide_core::LockExt::lock_recover(&*writes).concat(),
        b"\x1b\x1b\r\x1b[Z\x03"
    );
}

#[test]
fn is_bare_ctrl_v_matches_only_unmodified_ctrl_v() {
    let key =
        |key: &str, control: bool, shift: bool, alt: bool, platform: bool| gpui_kit::Keystroke {
            modifiers: gpui_kit::Modifiers {
                control,
                shift,
                alt,
                platform,
                function: false,
            },
            key: key.into(),
            key_char: None,
        };
    assert!(is_bare_ctrl_v(&key("v", true, false, false, false)));
    assert!(is_bare_ctrl_v(&key("V", true, false, false, false)));
    assert!(!is_bare_ctrl_v(&key("v", true, true, false, false)));
    assert!(!is_bare_ctrl_v(&key("v", true, false, true, false)));
    assert!(!is_bare_ctrl_v(&key("v", false, false, false, true)));
    assert!(!is_bare_ctrl_v(&key("v", false, false, false, false)));
}

#[test]
fn classify_paste_keystroke_parameterizes_all_three_oses() {
    let key =
        |key: &str, control: bool, shift: bool, alt: bool, platform: bool| gpui_kit::Keystroke {
            modifiers: gpui_kit::Modifiers {
                control,
                shift,
                alt,
                platform,
                function: false,
            },
            key: key.into(),
            key_char: None,
        };

    let cmd_v = key("v", false, false, false, true);
    let ctrl_v = key("v", true, false, false, false);
    let ctrl_shift_v = key("V", true, true, false, false);
    let shift_insert = key("insert", false, true, false, false);
    let alt_ctrl_v = key("v", true, false, true, false);

    assert_eq!(
        classify_paste_keystroke(TerminalOs::MacOs, &cmd_v),
        Some(PasteShortcut::PlatformV)
    );
    assert_eq!(classify_paste_keystroke(TerminalOs::MacOs, &ctrl_v), None);
    assert_eq!(
        classify_paste_keystroke(TerminalOs::MacOs, &ctrl_shift_v),
        Some(PasteShortcut::Explicit)
    );

    for os in [TerminalOs::Linux, TerminalOs::Windows] {
        assert_eq!(classify_paste_keystroke(os, &cmd_v), None);
        assert_eq!(
            classify_paste_keystroke(os, &ctrl_v),
            Some(PasteShortcut::BareCtrlV)
        );
        assert_eq!(
            classify_paste_keystroke(os, &ctrl_shift_v),
            Some(PasteShortcut::Explicit)
        );
        assert_eq!(
            classify_paste_keystroke(os, &shift_insert),
            Some(PasteShortcut::Explicit)
        );
        assert_eq!(classify_paste_keystroke(os, &alt_ctrl_v), None);
    }
}

#[gpui_kit::test]
async fn paste_dispatch_unifies_text_images_and_paths_across_all_three_oses(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);

    view.update_in(window, |v, window, cx| {
        v.focus_handle.focus(window, cx);
        start_block(v, "bash", cx);
    });
    feed(&view, window, "\x1b[?2004hready\r\n");

    let key =
        |key: &str, control: bool, shift: bool, alt: bool, platform: bool| gpui_kit::Keystroke {
            modifiers: gpui_kit::Modifiers {
                control,
                shift,
                alt,
                platform,
                function: false,
            },
            key: key.into(),
            key_char: None,
        };
    let cmd_v = key("v", false, false, false, true);
    let bare_ctrl_v = key("v", true, false, false, false);
    let ctrl_shift_v = key("v", true, true, false, false);

    // 1. Plain & multi-line text pastes to active PTY via Cmd+V (macOS) and Ctrl+V / Ctrl+Shift+V (Linux & Windows).
    for (os, ks) in [
        (TerminalOs::MacOs, &cmd_v),
        (TerminalOs::Linux, &bare_ctrl_v),
        (TerminalOs::Linux, &ctrl_shift_v),
        (TerminalOs::Windows, &bare_ctrl_v),
        (TerminalOs::Windows, &ctrl_shift_v),
    ] {
        window.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("line1\r\nline2".into()));
        });
        let handled = view.update_in(window, |v, window, cx| {
            v.handle_paste_keystroke_for_os(os, ks, true, window, cx)
        });
        assert!(handled, "expected text paste to be handled on {os:?}");
        window.run_until_parked();
        assert_eq!(
            oxide_core::LockExt::lock_recover(&*writes).concat(),
            b"\x1b[200~line1\rline2\x1b[201~"
        );
        oxide_core::LockExt::lock_recover(&*writes).clear();
    }

    // 2. Bare Ctrl+V on macOS is NOT a paste shortcut (0x16 passes to PTY).
    window.update(|_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("mac-text".into()));
    });
    let handled_mac_ctrl_v = view.update_in(window, |v, window, cx| {
        v.handle_paste_keystroke_for_os(TerminalOs::MacOs, &bare_ctrl_v, true, window, cx)
    });
    assert!(!handled_mac_ctrl_v);
    assert!(oxide_core::LockExt::lock_recover(&*writes).is_empty());

    // 3. Empty clipboard on bare Ctrl+V (Linux & Windows) returns false so 0x16 reaches PTY.
    window.update(|_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
    });
    for os in [TerminalOs::Linux, TerminalOs::Windows] {
        let handled_empty = view.update_in(window, |v, window, cx| {
            v.handle_paste_keystroke_for_os(os, &bare_ctrl_v, true, window, cx)
        });
        assert!(!handled_empty, "empty Ctrl+V on {os:?} must pass 0x16");
    }

    // Verify end-to-end on_key_down with empty clipboard sends 0x16 on non-macOS hosts.
    if !cfg!(target_os = "macos") {
        view.update_in(window, |v, window, cx| {
            v.on_key_down(
                &gpui_kit::KeyDownEvent {
                    keystroke: bare_ctrl_v.clone(),
                    is_held: false,
                    prefer_character_input: false,
                },
                window,
                cx,
            );
        });
        window.run_until_parked();
        assert_eq!(
            oxide_core::LockExt::lock_recover(&*writes).concat(),
            vec![0x16]
        );
        oxide_core::LockExt::lock_recover(&*writes).clear();
    }

    // 4. Clipboard image (with companion text) materializes into oxide-drops and pastes quoted path in local Terminal.
    let png = Image::from_bytes(ImageFormat::Png, vec![0x89, b'P', b'N', b'G']);
    let mut image_entries: Vec<_> = ClipboardItem::new_string("shot.png".into())
        .into_entries()
        .collect();
    image_entries.push(ClipboardEntry::Image(png));
    for (os, ks) in [
        (TerminalOs::MacOs, &cmd_v),
        (TerminalOs::Linux, &bare_ctrl_v),
        (TerminalOs::Windows, &bare_ctrl_v),
    ] {
        window.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem {
                entries: image_entries.clone(),
            });
        });
        let handled = view.update_in(window, |v, window, cx| {
            v.handle_paste_keystroke_for_os(os, ks, true, window, cx)
        });
        assert!(handled, "expected image paste to be handled on {os:?}");
        window.run_until_parked();
        let written = String::from_utf8(oxide_core::LockExt::lock_recover(&*writes).concat())
            .expect("utf8 pasted path");
        let expected_ext = if os.is_windows() { ".png'" } else { ".png" };
        assert!(
            written.contains("oxide-drops") && written.contains(expected_ext),
            "expected materialized png path on {os:?}, got {written:?}"
        );
        assert!(
            !written.contains("shot.png"),
            "companion text must not override image on {os:?}"
        );
        oxide_core::LockExt::lock_recover(&*writes).clear();
    }

    // 5. External file paths take priority over image/text and use OS-appropriate quoting.
    let path = PathBuf::from("/tmp/it's a file.txt");
    let mut path_entries: Vec<_> = ClipboardItem::new_string("ignored.txt".into())
        .into_entries()
        .collect();
    path_entries.push(ClipboardEntry::ExternalPaths(ExternalPaths(
        vec![path].into(),
    )));
    for (os, ks, expected_quote) in [
        (TerminalOs::MacOs, &cmd_v, "'/tmp/it'\\''s a file.txt' "),
        (
            TerminalOs::Linux,
            &ctrl_shift_v,
            "'/tmp/it'\\''s a file.txt' ",
        ),
        (
            TerminalOs::Windows,
            &bare_ctrl_v,
            "'/tmp/it''s a file.txt' ",
        ),
    ] {
        window.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem {
                entries: path_entries.clone(),
            });
        });
        let handled = view.update_in(window, |v, window, cx| {
            v.handle_paste_keystroke_for_os(os, ks, true, window, cx)
        });
        assert!(handled);
        window.run_until_parked();
        let written = String::from_utf8(oxide_core::LockExt::lock_recover(&*writes).concat())
            .expect("utf8 pasted path");
        assert_eq!(written, format!("\x1b[200~{expected_quote}\x1b[201~"));
        oxide_core::LockExt::lock_recover(&*writes).clear();
    }

    // 6. Idle composer: unfocused inserts text; focused returns false so InputPaste handles it once.
    view.update_in(window, |v, _window, cx| {
        v.model.active_token = None;
        v.set_running(false, String::new(), cx);
        v.refocus_composer = false;
    });
    for (os, ks) in [
        (TerminalOs::MacOs, &cmd_v),
        (TerminalOs::Linux, &bare_ctrl_v),
        (TerminalOs::Windows, &bare_ctrl_v),
    ] {
        view.update_in(window, |v, window, cx| {
            v.composer.update(cx, |input, cx| {
                input.set_value(String::new(), window, cx);
            });
            v.refocus_composer = false;
            v.focus_handle.focus(window, cx);
        });
        window.run_until_parked();
        window.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("echo hi".into()));
        });
        let handled_unfocused = view.update_in(window, |v, window, cx| {
            v.handle_paste_keystroke_for_os(os, ks, false, window, cx)
        });
        assert!(handled_unfocused, "unfocused idle composer on {os:?}");
        view.update(window, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo hi");
        });

        window.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(" more".into()));
        });
        let handled_focused = view.update_in(window, |v, window, cx| {
            v.composer.read(cx).focus_handle(cx).focus(window, cx);
            v.handle_paste_keystroke_for_os(os, ks, false, window, cx)
        });
        assert!(
            !handled_focused,
            "focused idle composer on {os:?} must defer to Textarea InputPaste"
        );
        view.update(window, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo hi");
        });
    }
}

#[gpui_kit::test]
async fn paste_image_or_drop_paths_in_ssh_terminal_triggers_upload(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);

    view.update_in(window, |v, window, cx| {
        v.focus_handle.focus(window, cx);
        start_block(v, "ssh prod.example.com", cx);
        assert!(v.model.ssh_session.is_some());
    });

    let png = Image::from_bytes(ImageFormat::Png, vec![0x89, b'P', b'N', b'G']);
    window.update(|_, cx| {
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::Image(png)],
        });
    });
    let bare_ctrl_v = gpui_kit::Keystroke {
        modifiers: gpui_kit::Modifiers {
            control: true,
            shift: false,
            alt: false,
            platform: false,
            function: false,
        },
        key: "v".into(),
        key_char: None,
    };
    let handled = view.update_in(window, |v, window, cx| {
        v.handle_paste_keystroke_for_os(TerminalOs::Linux, &bare_ctrl_v, true, window, cx)
    });
    assert!(handled);
    view.update(window, |v, _| {
        assert!(
            v.model.ssh_upload.is_some(),
            "pasting image in SSH Terminal must start ssh_upload"
        );
        v.model.ssh_upload = None;
    });

    let drop_path = PathBuf::from("/tmp/upload-target.txt");
    view.update_in(window, |v, window, cx| {
        v.on_drop_paths(&ExternalPaths(vec![drop_path].into()), window, cx);
    });
    view.update(window, |v, _| {
        assert!(
            v.model.ssh_upload.is_some(),
            "dropping ExternalPaths in SSH Terminal must start ssh_upload"
        );
    });
}

#[gpui_kit::test]
async fn fullscreen_ssh_drag_selection_autoscrolls_at_top_and_bottom_edges(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);

    view.update_in(window, |v, window, cx| {
        v.focus_handle.focus(window, cx);
        start_block(v, "ssh prod.example.com", cx);
    });
    let mut out = String::new();
    for i in 0..80 {
        out.push_str(&format!("ssh-auto-{i:02} line\r\n"));
    }
    feed(&view, window, &out);
    window.run_until_parked();

    let (geom, sb_len) = view.read_with(window, |v, _| {
        assert!(v.model.is_fullscreen_viewport());
        assert_eq!(v.fullscreen_scroll_offset_px, 0.0);
        (
            v.drag_geometry.get(),
            v.model
                .fullscreen_parser
                .lock_recover()
                .screen()
                .scrollback_len(),
        )
    });
    assert!(sb_len > 10);
    let _ = geom;

    // Drag from middle of the viewport to the top edge; should autoscroll up into scrollback.
    let bounds = window.update(|window, _| window.bounds());
    let mid_pt = point(px(40.), bounds.size.height * 0.5);
    let top_edge_pt = point(px(40.), px(4.));
    window.simulate_mouse_down(mid_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.simulate_mouse_move(
        top_edge_pt,
        Some(MouseButton::Left),
        gpui_kit::Modifiers::none(),
    );
    for _ in 0..4 {
        window.executor().advance_clock(Duration::from_millis(16));
        window.update(|w, cx| {
            w.simulate_next_frame(cx);
        });
        window.run_until_parked();
    }
    window.simulate_mouse_up(top_edge_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.run_until_parked();

    let (offset_after_up, sel_after_up) = view.read_with(window, |v, _| {
        (v.fullscreen_scroll_offset_px, v.fullscreen_selection)
    });
    assert!(
        offset_after_up > 0.0,
        "dragging to top edge should autoscroll up (offset={offset_after_up})"
    );
    let (anchor_row, end_row) = sel_after_up
        .map(|(a, b)| (a.0, b.0))
        .expect("autoscroll drag should set fullscreen_selection");
    assert!(
        end_row < anchor_row,
        "selection end row ({end_row}) should extend above anchor ({anchor_row})"
    );

    // Now drag from middle to the bottom edge; should autoscroll back down toward 0.0.
    let bottom_edge_pt = point(px(40.), bounds.size.height - px(4.));
    window.simulate_mouse_down(mid_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.simulate_mouse_move(
        bottom_edge_pt,
        Some(MouseButton::Left),
        gpui_kit::Modifiers::none(),
    );
    for _ in 0..3 {
        window.executor().advance_clock(Duration::from_millis(16));
        window.update(|w, cx| {
            w.simulate_next_frame(cx);
        });
        window.run_until_parked();
    }
    window.simulate_mouse_up(
        bottom_edge_pt,
        MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    window.run_until_parked();

    let (offset_after_down, sel_after_down) = view.read_with(window, |v, _| {
        (v.fullscreen_scroll_offset_px, v.fullscreen_selection)
    });
    assert!(
        offset_after_down < offset_after_up,
        "dragging to bottom edge should autoscroll down ({offset_after_down} < {offset_after_up})"
    );
    let (anchor_row_2, end_row_2) = sel_after_down
        .map(|(a, b)| (a.0, b.0))
        .expect("autoscroll drag down should set fullscreen_selection");
    assert!(
        end_row_2 > anchor_row_2,
        "selection end row ({end_row_2}) should extend below anchor ({anchor_row_2})"
    );
}

#[gpui_kit::test]
async fn inline_block_drag_selection_autoscrolls_scroll_handle_at_edges(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);

    view.update_in(window, |v, window, cx| {
        v.focus_handle.focus(window, cx);
        start_block(v, "seq 1 80", cx);
    });
    let mut out = String::new();
    for i in 0..80 {
        out.push_str(&format!("inline-auto-{i:02}\r\n"));
    }
    feed(&view, window, &out);
    window.run_until_parked();

    let initial_y = view.read_with(window, |v, _| {
        assert!(!v.model.is_fullscreen_viewport());
        f32::from(v.scroll_handle.offset().y)
    });
    assert!(
        initial_y < -10.0,
        "inline block should be scrolled down initially (y={initial_y})"
    );

    let scroll_bounds = view.read_with(window, |v, _| v.scroll_handle.bounds());
    let mid_pt = point(
        scroll_bounds.origin.x + px(40.),
        scroll_bounds.origin.y + scroll_bounds.size.height * 0.5,
    );
    let top_edge_pt = point(
        scroll_bounds.origin.x + px(40.),
        scroll_bounds.origin.y + px(4.),
    );

    window.simulate_mouse_down(mid_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.simulate_mouse_move(
        top_edge_pt,
        Some(MouseButton::Left),
        gpui_kit::Modifiers::none(),
    );
    for _ in 0..4 {
        window.executor().advance_clock(Duration::from_millis(16));
        window.update(|w, cx| {
            w.simulate_next_frame(cx);
        });
        window.run_until_parked();
    }
    window.simulate_mouse_up(top_edge_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    window.run_until_parked();

    let (after_up_y, block_sel) = view.read_with(window, |v, _| {
        (
            f32::from(v.scroll_handle.offset().y),
            v.model.blocks.last().and_then(|b| b.selection),
        )
    });
    assert!(
        after_up_y > initial_y,
        "dragging to top edge in inline block should scroll up ({after_up_y} > {initial_y})"
    );
    let (anchor_row, end_row) = block_sel
        .map(|(a, b)| (a.0, b.0))
        .expect("inline autoscroll drag should set block.selection");
    assert!(
        end_row < anchor_row,
        "inline selection end row ({end_row}) should extend above anchor ({anchor_row})"
    );
}

#[gpui_kit::test]
async fn inline_scrollback_keys_work_when_composer_focused_and_typing_snaps_back(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);

    view.update_in(window, |v, _, cx| {
        start_block(v, "seq 1 80", cx);
    });
    let mut out = String::new();
    for i in 0..80 {
        out.push_str(&format!("inline-scroll-{i:02}\r\n"));
    }
    feed(&view, window, &out);
    view.update_in(window, |v, window, cx| {
        v.set_running(false, String::new(), cx);
        v.focus_for_input(window, cx);
    });
    window.run_until_parked();

    let (bottom_y, max_y) = view.update_in(window, |v, win, cx| {
        assert!(v.has_input_focus(win, cx));
        (
            f32::from(v.scroll_handle.offset().y),
            f32::from(v.scroll_handle.max_offset().y),
        )
    });
    assert!(bottom_y < -10.0 && max_y > 10.0);

    let advance_scroll = |window: &mut gpui_kit::VisualTestContext| {
        for _ in 0..30 {
            window.executor().advance_clock(Duration::from_millis(16));
            window.update(|w, cx| w.simulate_next_frame(cx));
            window.run_until_parked();
        }
    };

    window.simulate_keystrokes("shift-pageup");
    advance_scroll(window);
    let after_pageup = view.read_with(window, |v, _| f32::from(v.scroll_handle.offset().y));
    assert!(
        after_pageup > bottom_y,
        "Shift+PageUp must scroll up ({after_pageup} > {bottom_y})"
    );

    window.simulate_keystrokes("shift-pagedown");
    advance_scroll(window);
    let after_pagedown = view.read_with(window, |v, _| f32::from(v.scroll_handle.offset().y));
    assert!(
        after_pagedown < after_pageup,
        "Shift+PageDown must scroll down ({after_pagedown} < {after_pageup})"
    );

    window.simulate_keystrokes("shift-home");
    advance_scroll(window);
    let after_home = view.read_with(window, |v, _| f32::from(v.scroll_handle.offset().y));
    assert!(
        after_home.abs() < 1.0,
        "Shift+Home must jump to top of scrollback (got {after_home})"
    );

    window.simulate_keystrokes("shift-end");
    advance_scroll(window);
    let after_end = view.read_with(window, |v, _| f32::from(v.scroll_handle.offset().y));
    assert!(
        (after_end + max_y).abs() < 1.0,
        "Shift+End must jump to bottom (got {after_end}, max {max_y})"
    );

    // Scroll up again, then type in composer -> snaps back to bottom.
    window.simulate_keystrokes("shift-home");
    advance_scroll(window);
    window.simulate_input("echo hi");
    window.run_until_parked();
    let after_type = view.read_with(window, |v, _| f32::from(v.scroll_handle.offset().y));
    assert!(
        (after_type + max_y).abs() < 1.0,
        "typing at prompt must snap scrollback back to bottom (got {after_type}, max {max_y})"
    );
}

#[gpui_kit::test]
async fn pty_terminal_priority_delivers_tab_escape_arrows_and_ctrl_letters(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);

    view.update_in(window, |v, window, cx| {
        start_block(v, "cat", cx);
        v.focus_for_input(window, cx);
    });
    window.run_until_parked();

    window
        .simulate_keystrokes("tab shift-tab escape up down left right ctrl-a ctrl-b ctrl-c ctrl-d");
    window.run_until_parked();

    let captured: Vec<u8> = writes.lock_recover().concat();
    let expected: Vec<u8> = [
        b"\t".as_slice(),
        b"\x1b[Z".as_slice(),
        b"\x1b".as_slice(),
        b"\x1b[A".as_slice(),
        b"\x1b[B".as_slice(),
        b"\x1b[D".as_slice(),
        b"\x1b[C".as_slice(),
        &[0x01],
        &[0x02],
        &[0x03],
        &[0x04],
    ]
    .concat();
    assert_eq!(captured, expected);
}

#[gpui_kit::test]
async fn terminal_priority_delivers_navigation_and_control_bytes_with_global_shortcuts_active(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    window.update(|_, cx| {
        oxide_ui::shortcuts::apply_keybindings_and_menus(cx);
    });
    let writes = attach_write_sink(&view, window);

    view.update_in(window, |v, window, cx| {
        start_block(v, "vim", cx);
        v.focus_handle.focus(window, cx);
    });
    window.run_until_parked();
    oxide_core::LockExt::lock_recover(&*writes).clear();

    // Tab, Shift+Tab, Escape, arrows, and bare Ctrl+<letter> reach the PTY directly.
    window.simulate_keystrokes("tab shift-tab escape up down left right ctrl-a ctrl-c ctrl-e");
    window.run_until_parked();
    assert_eq!(
        oxide_core::LockExt::lock_recover(&*writes).concat(),
        b"\t\x1b[Z\x1b\x1b[A\x1b[B\x1b[D\x1b[C\x01\x03\x05"
    );
    oxide_core::LockExt::lock_recover(&*writes).clear();

    // F6 / Shift+F6 / Mod+Shift+J / Mod+Shift+P do not leak bytes into the PTY.
    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };
    window.simulate_keystrokes(&format!("f6 shift-f6 {mod_shift}-j {mod_shift}-p"));
    window.run_until_parked();
    assert!(
        oxide_core::LockExt::lock_recover(&*writes).is_empty(),
        "landmark navigation shortcuts must not write bytes to the PTY"
    );
    oxide_core::LockExt::lock_recover(&*writes).clear();

    window.update(|_, cx| {
        let overrides = std::collections::BTreeMap::from([(
            oxide_ui::shortcuts::ShortcutActionId::FocusNextRegion,
            "F7".to_string(),
        )]);
        oxide_ui::shortcuts::ShortcutsGlobal::save_and_apply(
            overrides,
            &UiStorage::in_memory(),
            cx,
        );
    });
    window.simulate_keystrokes("f7");
    window.run_until_parked();
    assert!(
        oxide_core::LockExt::lock_recover(&*writes).is_empty(),
        "a rebound Terminal shortcut must use the updated parsed cache immediately"
    );
}

#[gpui_kit::test]
async fn running_inline_block_renders_without_cloning_scrollback(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);

    view.update(window, |v, cx| {
        start_block(v, "seq 1 5000", cx);
        let mut batch = String::new();
        for i in 1..=2500 {
            batch.push_str(&format!("line-{i:04}\r\n"));
        }
        v.process_pty_bytes(batch.as_bytes(), cx);
        assert!(v.model.active_token.is_some());
    });
    window.run_until_parked();

    view.read_with(window, |v, _| {
        let block = &v.model.blocks[0];
        assert!(
            block.screen_cache.is_none(),
            "running inline blocks must read directly from the live parser without cloning scrollback"
        );
        assert!(!block.metrics_dirty, "render should clear metrics_dirty");
        assert!(block.has_visible_output);
        assert!(
            block.content_rows > 2000,
            "expected scrollback rows to be counted, got {}",
            block.content_rows
        );
    });

    view.update(window, |v, cx| {
        let token = v.model.active_token.clone().expect("active token");
        let end_marker = format!("\x1b]633;Oxide;{token};end;0;/tmp\x07");
        v.process_pty_bytes(end_marker.as_bytes(), cx);
    });
    window.run_until_parked();

    view.read_with(window, |v, _| {
        let block = &v.model.blocks[0];
        assert!(block.ended);
        assert!(
            block.screen_cache.is_some(),
            "finished block should populate compacted screen_cache"
        );
    });
}

#[gpui_kit::test]
async fn inline_scroll_up_pauses_auto_follow_and_scrolling_to_bottom_resumes(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);

    view.update(window, |v, cx| {
        start_block(v, "yes", cx);
        let mut batch = String::new();
        for i in 1..=200 {
            batch.push_str(&format!("line-{i:04}\r\n"));
        }
        v.process_pty_bytes(batch.as_bytes(), cx);
    });
    window.run_until_parked();

    let scroll_bounds = view.read_with(window, |v, _| {
        assert!(v.follows_output());
        v.scroll_handle.bounds()
    });
    let center = scroll_bounds.center();

    // Scroll up: auto-follow must stop immediately and stay paused across more output.
    window.simulate_event(ScrollEvent {
        position: center,
        delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(120.))),
        modifiers: gpui_kit::Modifiers::default(),
        touch_phase: gpui_kit::TouchPhase::Moved,
        ..Default::default()
    });
    window.run_until_parked();

    let paused_y = view.read_with(window, |v, _| {
        assert!(!v.follows_output(), "scrolling up must pause auto-follow");
        f32::from(v.scroll_handle.offset().y)
    });

    view.update(window, |v, cx| {
        v.process_pty_bytes(b"more-output-1\r\nmore-output-2\r\n", cx);
    });
    window.run_until_parked();

    view.read_with(window, |v, _| {
        assert!(!v.follows_output());
        assert!(
            (f32::from(v.scroll_handle.offset().y) - paused_y).abs() < 1.0,
            "new output must not jump viewport while paused"
        );
    });

    // Scroll back to the bottom: auto-follow must resume.
    let max_y = view.read_with(window, |v, _| f32::from(v.scroll_handle.max_offset().y));
    window.simulate_event(ScrollEvent {
        position: center,
        delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-(max_y + 200.0)))),
        modifiers: gpui_kit::Modifiers::default(),
        touch_phase: gpui_kit::TouchPhase::Moved,
        ..Default::default()
    });
    window.run_until_parked();

    view.read_with(window, |v, _| {
        assert!(
            v.follows_output(),
            "scrolling back to the bottom must resume auto-follow"
        );
    });
}

#[gpui_kit::test]
async fn dropping_remote_sidebar_file_quotes_path_on_same_ssh_host_only(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);

    let remote_drag = oxide_ui::drag::DraggedFilePath {
        full_path: PathBuf::from("/home/test/my file.txt"),
        label: "my file.txt".into(),
        is_dir: false,
        ssh_connection_key: Some("oxide:prod".to_owned()),
    };

    // Local terminal: dropping a remote SSH file does not insert its remote path.
    view.update_in(window, |v, window, cx| {
        v.on_drop_sidebar_file(&remote_drag, window, cx);
    });
    window.run_until_parked();
    assert!(writes.lock_recover().is_empty());

    // Different SSH host: dropping does not insert.
    view.update_in(window, |v, window, cx| {
        v.model.ssh = Some(oxide_core::TerminalSshHost {
            connection_key: "oxide:staging".to_owned(),
            alias: "staging".to_owned(),
            endpoint: "alice@staging".to_owned(),
        });
        v.on_drop_sidebar_file(&remote_drag, window, cx);
    });
    window.run_until_parked();
    assert!(writes.lock_recover().is_empty());

    // Same SSH host: inserts POSIX-quoted remote path directly into composer without uploading.
    view.update_in(window, |v, window, cx| {
        v.model.ssh = Some(oxide_core::TerminalSshHost {
            connection_key: "oxide:prod".to_owned(),
            alias: "prod".to_owned(),
            endpoint: "alice@prod".to_owned(),
        });
        v.on_drop_sidebar_file(&remote_drag, window, cx);
    });
    window.run_until_parked();
    view.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "'/home/test/my file.txt' ");
    });
}

#[gpui_kit::test]
async fn managed_ssh_terminal_routes_clipboard_image_and_drops_to_sftp_upload_and_handles_osc52(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);

    view.update_in(window, |v, window, cx| {
        v.focus_handle.focus(window, cx);
        v.set_ssh(
            Some(oxide_core::TerminalSshHost {
                connection_key: "oxide:prod-ssh".into(),
                alias: "prod-ssh".into(),
                endpoint: "alice@prod.example".into(),
            }),
            cx,
        );
        assert!(v.model.ssh.is_some());
        assert!(v.model.ssh_session.is_none());
    });

    // 1. Clipboard image paste on macOS (Cmd+V), Linux (Ctrl+V), and Windows (Ctrl+Shift+V).
    let png = Image::from_bytes(ImageFormat::Png, vec![0x89, b'P', b'N', b'G']);
    window.update(|_, cx| {
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::Image(png)],
        });
    });

    let cases = [
        (
            TerminalOs::MacOs,
            gpui_kit::Keystroke {
                modifiers: gpui_kit::Modifiers {
                    platform: true,
                    ..Default::default()
                },
                key: "v".into(),
                key_char: None,
            },
        ),
        (
            TerminalOs::Linux,
            gpui_kit::Keystroke {
                modifiers: gpui_kit::Modifiers {
                    control: true,
                    ..Default::default()
                },
                key: "v".into(),
                key_char: None,
            },
        ),
        (
            TerminalOs::Windows,
            gpui_kit::Keystroke {
                modifiers: gpui_kit::Modifiers {
                    control: true,
                    shift: true,
                    ..Default::default()
                },
                key: "v".into(),
                key_char: None,
            },
        ),
    ];

    for (os, keystroke) in cases {
        let handled = view.update_in(window, |v, window, cx| {
            v.handle_paste_keystroke_for_os(os, &keystroke, true, window, cx)
        });
        assert!(handled, "expected image paste handled on {os:?}");
        view.update_in(window, |v, _, cx| {
            assert!(
                v.model.ssh_upload.is_some(),
                "pasting image on managed SSH Terminal must start ssh_upload on {os:?}"
            );
            v.cancel_ssh_upload(cx);
            assert!(v.model.ssh_upload.is_none());
        });
    }

    // 2. Multi-file drop starts ssh_upload and can be cancelled cleanly with zero PTY bytes.
    let drop_paths = vec![
        PathBuf::from("/tmp/first.png"),
        PathBuf::from("/tmp/second.txt"),
    ];
    view.update_in(window, |v, window, cx| {
        v.on_drop_paths(&ExternalPaths(drop_paths.into()), window, cx);
    });
    view.update_in(window, |v, _, cx| {
        let snap = v.ssh_upload_snapshot().expect("upload snapshot");
        assert_eq!(snap.file_count, 2);
        v.cancel_ssh_upload(cx);
        assert!(v.model.ssh_upload.is_none());
    });
    assert!(
        writes.lock_recover().is_empty(),
        "cancelled managed SSH upload must write zero PTY bytes"
    );

    // 3. OSC 52 write emitted on managed SSH Terminal updates the local OS clipboard.
    feed(&view, window, "\x1b]52;c;cmVtb3RlLWNvcHk=\x07");
    window.run_until_parked();
    window.update(|_, cx| {
        let text = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .expect("OSC 52 clipboard text");
        assert_eq!(text, "remote-copy");
    });
}

#[gpui_kit::test]
async fn managed_ssh_terminal_tracks_command_blocks_alt_screen_and_exit_status(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let statuses = Rc::new(RefCell::new(Vec::<Option<TerminalStatus>>::new()));
    let statuses_sub = Rc::clone(&statuses);
    window.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &TerminalStatusChanged, _| {
            statuses_sub.borrow_mut().push(event.0);
        })
        .detach();
    });

    view.update(window, |v, cx| {
        v.set_ssh(
            Some(oxide_core::TerminalSshHost {
                connection_key: "prod-ssh".into(),
                alias: "prod".into(),
                endpoint: "alice@prod.example".into(),
            }),
            cx,
        );
    });
    window.run_until_parked();

    // Idle remote prompt: blocks/composer visible, no working mark.
    view.read_with(window, |v, _| {
        assert!(!v.model.is_fullscreen_viewport());
        assert_eq!(statuses.borrow().last().copied().flatten(), None);
    });

    // Running a normal remote command shows Working, and alt-screen hides Working.
    let token = view.update(window, |v, cx| {
        let token = v.model.begin_block("cargo test".into());
        v.apply_effects(cx);
        v.process_pty_bytes(format!("\x1b]633;Oxide;{token};start\x07").as_bytes(), cx);
        v.model.show_running_command();
        v.apply_effects(cx);
        token
    });
    window.run_until_parked();
    assert_eq!(
        statuses.borrow().last().copied().flatten(),
        Some(TerminalStatus::Working)
    );

    // Entering alternate screen (vim/less/htop) without OSC 7501 clears Working.
    feed(&view, window, "\x1b[?1049h");
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(v.model.is_fullscreen_viewport());
    });
    assert_eq!(statuses.borrow().last().copied().flatten(), None);

    // Leaving alternate screen while still running restores Working.
    feed(&view, window, "\x1b[?1049l");
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(!v.model.is_fullscreen_viewport());
    });
    assert_eq!(
        statuses.borrow().last().copied().flatten(),
        Some(TerminalStatus::Working)
    );

    // Ending with exit 0 sets Done and updates remote cwd.
    feed(
        &view,
        window,
        &format!("\x1b]633;Oxide;{token};end;0;/var/www/app\x07"),
    );
    window.run_until_parked();
    assert_eq!(
        statuses.borrow().last().copied().flatten(),
        Some(TerminalStatus::Done)
    );
    view.read_with(window, |v, _| {
        assert_eq!(v.model.shell_cwd.as_deref(), Some("/var/www/app"));
    });

    // Exit 1 -> Failed, Exit 130 (Ctrl+C) -> None.
    for (code, expected) in [(1, Some(TerminalStatus::Failed)), (130, None)] {
        let tok = view.update(window, |v, cx| {
            let tok = v.model.begin_block("false".into());
            v.apply_effects(cx);
            v.process_pty_bytes(format!("\x1b]633;Oxide;{tok};start\x07").as_bytes(), cx);
            v.model.show_running_command();
            v.apply_effects(cx);
            tok
        });
        feed(
            &view,
            window,
            &format!("\x1b]633;Oxide;{tok};end;{code};/var/www/app\x07"),
        );
        window.run_until_parked();
        assert_eq!(statuses.borrow().last().copied().flatten(), expected);
    }
}

#[gpui_kit::test]
async fn managed_ssh_terminal_recognizes_agent_clis_and_osc_7501_status(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let statuses = Rc::new(RefCell::new(Vec::<Option<TerminalStatus>>::new()));
    let statuses_sub = Rc::clone(&statuses);
    let written = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let written_sink = Arc::clone(&written);
    window.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &TerminalStatusChanged, _| {
            statuses_sub.borrow_mut().push(event.0);
        })
        .detach();
    });

    view.update(window, |v, cx| {
        v.set_ssh(
            Some(oxide_core::TerminalSshHost {
                connection_key: "prod-ssh".into(),
                alias: "prod".into(),
                endpoint: "alice@prod.example".into(),
            }),
            cx,
        );
        v.set_pty_write_sink(move |bytes| {
            written_sink.lock_recover().extend_from_slice(bytes);
        });
    });

    // Alias `cc` recognized via remote foreground process probe (`claude`), with sanitized title.
    let token = view.update(window, |v, cx| {
        let token = v.model.begin_block("cc".into());
        v.apply_effects(cx);
        v.process_pty_bytes(format!("\x1b]633;Oxide;{token};start\x07").as_bytes(), cx);
        v.model.show_running_command();
        v.apply_effects(cx);
        v.learn_foreground_programs(&token, &["claude".to_string()], cx);
        token
    });
    window.run_until_parked();

    // Agent CLI without OSC 7501 does not show Working just for being open.
    assert_eq!(statuses.borrow().last().copied().flatten(), None);

    // Window title sets sanitized session name; OSC 7501;? gets QUERY_REPLY; OSC 7501 states drive mark.
    feed(
        &view,
        window,
        "\x1b]0;\u{200b}✳ Fix\x07\x1b]7501;?\x07\x1b]7501;state=working\x07",
    );
    window.run_until_parked();

    assert_eq!(
        written.lock_recover().as_slice(),
        crate::status::QUERY_REPLY
    );
    view.read_with(window, |v, _| {
        let running = v.model.running_program().expect("running agent");
        assert_eq!(running.agent.map(|a| a.id), Some("claude"));
        assert_eq!(running.session.as_deref(), Some("Fix"));
    });
    assert_eq!(
        statuses.borrow().last().copied().flatten(),
        Some(TerminalStatus::Working)
    );

    feed(&view, window, "\x1b]7501;state=blocked\x07");
    window.run_until_parked();
    assert_eq!(
        statuses.borrow().last().copied().flatten(),
        Some(TerminalStatus::NeedsInput)
    );

    feed(&view, window, "\x1b]7501;state=idle\x07");
    window.run_until_parked();
    assert_eq!(
        statuses.borrow().last().copied().flatten(),
        Some(TerminalStatus::Done)
    );

    feed(&view, window, "\x1b]7501;state=error\x07");
    window.run_until_parked();
    assert_eq!(
        statuses.borrow().last().copied().flatten(),
        Some(TerminalStatus::Failed)
    );

    feed(
        &view,
        window,
        &format!("\x1b]633;Oxide;{token};end;0;/home/alice\x07"),
    );
    window.run_until_parked();

    // Command line & output fallback recognize Antigravity, Codex, OpenCode.
    for (cmd, expected_id) in [
        ("agy", "antigravity"),
        ("npx @openai/codex", "codex"),
        ("opencode", "opencode"),
    ] {
        let tok = view.update(window, |v, cx| {
            let tok = v.model.begin_block(cmd.into());
            v.apply_effects(cx);
            v.process_pty_bytes(format!("\x1b]633;Oxide;{tok};start\x07").as_bytes(), cx);
            v.model.show_running_command();
            v.apply_effects(cx);
            tok
        });
        view.read_with(window, |v, _| {
            let running = v.model.running_program().expect("running agent");
            assert_eq!(running.agent.map(|a| a.id), Some(expected_id));
        });
        feed(
            &view,
            window,
            &format!("\x1b]633;Oxide;{tok};end;0;/home/alice\x07"),
        );
        window.run_until_parked();
    }
}

#[gpui_kit::test]
fn ssh_terminal_displays_remote_branch_chip_and_hides_outside_git(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    let (view, window, _) = view_reporting_running(cx);
    view.update(window, |v, cx| {
        v.set_ssh(
            Some(oxide_core::TerminalSshHost {
                connection_key: "oxide:prod-ssh".into(),
                alias: "prod-ssh".into(),
                endpoint: "alice@prod.example".into(),
            }),
            cx,
        );
        v.model.cwd = "/home/alice/repo".to_string();
        v.model.branch = Some(TerminalBranch {
            name: Some("feat/remote".to_string()),
            commit: Some("abc1234".to_string()),
            upstream: Some("origin/feat/remote".to_string()),
            upstream_gone: false,
            default_branch: Some("main".to_string()),
            ahead: 2,
            behind: 1,
            behind_default: 0,
            dirty: true,
            added: 10,
            removed: 3,
            operation: None,
        });
        cx.notify();
    });
    window.run_until_parked();
    let found = window.update(|window, cx| {
        window.render_frame(cx);
        window.try_find("terminal-branch-chip").is_some()
    });
    assert!(found);

    view.update(window, |v, cx| {
        v.model.cwd = "/tmp".to_string();
        v.model.branch = None;
        cx.notify();
    });
    window.run_until_parked();
    let found_after = window.update(|window, cx| {
        window.render_frame(cx);
        window.try_find("terminal-branch-chip").is_some()
    });
    assert!(!found_after);
}

#[gpui_kit::test]
async fn oxide_remote_reattach_surfaces_offline_status_and_out_of_band_agent_without_probes(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let statuses = Rc::new(RefCell::new(Vec::<Option<TerminalStatus>>::new()));
    let statuses_sub = Rc::clone(&statuses);
    window.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &TerminalStatusChanged, _| {
            statuses_sub.borrow_mut().push(event.0);
        })
        .detach();
    });

    let (tx, rx) = crossbeam_channel::unbounded::<oxide_core::RemoteTerminalEvent>();
    tx.send(oxide_core::RemoteTerminalEvent::Status(Some(
        oxide_core::RemoteTerminalStatus::Done,
    )))
    .unwrap();
    tx.send(oxide_core::RemoteTerminalEvent::ForegroundPrograms(vec![
        "node".to_owned(),
        "claude".to_owned(),
    ]))
    .unwrap();

    // Held until the bridge is gone: a closed output channel makes its reader thread wake the
    // task from outside the test scheduler, which panics.
    let (out_tx, out_rx) = crossbeam_channel::unbounded();
    view.update(window, |v, cx| {
        v.model.is_persistent_ssh = true;
        let (_place_tx, place_rx) = crossbeam_channel::unbounded();
        let (_branch_tx, branch_rx) = crossbeam_channel::unbounded();
        v.attach_shell_streams(42, out_rx, place_rx, branch_rx, Some(rx), cx);
    });
    window.run_until_parked();

    assert!(
        statuses.borrow().contains(&Some(TerminalStatus::Done)),
        "expected replayed offline Done status on TerminalStatusChanged, got {:?}",
        statuses.borrow()
    );
    view.read_with(window, |v, _| {
        let running = v.model.running_program().expect("running agent");
        assert_eq!(running.agent.map(|a| a.id), Some("claude"));
    });

    view.update(window, |v, cx| v.forget_shell(cx));
    window.run_until_parked();
    drop(out_tx);
}

#[gpui_kit::test]
async fn selecting_in_second_block_clears_first_block_and_composer_selection(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);

    view.update_in(window, |v, window, cx| {
        v.composer.update(cx, |input, cx| {
            input.set_value("echo draft", window, cx);
            input.set_selected_range(0..10, cx);
        });
        v.focus_composer(window, cx);
        start_block(v, "first", cx);
        oxide_core::LockExt::lock_recover(&*v.model.blocks[0].parser).process(b"FIRST_OUT\r\n");
        v.model.blocks[0].ended = true;
        start_block(v, "second", cx);
        oxide_core::LockExt::lock_recover(&*v.model.blocks[1].parser).process(b"SECOND_OUT\r\n");
        v.model.blocks[1].ended = true;
        v.model.running = false;
        v.set_block_selection(0, Some(((0, 0), (0, 8))), cx);
        assert!(v.model.blocks[0].selection.is_some());
        assert!(v.composer.read(cx).selected_range().is_empty());

        // Selecting in block 1 clears block 0 so copy always grabs the latest selection.
        v.set_block_selection(1, Some(((0, 0), (0, 9))), cx);
        assert!(v.model.blocks[0].selection.is_none());
        assert!(v.model.blocks[1].selection.is_some());
    });
    window.run_until_parked();

    window.simulate_keystrokes("ctrl-shift-c");
    window.run_until_parked();

    let copied = window
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap_or_default();
    assert_eq!(copied, "SECOND_OUT");
}

#[gpui_kit::test]
async fn copying_selected_command_text_preserves_history_and_draft(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    let writes = attach_write_sink(&view, window);
    view.update_in(window, |v, window, cx| {
        v.model.history = vec![CommandHistory {
            command: "echo selected".into(),
            at: 100,
            exit_code: Some(0),
        }];
        v.composer.update(cx, |input, cx| {
            set_command_line(input, "draft", window, cx);
        });
        v.focus_composer(window, cx);
    });
    window.run_until_parked();
    window.simulate_keystrokes("up");
    window.run_until_parked();
    view.update(window, |v, cx| {
        v.composer.update(cx, |input, cx| {
            input.set_selected_range(5..13, cx);
        });
    });
    window.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    window.run_until_parked();

    let copied = window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some("selected"));
    view.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "echo selected");
        assert!(v.model.is_navigating_history());
    });
    window.simulate_keystrokes("down");
    window.run_until_parked();
    view.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), "draft");
    });
    assert!(writes.lock_recover().is_empty());
}

#[gpui_kit::test]
async fn copy_keystroke_copies_selected_block_output_with_composer_focused(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);

    view.update_in(window, |v, window, cx| {
        v.composer.update(cx, |input, cx| {
            set_command_line(input, "draft", window, cx);
        });
        v.focus_composer(window, cx);
        start_block(v, "echo hi", cx);
        oxide_core::LockExt::lock_recover(&*v.model.blocks[0].parser).process(b"BLOCK_COPY_ME\r\n");
        v.model.blocks[0].ended = true;
        v.model.running = false;
        v.set_block_selection(0, Some(((0, 0), (0, 12))), cx);
    });
    window.run_until_parked();

    window.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    window.run_until_parked();

    let copied = window
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap_or_default();
    assert_eq!(copied, "BLOCK_COPY_ME");
    view.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value().as_str(), "draft");
        assert_eq!(
            v.model.blocks[0].selection.is_none(),
            !cfg!(target_os = "macos"),
            "bare Ctrl+C copy should clear selection on non-macOS so a second Ctrl+C can interrupt"
        );
    });
}

#[gpui_kit::test]
async fn streaming_utf8_preserves_multibyte_chars_across_split_chunks_in_blocks_and_fullscreen(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);

    // Local Command block: feed one byte at a time for box-drawing, accented, CJK, and emoji.
    let sample = "─é中🚀ok";
    view.update_in(window, |v, _, cx| {
        start_block(v, "cat utf8", cx);
        for &b in sample.as_bytes() {
            v.process_pty_bytes(&[b], cx);
        }
    });
    window.run_until_parked();

    view.read_with(window, |v, _| {
        let block = &v.model.blocks[0];
        assert_eq!(block.output, sample);
        assert!(!block.output.contains('\u{FFFD}'));
        let parser = block.parser.lock_recover();
        let row = parser.screen().contents();
        assert!(row.contains(sample), "unexpected block screen: {row:?}");
        assert!(!row.contains('\u{FFFD}'));
    });

    // Invalid UTF-8 bytes degrade safely without stalling subsequent valid text.
    view.update_in(window, |v, _, cx| {
        v.process_pty_bytes(&[0xFF, 0xFE], cx);
        v.process_pty_bytes(b"AFTER", cx);
    });
    window.run_until_parked();
    view.read_with(window, |v, _| {
        let out = &v.model.blocks[0].output;
        assert!(out.ends_with("AFTER"), "stream stalled: {out:?}");
        assert!(out.contains('\u{FFFD}'));
    });

    // Full-screen / SSH session: split multi-byte characters across chunks inside alt-screen.
    view.update_in(window, |v, _, cx| {
        v.model.forget_shell();
        v.process_pty_bytes(b"\x1b[?1049;2004h", cx);
        for &b in sample.as_bytes() {
            v.process_pty_bytes(&[b], cx);
        }
    });
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(v.model.is_alternate_screen());
        assert!(v.model.active_bracketed_paste());
        let parser = v.model.fullscreen_parser_handle();
        let contents = parser.lock_recover().screen().contents();
        assert!(
            contents.contains(sample),
            "unexpected fullscreen contents: {contents:?}"
        );
        assert!(!contents.contains('\u{FFFD}'));
    });
}

#[gpui_kit::test]
async fn streaming_utf8_decoder_resets_cleanly_on_shell_reset(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);

    // Feed an incomplete leading UTF-8 sequence (first 2 bytes of '中' = E4 B8 AD).
    view.update_in(window, |v, _, cx| {
        start_block(v, "echo partial", cx);
        v.process_pty_bytes(&[0xE4, 0xB8], cx);
    });
    window.run_until_parked();

    // Reset the shell: buffered partial bytes must be discarded.
    view.update_in(window, |v, _, cx| {
        v.model.forget_shell();
        start_block(v, "echo fresh", cx);
        // Feed the former continuation byte followed by ASCII. If pending bytes were NOT cleared,
        // [0xE4, 0xB8, 0xAD] would reconstruct '中' across the shell reset!
        v.process_pty_bytes(&[0xAD], cx);
        v.process_pty_bytes(b"FRESH", cx);
    });
    window.run_until_parked();

    view.read_with(window, |v, _| {
        let last = v.model.blocks.last().expect("fresh block");
        assert!(
            !last.output.contains('中'),
            "stale UTF-8 leaked: {:?}",
            last.output
        );
        assert!(
            last.output.ends_with("FRESH"),
            "unexpected output: {:?}",
            last.output
        );
    });
}

#[gpui_kit::test]
async fn synchronized_output_keeps_the_previous_frame_through_forced_repaints(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    view.update_in(window, |v, _, cx| {
        start_block(v, "sync-repaint", cx);
        v.process_pty_bytes(b"OLD_FRAME\r\n", cx);
        v.process_pty_bytes(b"\x1b[?2026;1004h\x1b[2J\x1b[HNEW_FRAME", cx);
        v.set_block_selection(0, Some(((0, 0), (0, 3))), cx);
    });
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert_eq!(
            visible_screen(&v.model.blocks[0].parser.lock_recover()).contents(),
            "OLD_FRAME"
        );
    });
    view.update_in(window, |v, _, cx| {
        v.process_pty_bytes(b"\x1b[?1004;2026l", cx);
    });
    window.run_until_parked();
    view.read_with(window, |v, _| {
        let block = &v.model.blocks[0];
        assert!(!v.model.sync_output);
        assert!(
            block
                .parser
                .lock_recover()
                .callbacks()
                .sync_screen
                .is_none()
        );
        assert_eq!(
            visible_screen(&block.parser.lock_recover()).contents(),
            "NEW_FRAME"
        );
    });
}

#[gpui_kit::test]
async fn synchronized_output_timeout_releases_an_unterminated_frame(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    view.update_in(window, |v, _, cx| {
        start_block(v, "sync-timeout", cx);
        v.process_pty_bytes(b"OLD_FRAME\r\n\x1b[?2026h\x1b[2J\x1b[HNEW_FRAME", cx);
    });
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(v.model.sync_output);
        assert!(
            v.model.blocks[0]
                .parser
                .lock_recover()
                .callbacks()
                .sync_screen
                .is_some()
        );
    });
    // The safety flush waits the full 200 ms: a slow program must not be cut off at 50 ms.
    window.executor().advance_clock(Duration::from_millis(50));
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(
            v.model.sync_output,
            "an unterminated frame must not flush at 50 ms"
        );
        assert!(v._sync_flush_task.is_some());
    });
    window.executor().advance_clock(Duration::from_millis(160));
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(!v.model.sync_output);
        assert!(
            v.model.blocks[0]
                .parser
                .lock_recover()
                .callbacks()
                .sync_screen
                .is_none()
        );
        assert!(v._sync_flush_task.is_none());
        assert_eq!(
            visible_screen(&v.model.blocks[0].parser.lock_recover()).contents(),
            "NEW_FRAME"
        );
    });
}

#[gpui_kit::test]
async fn back_to_back_sync_frames_paint_the_completed_frame_and_rearm_the_flush_timer(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    view.update_in(window, |v, _, cx| {
        start_block(v, "sync-back-to-back", cx);
        v.process_pty_bytes(b"OLD_FRAME\r\n", cx);
    });
    window.run_until_parked();
    view.update_in(window, |v, _, cx| {
        v.process_pty_bytes(b"\x1b[?2026h\x1b[2J\x1b[HNEW_FRAME", cx);
    });
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(v.model.sync_output);
        assert!(v._sync_flush_task.is_some());
        assert_eq!(
            visible_screen(&v.model.blocks[0].parser.lock_recover()).contents(),
            "OLD_FRAME"
        );
    });
    // Frame 1's timer has not landed yet.
    window.executor().advance_clock(Duration::from_millis(150));
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(v.model.sync_output);
    });
    // A `?2026l` a `?2026h` in the same chunk completes frame 1 and opens frame 2.
    view.update_in(window, |v, _, cx| {
        // While the stream stays synchronized nothing else paints, so only the completed
        // frame's repaint can set this.
        v.last_output_notify = None;
        v.process_pty_bytes(b"\x1b[?2026l\x1b[?2026h", cx);
    });
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(v.model.sync_output, "frame 2 is still synchronized");
        assert!(v._sync_flush_task.is_some(), "frame 2 arms its own timer");
        assert!(
            v.last_output_notify.is_some(),
            "the completed frame repaints without waiting for the flush"
        );
        assert_eq!(
            visible_screen(&v.model.blocks[0].parser.lock_recover()).contents(),
            "NEW_FRAME"
        );
    });
    // Frame 2's timer is fresh: 150 ms after the restart it has not landed, although 300 ms
    // passed since frame 1 started. A stale timer would have flushed by now.
    window.executor().advance_clock(Duration::from_millis(150));
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(
            v.model.sync_output,
            "frame 2 must not flush 150 ms after its restart"
        );
    });
    // And it lands after the full 200 ms from the restart.
    window.executor().advance_clock(Duration::from_millis(60));
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(!v.model.sync_output);
        assert!(v._sync_flush_task.is_none());
    });
}

#[test]
fn the_output_frame_window_tracks_the_display_refresh_rate() {
    // 60 Hz keeps the historical 16 ms window.
    assert_eq!(
        output_frame_window_for_refresh(Some(Duration::from_secs_f64(1.0 / 60.0))),
        Duration::from_millis(16)
    );
    // 120 Hz halves it.
    let hz120 = Duration::from_secs_f64(1.0 / 120.0);
    assert_eq!(output_frame_window_for_refresh(Some(hz120)), hz120);
    // 144 Hz shrinks it further.
    let hz144 = Duration::from_secs_f64(1.0 / 144.0);
    assert_eq!(output_frame_window_for_refresh(Some(hz144)), hz144);
    // A display that reports no rate (X11) paces at the 120 Hz fallback.
    assert_eq!(
        output_frame_window_for_refresh(None),
        DEFAULT_FALLBACK_FRAME_WINDOW
    );
    // Any reported rate stays within the clamp.
    assert_eq!(
        output_frame_window_for_refresh(Some(Duration::from_micros(1))),
        Duration::from_micros(4_000)
    );
    assert_eq!(
        output_frame_window_for_refresh(Some(Duration::from_secs(1))),
        Duration::from_millis(16)
    );
}

#[gpui_kit::test]
async fn resize_invalidates_live_command_block_shaped_rows(cx: &mut gpui_kit::TestAppContext) {
    let (view, window, _) = view_reporting_running(cx);
    view.update_in(window, |v, _, cx| {
        start_block(v, "sync-resize", cx);
        v.process_pty_bytes(b"RESIZE_ME\r\n", cx);
    });
    window.run_until_parked();
    view.read_with(window, |v, _| {
        assert!(v.model.blocks[0].line_cache.borrow().cached_row_count() > 0);
    });
    view.update(window, |v, cx| v.resize_pty(12, 20, cx));
    window.run_until_parked();
    view.read_with(window, |v, _| {
        let parser = v.model.blocks[0].parser.lock_recover();
        assert_eq!(parser.screen().size().1.get(), 20);
        assert!(parser.callbacks().sync_revision > 0);
        assert_eq!(v.model.blocks[0].line_cache.borrow().cached_row_count(), 0);
    });
}

#[gpui_kit::test]
async fn live_command_block_selection_copies_the_same_frozen_frame_it_renders(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);
    view.update_in(window, |v, _, cx| {
        start_block(v, "sync-selection", cx);
        v.process_pty_bytes(b"OLD_COPY\r\n\x1b[?2026h\x1b[2J\x1b[HHIDDEN_NEW", cx);
        v.set_block_selection(0, Some(((0, 0), (0, 8))), cx);
    });
    window.run_until_parked();
    view.update(window, |v, cx| {
        assert_eq!(
            visible_screen(&v.model.blocks[0].parser.lock_recover()).contents(),
            "OLD_COPY"
        );
        assert!(v.copy_selection(cx));
    });
    let copied = window
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap_or_default();
    assert_eq!(copied, "OLD_COPY");
}

#[gpui_kit::test]
async fn combined_decset_and_decrst_routes_alt_screen_in_terminal_session(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window, _) = view_reporting_running(cx);

    view.update_in(window, |v, _, cx| {
        start_block(v, "tui-app", cx);
        v.process_pty_bytes(b"MAIN_BEFORE\x1b[?1049;2004hALT_FRAME", cx);
    });
    window.run_until_parked();

    view.read_with(window, |v, _| {
        assert!(v.model.is_alternate_screen());
        assert!(v.model.active_bracketed_paste());
        assert_eq!(v.model.blocks[0].output, "MAIN_BEFORE");
        assert!(v.model.blocks[0].used_alt_screen);
        let fs = v.model.fullscreen_parser_handle();
        assert!(fs.lock_recover().screen().contents().contains("ALT_FRAME"));
    });

    view.update_in(window, |v, _, cx| {
        v.process_pty_bytes(b"\x1b[?2004;1049lMAIN_AFTER", cx);
    });
    window.run_until_parked();

    view.read_with(window, |v, _| {
        assert!(!v.model.is_alternate_screen());
        assert!(!v.model.active_bracketed_paste());
        assert_eq!(v.model.blocks[0].output, "MAIN_BEFOREMAIN_AFTER");
    });
}

/// Opens an idle Terminal whose history holds `command`, with `typed` in the command line.
fn suggestion_window<'a>(
    command: &str,
    typed: &str,
    cx: &'a mut gpui_kit::TestAppContext,
) -> (
    tempfile::TempDir,
    Entity<TerminalSessionView>,
    &'a mut gpui_kit::VisualTestContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    cx.update(|cx| crate::init_app(&core, UiStorage::in_memory(), cx));
    let (view, window) = cx.add_window_view(|window, cx| {
        TerminalSessionView::new(
            105,
            None,
            None,
            None,
            false,
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            Arc::new(|_, _| {}),
            window,
            cx,
        )
    });
    window.run_until_parked();
    view.update_in(window, |v, window, cx| {
        v.model.history.push(CommandHistory {
            command: command.to_string(),
            at: 0,
            exit_code: Some(0),
        });
        v.focus_composer(window, cx);
    });
    window.simulate_input(typed);
    window.run_until_parked();
    (temp, view, window)
}

/// The command line is as tall while `command` is suggested as once it is accepted, so all of
/// the suggestion is on screen and accepting it moves nothing.
fn assert_suggestion_fits(command: &str, typed: &str, cx: &mut gpui_kit::TestAppContext) {
    let (_temp, view, window) = suggestion_window(command, typed, cx);
    let suggested = window.debug_bounds("terminal-composer").expect("composer");
    let ghost = window.debug_bounds("command-suggestion").expect("ghost");
    assert!(
        ghost.top() >= suggested.top() && ghost.bottom() <= suggested.bottom(),
        "the suggestion {ghost:?} is outside the command line {suggested:?}"
    );
    window.simulate_keystrokes("right");
    window.run_until_parked();
    view.read_with(window, |v, cx| {
        assert_eq!(v.composer.read(cx).value(), command);
    });
    let accepted = window.debug_bounds("terminal-composer").expect("composer");
    assert_eq!(
        suggested, accepted,
        "accepting the suggestion moved the command line"
    );
}

#[gpui_kit::test]
async fn multi_line_suggestion_is_shown_whole(cx: &mut gpui_kit::TestAppContext) {
    assert_suggestion_fits("cd ~/project\ngit pull", "c", cx);
}

#[gpui_kit::test]
async fn wrapping_suggestion_is_shown_whole(cx: &mut gpui_kit::TestAppContext) {
    assert_suggestion_fits(&format!("echo {}", "word ".repeat(80).trim_end()), "e", cx);
}

#[gpui_kit::test]
async fn suggestion_taller_than_the_command_line_stops_at_its_limit(
    cx: &mut gpui_kit::TestAppContext,
) {
    assert_suggestion_fits(&vec!["echo line"; 20].join("\n"), "e", cx);
}

#[gpui_kit::test]
async fn multi_line_command_block_keeps_its_prompt_on_the_first_line(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, view, window) = suggestion_window("true", "", cx);
    let mut bounds_of = |command: &str| {
        view.update(window, |v, cx| {
            let mut block = CommandBlock::new("blk-lines".into(), command.into(), 24, 80);
            block.ended = true;
            block.exit_code = Some(0);
            v.model.blocks = vec![block];
            cx.notify();
        });
        window.run_until_parked();
        ["block-prompt", "block-command", "block-status"]
            .map(|part| window.debug_bounds(part).expect("block part drawn"))
    };
    let [prompt, command, status] = bounds_of("cd ~/project");
    let from_top = [prompt.top() - command.top(), status.top() - command.top()];
    let [prompt, lines, status] = bounds_of("cd ~/project\ngit pull\ngit status");
    assert_eq!(lines.size.height, command.size.height * 3.);
    assert_eq!(
        [prompt.top() - lines.top(), status.top() - lines.top()],
        from_top,
        "the prompt and status left the first line of the command"
    );
}

#[gpui_kit::test]
async fn wrapping_suggestion_with_an_indented_line_is_shown_whole(
    cx: &mut gpui_kit::TestAppContext,
) {
    let indented = format!("{}{}", " ".repeat(40), "word ".repeat(215).trim_end());
    assert_suggestion_fits(&format!("if true; then\n{indented}\nfi"), "i", cx);
}

/// The room a suggestion takes is only lent to it: the shell keeps its size while the user types.
#[gpui_kit::test]
async fn a_suggestion_does_not_resize_the_shell(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, view, window) = suggestion_window("echo one\necho two\necho three", "", cx);
    let resizes = attach_resize_sink(&view, window);
    let rows = view.read_with(window, |v, _| v.model.pty_rows);
    let output_height = |window: &mut gpui_kit::VisualTestContext| {
        window
            .debug_bounds("terminal-composer")
            .expect("composer")
            .top()
    };
    let idle = output_height(window);
    for typed in ["e", "c"] {
        window.simulate_input(typed);
        window.run_until_parked();
        assert!(output_height(window) < idle, "the suggestion takes room");
    }
    window.simulate_input("x");
    window.run_until_parked();
    assert_eq!(output_height(window), idle, "no suggestion is left");
    assert_eq!(*resizes.lock_recover(), Vec::new());

    // A window resized meanwhile reaches the shell once the suggestion is gone.
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.simulate_resize(gpui_kit::size(px(1920.), px(700.)));
    window.run_until_parked();
    assert_eq!(*resizes.lock_recover(), Vec::new());
    window.simulate_input("x");
    window.run_until_parked();
    assert!(view.read_with(window, |v, _| v.model.pty_rows) < rows);
    assert_eq!(resizes.lock_recover().len(), 1);
}

/// Feeds output and lets the frame it asks for be drawn, past the once-a-frame coalescing.
fn draw(view: &Entity<TerminalSessionView>, window: &mut gpui_kit::VisualTestContext, bytes: &str) {
    feed(view, window, bytes);
    next_frame(window, 100);
}

/// Lets `millis` pass and draws the frame the window was asked for, if any. Returns how many
/// asked.
fn next_frame(window: &mut gpui_kit::VisualTestContext, millis: u64) -> usize {
    window
        .executor()
        .advance_clock(Duration::from_millis(millis));
    let asked = window.update(|window, cx| window.simulate_next_frame(cx));
    window.run_until_parked();
    asked
}

/// A Terminal as the shell shows it: a cached view, which is what lets its cursor redraw alone.
fn hosted_view(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    Entity<TerminalSessionView>,
    &mut gpui_kit::VisualTestContext,
) {
    struct Host(Entity<TerminalSessionView>);
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                gpui_kit::AnyView::from(self.0.clone())
                    .cached(gpui_kit::StyleRefinement::default().size_full()),
            )
        }
    }
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    cx.update(|cx| crate::init_app(&core, UiStorage::in_memory(), cx));
    let (host, window) = cx.add_window_view(move |window, cx| {
        Host(cx.new(|cx| {
            TerminalSessionView::new(
                104,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            )
        }))
    });
    let view = host.read_with(window, |host, _| host.0.clone());
    (view, window)
}

/// Where a full-screen program or a running command can have a cursor.
#[derive(Clone, Copy, Debug)]
enum CursorPlace {
    FullScreen,
    RunningBlock,
}

fn show_program(
    place: CursorPlace,
    view: &Entity<TerminalSessionView>,
    window: &mut gpui_kit::VisualTestContext,
    output: &str,
) {
    match place {
        CursorPlace::FullScreen => draw(view, window, &format!("\x1b[?1049h{output}")),
        CursorPlace::RunningBlock => {
            start_and_wait(view, window, "vim");
            draw(view, window, output);
        }
    }
}

fn frames_drawn() -> (usize, usize, usize) {
    (
        GRID_LAYOUTS.with(|count| count.get()),
        GRID_PAINTS.with(|count| count.get()),
        CURSOR_RENDERS.with(|count| count.get()),
    )
}

#[gpui_kit::test]
async fn redrawing_only_the_cursor_does_not_lay_out_or_paint_the_text(
    cx: &mut gpui_kit::TestAppContext,
) {
    for place in [CursorPlace::FullScreen, CursorPlace::RunningBlock] {
        let (view, window) = hosted_view(cx);
        show_program(place, &view, window, "abc");
        let (layouts, paints, renders) = frames_drawn();
        let cursor = painted_cursor(window);
        assert_eq!(cursor.len(), 1, "{place:?}");

        for _ in 0..10 {
            view.update(window, |view, cx| view.cursor.redraw(cx));
            window.run_until_parked();
        }

        assert_eq!(frames_drawn(), (layouts, paints, renders + 10), "{place:?}");
        assert_eq!(painted_cursor(window), cursor, "{place:?}");
    }
}

#[gpui_kit::test]
async fn the_cursor_is_redrawn_in_the_same_frame_as_the_text(cx: &mut gpui_kit::TestAppContext) {
    for place in [CursorPlace::FullScreen, CursorPlace::RunningBlock] {
        let (view, window) = hosted_view(cx);
        show_program(place, &view, window, "abcdef");
        let before = painted_cursor(window);
        let (_, paints, renders) = frames_drawn();

        draw(&view, window, "\x1b[4D");

        let after = painted_cursor(window);
        assert_eq!(after.len(), 1, "{place:?}");
        let moved = before[0].origin.x - after[0].origin.x;
        assert!(
            (moved - before[0].size.width * 4.).abs() < px(2.),
            "{place:?}: moved {moved:?}"
        );
        let (_, paints_after, renders_after) = frames_drawn();
        assert!(
            renders_after - renders >= 1 && paints_after > paints,
            "{place:?}"
        );
    }
}

#[gpui_kit::test]
async fn a_cursor_at_rest_draws_no_frames(cx: &mut gpui_kit::TestAppContext) {
    let (view, window) = hosted_view(cx);
    show_program(CursorPlace::FullScreen, &view, window, "abc");
    let drawn = frames_drawn();

    window.executor().advance_clock(Duration::from_secs(5));
    window.run_until_parked();

    assert_eq!(frames_drawn(), drawn);
}

#[gpui_kit::test]
async fn a_hidden_cursor_and_a_finished_command_show_none(cx: &mut gpui_kit::TestAppContext) {
    for place in [CursorPlace::FullScreen, CursorPlace::RunningBlock] {
        let (view, window) = hosted_view(cx);
        show_program(place, &view, window, "abc");

        draw(&view, window, "\x1b[?25l");
        assert_eq!(painted_cursor(window), [], "{place:?} hidden");

        draw(&view, window, "\x1b[?25h");
        assert_eq!(painted_cursor(window).len(), 1, "{place:?} shown again");
    }

    let (view, window) = hosted_view(cx);
    show_program(CursorPlace::RunningBlock, &view, window, "abc");
    end_block(&view, window, "vim", 0);
    window.executor().advance_clock(Duration::from_millis(100));
    window.run_until_parked();
    assert_eq!(painted_cursor(window), []);
}

#[gpui_kit::test]
async fn moving_the_cursor_alone_keeps_a_running_blocks_shaped_rows(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = hosted_view(cx);
    show_program(
        CursorPlace::RunningBlock,
        &view,
        window,
        "abcdef
second row",
    );
    let shaped = |window: &mut gpui_kit::VisualTestContext| {
        view.read_with(window, |view, _| {
            let block = view.model.blocks.last().expect("a block");
            block
                .line_cache
                .borrow()
                .first_shaped_span(0)
                .expect("row 0")
        })
    };
    let first = shaped(window);

    // What a shell or an editor prints for arrows, Home, End and a row up and down.
    for output in [
        "\x1b[3D",
        "\x1b[C",
        "\x08\x08",
        "\r",
        "\x1b[1;4H",
        "\x1b[B",
        "\x1b[A",
        "\x1b[5G",
        "\x1b[?25l\x1b[1;2H\x1b[?25h",
        "\x1b[6 q",
    ] {
        let before = painted_cursor(window);
        draw(&view, window, output);
        assert!(Rc::ptr_eq(&first, &shaped(window)), "{output:?}");
        assert_ne!(painted_cursor(window), before, "{output:?}");
    }

    draw(&view, window, "\x1b[1GX");
    assert!(!Rc::ptr_eq(&first, &shaped(window)), "new text is shaped");
}
