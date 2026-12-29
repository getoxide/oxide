//! How the cursor travels to its next place: the shape to draw at a given time.
//!
//! Plain geometry and time, with nothing drawn here, so the Terminal grid and the command line
//! move their cursor the same way.

use std::time::{Duration, Instant};

use oxide_ui::preferences::CursorMovement;

/// A move is animated only if it reaches the screen this soon after the user pressed a key,
/// pasted, dropped or clicked.
pub(crate) const INPUT_WINDOW: Duration = Duration::from_millis(150);

/// The length of a *Smooth* slide, as in VS Code's editor.
const SMOOTH_DURATION: Duration = Duration::from_millis(80);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Corner {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The outline of a cursor, which in transit need not be a rectangle. Its corners go clockwise
/// from the top left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Quad {
    pub corners: [Corner; 4],
}

impl From<Rect> for Quad {
    fn from(rect: Rect) -> Self {
        let (left, top) = (rect.x, rect.y);
        let (right, bottom) = (rect.x + rect.width, rect.y + rect.height);
        let corner = |x, y| Corner { x, y };
        Self {
            corners: [
                corner(left, top),
                corner(right, top),
                corner(right, bottom),
                corner(left, bottom),
            ],
        }
    }
}

impl Quad {
    /// The smallest rectangle holding the outline.
    pub(crate) fn bounds(&self) -> Rect {
        let [first, rest @ ..] = self.corners;
        let (mut min, mut max) = (first, first);
        for corner in rest {
            min = Corner {
                x: min.x.min(corner.x),
                y: min.y.min(corner.y),
            };
            max = Corner {
                x: max.x.max(corner.x),
                y: max.y.max(corner.y),
            };
        }
        Rect {
            x: min.x,
            y: min.y,
            width: max.x - min.x,
            height: max.y - min.y,
        }
    }

    /// The rectangle this outline is, if it is one.
    pub(crate) fn as_rect(&self) -> Option<Rect> {
        let bounds = self.bounds();
        (Self::from(bounds) == *self).then_some(bounds)
    }

    fn towards(&self, to: &Self, progress: f32) -> Self {
        let mut corners = self.corners;
        for (corner, to) in corners.iter_mut().zip(to.corners) {
            corner.x += (to.x - corner.x) * progress;
            corner.y += (to.y - corner.y) * progress;
        }
        Self { corners }
    }
}

/// Where a cursor is to come to rest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CursorTarget {
    /// The shape the cursor has at rest there.
    pub shape: Rect,
    /// The width of one column, to tell a move of one column from a longer one.
    pub column_width: f32,
}

#[derive(Clone, Copy)]
struct Slide {
    from: Quad,
    started: Instant,
    duration: Duration,
}

/// The movement of one cursor.
#[derive(Default)]
pub(crate) struct CursorMotion {
    target: Option<CursorTarget>,
    slide: Option<Slide>,
    /// Whether a shape was ever returned: there is nothing to slide from before.
    shown: bool,
}

impl CursorMotion {
    /// Sends the cursor to `target`: by a slide when `animate` says the move may be seen and
    /// `movement` slides, at once otherwise. The slide starts from where the cursor is at `now`,
    /// which is the shape on screen or, during a slide, the one the next frame was about to
    /// draw: starting from an older frame's would stall a cursor moved at every frame. The target
    /// it already heads to changes nothing.
    pub(crate) fn move_to(
        &mut self,
        target: CursorTarget,
        movement: CursorMovement,
        animate: bool,
        now: Instant,
    ) {
        if self.target == Some(target) {
            return;
        }
        let duration = match movement {
            CursorMovement::Instant => None,
            CursorMovement::Smooth | CursorMovement::Elastic | CursorMovement::Snappy => {
                Some(SMOOTH_DURATION)
            }
        };
        self.slide = self
            .at(now)
            .filter(|_| animate && self.shown)
            .zip(duration)
            .map(|(from, duration)| Slide {
                from,
                started: now,
                duration,
            });
        self.target = Some(target);
    }

    /// The shape to draw at `now`, or none before the first target.
    pub(crate) fn shape(&mut self, now: Instant) -> Option<Quad> {
        let shape = self.at(now)?;
        if !self.is_moving(now) {
            self.slide = None;
        }
        self.shown = true;
        Some(shape)
    }

    fn at(&self, now: Instant) -> Option<Quad> {
        let to = Quad::from(self.target?.shape);
        Some(match self.slide {
            Some(slide) if self.is_moving(now) => {
                let elapsed = now.saturating_duration_since(slide.started);
                let time = elapsed.as_secs_f32() / slide.duration.as_secs_f32();
                slide.from.towards(&to, ease(time))
            }
            _ => to,
        })
    }

    /// Whether the cursor has not yet come to rest at `now`.
    pub(crate) fn is_moving(&self, now: Instant) -> bool {
        self.slide
            .is_some_and(|slide| now.saturating_duration_since(slide.started) < slide.duration)
    }

    /// The ends of the slide the cursor is on, or twice the place it rests at.
    pub(crate) fn path(&self) -> Option<(Quad, Quad)> {
        let to = Quad::from(self.target?.shape);
        Some((self.slide.map_or(to, |slide| slide.from), to))
    }

    /// Forgets where the cursor was, so its next target is taken at once.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

/// VS Code's curve, cubic-bezier(0.25, 0.1, 0.25, 1): the progress of a slide at `time`, both
/// from 0 to 1.
fn ease(time: f32) -> f32 {
    let bezier = |a: f32, b: f32, s: f32| {
        let rest = 1. - s;
        3. * rest * rest * s * a + 3. * rest * s * s * b + s * s * s
    };
    // The curve gives time and progress for a parameter `s`: search the one that gives `time`.
    if time <= 0. {
        return 0.;
    }
    let (mut low, mut high) = (0., 1.);
    for _ in 0..24 {
        let middle = (low + high) / 2.;
        if bezier(0.25, 0.25, middle) < time {
            low = middle;
        } else {
            high = middle;
        }
    }
    bezier(0.1, 1., (low + high) / 2.)
}

/// The cells of a grid, as (row, column), that a cursor can touch on its way between two
/// outlines, each corner going straight. Cells are `cell` in size, counted from `origin`, and
/// only those within `rows` and `cols` are given.
pub(crate) fn swept_cells(
    from: &Quad,
    to: &Quad,
    origin: Corner,
    cell: (f32, f32),
    rows: u32,
    cols: u16,
) -> Vec<(u32, u16)> {
    let (width, height) = cell;
    let points: Vec<Corner> = from.corners.into_iter().chain(to.corners).collect();
    // Every edge of the area swept joins two of these points.
    let segments: Vec<(Corner, Corner)> = points
        .iter()
        .enumerate()
        .flat_map(|(ix, &a)| points.iter().skip(ix + 1).map(move |&b| (a, b)))
        .collect();
    let top = points.iter().map(|p| p.y).fold(f32::MAX, f32::min);
    let bottom = points.iter().map(|p| p.y).fold(f32::MIN, f32::max);
    // Rounding must not take a neighbouring cell for a touched one.
    const SLACK: f32 = 0.01;
    let first = ((top - origin.y + SLACK) / height).floor().max(0.) as u32;
    let last = ((bottom - origin.y - SLACK) / height).ceil().max(0.) as u32;
    let mut cells = Vec::new();
    for row in first..last.min(rows) {
        let band_top = origin.y + row as f32 * height + SLACK;
        let band_bottom = origin.y + (row + 1) as f32 * height - SLACK;
        let (mut left, mut right) = (f32::MAX, f32::MIN);
        let mut take = |x: f32| {
            left = left.min(x);
            right = right.max(x);
        };
        for &(a, b) in &segments {
            for p in [a, b] {
                if (band_top..=band_bottom).contains(&p.y) {
                    take(p.x);
                }
            }
            for edge in [band_top, band_bottom] {
                let along = (edge - a.y) / (b.y - a.y);
                if (0. ..=1.).contains(&along) {
                    take(a.x + (b.x - a.x) * along);
                }
            }
        }
        if left > right {
            continue;
        }
        let from_col = ((left - origin.x + SLACK) / width).floor().max(0.) as u16;
        let to_col = ((right - origin.x - SLACK) / width).ceil().max(0.) as u16;
        cells.extend((from_col..to_col.min(cols)).map(|col| (row, col)));
    }
    cells
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL: (f32, f32) = (10., 20.);

    fn block(row: f32, col: f32) -> CursorTarget {
        CursorTarget {
            shape: Rect {
                x: col * CELL.0,
                y: row * CELL.1,
                width: CELL.0,
                height: CELL.1,
            },
            column_width: CELL.0,
        }
    }

    fn ms(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    /// A cursor drawn at rest on the first cell.
    fn resting(start: Instant) -> CursorMotion {
        let mut motion = CursorMotion::default();
        motion.move_to(block(0., 0.), CursorMovement::Smooth, true, start);
        motion.shape(start);
        motion
    }

    fn at(motion: &mut CursorMotion, now: Instant) -> Rect {
        motion
            .shape(now)
            .and_then(|quad| quad.as_rect())
            .expect("a smooth slide keeps a rectangle")
    }

    #[test]
    fn the_first_target_is_taken_at_once() {
        let start = Instant::now();
        let mut motion = CursorMotion::default();
        motion.move_to(block(2., 3.), CursorMovement::Smooth, true, start);
        assert_eq!(at(&mut motion, start), block(2., 3.).shape);
        assert!(!motion.is_moving(start));
    }

    #[test]
    fn smooth_follows_vs_codes_curve_and_arrives_after_80_ms() {
        let start = Instant::now();
        let mut motion = resting(start);
        motion.move_to(block(0., 10.), CursorMovement::Smooth, true, start);
        // The values of CSS's `ease`, which has these control points, over 100 px.
        for (millis, x) in [(0, 0.), (20, 40.85), (40, 80.24), (60, 96.05), (80, 100.)] {
            let shape = at(&mut motion, ms(start, millis));
            assert!((shape.x - x).abs() < 0.05, "{millis} ms: {shape:?}");
            assert_eq!((shape.y, shape.width, shape.height), (0., 10., 20.));
            assert_eq!(motion.is_moving(ms(start, millis)), millis < 80);
        }
    }

    #[test]
    fn a_move_that_interrupts_another_goes_on_from_the_shape_on_screen() {
        let start = Instant::now();
        let mut motion = resting(start);
        motion.move_to(block(0., 10.), CursorMovement::Smooth, true, start);
        let shown = at(&mut motion, ms(start, 40));
        motion.move_to(block(3., 0.), CursorMovement::Smooth, true, ms(start, 40));
        assert_eq!(at(&mut motion, ms(start, 40)), shown);
        let halfway = at(&mut motion, ms(start, 80));
        assert!(halfway.x < shown.x && halfway.y > 0. && halfway.y < 60.);
        assert_eq!(at(&mut motion, ms(start, 120)), block(3., 0.).shape);
    }

    /// A held key moves the cursor again before each frame is drawn.
    #[test]
    fn a_cursor_moved_again_before_every_frame_still_advances() {
        let start = Instant::now();
        let mut motion = resting(start);
        let mut shown = 0.;
        for press in 1..=10 {
            let now = ms(start, press * 33);
            motion.move_to(block(0., press as f32), CursorMovement::Smooth, true, now);
            let x = at(&mut motion, now).x;
            assert!(press == 1 || x > shown, "press {press}: {x} after {shown}");
            // It never falls more than a few columns behind.
            assert!(
                press as f32 * CELL.0 - x < 3. * CELL.0,
                "press {press}: {x}"
            );
            shown = x;
        }
        assert_eq!(at(&mut motion, ms(start, 410)), block(0., 10.).shape);
    }

    #[test]
    fn the_same_target_leaves_a_slide_running() {
        let start = Instant::now();
        let mut motion = resting(start);
        motion.move_to(block(0., 10.), CursorMovement::Smooth, true, start);
        motion.shape(ms(start, 20));
        motion.move_to(block(0., 10.), CursorMovement::Smooth, false, ms(start, 40));
        assert!(motion.is_moving(ms(start, 40)));
        assert!((at(&mut motion, ms(start, 40)).x - 80.24).abs() < 0.05);
    }

    #[test]
    fn a_move_that_may_not_be_seen_and_instant_are_taken_at_once() {
        let start = Instant::now();
        for (movement, animate) in [
            (CursorMovement::Smooth, false),
            (CursorMovement::Instant, true),
        ] {
            let mut motion = resting(start);
            motion.move_to(block(0., 10.), movement, animate, start);
            assert!(!motion.is_moving(start));
            assert_eq!(at(&mut motion, start), block(0., 10.).shape);
        }
    }

    #[test]
    fn a_reset_cursor_takes_its_next_target_at_once() {
        let start = Instant::now();
        let mut motion = resting(start);
        motion.reset();
        motion.move_to(block(0., 10.), CursorMovement::Smooth, true, start);
        assert_eq!(at(&mut motion, start), block(0., 10.).shape);
    }

    fn swept(from: (f32, f32), to: (f32, f32)) -> Vec<(u32, u16)> {
        swept_cells(
            &block(from.0, from.1).shape.into(),
            &block(to.0, to.1).shape.into(),
            Corner { x: 0., y: 0. },
            CELL,
            10,
            20,
        )
    }

    #[test]
    fn a_move_along_a_row_sweeps_the_cells_between_its_ends() {
        assert_eq!(swept((1., 4.), (1., 1.)), [(1, 1), (1, 2), (1, 3), (1, 4)]);
    }

    #[test]
    fn a_move_across_rows_sweeps_only_the_cells_near_its_line() {
        let cells = swept((0., 0.), (3., 9.));
        for touched in [(0, 0), (1, 3), (2, 6), (3, 9)] {
            assert!(cells.contains(&touched), "{touched:?} in {cells:?}");
        }
        for far in [(0, 9), (3, 0), (1, 8)] {
            assert!(!cells.contains(&far), "{far:?} in {cells:?}");
        }
    }
}
