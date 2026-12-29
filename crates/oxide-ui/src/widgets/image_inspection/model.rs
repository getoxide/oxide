//! Where an inspected image sits in its view: the standard size, the zoom limits and the movement
//! limits. Plain geometry, so every input and every surface shares the same rules.

use gpui_kit::{Pixels, Point, Size, point, px, size};

/// Logical pixels per image pixel at the standard size, which the viewer calls 100%.
const STANDARD_SCALE: f32 = 1.5;
const MAX_ZOOM: f32 = 8.0;
/// Rounding error allowed when a zoom is compared with the opening one.
const ZOOM_TOLERANCE: f32 = 1.0e-5;
/// A smaller overflow than this is rounding, not a hidden part of the image.
const MIN_OVERFLOW: Pixels = px(0.5);

/// What the user asked for: by default the opening size, centred. [`Framing::place`] brings it
/// within the limits of the current view, so a stored view stays valid when the window changes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct ImageView {
    /// `None` follows the opening size. 1.0 is the standard size.
    zoom: Option<f32>,
    /// Distance of the image's centre from the centre of the view.
    pan: Point<Pixels>,
}

/// An [`ImageView`] within the limits: what is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Placement {
    pub(super) zoom: f32,
    pub(super) pan: Point<Pixels>,
    pub(super) size: Size<Pixels>,
    /// The image is at its smallest size, so it cannot be zoomed out.
    pub(super) is_opening: bool,
    /// Part of the image is hidden, so it can be moved.
    pub(super) can_move: bool,
}

impl Placement {
    /// The zoom to show. An image smaller than its standard size never reads 100%.
    pub(super) fn percentage(&self) -> u32 {
        let rounded = (self.zoom * 100.0).round() as u32;
        if self.zoom < 1.0 - ZOOM_TOLERANCE {
            rounded.clamp(1, 99)
        } else {
            rounded
        }
    }
}

/// The limits of one image in one view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Framing {
    canvas: Size<Pixels>,
    standard: Size<Pixels>,
    opening_zoom: f32,
}

impl Framing {
    /// `inset` is the room to keep free around the image at its opening size, both sides together:
    /// what floats over the view would hide part of it. A zoomed image uses the whole view.
    ///
    /// An image of unknown dimensions counts as one that exactly fills the free room.
    pub(super) fn new(
        canvas: Size<Pixels>,
        inset: Size<Pixels>,
        image: Option<(u32, u32)>,
    ) -> Self {
        let free = size(
            (canvas.width - inset.width).max(px(1.0)),
            (canvas.height - inset.height).max(px(1.0)),
        );
        let standard = match image {
            Some((width, height)) if width > 0 && height > 0 => size(
                px(width as f32 * STANDARD_SCALE),
                px(height as f32 * STANDARD_SCALE),
            ),
            _ => free,
        };
        // Before the first layout there is no view to fit the image in.
        let opening_zoom = if canvas.width > px(1.0) && canvas.height > px(1.0) {
            (free.width / standard.width)
                .min(free.height / standard.height)
                .min(1.0)
        } else {
            1.0
        };
        Self {
            canvas,
            standard,
            opening_zoom,
        }
    }

    pub(super) fn place(&self, view: ImageView) -> Placement {
        let zoom = view.zoom.map_or(self.opening_zoom, |zoom| {
            zoom.clamp(self.opening_zoom, MAX_ZOOM)
        });
        let size = self.standard.map(|side| side * zoom);
        let limit = self.pan_limit(size);
        Placement {
            zoom,
            pan: point(
                view.pan.x.clamp(-limit.x, limit.x),
                view.pan.y.clamp(-limit.y, limit.y),
            ),
            size,
            is_opening: self.is_opening(zoom),
            can_move: limit.x > px(0.0) || limit.y > px(0.0),
        }
    }

    /// The standard size (100%), centred.
    pub(super) fn standard_view(&self) -> ImageView {
        self.zoom_to(ImageView::default(), 1.0, Point::default())
    }

    /// Zooms to `zoom`, keeping the point of the image at `anchor` (from the centre of the view) in
    /// place as far as the movement limits allow.
    pub(super) fn zoom_to(&self, view: ImageView, zoom: f32, anchor: Point<Pixels>) -> ImageView {
        if !zoom.is_finite() {
            return view;
        }
        let zoom = zoom.clamp(self.opening_zoom, MAX_ZOOM);
        if self.is_opening(zoom) {
            return ImageView::default();
        }
        let from = self.place(view);
        let ratio = zoom / from.zoom;
        let zoomed = ImageView {
            zoom: Some(zoom),
            pan: anchor - (anchor - from.pan) * ratio,
        };
        self.pan_to(zoomed, zoomed.pan)
    }

    /// Multiplies the current zoom by `factor`; see [`Self::zoom_to`].
    pub(super) fn zoom_by(&self, view: ImageView, factor: f32, anchor: Point<Pixels>) -> ImageView {
        self.zoom_to(view, self.place(view).zoom * factor, anchor)
    }

    /// Moves the image to `pan`, stopping at its edges.
    pub(super) fn pan_to(&self, view: ImageView, pan: Point<Pixels>) -> ImageView {
        let moved = ImageView { pan, ..view };
        ImageView {
            pan: self.place(moved).pan,
            ..moved
        }
    }

    pub(super) fn pan_by(&self, view: ImageView, delta: Point<Pixels>) -> ImageView {
        self.pan_to(view, self.place(view).pan + delta)
    }

    /// A double click zooms in from the opening size, and returns to it from any other.
    pub(super) fn toggle_zoom(&self, view: ImageView, anchor: Point<Pixels>) -> ImageView {
        if !self.place(view).is_opening {
            return ImageView::default();
        }
        // Going to 100% must be a visible step, so an image that opens close to it goes further.
        let zoom = if self.opening_zoom <= 0.8 { 1.0 } else { 2.0 };
        self.zoom_to(view, zoom, anchor)
    }

    fn is_opening(&self, zoom: f32) -> bool {
        zoom <= self.opening_zoom * (1.0 + ZOOM_TOLERANCE)
    }

    /// How far the image can move from the centre on each axis before an edge enters the view.
    fn pan_limit(&self, image: Size<Pixels>) -> Point<Pixels> {
        let limit = |image: Pixels, canvas: Pixels| {
            let overflow = image - canvas;
            if overflow > MIN_OVERFLOW {
                overflow / 2.0
            } else {
                px(0.0)
            }
        };
        point(
            limit(image.width, self.canvas.width),
            limit(image.height, self.canvas.height),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANVAS: Size<Pixels> = size(px(1000.0), px(600.0));

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    #[test]
    fn a_small_image_opens_at_one_and_a_half_logical_pixels_per_image_pixel() {
        let placement =
            Framing::new(CANVAS, Size::default(), Some((510, 140))).place(ImageView::default());
        assert_eq!(placement.size, size(px(765.0), px(210.0)));
        assert_eq!(placement.percentage(), 100);
        assert!(placement.is_opening && !placement.can_move);
    }

    #[test]
    fn only_the_opening_size_leaves_room_for_what_floats_over_the_view() {
        let framing = Framing::new(CANVAS, size(px(40.0), px(100.0)), Some((2000, 1000)));
        let opening = framing.place(ImageView::default());
        assert!((opening.size.width - px(960.0)).abs() < px(0.01));
        assert!((opening.size.height - px(480.0)).abs() < px(0.01));
        // 3000 × 1500 at 100%: its edges stop at those of the whole view.
        let moved = framing.place(framing.pan_by(framing.standard_view(), at(5000.0, 5000.0)));
        assert_eq!(moved.pan, at(1000.0, 450.0));
    }

    #[test]
    fn an_image_that_does_not_fit_never_reads_one_hundred_percent() {
        let placement =
            Framing::new(CANVAS, Size::default(), Some((668, 100))).place(ImageView::default());
        assert!((placement.size.width - px(1000.0)).abs() < px(0.01));
        assert_eq!(placement.percentage(), 99);
        let huge =
            Framing::new(CANVAS, Size::default(), Some((400_000, 10))).place(ImageView::default());
        assert_eq!(huge.percentage(), 1);
    }

    #[test]
    fn zooming_keeps_the_anchor_in_place() {
        // 2000 × 1500 is 3000 × 2250 at 100%. Doubling it around (50, 40) moves the centre from
        // (10, -20) to (-30, -80).
        let framing = Framing::new(CANVAS, Size::default(), Some((2000, 1500)));
        let view = framing.pan_by(framing.standard_view(), at(10.0, -20.0));
        let zoomed = framing.place(framing.zoom_to(view, 2.0, at(50.0, 40.0)));
        assert!((zoomed.pan.x - px(-30.0)).abs() < px(0.01));
        assert!((zoomed.pan.y - px(-80.0)).abs() < px(0.01));
    }

    #[test]
    fn the_image_moves_exactly_as_when_part_of_it_is_hidden() {
        let framing = Framing::new(CANVAS, Size::default(), Some((2000, 100)));
        let placement = framing.place(framing.standard_view());
        assert!(placement.can_move, "3000 wide in a view of 1000");
        let moved = framing.place(framing.pan_by(framing.standard_view(), at(5000.0, 5000.0)));
        assert_eq!(moved.pan, at(1000.0, 0.0));
        assert!(!framing.place(ImageView::default()).can_move);
    }

    #[test]
    fn a_view_without_a_size_yet_does_not_break_the_geometry() {
        for canvas in [Size::default(), size(px(1000.0), px(0.0))] {
            let framing = Framing::new(canvas, Size::default(), None);
            let view = framing.pan_by(framing.standard_view(), at(50.0, 50.0));
            let placement = framing.place(framing.zoom_by(view, f32::NAN, at(1.0, 1.0)));
            assert!(placement.zoom.is_finite());
            assert!(f32::from(placement.pan.x + placement.pan.y).is_finite());
        }
    }

    /// Any sequence of zoom, movement and resizing leaves the image centred on an axis where it
    /// fits, and covering the view on an axis where it does not.
    #[test]
    fn no_sequence_of_inputs_loses_the_image() {
        for image in [Some((510, 140)), Some((2000, 1500)), Some((8, 9000)), None] {
            let mut canvas = CANVAS;
            let mut view = ImageView::default();
            let mut seed = 7_u32;
            let mut next = |range: f32| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                ((seed >> 16) as f32 / 65_535.0) * range
            };
            for step in 0..5000 {
                let framing = Framing::new(canvas, Size::default(), image);
                let anchor = at(next(1000.0) - 500.0, next(600.0) - 300.0);
                view = match next(5.0) as u32 {
                    0 => framing.zoom_by(view, 0.5 + next(1.2), anchor),
                    1 | 2 => framing.pan_by(view, at(next(4000.0) - 2000.0, next(4000.0) - 2000.0)),
                    3 => framing.toggle_zoom(view, anchor),
                    _ => {
                        canvas = size(px(200.0 + next(1500.0)), px(150.0 + next(1000.0)));
                        view
                    }
                };
                let framing = Framing::new(canvas, Size::default(), image);
                let placement = framing.place(view);
                assert!(placement.zoom >= framing.opening_zoom, "{image:?} {step}");
                for (pan, drawn, visible) in [
                    (placement.pan.x, placement.size.width, canvas.width),
                    (placement.pan.y, placement.size.height, canvas.height),
                ] {
                    let hidden = drawn - visible;
                    if hidden <= MIN_OVERFLOW {
                        assert_eq!(pan, px(0.0), "{image:?} {step}: {placement:?}");
                    } else {
                        assert!(
                            pan.abs() <= hidden / 2.0 + px(0.01),
                            "{image:?} {step}: {placement:?} in {canvas:?}"
                        );
                    }
                }
            }
        }
    }
}
