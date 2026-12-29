//! The cursor's slide in a program: when it moves, when it jumps and what it draws on its way.

use gpui_kit::prelude::FluentBuilder as _;
use oxide_ui::preferences::{CursorMovement, set_cursor_movement};

use super::*;
use crate::cursor_view::{PAINTED_GLYPHS, painted_in_cursor_color};

const PLACES: [CursorPlace; 2] = [CursorPlace::FullScreen, CursorPlace::RunningBlock];

type Window = gpui_kit::VisualTestContext;
type View = Entity<TerminalSessionView>;
type Painted = gpui_kit::Bounds<gpui_kit::Pixels>;

/// A Terminal showing `output` from a program, with the keyboard in it.
fn program<'a>(
    cx: &'a mut gpui_kit::TestAppContext,
    place: CursorPlace,
    output: &str,
) -> (View, &'a mut Window) {
    let (view, window) = hosted_view(cx);
    show_program(place, &view, window, output);
    window.update(|window, cx| {
        view.update(cx, |view, cx| view.focus_handle.focus(window, cx));
    });
    window.run_until_parked();
    measure_cell(&view, window);
    (view, window)
}

/// Keeps the exact width of a cell, which rows drawn from whole pixels do not show, and leaves
/// the cursor where it was.
fn measure_cell(view: &View, window: &mut Window) {
    let shown = cursor(window);
    answer(view, window, "\x1b[41G");
    let far = cursor(window);
    answer(view, window, "\x1b[1G");
    let near = cursor(window);
    CELL_WIDTH.set(f32::from(far.origin.x - near.origin.x) / 40.);
    let col = (f32::from(shown.origin.x - near.origin.x) / CELL_WIDTH.get()).round() as u16;
    answer(view, window, &format!("\x1b[{}G", col + 1));
}

thread_local! {
    static CELL_WIDTH: Cell<f32> = const { Cell::new(0.) };
}

/// Feeds output and draws it at once, without letting any time pass.
fn answer(view: &View, window: &mut Window, bytes: &str) {
    view.update(window, |view, cx| {
        view.process_pty_bytes(bytes.as_bytes(), cx);
        // Not held back to the next frame.
        view._notify_coalesce_task = None;
        cx.notify();
    });
    window.run_until_parked();
}

/// The cursor's painted left edge, in cells right of `start`.
fn columns_from(window: &mut Window, start: Painted) -> f32 {
    f32::from(cursor(window).origin.x - start.origin.x) / CELL_WIDTH.get()
}

fn cursor(window: &mut Window) -> Painted {
    let cursor = painted_cursor(window);
    assert_eq!(cursor.len(), 1, "one cursor: {cursor:?}");
    cursor[0]
}

/// Whether the cursor is drawn `columns` right of `start` and asks for no more frames.
#[track_caller]
fn assert_in_place(window: &mut Window, start: Painted, columns: f32) {
    let at = columns_from(window, start);
    assert!((at - columns).abs() < 0.2, "at {at}, not {columns}");
    assert_eq!(next_frame(window, 16), 0, "no frame at rest");
}

#[gpui_kit::test]
async fn a_move_that_follows_a_key_slides_for_80_ms(cx: &mut gpui_kit::TestAppContext) {
    for place in PLACES {
        let (view, window) = program(cx, place, "abcdefghij");
        let start = cursor(window);

        window.simulate_keystrokes("home");
        answer(&view, window, "\r");
        assert_eq!(
            columns_from(window, start),
            0.,
            "{place:?} starts where it was"
        );
        let (layouts, paints, _) = frames_drawn();

        assert_eq!(next_frame(window, 40), 1, "{place:?}");
        let halfway = columns_from(window, start);
        // 0.8 of the way after half the time.
        assert!((halfway + 8.).abs() < 0.3, "{place:?}: {halfway}");

        next_frame(window, 40);
        assert_in_place(window, start, -10.);
        let (layouts_after, paints_after, _) = frames_drawn();
        assert_eq!(
            (layouts_after, paints_after),
            (layouts, paints),
            "{place:?}: the slide does not paint the text"
        );
    }
}

#[gpui_kit::test]
async fn a_second_move_goes_on_from_where_the_cursor_is(cx: &mut gpui_kit::TestAppContext) {
    let (view, window) = program(cx, CursorPlace::FullScreen, "abcdefghij");
    let start = cursor(window);
    window.simulate_keystrokes("home");
    answer(&view, window, "\r");
    next_frame(window, 40);
    let shown = cursor(window);

    window.simulate_keystrokes("end");
    answer(&view, window, "\x1b[11G");
    assert_eq!(cursor(window), shown);
    next_frame(window, 80);
    assert_in_place(window, start, 0.);
}

#[gpui_kit::test]
async fn output_that_arrives_on_its_own_moves_the_cursor_at_once(
    cx: &mut gpui_kit::TestAppContext,
) {
    for place in PLACES {
        let (view, window) = program(cx, place, "abcdefghij");
        let start = cursor(window);

        answer(&view, window, "\x1b[4D");
        assert_in_place(window, start, -4.);

        // A key long ago does not count.
        window.simulate_keystrokes("left");
        window.executor().advance_clock(Duration::from_millis(151));
        answer(&view, window, "\x1b[4D");
        assert_in_place(window, start, -8.);

        // Nor does the pointer passing over.
        window.simulate_mouse_move(start.origin, None, gpui_kit::Modifiers::none());
        answer(&view, window, "\x1b[C");
        assert_in_place(window, start, -7.);
    }
}

#[gpui_kit::test]
async fn a_paste_a_click_a_drop_and_tab_let_the_next_move_slide(cx: &mut gpui_kit::TestAppContext) {
    let (view, window) = program(cx, CursorPlace::FullScreen, "abcdefghij");
    let start = cursor(window);
    type Input = fn(&View, &mut Window);
    let inputs: [(&str, Input); 5] = [
        ("paste", |view, window| {
            window.update(|window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("x".into()));
                view.update(cx, |view, cx| view.paste_from_clipboard(window, cx, false));
            });
        }),
        ("left click", |_, window| {
            window.simulate_click(point(px(300.), px(300.)), gpui_kit::Modifiers::none());
        }),
        ("middle click", |_, window| {
            window.simulate_mouse_down(
                point(px(300.), px(300.)),
                MouseButton::Middle,
                gpui_kit::Modifiers::none(),
            );
        }),
        ("drop", |view, window| {
            window.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.insert_dropped_paths(&[PathBuf::from("/tmp/x")], window, cx);
                });
            });
        }),
        ("tab", |_, window| window.simulate_keystrokes("tab")),
    ];
    for (name, input) in inputs {
        answer(&view, window, "\x1b[11G");
        window.executor().advance_clock(Duration::from_millis(200));
        next_frame(window, 100);
        input(&view, window);
        window.run_until_parked();
        answer(&view, window, "\x1b[1G");
        assert_eq!(columns_from(window, start), 0., "{name} slides");
        next_frame(window, 100);
        assert_in_place(window, start, -10.);
    }
}

#[gpui_kit::test]
async fn reduced_motion_and_instant_move_at_once(cx: &mut gpui_kit::TestAppContext) {
    let (view, window) = program(cx, CursorPlace::FullScreen, "abcdefghij");
    let start = cursor(window);

    window.update(|_, cx| cx.set_reduce_motion(true));
    window.simulate_keystrokes("left");
    answer(&view, window, "\x1b[4D");
    assert_in_place(window, start, -4.);
    window.update(|_, cx| cx.set_reduce_motion(false));

    // The setting is followed by a Terminal that is already open.
    window.update(|_, cx| set_cursor_movement(CursorMovement::Instant, cx));
    window.simulate_keystrokes("left");
    answer(&view, window, "\x1b[4D");
    assert_in_place(window, start, -8.);

    window.update(|_, cx| set_cursor_movement(CursorMovement::Smooth, cx));
    window.simulate_keystrokes("right");
    answer(&view, window, "\x1b[8C");
    // The first frame after Instant has nowhere to slide from.
    next_frame(window, 100);
    window.simulate_keystrokes("left");
    answer(&view, window, "\x1b[4D");
    assert!(next_frame(window, 40) > 0, "slides again");
}

/// Makes a move that would slide, after `change`, and expects the cursor in place.
fn moves_at_once(
    cx: &mut gpui_kit::TestAppContext,
    name: &str,
    place: CursorPlace,
    change: impl FnOnce(&View, &mut Window),
) {
    let (view, window) = program(cx, place, "abcdefghij");
    window.simulate_keystrokes("left");
    change(&view, window);
    let drawn = cursor(window);
    assert_eq!(
        next_frame(window, 16),
        0,
        "{name}: still moving at {drawn:?}"
    );
    assert_eq!(cursor(window), drawn, "{name}");
}

#[gpui_kit::test]
async fn anything_but_the_cell_changing_puts_the_cursor_in_place(
    cx: &mut gpui_kit::TestAppContext,
) {
    for (name, bytes) in [
        ("erase display", "\x1b[H\x1b[2Jabc"),
        ("erase display, private", "\x1b[?2J\x1b[Habc"),
        ("full reset", "\x1bc\x1b[?1049habc"),
        ("alternate screen", "\x1b[?1049l\x1b[?1049h\x1b[1;4H"),
        ("shape alone", "\x1b[6 q"),
    ] {
        moves_at_once(cx, name, CursorPlace::FullScreen, |view, window| {
            if name == "alternate screen" {
                answer(view, window, "\x1b[?1049l");
                answer(view, window, "\x1b[?1049h\x1b[1;4H");
            } else {
                answer(view, window, bytes);
            }
        });
    }
    moves_at_once(
        cx,
        "erase split over two reads",
        CursorPlace::FullScreen,
        |view, window| {
            feed(view, window, "\x1b[2");
            answer(view, window, "J\x1b[1;4H");
        },
    );
    // A shell clearing the screen, on the main screen.
    moves_at_once(
        cx,
        "erase in a running block",
        CursorPlace::RunningBlock,
        |view, window| answer(view, window, "\x1b[H\x1b[2J\x1b[3Jabc"),
    );
    moves_at_once(cx, "resize", CursorPlace::FullScreen, |view, window| {
        window.simulate_resize(gpui_kit::size(px(700.), px(500.)));
        window.run_until_parked();
        answer(view, window, "\x1b[1;4H");
    });
    moves_at_once(cx, "font size", CursorPlace::FullScreen, |view, window| {
        window.update(|_, cx| {
            let mut appearance = OxideTheme::read(cx).appearance.clone();
            appearance.typography.terminal.size += 2;
            oxide_ui::theme::apply_theme(appearance, cx);
        });
        window.run_until_parked();
        answer(view, window, "\x1b[1;4H");
    });
    moves_at_once(
        cx,
        "scrolling",
        CursorPlace::RunningBlock,
        |view, window| {
            answer(view, window, "\r\n\r\nabc");
        },
    );
}

#[gpui_kit::test]
async fn a_terminal_shown_again_has_its_cursor_in_place(cx: &mut gpui_kit::TestAppContext) {
    struct Host {
        view: View,
        shown: bool,
    }
    impl Render for Host {
        fn render(&mut self, _: &mut gpui_kit::Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .when(self.shown, |host| host.child(self.view.clone()))
        }
    }
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
    cx.update(|cx| crate::init_app(&core, UiStorage::in_memory(), cx));
    let (host, window) = cx.add_window_view(|window, cx| Host {
        view: cx.new(|cx| {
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
        }),
        shown: true,
    });
    let view = host.read_with(window, |host, _| host.view.clone());
    draw(&view, window, "\x1b[?1049habcdefghij");
    measure_cell(&view, window);
    let start = cursor(window);
    let show = |window: &mut Window, shown| {
        host.update(window, |host, cx| {
            host.shown = shown;
            cx.notify();
        });
        window.run_until_parked();
    };

    show(window, false);
    window.update(|window, cx| {
        view.update(cx, |view, cx| view.note_user_input(cx));
        window.refresh();
    });
    feed(&view, window, "\r");
    show(window, true);
    assert_in_place(window, start, -10.);
}

#[gpui_kit::test]
async fn a_cursor_hidden_around_a_move_keeps_sliding_without_a_flash(
    cx: &mut gpui_kit::TestAppContext,
) {
    for place in PLACES {
        let (view, window) = program(cx, place, "abcdefghij");
        let start = cursor(window);
        window.simulate_keystrokes("home");

        // The program paints elsewhere with the cursor hidden, in one read, and shows it at its
        // place in the next.
        answer(&view, window, "\x1b[?25l\x1b[1;5Hz");
        assert_eq!(columns_from(window, start), 0., "{place:?}: no flash");
        answer(&view, window, "\x1b[1G\x1b[?25h");
        assert_eq!(columns_from(window, start), 0., "{place:?}");
        next_frame(window, 30);
        let halfway = columns_from(window, start);
        assert!(halfway < -1. && halfway > -9., "{place:?}: {halfway}");

        // Hidden and shown again in the middle of the slide, it goes on.
        answer(&view, window, "\x1b[?25l");
        assert!(columns_from(window, start) <= halfway, "{place:?}");
        answer(&view, window, "\x1b[?25h");
        next_frame(window, 60);
        assert_in_place(window, start, -10.);
    }
}

#[gpui_kit::test]
async fn a_cursor_that_stays_hidden_is_not_shown(cx: &mut gpui_kit::TestAppContext) {
    for place in PLACES {
        let (view, window) = program(cx, place, "abcdefghij");
        window.simulate_keystrokes("home");
        answer(&view, window, "\x1b[?25l\r");

        next_frame(window, 60);

        assert_eq!(painted_cursor(window), [], "{place:?}");
        assert_eq!(next_frame(window, 16), 0, "{place:?}");
    }
}

#[gpui_kit::test]
async fn a_resting_cursor_the_program_hides_on_its_own_is_gone_at_once(
    cx: &mut gpui_kit::TestAppContext,
) {
    for place in PLACES {
        let (view, window) = program(cx, place, "abcdefghij");

        answer(&view, window, "\x1b[?25l");

        assert_eq!(painted_cursor(window), [], "{place:?}");
        assert_eq!(next_frame(window, 16), 0, "{place:?}");
    }
}

#[gpui_kit::test]
async fn a_held_cursor_whose_row_goes_into_the_scrollback_is_not_shown(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = program(cx, CursorPlace::RunningBlock, &"r\r\n".repeat(200));
    answer(&view, window, "\x1b[5;1H");
    // Scrolled up a little, so the view stays put while output goes on below.
    let cursor_at_the_tail = cursor(window);
    window.simulate_event(ScrollEvent {
        position: cursor_at_the_tail.origin,
        delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(24.))),
        ..Default::default()
    });
    window.run_until_parked();
    assert_ne!(cursor(window), cursor_at_the_tail, "scrolled");
    window.update(|_, cx| view.read(cx).note_user_input(cx));

    answer(&view, window, &format!("\x1b[?25l{}", "x\r\n".repeat(300)));

    assert_eq!(painted_cursor(window), []);
}

#[gpui_kit::test]
async fn a_moving_block_draws_the_letters_it_covers_in_the_inverse_colour(
    cx: &mut gpui_kit::TestAppContext,
) {
    for theme in ["Oxide Dark", "Oxide Light"] {
        let (view, window) = program(cx, CursorPlace::FullScreen, "abcdefghij");
        window.update(|_, cx| {
            let mut appearance = OxideTheme::read(cx).appearance.clone();
            appearance.theme_name = theme.into();
            oxide_ui::theme::apply_theme(appearance, cx);
        });
        answer(&view, window, "\x1b[1;10H");
        let start = cursor(window);
        window.simulate_keystrokes("home");
        answer(&view, window, "\r");
        let (_, paints, _) = frames_drawn();

        next_frame(window, 20);

        let moving = cursor(window);
        let inverse = window.update(|_, cx| OxideTheme::read(cx).palette.terminal_bg);
        let glyphs = PAINTED_GLYPHS.with(|glyphs| glyphs.borrow().clone());
        let covered: gpui_kit::Pixels = glyphs
            .iter()
            .map(|(clip, _)| clip.size.width)
            .fold(px(0.), |sum, width| sum + width);
        assert!(
            (f32::from(covered) - f32::from(moving.size.width)).abs() < 0.5,
            "{theme}: {glyphs:?} cover {moving:?}"
        );
        for (clip, color) in &glyphs {
            assert_eq!(*color, inverse, "{theme}");
            assert!(
                clip.left() >= moving.left() - px(0.5) && clip.right() <= moving.right() + px(0.5),
                "{theme}: only the covered part, {clip:?} of {moving:?}"
            );
        }
        assert!(moving.origin.x < start.origin.x, "{theme}");
        assert_eq!(frames_drawn().1, paints, "{theme}: the text is not painted");
    }
}

#[gpui_kit::test]
async fn bar_and_underline_cursors_slide_too(cx: &mut gpui_kit::TestAppContext) {
    for style in ["\x1b[6 q", "\x1b[4 q"] {
        let (view, window) = program(cx, CursorPlace::FullScreen, "abcdefghij");
        answer(&view, window, style);
        let start = cursor(window);
        window.simulate_keystrokes("home");
        answer(&view, window, "\r");

        next_frame(window, 40);
        let moving = cursor(window);
        assert_eq!(moving.size, start.size, "{style:?}");
        assert!(moving.origin.x < start.origin.x, "{style:?}");
        next_frame(window, 40);
        assert_eq!(cursor(window).size, start.size, "{style:?}");
    }
}

#[gpui_kit::test]
async fn newer_text_is_never_under_an_older_cursor(cx: &mut gpui_kit::TestAppContext) {
    for place in PLACES {
        let (view, window) = program(cx, place, "abcdef");
        let start = cursor(window);
        // Its redraw is held back to the next frame.
        view.update(window, |view, cx| {
            view.last_output_notify = Some(Instant::now());
            view.process_pty_bytes(b"\x1b[4D", cx);
        });
        assert_eq!(cursor(window), start, "{place:?}: the redraw is pending");

        // Something else rebuilds the Terminal's view first, and with it the text: the view
        // reads the command line, whose value changes here.
        let paints = frames_drawn().1;
        window.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer
                    .update(cx, |input, cx| input.set_value("zz", window, cx));
            });
        });
        window.run_until_parked();

        assert!(
            frames_drawn().1 > paints,
            "{place:?}: the text is painted again"
        );
        let at = columns_from(window, start);
        assert!((at + 4.).abs() < 0.2, "{place:?}: the cursor is at {at}");
    }
}

#[gpui_kit::test]
async fn snappy_crosses_a_wide_character_at_once_and_slides_further(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, window) = program(cx, CursorPlace::FullScreen, "ab漢cd");
    window.update(|_, cx| set_cursor_movement(CursorMovement::Snappy, cx));
    // Back to the first column, two cells a move.
    answer(&view, window, "\x1b[1G");
    let start = cursor(window);
    for (name, key, output, column) in [
        ("to the wide character", "end", "\x1b[3G", None),
        ("right over it", "right", "\x1b[5G", Some(4.)),
        ("left over it", "left", "\x1b[3G", Some(2.)),
        ("to the end", "end", "\x1b[7G", None),
        ("typing one", "x", "字", Some(8.)),
        ("deleting it", "backspace", "\x1b[2D\x1b[K", Some(6.)),
    ] {
        window.simulate_keystrokes(key);
        answer(&view, window, output);
        match column {
            Some(column) => {
                let at = columns_from(window, start);
                assert!((at - column).abs() < 0.2, "{name}: at {at}, not {column}");
                assert_eq!(next_frame(window, 16), 0, "{name}");
            }
            // Two narrow characters and four columns both slide.
            None => {
                assert_eq!(next_frame(window, 56), 1, "{name}");
                next_frame(window, 100);
            }
        }
    }
}

#[gpui_kit::test]
async fn a_slanted_cursor_and_its_letters_have_the_same_outline(cx: &mut gpui_kit::TestAppContext) {
    for theme in ["Oxide Dark", "Oxide Light"] {
        // Letters wherever the cursor can pass.
        let rows = vec!["m".repeat(60); 12].join("\r\n");
        let (view, window) = program(cx, CursorPlace::FullScreen, &rows);
        window.update(|_, cx| {
            let mut appearance = OxideTheme::read(cx).appearance.clone();
            appearance.theme_name = theme.into();
            oxide_ui::theme::apply_theme(appearance, cx);
            set_cursor_movement(CursorMovement::Elastic, cx);
        });
        answer(&view, window, "\x1b[1;1H");
        let (_, paints, _) = frames_drawn();
        window.simulate_keystrokes("end");
        answer(&view, window, "\x1b[10;40H");
        let paints = paints.max(frames_drawn().1);

        next_frame(window, 40);

        let outline = painted_cursor(window);
        let lefts: Vec<_> = outline.iter().map(|band| band.left()).collect();
        assert!(
            lefts.first() < lefts.last(),
            "{theme}: the outline slants: {lefts:?}"
        );
        let glyphs = PAINTED_GLYPHS.with(|glyphs| glyphs.borrow().clone());
        let inverse = window.update(|_, cx| OxideTheme::read(cx).palette.terminal_bg);
        let area = |bounds: &Painted| {
            f32::from(bounds.size.width).max(0.) * f32::from(bounds.size.height).max(0.)
        };
        let mut lettered = 0.;
        for (clip, color) in &glyphs {
            assert_eq!(*color, inverse, "{theme}");
            lettered += area(clip);
            let inside: f32 = outline.iter().map(|band| area(&band.intersect(clip))).sum();
            assert!(
                (inside - area(clip)).abs() < 0.5,
                "{theme}: {clip:?} leaves the outline"
            );
        }
        let filled: f32 = outline.iter().map(area).sum();
        assert!(
            (lettered - filled).abs() < 0.02 * filled,
            "{theme}: letters cover {lettered} of {filled}"
        );
        assert_eq!(frames_drawn().1, paints, "{theme}: the text is not painted");
    }
}

#[gpui_kit::test]
async fn a_stretched_bar_or_underline_leaves_the_letters_it_covers_readable(
    cx: &mut gpui_kit::TestAppContext,
) {
    for style in ["\x1b[6 q", "\x1b[4 q"] {
        let rows = vec!["m".repeat(60); 12].join("\r\n");
        let (view, window) = program(cx, CursorPlace::FullScreen, &rows);
        window.update(|_, cx| set_cursor_movement(CursorMovement::Elastic, cx));
        answer(&view, window, &format!("{style}\x1b[1;1H"));
        window.executor().advance_clock(Duration::from_millis(300));
        next_frame(window, 100);
        window.simulate_keystrokes("end");
        answer(&view, window, "\x1b[10;40H");

        next_frame(window, 40);

        let glyphs = PAINTED_GLYPHS.with(|glyphs| glyphs.borrow().clone());
        let inverse = window.update(|_, cx| OxideTheme::read(cx).palette.terminal_bg);
        assert!(!glyphs.is_empty(), "{style:?}");
        assert!(
            glyphs.iter().all(|(_, color)| *color == inverse),
            "{style:?}"
        );
    }
}

/// The rectangle around everything the cursor painted, on a full screen, where nothing else
/// has its colour.
fn outline(window: &mut Window) -> Painted {
    painted_in_cursor_color(window)
        .into_iter()
        .reduce(|all, part| all.union(&part))
        .expect("a cursor")
}

#[gpui_kit::test]
async fn every_shape_travels_and_rests_with_elastic_and_snappy(cx: &mut gpui_kit::TestAppContext) {
    let movements = [CursorMovement::Elastic, CursorMovement::Snappy];
    // A block, a bar and an underline.
    for style in ["\x1b[2 q", "\x1b[6 q", "\x1b[4 q"] {
        for movement in movements {
            let (view, window) = program(cx, CursorPlace::FullScreen, "abcdefghij");
            window.update(|_, cx| set_cursor_movement(movement, cx));
            answer(&view, window, &format!("{style}\x1b[3;11H"));
            // Along the row, down the column, across both.
            for to in ["\x1b[3;31H", "\x1b[12;31H", "\x1b[3;11H"] {
                window.executor().advance_clock(Duration::from_millis(300));
                next_frame(window, 100);
                let start = outline(window);
                window.simulate_keystrokes("end");
                answer(&view, window, to);
                assert_eq!(outline(window), start, "{movement:?} {style:?} {to:?}");

                assert!(next_frame(window, 30) > 0, "{movement:?} {style:?} {to:?}");
                let moving = outline(window);
                assert_ne!(moving, start, "{movement:?} {style:?} {to:?}");

                next_frame(window, 220);
                assert_eq!(next_frame(window, 16), 0, "{movement:?} {style:?} {to:?}");
                assert_eq!(painted_in_cursor_color(window).len(), 1);
                assert_eq!(cursor(window).size, start.size, "{movement:?} {style:?}");
            }
        }
    }
}
