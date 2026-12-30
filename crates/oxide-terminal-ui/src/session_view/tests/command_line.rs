//! The command line's slide: one cursor in every frame, drawn by the field at rest and by Oxide
//! while it moves.

use gpui_kit::component::ActiveTheme as _;

use super::*;
use crate::command_cursor::ROWS_READ;
use crate::cursor_view::PAINTED_GLYPHS;

type Window = gpui_kit::VisualTestContext;
type View = Entity<TerminalSessionView>;
type Painted = gpui_kit::Bounds<gpui_kit::Pixels>;

/// An idle Terminal with `text` on its command line, which has the keyboard and has been at rest.
fn command_line<'a>(cx: &'a mut gpui_kit::TestAppContext, text: &str) -> (View, &'a mut Window) {
    let (view, window) = hosted_view(cx);
    window.update(|window, cx| {
        window.activate_window();
        view.update(cx, |view, cx| {
            view.composer
                .update(cx, |input, cx| set_command_line(input, text, window, cx));
            view.focus_composer(window, cx);
            cx.notify();
        });
    });
    window.run_until_parked();
    next_frame(window, 100);
    (view, window)
}

/// The cursors painted in the last frame: every thin upright quad, of whatever colour, but the
/// field's all but transparent caret.
fn carets(window: &mut Window) -> Vec<Painted> {
    window.update(|window, cx| {
        let hidden = gpui_kit::Background::from(cx.theme().caret.opacity(0.001));
        let scale = window.scale_factor();
        let logical = |value: gpui_kit::ScaledPixels| px(value.as_f32() / scale);
        window
            .painted_quads()
            .into_iter()
            .filter(|quad| quad.background != hidden)
            .map(|quad| {
                gpui_kit::Bounds::new(
                    point(logical(quad.bounds.origin.x), logical(quad.bounds.origin.y)),
                    gpui_kit::size(
                        logical(quad.bounds.size.width),
                        logical(quad.bounds.size.height),
                    ),
                )
            })
            .filter(|quad| {
                quad.size.width < px(4.) && quad.size.height > px(8.) && quad.size.height < px(24.)
            })
            .collect()
    })
}

/// Every quad of the last frame in the field's caret colour.
fn painted_in_caret_colour(window: &mut Window) -> Vec<Painted> {
    window.update(|window, cx| {
        let color = gpui_kit::Background::from(cx.theme().caret);
        let scale = window.scale_factor();
        let logical = |value: gpui_kit::ScaledPixels| px(value.as_f32() / scale);
        window
            .painted_quads()
            .into_iter()
            .filter(|quad| quad.background == color)
            .map(|quad| {
                gpui_kit::Bounds::new(
                    point(logical(quad.bounds.origin.x), logical(quad.bounds.origin.y)),
                    gpui_kit::size(
                        logical(quad.bounds.size.width),
                        logical(quad.bounds.size.height),
                    ),
                )
            })
            .collect()
    })
}

#[track_caller]
fn caret(window: &mut Window) -> Painted {
    let carets = carets(window);
    assert_eq!(carets.len(), 1, "one cursor: {carets:?}");
    carets[0]
}

/// Where the cursor is after each frame of `millis`, checking there is one in every one.
fn frames(window: &mut Window, millis: u64) -> Vec<Painted> {
    (0..millis.div_ceil(8))
        .map(|_| {
            next_frame(window, 8);
            caret(window)
        })
        .collect()
}

#[gpui_kit::test]
async fn a_move_that_interrupts_another_goes_on_and_there_is_always_one(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_view, window) = command_line(cx, "echo hello world");
    let end = caret(window);
    window.simulate_keystrokes("home");
    next_frame(window, 40);
    let shown = caret(window);

    window.simulate_keystrokes("end");
    window.run_until_parked();
    assert_eq!(caret(window), shown, "no jump back");
    let seen = frames(window, 160);
    assert_eq!(seen.last(), Some(&end));
    assert_eq!(next_frame(window, 16), 0, "no frame at rest");
}

#[gpui_kit::test]
async fn a_slide_survives_the_view_and_the_field_being_redrawn(cx: &mut gpui_kit::TestAppContext) {
    let (view, window) = command_line(cx, "echo hello world");
    let end = caret(window);
    window.simulate_keystrokes("home");
    next_frame(window, 24);
    let shown = caret(window);
    assert!(shown.origin.x < end.origin.x);

    // As output does, and as the field's own blink does.
    view.update(window, |_, cx| cx.notify());
    window.run_until_parked();
    assert_eq!(caret(window), shown);
    view.update(window, |view, cx| {
        view.composer.update(cx, |_, cx| cx.notify())
    });
    window.run_until_parked();
    assert_eq!(caret(window), shown);
    frames(window, 120);
}

#[gpui_kit::test]
async fn a_slide_redraws_the_cursor_alone(cx: &mut gpui_kit::TestAppContext) {
    let (view, window) = command_line(cx, "echo hello world");
    view.update(window, |view, cx| {
        view.run_command_for_test("ls", "a b c\r\n", cx)
    });
    view.update(window, |view, cx| {
        view.set_running(false, String::new(), cx)
    });
    window.run_until_parked();
    window.update(|window, cx| view.update(cx, |view, cx| view.focus_composer(window, cx)));
    window.run_until_parked();
    next_frame(window, 16);
    window.simulate_keystrokes("home");
    window.run_until_parked();
    // The field asks for one frame of its own after its caret moved, at any setting.
    next_frame(window, 8);
    let (_, paints, _) = frames_drawn();
    assert!(paints > 0, "a block with text is on screen");
    let mut x = caret(window).origin.x;

    for _ in 0..8 {
        next_frame(window, 8);
        let next = caret(window).origin.x;
        assert!(next < x, "still moving: {next} after {x}");
        x = next;
    }
    assert_eq!(
        frames_drawn().1,
        paints,
        "the text is not painted again while the cursor moves"
    );
}

#[gpui_kit::test]
async fn losing_the_keyboard_mid_slide_leaves_no_cursor_and_it_comes_back_in_place(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = command_line(cx, "echo hello world");
    let end = caret(window);
    window.simulate_keystrokes("home");
    next_frame(window, 24);

    window.update(|window, cx| {
        view.update(cx, |view, cx| view.focus_handle.focus(window, cx));
    });
    window.run_until_parked();
    assert_eq!(
        carets(window),
        [],
        "the field draws none without the keyboard"
    );

    window.update(|window, cx| view.update(cx, |view, cx| view.focus_composer(window, cx)));
    window.run_until_parked();
    // The field starts its blink, and shows its caret, once it has been told of the focus.
    next_frame(window, 1);
    let back = caret(window);
    assert!(back.origin.x < end.origin.x, "at the start of the line");
    assert!(frames(window, 40).iter().all(|at| *at == back));
}

#[gpui_kit::test]
async fn running_a_command_mid_slide_brings_the_cursor_back_in_place(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = command_line(cx, "echo hello world");
    window.simulate_keystrokes("home");
    next_frame(window, 24);
    // As `submit_command` does, which needs a shell.
    window.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.begin_block("true".into(), cx);
            view.set_running(true, "true".into(), cx);
            view.focus_handle.focus(window, cx);
        });
    });
    window.run_until_parked();
    window.executor().advance_clock(RUNNING_INDICATOR_DELAY);
    window.run_until_parked();
    assert_eq!(carets(window), [], "the command line is gone");

    // Back at once, well within the time a key counts for.
    window.simulate_keystrokes("a");
    window.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.set_running(false, String::new(), cx);
            view.composer
                .update(cx, |input, cx| input.set_value("", window, cx));
            view.focus_composer(window, cx);
        });
    });
    window.run_until_parked();
    let back = stays(window);
    assert!(
        back.origin.x < px(100.),
        "at the start of the emptied line: {back:?}"
    );
}

#[gpui_kit::test]
async fn instant_and_reduced_motion_leave_the_field_its_cursor(cx: &mut gpui_kit::TestAppContext) {
    let (_view, window) = command_line(cx, "echo hello world");
    let end = caret(window);
    for reduced in [true, false] {
        window.update(|_, cx| {
            cx.set_reduce_motion(reduced);
            if !reduced {
                oxide_ui::preferences::set_cursor_movement(
                    oxide_ui::preferences::CursorMovement::Instant,
                    cx,
                );
            }
        });
        window.simulate_keystrokes("home");
        window.run_until_parked();
        let at_start = caret(window);
        assert!(at_start.origin.x < end.origin.x);
        assert!(frames(window, 40).iter().all(|at| *at == at_start));
        window.simulate_keystrokes("end");
        window.run_until_parked();
        assert_eq!(caret(window), end);
    }
}

#[gpui_kit::test]
async fn a_move_the_user_did_not_make_is_taken_at_once(cx: &mut gpui_kit::TestAppContext) {
    let (view, window) = command_line(cx, "echo hello world");
    window.executor().advance_clock(Duration::from_millis(200));
    window.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer
                .update(cx, |input, cx| set_command_line(input, "ls", window, cx));
        });
    });
    window.run_until_parked();
    let at = caret(window);
    assert!(frames(window, 80).iter().all(|seen| *seen == at));
}

#[gpui_kit::test]
async fn a_command_that_wraps_slides_between_its_rows(cx: &mut gpui_kit::TestAppContext) {
    let (_view, window) = command_line(cx, &"word ".repeat(80));
    let end = caret(window);
    window.simulate_keystrokes("up");
    window.run_until_parked();
    assert_eq!(caret(window), end);
    let seen = frames(window, 96);
    let up = *seen.last().unwrap();
    assert!(up.origin.y < end.origin.y, "{up:?} above {end:?}");
    assert!(
        seen.iter()
            .any(|at| at.origin.y > up.origin.y && at.origin.y < end.origin.y),
        "passes between the rows: {seen:?}"
    );
}

#[gpui_kit::test]
async fn a_click_in_the_command_line_slides_there(cx: &mut gpui_kit::TestAppContext) {
    let (_view, window) = command_line(cx, "echo hello world");
    let end = caret(window);
    window.simulate_click(
        point(end.origin.x - px(60.), end.center().y),
        gpui_kit::Modifiers::none(),
    );
    window.run_until_parked();
    assert_eq!(caret(window), end);
    let seen = frames(window, 96);
    assert!(seen.last().unwrap().origin.x < end.origin.x - px(40.));
    assert!(seen.first().unwrap().origin.x > seen.last().unwrap().origin.x);
}

#[gpui_kit::test]
async fn selecting_and_accepting_a_suggestion_keep_one_cursor(cx: &mut gpui_kit::TestAppContext) {
    let (view, window) = command_line(cx, "echo hello");
    view.update(window, |view, _| {
        view.model.history = vec![CommandHistory {
            command: "echo hello world".into(),
            at: 100,
            exit_code: Some(0),
        }];
    });
    let end = caret(window);
    window.simulate_keystrokes("right");
    window.run_until_parked();
    assert_eq!(
        view.read_with(window, |view, cx| view.composer.read(cx).value()),
        "echo hello world"
    );
    assert_eq!(caret(window), end);
    let accepted = *frames(window, 96).last().unwrap();
    assert!(accepted.origin.x > end.origin.x);

    window.simulate_keystrokes("shift-left");
    window.run_until_parked();
    assert_eq!(caret(window), accepted);
    frames(window, 96);
    assert_eq!(
        view.read_with(window, |view, cx| view.composer.read(cx).selected_range()),
        15..16
    );
}

/// Text an input method is still composing.
#[gpui_kit::test]
async fn an_input_method_composes_on_the_command_line_as_before(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::EntityInputHandler as _;

    let (view, window) = command_line(cx, "echo ");
    let start = caret(window);
    window.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "nihon", Some(5..5), window, cx);
            });
        });
    });
    window.run_until_parked();
    frames(window, 96);
    let marked = window.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer
                .update(cx, |input, cx| input.marked_text_range(window, cx))
        })
    });
    assert_eq!(marked, Some(5..10));
    assert!(caret(window).origin.x > start.origin.x);
}

#[gpui_kit::test]
async fn home_slides_the_command_lines_cursor_and_there_is_always_one(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_view, window) = command_line(cx, "echo hello world");
    let end = caret(window);

    window.simulate_keystrokes("home");
    window.run_until_parked();
    assert_eq!(caret(window), end, "starts where it was");

    next_frame(window, 40);
    let halfway = caret(window);
    assert!(halfway.origin.x < end.origin.x, "{halfway:?}");

    next_frame(window, 40);
    let arrived = caret(window);
    assert!(arrived.origin.x < halfway.origin.x, "{arrived:?}");
    for _ in 0..3 {
        next_frame(window, 16);
        assert_eq!(caret(window), arrived, "at rest");
    }
    assert_eq!(next_frame(window, 16), 0, "no frame at rest");
}

#[gpui_kit::test]
async fn leaving_the_window_mid_slide_leaves_no_cursor(cx: &mut gpui_kit::TestAppContext) {
    let (_view, window) = command_line(cx, "echo hello world");
    window.simulate_keystrokes("home");
    next_frame(window, 24);
    window.deactivate_window();
    window.run_until_parked();
    assert_eq!(carets(window), []);
    for _ in 0..8 {
        next_frame(window, 16);
        assert_eq!(carets(window), []);
    }
}

#[gpui_kit::test]
async fn choosing_instant_mid_slide_keeps_one_cursor(cx: &mut gpui_kit::TestAppContext) {
    let (_view, window) = command_line(cx, "echo hello world");
    window.simulate_keystrokes("home");
    next_frame(window, 24);
    window.update(|_, cx| {
        oxide_ui::preferences::set_cursor_movement(
            oxide_ui::preferences::CursorMovement::Instant,
            cx,
        );
    });
    window.run_until_parked();
    frames(window, 96);
    assert_eq!(next_frame(window, 16), 0, "no frame at rest");
}

/// The history search takes the keyboard, and its pick gives it back.
#[gpui_kit::test]
async fn the_history_search_and_the_completion_menu_keep_one_cursor(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = command_line(cx, "ec");
    view.update(window, |view, _| {
        view.model.history = vec![CommandHistory {
            command: "echo from history".into(),
            at: 100,
            exit_code: Some(0),
        }];
    });
    let typed = caret(window);
    window.update(|window, cx| view.update(cx, |view, cx| view.open_history_modal(window, cx)));
    window.run_until_parked();
    next_frame(window, 1);
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    next_frame(window, 1);
    assert_eq!(
        view.read_with(window, |view, cx| view.composer.read(cx).value()),
        "echo from history"
    );
    let picked = *frames(window, 96).last().unwrap();
    assert!(picked.origin.x > typed.origin.x);

    // The menu puts the candidate under its selection on the command line.
    window.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.completion =
                CompletionMenu::new("cd ", 3, 0, vec!["alpha/".into(), "beta/".into()]);
            view.show_completion(window, cx);
        });
    });
    window.run_until_parked();
    frames(window, 96);
    window.simulate_keystrokes("down");
    window.run_until_parked();
    frames(window, 96);
    assert_eq!(next_frame(window, 16), 0, "no frame at rest");
}

/// The override is of the command line's field alone: a field beside the Terminal keeps its own
/// cursor, which does not slide, also while the command line's one does.
#[gpui_kit::test]
async fn another_field_keeps_its_own_cursor(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::component::input::Input;

    struct Beside {
        terminal: View,
        other: Entity<InputState>,
    }
    impl Render for Beside {
        fn render(&mut self, _: &mut gpui_kit::Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(Input::new(&self.other))
                .child(gpui_kit::AnyView::from(self.terminal.clone()))
        }
    }

    let (view, window) = command_line(cx, "echo hello world");
    let (beside, window) = window.cx.add_window_view(|window, cx| Beside {
        terminal: view.clone(),
        other: cx.new(|cx| InputState::new(window, cx)),
    });
    let other = beside.read_with(window, |beside, _| beside.other.clone());
    window.update(|window, cx| {
        window.activate_window();
        other.update(cx, |input, cx| {
            input.set_value("other field", window, cx);
            input.focus(window, cx);
        });
    });
    window.run_until_parked();
    next_frame(window, 1);
    window.simulate_keystrokes("end");
    window.run_until_parked();
    next_frame(window, 100);
    let end = caret(window);
    window.simulate_keystrokes("home");
    window.run_until_parked();
    next_frame(window, 1);
    let home = caret(window);
    assert!(home.origin.x < end.origin.x, "{home:?} {end:?}");
    for _ in 0..4 {
        next_frame(window, 16);
        assert_eq!(caret(window), home, "it does not slide");
    }
}

#[gpui_kit::test]
async fn clearing_the_output_slides_the_cursor_to_the_start_of_the_line(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = command_line(cx, "clear");
    let end = caret(window);
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    assert_eq!(
        view.read_with(window, |view, cx| view.composer.read(cx).value()),
        ""
    );
    assert_eq!(caret(window), end, "starts where it was");
    slid_to_start(end, &frames(window, 160));
    assert_eq!(next_frame(window, 16), 0, "no frame at rest");
}

/// Presses Enter and runs what is on the command line, as `submit_command` does once it has a
/// shell: the command stays running until the test ends it.
fn run_typed_command(view: &View, window: &mut Window) {
    window.simulate_keystrokes("enter");
    window.update(|window, cx| {
        view.update(cx, |view, cx| {
            let command = view.composer.read(cx).value().to_string();
            view.enter_command(command.clone(), window, cx);
            view.set_running(true, command, cx);
        });
    });
    window.run_until_parked();
}

fn end_command(view: &View, window: &mut Window) {
    view.update(window, |view, cx| {
        view.set_running(false, String::new(), cx);
        cx.notify();
    });
    window.run_until_parked();
}

/// Checks the cursor went from `from` straight along its row to the start of the line.
#[track_caller]
fn slid_to_start(from: Painted, seen: &[Painted]) {
    let last = seen.last().unwrap();
    assert!(last.origin.x < from.origin.x, "{last:?} left of {from:?}");
    assert!(
        seen.iter()
            .any(|at| at.origin.x > last.origin.x && at.origin.x < from.origin.x),
        "passes between the two: {seen:?}"
    );
    let mut x = from.origin.x;
    for at in seen {
        assert_eq!(at.origin.y, from.origin.y, "on its row: {seen:?}");
        assert!(at.origin.x <= x, "never back: {seen:?}");
        x = at.origin.x;
    }
}

#[gpui_kit::test]
async fn enter_slides_the_cursor_to_the_start_of_the_line(cx: &mut gpui_kit::TestAppContext) {
    for command in ["echo hello world", &"word ".repeat(80)] {
        let (view, window) = command_line(cx, command);
        // There is no such shell, so the command ends as soon as Core is asked to run it.
        view.update(window, |view, _| view.model.shell_id = Some(901));
        let end = caret(window);
        window.simulate_keystrokes("enter");
        window.run_until_parked();
        assert_eq!(
            view.read_with(window, |view, cx| view.composer.read(cx).value()),
            ""
        );
        assert!(!view.read_with(window, |view, _| view.model.running));
        assert_eq!(caret(window).origin.x, end.origin.x, "starts where it was");
        let seen = frames(window, 160);
        assert!(seen.last().unwrap().origin.x < end.origin.x);
        assert!(
            seen.iter().any(|at| at.origin.x < end.origin.x
                && at.origin.x > seen.last().unwrap().origin.x),
            "it slides: {seen:?}"
        );
    }
}

#[gpui_kit::test]
async fn a_command_that_ends_during_or_after_the_slide_keeps_one_cursor(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = command_line(cx, "echo hello world");
    for ends_after in [24, 160] {
        window.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |input, cx| {
                    set_command_line(input, "echo hello world", window, cx)
                });
            });
        });
        next_frame(window, 250);
        next_frame(window, 16);
        let end = caret(window);
        run_typed_command(&view, window);
        let mut seen = vec![caret(window)];
        seen.extend(frames(window, ends_after));
        end_command(&view, window);
        seen.push(caret(window));
        seen.extend(frames(window, 160));
        slid_to_start(end, &seen);
        assert_eq!(next_frame(window, 16), 0, "no frame at rest");
    }
}

#[gpui_kit::test]
async fn output_during_the_slide_does_not_bring_a_second_cursor(cx: &mut gpui_kit::TestAppContext) {
    let (view, window) = command_line(cx, "echo hello world");
    let end = caret(window);
    run_typed_command(&view, window);
    next_frame(window, 24);
    view.update(window, |view, cx| {
        if let Some(block) = view.model.blocks.last_mut() {
            block.started = true;
        }
        view.process_pty_bytes(b"a b c\r\n", cx);
        cx.notify();
    });
    window.run_until_parked();
    let seen = frames(window, 120);
    slid_to_start(end, &seen);
    assert_eq!(painted_cursor(window), [], "none in the output");

    // Once the command line leaves, the cursor is the running command's.
    window.executor().advance_clock(RUNNING_INDICATOR_DELAY);
    window.run_until_parked();
    assert_eq!(carets(window), [], "the command line is gone");
    assert_eq!(painted_cursor(window).len(), 1);
}

#[gpui_kit::test]
async fn a_wrapped_command_slides_from_the_row_its_cursor_was_on(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = command_line(cx, &"word ".repeat(80));
    let end = caret(window);
    run_typed_command(&view, window);
    assert_eq!(caret(window), end, "starts where it was");
    slid_to_start(end, &frames(window, 160));
}

#[gpui_kit::test]
async fn a_command_entered_from_an_upper_row_slides_down_from_there(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = command_line(cx, &"word ".repeat(80));
    let end = caret(window);
    window.simulate_keystrokes("up");
    next_frame(window, 250);
    next_frame(window, 16);
    let from = caret(window);
    assert!(from.origin.y < end.origin.y);
    run_typed_command(&view, window);
    assert_eq!(caret(window), from, "starts where it was");
    let start = *frames(window, 160).last().unwrap();
    assert!(start.origin.x < from.origin.x);
    assert_eq!(start.origin.y, end.origin.y, "on the row left");
}

#[gpui_kit::test]
async fn instant_does_not_keep_the_cursor_after_enter(cx: &mut gpui_kit::TestAppContext) {
    let (view, window) = command_line(cx, "echo hello world");
    choose(window, oxide_ui::preferences::CursorMovement::Instant);
    run_typed_command(&view, window);
    assert_eq!(carets(window), [], "the command has the keyboard");
}

#[gpui_kit::test]
async fn giving_the_keyboard_elsewhere_after_enter_leaves_no_cursor(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = command_line(cx, "echo hello world");
    run_typed_command(&view, window);
    next_frame(window, 24);
    window.update(|window, cx| window.blur(cx));
    window.run_until_parked();
    assert_eq!(carets(window), []);
}

#[gpui_kit::test]
async fn typing_and_moving_by_a_word_slide(cx: &mut gpui_kit::TestAppContext) {
    let (view, window) = command_line(cx, "echo hello");
    let end = caret(window);
    window.simulate_input("!");
    window.run_until_parked();
    // The letter is in the field in the frame of the key, while the cursor is still on its way.
    assert_eq!(
        view.read_with(window, |view, cx| view.composer.read(cx).value()),
        "echo hello!"
    );
    assert_eq!(caret(window), end);
    let typed = *frames(window, 96).last().unwrap();
    assert!(typed.origin.x > end.origin.x);

    window.simulate_keystrokes(if TerminalOs::current() == TerminalOs::MacOs {
        "alt-left"
    } else {
        "ctrl-left"
    });
    window.run_until_parked();
    assert_eq!(caret(window), typed, "starts where it was");
    let word = *frames(window, 96).last().unwrap();
    assert!(word.origin.x < typed.origin.x);
}

fn choose(window: &mut Window, movement: oxide_ui::preferences::CursorMovement) {
    window.update(|_, cx| oxide_ui::preferences::set_cursor_movement(movement, cx));
    window.run_until_parked();
}

#[gpui_kit::test]
async fn snappy_takes_one_character_at_once_and_slides_on_longer_moves(
    cx: &mut gpui_kit::TestAppContext,
) {
    // The second character is two columns wide.
    let (_view, window) = command_line(cx, "echo 日");
    choose(window, oxide_ui::preferences::CursorMovement::Snappy);
    let end = caret(window);

    for keys in ["left", "right", "backspace"] {
        window.simulate_keystrokes(keys);
        window.run_until_parked();
        let at = caret(window);
        assert!(frames(window, 96).iter().all(|seen| *seen == at), "{keys}");
    }
    window.simulate_input("日");
    window.run_until_parked();
    assert!(frames(window, 96).iter().all(|seen| *seen == end), "typing");

    window.simulate_keystrokes("home");
    window.run_until_parked();
    assert_eq!(caret(window), end, "a longer move slides");
    assert!(frames(window, 160).last().unwrap().origin.x < end.origin.x);
}

/// *Elastic* stretches the bar, and slants it between rows, so what is painted is counted by its
/// colour rather than by its shape.
#[gpui_kit::test]
async fn elastic_stretches_in_place_of_the_fields_caret_and_comes_to_rest_as_it(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_view, window) = command_line(cx, &"word ".repeat(80));
    choose(window, oxide_ui::preferences::CursorMovement::Elastic);
    let end = caret(window);
    for keys in ["home", "end", "up"] {
        let from = caret(window);
        window.simulate_keystrokes(keys);
        window.run_until_parked();
        next_frame(window, 40);
        let cursor = painted_in_caret_colour(window);
        assert!(!cursor.is_empty(), "{keys}: stretched cursor on screen");
        let (left, right) = cursor
            .iter()
            .fold((f32::MAX, f32::MIN), |(left, right), part| {
                (
                    left.min(f32::from(part.left())),
                    right.max(f32::from(part.right())),
                )
            });
        assert!(right - left > 1.5 || keys == "up", "{keys}: {cursor:?}");
        // Within *Elastic*'s 240 ms, and before the field's blink hides its caret.
        next_frame(window, 200);
        next_frame(window, 16);
        let rest = caret(window);
        assert_ne!(rest, from, "{keys}");
        assert_eq!(painted_in_caret_colour(window), [rest], "{keys}: at rest");
    }
    assert!(caret(window).origin.y < end.origin.y);
}

/// Checks the frame a move is in: every letter the cursor covers is drawn again over it, in the
/// Terminal's background colour, and nothing is drawn outside the cursor. Gives how many letters
/// it covers.
#[track_caller]
fn readable_letters(view: &View, window: &mut Window, millis: u64) -> usize {
    readable(view, window, millis, &[])
}

/// As [`readable_letters`], with the `suggested` letters drawn after the typed ones.
#[track_caller]
fn readable(view: &View, window: &mut Window, millis: u64, suggested: &[(char, Painted)]) -> usize {
    PAINTED_GLYPHS.with(|glyphs| glyphs.borrow_mut().clear());
    next_frame(window, millis);
    let glyphs = PAINTED_GLYPHS.with(|glyphs| glyphs.borrow().clone());
    // At rest the cursor is the field's own, which covers letters as it always has.
    let moving = window.update(|window, cx| {
        let hidden = gpui_kit::Background::from(cx.theme().caret.opacity(0.001));
        window
            .painted_quads()
            .iter()
            .any(|quad| quad.background == hidden)
    });
    if !moving {
        assert_eq!(glyphs, []);
        return 0;
    }
    let cursor = painted_in_caret_colour(window);
    let (letters, background) = view.read_with(window, |view, cx| {
        let field = view.composer.read(cx);
        let value = field.value();
        // The width of a narrow letter, read from any one on screen.
        let column = value
            .match_indices(|letter: char| letter.is_ascii_alphanumeric())
            .find_map(|(at, _)| {
                field
                    .range_to_bounds(&(at..at + 1))
                    .filter(|area| area.size.width > px(0.) && area.size.width < px(20.))
            })
            .expect("a letter on screen")
            .size;
        let letters: Vec<(char, Painted)> = value
            .char_indices()
            .filter(|(_, letter)| !letter.is_whitespace())
            .filter_map(|(at, letter)| {
                let place = field.range_to_bounds(&(at..at))?;
                let area = gpui_kit::Bounds::new(place.origin, column);
                Some((letter, area.intersect(&field.input_bounds())))
            })
            .collect();
        (letters, OxideTheme::read(cx).palette.terminal_bg)
    });
    // A slanted cursor is painted as rows of one device pixel.
    let overlaps = |area: &Painted| area.size.width > px(0.5) && area.size.height > px(0.25);
    let holds = |outer: &Painted, inner: &Painted| {
        // Quads are painted on whole device pixels, clips are not.
        let slack = px(0.6);
        outer.left() <= inner.left() + slack
            && outer.top() <= inner.top() + slack
            && outer.right() >= inner.right() - slack
            && outer.bottom() >= inner.bottom() - slack
    };
    let mut covered = 0;
    for (letter, area) in letters.iter().chain(suggested) {
        let mut under = false;
        for part in &cursor {
            let shared = part.intersect(area);
            if !overlaps(&shared) {
                continue;
            }
            under = true;
            assert!(
                glyphs.iter().any(|(clip, _)| holds(clip, &shared)),
                "{letter:?} is hidden at {shared:?}"
            );
        }
        covered += usize::from(under);
    }
    for (clip, color) in glyphs.iter().filter(|(clip, _)| overlaps(clip)) {
        assert_eq!(*color, background);
        assert!(
            cursor.iter().any(|part| holds(part, clip)),
            "{clip:?} is outside the cursor"
        );
    }
    covered
}

#[gpui_kit::test]
async fn letters_stay_readable_under_the_cursor_on_a_wrapped_command(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = command_line(cx, &"word ".repeat(80));
    choose(window, oxide_ui::preferences::CursorMovement::Elastic);
    for keys in ["home", "end", "up", "down"] {
        window.simulate_keystrokes(keys);
        window.run_until_parked();
        let covered: usize = (0..4).map(|_| readable_letters(&view, window, 24)).sum();
        assert!(covered > 0, "{keys}");
        next_frame(window, 250);
        next_frame(window, 16);
    }
}

#[gpui_kit::test]
async fn letters_stay_readable_on_several_lines_with_wide_characters(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = command_line(cx, "echo 日本語 和 abc\ncat 漢字漢字 one two\nls 日本");
    for movement in [
        oxide_ui::preferences::CursorMovement::Elastic,
        oxide_ui::preferences::CursorMovement::Smooth,
        oxide_ui::preferences::CursorMovement::Snappy,
    ] {
        choose(window, movement);
        let mut covered = 0;
        for keys in ["up", "home", "down", "end", "up", "down"] {
            window.simulate_keystrokes(keys);
            window.run_until_parked();
            for _ in 0..4 {
                covered += readable_letters(&view, window, 24);
            }
            next_frame(window, 250);
            next_frame(window, 16);
        }
        assert!(covered > 0, "{movement:?}");
    }
}

#[gpui_kit::test]
async fn letters_stay_readable_when_the_command_line_is_scrolled(
    cx: &mut gpui_kit::TestAppContext,
) {
    let lines: Vec<String> = (0..14).map(|line| format!("echo line {line}")).collect();
    let (view, window) = command_line(cx, &lines.join("\n"));
    // The field scrolls to its cursor once the cursor moves.
    window.simulate_keystrokes("left right");
    window.run_until_parked();
    next_frame(window, 100);
    let scrolled = view.read_with(window, |view, cx| view.composer.read(cx).scroll_offset().y);
    assert!(scrolled < px(0.), "{scrolled:?}");
    choose(window, oxide_ui::preferences::CursorMovement::Elastic);
    let mut covered = 0;
    // `a_move_that_scrolls_the_field_puts_the_cursor_in_place_at_once` covers where it goes.
    for keys in [
        "home", "end", "up", "up", "up", "up", "up", "up", "up", "up", "up",
    ] {
        window.simulate_keystrokes(keys);
        window.run_until_parked();
        for _ in 0..3 {
            covered += readable_letters(&view, window, 24);
        }
        next_frame(window, 250);
        next_frame(window, 16);
    }
    assert!(covered > 0);
}

/// How far down its text the command line's field is scrolled.
fn scrolled(view: &View, window: &mut Window) -> gpui_kit::Pixels {
    view.read_with(window, |view, cx| view.composer.read(cx).scroll_offset().y)
}

/// A command line of more rows than its field shows, scrolled to its end, where the cursor is.
fn scrolled_command_line(cx: &mut gpui_kit::TestAppContext) -> (View, &mut Window) {
    let lines: Vec<String> = (0..14).map(|line| format!("echo line {line}")).collect();
    let (view, window) = command_line(cx, &lines.join("\n"));
    // The field scrolls to its cursor once the cursor moves.
    window.simulate_keystrokes("left right");
    window.run_until_parked();
    next_frame(window, 100);
    assert!(scrolled(&view, window) < px(0.), "the field is scrolled");
    (view, window)
}

/// Presses `keys`. A move that scrolls the field leaves the cursor where it arrives in every
/// frame; one that does not starts from where the cursor was. Returns whether it scrolled.
#[track_caller]
fn press(view: &View, window: &mut Window, keys: &str) -> bool {
    let from = caret(window);
    let offset = scrolled(view, window);
    window.simulate_keystrokes(keys);
    window.run_until_parked();
    let shown = caret(window);
    let did_scroll = scrolled(view, window) != offset;
    if did_scroll {
        let seen = frames(window, 256);
        assert_eq!(seen, vec![shown; seen.len()], "{keys} scrolled: no slide");
    } else {
        assert_eq!(shown, from, "{keys} did not scroll: starts where it was");
        // *Elastic* stretches and slants the cursor, so it is found by its colour.
        for _ in 0..32 {
            next_frame(window, 8);
            assert_ne!(painted_in_caret_colour(window), [], "{keys}");
        }
    }
    did_scroll
}

#[gpui_kit::test]
async fn a_move_that_scrolls_the_field_puts_the_cursor_in_place_at_once(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = scrolled_command_line(cx);
    let (first, last) = if TerminalOs::current() == TerminalOs::MacOs {
        ("cmd-up", "cmd-down")
    } else {
        ("ctrl-home", "ctrl-end")
    };
    for movement in [
        oxide_ui::preferences::CursorMovement::Smooth,
        oxide_ui::preferences::CursorMovement::Elastic,
        oxide_ui::preferences::CursorMovement::Snappy,
    ] {
        choose(window, movement);
        assert!(press(&view, window, first), "{movement:?}: up to the top");
        assert!(press(&view, window, last), "{movement:?}: down to the end");
        // By one row at a time, past either edge.
        let up = (0..13).filter(|_| press(&view, window, "up")).count();
        assert!(up > 0, "{movement:?}");
        let down = (0..13).filter(|_| press(&view, window, "down")).count();
        assert!(down > 0, "{movement:?}");
        press(&view, window, "end");
    }
}

#[gpui_kit::test]
async fn a_row_added_past_the_last_one_shown_puts_the_cursor_in_place(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = scrolled_command_line(cx);
    assert!(press(&view, window, "shift-enter"));
}

#[gpui_kit::test]
async fn a_move_in_a_scrolled_field_that_does_not_scroll_slides(cx: &mut gpui_kit::TestAppContext) {
    let (view, window) = scrolled_command_line(cx);
    let end = caret(window);
    assert!(!press(&view, window, "home"));
    assert!(caret(window).origin.x < end.origin.x);
    window.simulate_keystrokes("end");
    window.run_until_parked();
    let seen = frames(window, 96);
    assert_ne!(seen.first(), seen.last(), "it slides");
}

#[gpui_kit::test]
async fn the_wheel_during_a_move_puts_the_cursor_in_place(cx: &mut gpui_kit::TestAppContext) {
    let (view, window) = scrolled_command_line(cx);
    // A row that stays on screen when the wheel scrolls.
    for _ in 0..3 {
        assert!(!press(&view, window, "up"));
    }
    let at_end = caret(window);
    window.simulate_keystrokes("home");
    next_frame(window, 24);
    assert!(caret(window).origin.x < at_end.origin.x);
    let offset = scrolled(&view, window);
    window.simulate_event(ScrollEvent {
        position: at_end.origin,
        delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(20.))),
        ..Default::default()
    });
    window.run_until_parked();
    let shown = caret(window);
    assert_ne!(
        scrolled(&view, window),
        offset,
        "the wheel scrolled the field"
    );
    let seen = frames(window, 96);
    assert_eq!(seen, vec![shown; seen.len()], "no slide");
}

/// Checks the cursor stays where it is for the frames a slide would take.
#[track_caller]
fn stays(window: &mut Window) -> Painted {
    let at = caret(window);
    let seen = frames(window, 256);
    assert_eq!(seen, vec![at; seen.len()], "no slide");
    at
}

#[gpui_kit::test]
async fn a_command_line_that_moves_takes_its_cursor_with_it_at_once(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_view, window) = command_line(cx, "echo hello world");
    let end = caret(window);
    let size = window.update(|window, _| window.viewport_size());
    // At rest: the command line is at the bottom of the window, so it moves with it.
    window.simulate_resize(gpui_kit::size(size.width, size.height - px(100.)));
    window.run_until_parked();
    let up = stays(window);
    assert_eq!(
        up,
        Painted::new(point(end.origin.x, end.origin.y - px(100.)), end.size)
    );

    // In the middle of a slide, down and then narrower.
    for to in [size, gpui_kit::size(size.width - px(200.), size.height)] {
        window.simulate_keystrokes("home");
        next_frame(window, 24);
        window.simulate_resize(to);
        window.run_until_parked();
        let home = stays(window);
        assert!(home.origin.x < end.origin.x);
        window.simulate_keystrokes("end");
        next_frame(window, 250);
        next_frame(window, 16);
    }
}

#[gpui_kit::test]
async fn typing_onto_a_new_row_slides_as_the_command_line_grows_upwards(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = command_line(cx, "echo");
    let top = |view: &View, window: &mut Window| {
        view.read_with(window, |view, cx| {
            view.composer.read(cx).input_bounds().top()
        })
    };
    let was = top(&view, window);
    window.simulate_keystrokes("shift-enter");
    window.run_until_parked();
    let first = caret(window);
    assert!(top(&view, window) < was, "the field grew upwards");
    assert_ne!(frames(window, 96).last(), Some(&first), "it slides");
}

#[gpui_kit::test]
async fn coming_back_to_the_window_shows_the_cursor_in_place(cx: &mut gpui_kit::TestAppContext) {
    let (_view, window) = command_line(cx, "echo hello world");
    let end = caret(window);
    window.simulate_keystrokes("home");
    next_frame(window, 24);
    window.deactivate_window();
    window.run_until_parked();
    window.update(|window, _| window.activate_window());
    window.run_until_parked();
    // The field shows its caret again once its blink restarts.
    next_frame(window, 1);
    assert!(stays(window).origin.x < end.origin.x);
}

#[gpui_kit::test]
async fn the_history_search_taking_the_keyboard_mid_slide_brings_the_cursor_back_in_place(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = command_line(cx, "echo hello world");
    let end = caret(window);
    window.simulate_keystrokes("home");
    next_frame(window, 24);
    window.update(|window, cx| view.update(cx, |view, cx| view.open_history_modal(window, cx)));
    window.run_until_parked();
    // Its own field draws the only cursor, and not on the command line.
    next_frame(window, 1);
    for _ in 0..32 {
        next_frame(window, 8);
        let shown = carets(window);
        assert!(
            shown.iter().all(|at| at.origin.y < end.origin.y),
            "{shown:?}"
        );
    }
    window.simulate_keystrokes("escape");
    window.run_until_parked();
    next_frame(window, 1);
    let back = stays(window);
    assert_eq!(back.origin.y, end.origin.y);
    assert!(back.origin.x < end.origin.x);
}

#[gpui_kit::test]
async fn an_edit_during_a_move_leaves_no_old_letters(cx: &mut gpui_kit::TestAppContext) {
    let (view, window) = command_line(cx, "echo hello world");
    choose(window, oxide_ui::preferences::CursorMovement::Elastic);
    window.simulate_keystrokes("home");
    window.run_until_parked();
    assert!(readable_letters(&view, window, 24) > 0);
    // Every letter after the new one is a column further on.
    window.simulate_input("x");
    window.run_until_parked();
    assert!(readable_letters(&view, window, 8) > 0);
    window.simulate_keystrokes("delete delete delete");
    window.run_until_parked();
    readable_letters(&view, window, 8);
}

#[gpui_kit::test]
async fn the_suggestions_letters_stay_readable_under_the_cursor(cx: &mut gpui_kit::TestAppContext) {
    let typed = "word ".repeat(60);
    let (view, window) = command_line(cx, &format!("{typed}hello"));
    view.update(window, |view, _| {
        view.model.history = vec![CommandHistory {
            command: format!("{typed}hello world"),
            at: 100,
            exit_code: Some(0),
        }];
    });
    choose(window, oxide_ui::preferences::CursorMovement::Elastic);
    window.simulate_keystrokes(if TerminalOs::current() == TerminalOs::MacOs {
        "alt-backspace"
    } else {
        "ctrl-backspace"
    });
    window.run_until_parked();
    assert_eq!(
        view.read_with(window, |view, cx| view.composer.read(cx).value()),
        typed
    );
    // The deleted word is back, as the suggestion, where the cursor is passing.
    let suggested = view.read_with(window, |view, cx| {
        let field = view.composer.read(cx);
        let column = field.range_to_bounds(&(0..1)).expect("laid out").size;
        let start = field
            .range_to_bounds(&(typed.len()..typed.len()))
            .expect("laid out")
            .origin;
        "hello world"
            .chars()
            .enumerate()
            .filter(|(_, letter)| !letter.is_whitespace())
            .map(|(at, letter)| {
                let place = point(start.x + column.width * at as f32, start.y);
                (letter, gpui_kit::Bounds::new(place, column))
            })
            .collect::<Vec<_>>()
    });
    let typed_only = typed
        .chars()
        .filter(|letter| !letter.is_whitespace())
        .count();
    assert!(typed_only > 0);
    let covered: usize = (0..4)
        .map(|_| readable(&view, window, 16, &suggested))
        .sum();
    assert!(covered > 0);
}

#[gpui_kit::test]
async fn a_slide_on_a_long_command_reads_only_the_rows_on_screen(
    cx: &mut gpui_kit::TestAppContext,
) {
    // Many lines, and one line that wraps into many rows.
    for text in ["echo one two\n".repeat(400), "word ".repeat(2000)] {
        let (view, window) = command_line(cx, &text);
        // The field scrolls to its cursor once the cursor moves.
        window.simulate_keystrokes("left right");
        window.run_until_parked();
        next_frame(window, 100);
        let on_screen = view.read_with(window, |view, cx| {
            let field = view.composer.read(cx);
            let line = field.line_height().expect("laid out");
            (field.input_bounds().size.height / line).ceil() as usize
        });
        ROWS_READ.set(0);

        window.simulate_keystrokes("left");
        window.run_until_parked();

        let read = ROWS_READ.get();
        assert!(
            (1..=on_screen + 1).contains(&read),
            "{read} rows read for {on_screen} on screen"
        );
    }
}
