//! The Terminal cursor, drawn by a view of its own above the text grid.
//!
//! The grid draws the text and publishes where the cursor stands and what is under it
//! ([`CursorFrame`]); this view paints the only cursor from that. The view is its own, so
//! redrawing the cursor alone, as every frame of a slide does, does not lay out or paint the
//! text again.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    AnyView, App, AppContext as _, Bounds, ContentMask, Context, Div, Entity, FontWeight, Hsla,
    IntoElement, ParentElement as _, Pixels, Point, Render, ShapedLine, SharedString,
    StyleRefinement, Styled as _, TextAlign, Window, canvas, div, fill, point, px, size,
};
use oxide_core::diag;
use oxide_ui::preferences::CursorMovement;
use oxide_ui::theme::OxideTheme;

use crate::box_drawing::custom_cell_quads;
use crate::cursor_motion::{CursorMotion, CursorTarget, INPUT_WINDOW, Quad, Rect};
use crate::grid_element::TerminalGridElement;

/// How long a cursor the program hides stays on screen while it moves or right after the user's
/// input: programs hide it around every update, and one update can arrive in two reads, which
/// must not cancel the slide the user started. A cursor at rest that nobody is using goes at
/// once.
const HIDE_GRACE: Duration = Duration::from_millis(50);

/// What the Terminal, its grid and its cursor view tell each other.
#[derive(Default)]
pub(crate) struct CursorLink {
    /// Where the grid last found the cursor. `None` while there is none to draw: the program
    /// hides it, or its row is scrolled out of view.
    frame: RefCell<Option<CursorFrame>>,
    /// When the user last pressed a key, pasted, dropped or clicked in the Terminal.
    last_input: Cell<Option<Instant>>,
    /// Whether the command line still draws the cursor for a command just entered: the running
    /// command shows none until then, so there is always one.
    command_line_has_cursor: Cell<bool>,
}

impl CursorLink {
    pub(crate) fn keep_on_command_line(&self, keep: bool) {
        self.command_line_has_cursor.set(keep);
    }

    pub(crate) fn publish(&self, frame: Option<CursorFrame>) {
        self.frame.replace(frame);
    }

    /// Whether the user's last input is recent enough for a move at `now` to follow from it.
    pub(crate) fn recent_input(&self, now: Instant) -> bool {
        self.last_input
            .get()
            .is_some_and(|at| now.saturating_duration_since(at) <= INPUT_WINDOW)
    }
}

/// Everything about a grid but the cursor's cell that decides where the cursor is drawn: a
/// change to any of it puts the cursor in place at once.
#[derive(Clone, PartialEq)]
pub(crate) struct GridContext {
    /// Where the grid's first row, scrolled off or not, would be: it moves with scrolling and
    /// with the layout around the grid.
    pub origin: Point<Pixels>,
    pub width: Pixels,
    pub cell: (Pixels, Pixels),
    pub font: (SharedString, Pixels, FontWeight),
    pub size: (u16, u16),
    pub alternate_screen: bool,
    /// How many times the program has erased the whole display.
    pub erases: u64,
}

/// What a grid keeps of its cursor from one of its frames to the next. It is the grid's element
/// state, so a Terminal that was not drawn starts over.
#[derive(Default)]
pub(crate) struct CursorTrack {
    motion: CursorMotion,
    context: Option<GridContext>,
    /// Where the cursor was last shown: its row, scrolled off ones counted, and column.
    last: Option<((u32, u16), Bounds<Pixels>, vt100::CursorStyle)>,
    hidden_since: Option<Instant>,
    /// Whether a wide character ended just left of the cursor when it was last shown.
    wide_before: bool,
}

/// The cursor as the grid sees it in the frame it is painting.
pub(crate) struct CursorSeen {
    pub cell: (u32, u16),
    pub bounds: Bounds<Pixels>,
    pub style: vt100::CursorStyle,
    /// Whether the character the cursor stands on is a wide one.
    pub wide_here: bool,
    /// Whether a wide character ends just left of the cursor.
    pub wide_before: bool,
}

impl CursorTrack {
    /// Whether the move to `seen` is over one wide character, two columns on the same row: the
    /// one now on the other side of the cursor, or the one a deletion has just taken away.
    fn over_wide_character(&self, seen: &CursorSeen) -> bool {
        self.last.is_some_and(|((row, col), ..)| {
            let (new_row, new_col) = seen.cell;
            row == new_row
                && (new_col == col + 2 && seen.wide_before
                    || new_col + 2 == col && (seen.wide_here || self.wide_before))
        })
    }

    /// Takes what the grid sees and says what to draw: the cell and style of the cursor, and
    /// until when if the program has just hidden it while it is in use. `seen` is `None` when
    /// its row is not on screen.
    pub(crate) fn follow(
        &mut self,
        context: GridContext,
        seen: Option<CursorSeen>,
        hidden: bool,
        movement: CursorMovement,
        link: &CursorLink,
        now: Instant,
    ) -> Option<(Bounds<Pixels>, vt100::CursorStyle, Option<Instant>)> {
        if self.context.as_ref() != Some(&context) {
            *self = Self {
                context: Some(context),
                ..Self::default()
            };
        }
        if hidden {
            let deadline = *self.hidden_since.get_or_insert(now) + HIDE_GRACE;
            let in_use = self.motion.is_moving(now) || link.recent_input(now);
            if let Some((_, bounds, style)) = self.last.filter(|_| in_use && now < deadline) {
                return Some((bounds, style, Some(deadline)));
            }
            self.forget();
            return None;
        }
        self.hidden_since = None;
        let Some(seen) = seen else {
            self.forget();
            return None;
        };
        let moved = self.last.is_some_and(|(cell, ..)| cell != seen.cell);
        let recent = link.recent_input(now);
        // What *Snappy* counts as one column: the whole of a wide character, when the cursor
        // crosses one.
        let columns = if self.over_wide_character(&seen) {
            2.
        } else {
            1.
        };
        let target = CursorTarget {
            shape: rect(cursor_shape(seen.bounds, seen.style)),
            column_width: columns * f32::from(seen.bounds.size.width),
        };
        self.motion.move_to(target, movement, moved && recent, now);
        self.last = Some((seen.cell, seen.bounds, seen.style));
        self.wide_before = seen.wide_before;
        Some((seen.bounds, seen.style, None))
    }

    /// The outline on screen and the one it heads to, while the cursor is not at rest.
    pub(crate) fn transit(&self, held: bool, now: Instant) -> Option<(Quad, Quad)> {
        self.motion
            .path()
            .filter(|_| held || self.motion.is_moving(now))
    }

    pub(crate) fn forget(&mut self) {
        self.motion.reset();
        self.last = None;
    }
}

fn rect(bounds: Bounds<Pixels>) -> Rect {
    Rect {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        width: f32::from(bounds.size.width),
        height: f32::from(bounds.size.height),
    }
}

fn pixels(rect: Rect) -> Bounds<Pixels> {
    Bounds::new(
        point(px(rect.x), px(rect.y)),
        size(px(rect.width), px(rect.height)),
    )
}

/// The cursor as the grid found it while painting, in window pixels.
#[derive(Clone)]
pub(crate) struct CursorFrame {
    /// The cell the cursor stands on: one cell, on a wide character too.
    pub cell: Bounds<Pixels>,
    pub style: vt100::CursorStyle,
    /// The character a block cursor draws again above itself.
    pub under: Option<CursorGlyph>,
    /// The movement, unless the cursor goes straight to its place.
    pub track: Option<Rc<RefCell<CursorTrack>>>,
    /// The characters the cursor can cover on its way, while it is not at rest.
    pub transit: Vec<CursorGlyph>,
    /// Until when a cursor the program has hidden stays on screen.
    pub hidden_at: Option<Instant>,
}

/// The character under a block cursor, ready to draw in the inverse colour.
#[derive(Clone)]
pub(crate) struct CursorGlyph {
    /// The cell the character is drawn from.
    pub cell: Bounds<Pixels>,
    /// The cells the character covers, which its drawing is clipped to.
    pub extent: Bounds<Pixels>,
    /// The part of a wide character beside the cursor's cell, with that cell's background. A
    /// cursor at rest covers it, so the inverse character does not lie over the grid's own one.
    pub beside: Option<(Bounds<Pixels>, Hsla)>,
    /// The shaped character, and where its line starts.
    pub text: Option<(Rc<ShapedLine>, Point<Pixels>)>,
    /// A box-drawing or block character, drawn as quads over the cursor's cell.
    pub custom: Option<char>,
    /// What the character is drawn in: the inverse colour, except above the cursor on the
    /// second half of a wide character, which keeps its own.
    pub color: Hsla,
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

/// Draws a cursor at rest.
fn paint_cursor(frame: &CursorFrame, color: Hsla, window: &mut Window, cx: &mut App) {
    if let Some((beside, background)) = frame.under.as_ref().and_then(|under| under.beside) {
        window.paint_quad(fill(beside, background));
    }
    window.paint_quad(fill(cursor_shape(frame.cell, frame.style), color));
    if let Some(under) = &frame.under {
        paint_glyph(under, under.extent, window, cx);
    }
}

/// Draws a cursor away from its place: `outline` in `color`, and over it the part it covers of
/// each of `glyphs`, in their inverse colour.
pub(crate) fn paint_moving_cursor(
    outline: &Quad,
    glyphs: &[CursorGlyph],
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    // A slanted outline is drawn as rows of one device pixel, the fill and the letters alike:
    // content masks are rectangles.
    let parts = match outline.as_rect() {
        Some(rect) => vec![rect],
        None => outline.bands(1. / window.scale_factor()),
    };
    for part in &parts {
        window.paint_quad(fill(pixels(*part), color));
    }
    for glyph in glyphs {
        let top = f32::from(glyph.extent.top());
        let bottom = f32::from(glyph.extent.bottom());
        // The parts go from the top down.
        let first = parts.partition_point(|part| part.y + part.height <= top);
        let beside = parts.iter().skip(first).take_while(|part| part.y < bottom);
        for part in beside {
            let covered = glyph.extent.intersect(&pixels(*part));
            if covered.size.width > px(0.) && covered.size.height > px(0.) {
                paint_glyph(glyph, covered, window, cx);
            }
        }
    }
}

/// Draws the part of `glyph` inside `clip`.
fn paint_glyph(glyph: &CursorGlyph, clip: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    #[cfg(test)]
    PAINTED_GLYPHS.with(|painted| painted.borrow_mut().push((clip, glyph.color)));
    let mask = ContentMask { bounds: clip };
    window.with_content_mask(Some(mask), |window| {
        if let Some(ch) = glyph.custom
            && let Some(quads) = custom_cell_quads(ch, glyph.cell, glyph.color)
        {
            for (bounds, color) in quads {
                window.paint_quad(fill(bounds, color));
            }
        }
        if let Some((line, origin)) = &glyph.text {
            diag::best_effort(
                "paint character under the terminal cursor",
                line.paint(
                    *origin,
                    glyph.cell.size.height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                ),
            );
        }
    });
}

/// A cached view laid over its parent, painted again every time the layer is built.
///
/// A cached view is replayed from its last frame unless it was notified or what it inherits
/// changed, so one rebuild of its surroundings by something else than itself would leave an old
/// cursor over newer text. Every time this layer is built the view inherits another line height,
/// which it draws nothing with, and is painted again.
#[derive(Default)]
pub(crate) struct RepaintedLayer {
    /// How many times the layer was built.
    builds: Cell<u16>,
}

impl RepaintedLayer {
    pub(crate) fn over(&self, view: impl Into<AnyView>) -> Div {
        self.builds.set(self.builds.get().wrapping_add(1));
        let view = view.into().cached(
            StyleRefinement::default()
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
        );
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .line_height(px(f32::from(self.builds.get())))
            .child(view)
    }
}

/// The one cursor of a Terminal: the view that draws it, and the slot its grid publishes to.
/// The owner keeps both, so it never reads the view while rendering: a view that read it would
/// be rebuilt, text and all, whenever the cursor alone is redrawn.
pub(crate) struct TerminalCursor {
    view: Entity<TerminalCursorView>,
    link: Rc<CursorLink>,
    layer: RepaintedLayer,
}

impl TerminalCursor {
    pub(crate) fn new(cx: &mut App) -> Self {
        let link = Rc::<CursorLink>::default();
        let shared = Rc::clone(&link);
        Self {
            view: cx.new(|_| TerminalCursorView { link: shared }),
            link,
            layer: RepaintedLayer::default(),
        }
    }

    /// The user pressed a key, pasted, dropped or clicked in the Terminal.
    pub(crate) fn user_input(&self, now: Instant) {
        self.link.last_input.set(Some(now));
    }

    /// What records the user's input here, for the command line's cursor to follow it too.
    pub(crate) fn link(&self) -> Rc<CursorLink> {
        Rc::clone(&self.link)
    }

    /// `grid` with the cursor above it, over the same bounds.
    pub(crate) fn layer(&self, grid: TerminalGridElement) -> Div {
        let grid = grid.cursor_link(Rc::clone(&self.link));
        let fills = grid.fills_height();
        let layer = div()
            .relative()
            .w_full()
            .child(grid)
            .child(self.layer.over(self.view.clone()));
        if fills { layer.h_full() } else { layer }
    }

    #[cfg(test)]
    pub(crate) fn frame(&self) -> Option<CursorFrame> {
        self.link.frame.borrow().clone()
    }

    /// Redraws the cursor alone, as its own animation does.
    #[cfg(test)]
    pub(crate) fn redraw(&self, cx: &mut App) {
        self.view.update(cx, |_, cx| cx.notify());
    }
}

/// Draws the cursor from what the grid published.
pub(crate) struct TerminalCursorView {
    link: Rc<CursorLink>,
}

impl Render for TerminalCursorView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        CURSOR_RENDERS.with(|renders| renders.set(renders.get() + 1));
        let link = Rc::clone(&self.link);
        // The grid is painted before this canvas, so the frame read here is this frame's.
        canvas(
            |_, _, _| {},
            move |_, (), window, cx| {
                // Known by now: the command line is laid out before anything is painted.
                if link.command_line_has_cursor.get() {
                    return;
                }
                let Some(frame) = link.frame.borrow().clone() else {
                    return;
                };
                paint_frame(&frame, window, cx);
            },
        )
        .size_full()
    }
}

fn paint_frame(frame: &CursorFrame, window: &mut Window, cx: &mut App) {
    #[cfg(test)]
    PAINTED_GLYPHS.with(|painted| painted.borrow_mut().clear());
    let color = OxideTheme::read(cx).palette.terminal_cursor;
    let Some(track) = &frame.track else {
        paint_cursor(frame, color, window, cx);
        return;
    };
    let now = cx.background_executor().now();
    let (outline, moving) = {
        let mut track = track.borrow_mut();
        if frame.hidden_at.is_some_and(|deadline| now >= deadline) {
            track.forget();
            return;
        }
        (track.motion.shape(now), track.motion.is_moving(now))
    };
    match outline {
        Some(outline) if moving || frame.hidden_at.is_some() => {
            paint_moving_cursor(&outline, &frame.transit, color, window, cx);
            window.request_animation_frame();
        }
        _ => paint_cursor(frame, color, window, cx),
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static CURSOR_RENDERS: Cell<usize> = const { Cell::new(0) };
    /// Where the cursor drew characters in its last frame, and in what colour.
    pub(crate) static PAINTED_GLYPHS: RefCell<Vec<(Bounds<Pixels>, Hsla)>> =
        const { RefCell::new(Vec::new()) };
}

/// The cursor's quads in the window's last frame, in logical pixels, a cursor no taller than a
/// row: a running block's rail has the accent colour too, but it is taller.
#[cfg(test)]
pub(crate) fn painted_cursor(window: &mut gpui_kit::VisualTestContext) -> Vec<Bounds<Pixels>> {
    let mut quads = painted_in_cursor_color(window);
    quads.retain(|quad| quad.size.height < px(24.));
    quads
}

/// Every quad painted in the cursor colour, a stretched cursor included.
#[cfg(test)]
pub(crate) fn painted_in_cursor_color(
    window: &mut gpui_kit::VisualTestContext,
) -> Vec<Bounds<Pixels>> {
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
