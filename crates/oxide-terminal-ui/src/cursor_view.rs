//! The Terminal cursor, drawn by a view of its own above the text grid.
//!
//! The grid draws the text and publishes where the cursor stands and what is under it
//! ([`CursorFrame`]); this view paints the only cursor from that. The view is cached, so
//! redrawing the cursor alone does not lay out or paint the text again.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{
    AnyView, App, Bounds, ContentMask, Context, Div, Entity, Hsla, IntoElement, ParentElement as _,
    Pixels, Point, Render, ShapedLine, StyleRefinement, Styled as _, Subscription, TextAlign,
    Window, canvas, div, fill, point, px, size,
};
use oxide_core::diag;
use oxide_ui::theme::OxideTheme;

use crate::box_drawing::custom_cell_quads;
use crate::grid_element::TerminalGridElement;

/// Where the grid last found the cursor. `None` while there is none to draw: the program
/// hides it, or its row is scrolled out of view.
pub(crate) type CursorFrameSlot = Rc<RefCell<Option<CursorFrame>>>;

/// The cursor as the grid found it while painting, in window pixels.
#[derive(Clone)]
pub(crate) struct CursorFrame {
    /// The cell the cursor stands on: one cell, on a wide character too.
    pub cell: Bounds<Pixels>,
    pub style: vt100::CursorStyle,
    /// The character a block cursor draws again above itself.
    pub under: Option<CursorGlyph>,
}

/// The character under a block cursor, ready to draw in the inverse colour.
#[derive(Clone)]
pub(crate) struct CursorGlyph {
    /// The cells the character covers, which its drawing is clipped to.
    pub extent: Bounds<Pixels>,
    /// The part of a wide character beside the cursor's cell, with that cell's background. A
    /// cursor at rest covers it, so the inverse character does not lie over the grid's own one.
    pub beside: Option<(Bounds<Pixels>, Hsla)>,
    /// The shaped character, and where its line starts.
    pub text: Option<(Rc<ShapedLine>, Point<Pixels>)>,
    /// A box-drawing or block character, drawn as quads over the cursor's cell.
    pub custom: Option<(char, Hsla)>,
}

/// The part of `cell` that a cursor of `style` fills.
pub(crate) fn cursor_shape(cell: Bounds<Pixels>, style: vt100::CursorStyle) -> Bounds<Pixels> {
    let thickness = px(2.);
    match style {
        vt100::CursorStyle::BlinkVerticalBar | vt100::CursorStyle::SteadyVerticalBar => {
            Bounds::new(cell.origin, size(thickness, cell.size.height))
        }
        vt100::CursorStyle::BlinkUnderline | vt100::CursorStyle::SteadyUnderline => Bounds::new(
            point(cell.left(), cell.bottom() - thickness),
            size(cell.size.width, thickness),
        ),
        _ => cell,
    }
}

fn paint_cursor(frame: &CursorFrame, color: Hsla, window: &mut Window, cx: &mut App) {
    if let Some((beside, background)) = frame.under.as_ref().and_then(|under| under.beside) {
        window.paint_quad(fill(beside, background));
    }
    window.paint_quad(fill(cursor_shape(frame.cell, frame.style), color));
    let Some(under) = &frame.under else {
        return;
    };
    let mask = ContentMask {
        bounds: under.extent,
    };
    window.with_content_mask(Some(mask), |window| {
        if let Some((ch, color)) = under.custom
            && let Some(quads) = custom_cell_quads(ch, frame.cell, color)
        {
            for (bounds, color) in quads {
                window.paint_quad(fill(bounds, color));
            }
        }
        if let Some((line, origin)) = &under.text {
            diag::best_effort(
                "paint character under the terminal cursor",
                line.paint(
                    *origin,
                    frame.cell.size.height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                ),
            );
        }
    });
}

/// Draws the one cursor of a Terminal from what its grid published.
#[derive(Default)]
pub(crate) struct TerminalCursorView {
    frame: CursorFrameSlot,
}

impl TerminalCursorView {
    /// Redraws `cursor` whenever `cx`'s view redraws, so it is painted in the same frame as
    /// the text under it.
    pub(crate) fn follow<V: 'static>(cursor: &Entity<Self>, cx: &mut Context<V>) -> Subscription {
        let cursor = cursor.clone();
        cx.observe_self(move |_, cx| cursor.update(cx, |_, cx| cx.notify()))
    }
}

impl Render for TerminalCursorView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        CURSOR_RENDERS.with(|renders| renders.set(renders.get() + 1));
        let slot = Rc::clone(&self.frame);
        // The grid is painted before this canvas, so the frame read here is this frame's.
        canvas(
            |_, _, _| {},
            move |_, (), window, cx| {
                let Some(frame) = slot.borrow().clone() else {
                    return;
                };
                let color = OxideTheme::read(cx).palette.terminal_cursor;
                paint_cursor(&frame, color, window, cx);
            },
        )
        .size_full()
    }
}

/// `grid` with the cursor view above it, over the same bounds.
pub(crate) fn cursor_layer(
    cursor: &Entity<TerminalCursorView>,
    grid: TerminalGridElement,
    cx: &App,
) -> Div {
    let grid = grid.cursor_frame(Rc::clone(&cursor.read(cx).frame));
    let fills = grid.fills_height();
    let layer = div().relative().w_full().child(grid).child(
        AnyView::from(cursor.clone()).cached(
            StyleRefinement::default()
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
        ),
    );
    if fills { layer.h_full() } else { layer }
}

#[cfg(test)]
thread_local! {
    pub(crate) static CURSOR_RENDERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The quads painted in the cursor colour in the window's last frame, in logical pixels.
#[cfg(test)]
pub(crate) fn painted_cursor(window: &mut gpui_kit::VisualTestContext) -> Vec<Bounds<Pixels>> {
    use gpui_kit::Background;

    window.update(|window, cx| {
        let color = Background::from(OxideTheme::read(cx).palette.terminal_cursor);
        let scale = window.scale_factor();
        let logical = |value: gpui_kit::ScaledPixels| px(value.as_f32() / scale);
        window
            .painted_quads()
            .into_iter()
            .filter(|quad| quad.background == color)
            .map(|quad| {
                Bounds::new(
                    point(logical(quad.bounds.origin.x), logical(quad.bounds.origin.y)),
                    size(
                        logical(quad.bounds.size.width),
                        logical(quad.bounds.size.height),
                    ),
                )
            })
            .collect()
    })
}
