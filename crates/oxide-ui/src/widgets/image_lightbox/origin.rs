//! Where an image is drawn in the page, so that the lightbox can grow out of it and shrink back.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gpui_kit::{
    AnyElement, App, Bounds, ElementId, IntoElement, Pixels, RenderOnce, Size, Styled as _, Window,
    canvas, point, px, size,
};

/// An image's box in the page, in window coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Placement {
    pub(super) bounds: Bounds<Pixels>,
    /// The part of `bounds` that no scroll container cuts off.
    pub(super) visible: Bounds<Pixels>,
}

type Slot = Cell<Placement>;

/// Links an image in the page to the lightbox it opens.
///
/// Add [`Self::probe`] over the image and hand the same value to
/// [`ImageLightbox::origin`](super::ImageLightbox::origin).
#[derive(Clone, Default)]
pub struct ImageOrigin(Rc<RefCell<Weak<Slot>>>);

impl ImageOrigin {
    /// An invisible child that measures the box it is placed in. `id` must be stable and unique in
    /// the page: once no element with it is drawn, the image counts as gone.
    pub fn probe(&self, id: impl Into<ElementId>) -> AnyElement {
        OriginProbe {
            id: id.into(),
            origin: self.clone(),
        }
        .into_any_element()
    }

    /// The image's place in the last frame that drew it, unless it is gone or scrolled away.
    pub(super) fn placement(&self) -> Option<Placement> {
        let placement = self.0.borrow().upgrade()?.get();
        let visible = placement.visible.size;
        (visible.width >= px(1.0) && visible.height >= px(1.0)).then_some(placement)
    }
}

#[derive(IntoElement)]
struct OriginProbe {
    id: ElementId,
    origin: ImageOrigin,
}

impl RenderOnce for OriginProbe {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // The window keeps this state only while the element is drawn. The slot outlives a redraw
        // of the page, and its last strong reference goes away with the image.
        let state = window.use_keyed_state(self.id, cx, |_, _| Rc::new(Slot::default()));
        let slot = Rc::clone(state.read(cx));
        *self.origin.0.borrow_mut() = Rc::downgrade(&slot);
        canvas(
            move |bounds, window, _| {
                slot.set(Placement {
                    bounds,
                    visible: bounds.intersect(&window.content_mask().bounds),
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }
}

/// The box an image of `natural_size` fills when it is fitted inside `bounds`.
pub(super) fn fitted(bounds: Bounds<Pixels>, natural_size: Option<(u32, u32)>) -> Bounds<Pixels> {
    let Some((width, height)) = natural_size.filter(|(width, height)| *width > 0 && *height > 0)
    else {
        return bounds;
    };
    let (width, height) = (width as f32, height as f32);
    let scale = (f32::from(bounds.size.width) / width).min(f32::from(bounds.size.height) / height);
    let fitted: Size<Pixels> = size(px(width * scale), px(height * scale));
    let center = bounds.center();
    Bounds::new(
        point(
            center.x - fitted.width * 0.5,
            center.y - fitted.height * 0.5,
        ),
        fitted,
    )
}

/// The box `progress` of the way from `from` to `to`.
pub(super) fn between(from: Bounds<Pixels>, to: Bounds<Pixels>, progress: f32) -> Bounds<Pixels> {
    let mix = |from: Pixels, to: Pixels| from + (to - from) * progress;
    Bounds::new(
        point(
            mix(from.origin.x, to.origin.x),
            mix(from.origin.y, to.origin.y),
        ),
        size(
            mix(from.size.width, to.size.width),
            mix(from.size.height, to.size.height),
        ),
    )
}
