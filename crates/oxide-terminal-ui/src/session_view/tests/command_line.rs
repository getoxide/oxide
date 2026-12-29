//! The command line's slide: one cursor in every frame, drawn by the field at rest and by Oxide
//! while it moves.

use gpui_kit::component::ActiveTheme as _;

use super::*;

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

/// The cursors painted in the last frame: the thin upright quads in the field's caret colour.
fn carets(window: &mut Window) -> Vec<Painted> {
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
            .filter(|quad| quad.size.width < px(4.) && quad.size.height > px(8.))
            .collect()
    })
}

#[track_caller]
fn caret(window: &mut Window) -> Painted {
    let carets = carets(window);
    assert_eq!(carets.len(), 1, "one cursor: {carets:?}");
    carets[0]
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
