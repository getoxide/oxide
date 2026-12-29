//! Reusable native image inspection: input, focus and drawing. The size, zoom and movement rules
//! live in [`model`].
//!
//! [`ImageInspectionState`] renders itself in a **Code workspace** tab. The image lightbox places the
//! same viewport and zoom controls on its own layer, so the two never drift apart.
//!
//! Pixel geometry is limited to measured viewports, natural raster dimensions and cursor deltas.
//! Inspection spacing is resolved from `rem`.

mod model;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _, ThemeStyled as _,
    h_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Bounds, Context, Div, EventEmitter, FocusHandle, Image, ImageFormat,
    ImageSource, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement as _, PinchEvent, Pixels, Point, Render,
    RenderImage, SMOOTH_SVG_SCALE_FACTOR, ScrollDelta, ScrollEvent, SharedString, Size,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, TestSupportExt as _, Window,
    canvas, div, img, point, px, rems, size,
};

use self::model::{Framing, ImageView, Placement};
use crate::theme::{OxidePalette, OxideTheme};

const PAN_STEP_PX: f32 = 40.0;
/// How far the pointer may travel between press and release for a click on the background: beyond
/// it, the gesture was a drag.
const CLICK_SLOP_PX: f32 = 4.0;
/// The room a tab keeps free around an image at its opening size, both sides together: the zoom controls float
/// over the bottom.
const TAB_FIT_INSET_REMS: Size<f32> = Size {
    width: 2.5,
    height: 6.0,
};
/// The same for the lightbox, whose caption floats over the top as well.
const LIGHTBOX_FIT_INSET_REMS: Size<f32> = Size {
    width: 3.0,
    height: 6.5,
};

/// A drag in progress. `pan` follows the pointer past the edges of the image, so the image starts
/// moving back only when the pointer is back where it stopped.
#[derive(Clone, Copy)]
struct PanDrag {
    button: MouseButton,
    position: Point<Pixels>,
    pan: Point<Pixels>,
}

/// Where the image is inspected, which decides its colors and the room left around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InspectionSurface {
    /// A **Code workspace** tab, in the app theme's colors.
    Tab,
    /// The image lightbox, dark in both themes.
    Lightbox,
}

/// What the owner of an [`ImageInspectionState`] may react to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageInspectionEvent {
    /// The user clicked beside the image. Releasing a drag there is not a click.
    BackgroundClicked,
}

/// An image on its way between its place in the page and its place in the viewport, in window
/// coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ImageFlight {
    pub(crate) image: Bounds<Pixels>,
    /// The part of the window the image shows through.
    pub(crate) clip: Bounds<Pixels>,
}

/// Retained image-inspection behavior. Owners embed the entity and may replace its image without
/// recreating zoom, pan or focus state.
pub struct ImageInspectionState {
    id: SharedString,
    source: ImageSource,
    natural_size: Option<(u32, u32)>,
    /// Dimensions of the decoded image, for a file that does not declare its own.
    decoded_size: Option<(u32, u32)>,
    view: ImageView,
    panning: Option<PanDrag>,
    /// Where a left press began beside the image: it may turn out to be a click there.
    background_press: Option<Point<Pixels>>,
    surface: InspectionSurface,
    canvas_bounds: Rc<Cell<Bounds<Pixels>>>,
    fit_inset: Cell<Size<Pixels>>,
    focus_handle: FocusHandle,
    focus_on_next_render: Cell<bool>,
}

impl EventEmitter<ImageInspectionEvent> for ImageInspectionState {}

impl ImageInspectionState {
    pub fn new(
        id: impl Into<SharedString>,
        image: Arc<Image>,
        natural_size: Option<(u32, u32)>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_source(id, ImageSource::Image(image), natural_size, cx)
    }

    /// Creates an inspection surface for an image already rasterized off the UI thread.
    pub fn new_rendered(
        id: impl Into<SharedString>,
        image: Arc<RenderImage>,
        natural_size: Option<(u32, u32)>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_source(id, ImageSource::Render(image), natural_size, cx)
    }

    /// Creates the inspection state behind the image lightbox.
    pub(crate) fn for_lightbox(
        source: ImageSource,
        natural_size: Option<(u32, u32)>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut state = Self::with_source("lightbox", source, natural_size, cx);
        state.surface = InspectionSurface::Lightbox;
        state
    }

    fn with_source(
        id: impl Into<SharedString>,
        source: ImageSource,
        natural_size: Option<(u32, u32)>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            id: id.into(),
            source,
            natural_size,
            decoded_size: None,
            view: ImageView::default(),
            panning: None,
            background_press: None,
            surface: InspectionSurface::Tab,
            canvas_bounds: Rc::new(Cell::new(Bounds::default())),
            // Render resolves the actual rem-based inset before any measured viewport is used.
            fit_inset: Cell::new(size(px(40.0), px(40.0))),
            focus_handle: cx.focus_handle(),
            focus_on_next_render: Cell::new(false),
        }
    }

    /// Replaces the image while preserving zoom and pan when natural dimensions match.
    pub fn set_image(
        &mut self,
        image: Arc<Image>,
        natural_size: Option<(u32, u32)>,
        cx: &mut Context<Self>,
    ) {
        self.replace_source(ImageSource::Image(image), natural_size, cx);
    }

    /// Replaces the rasterized image while preserving zoom and pan when natural dimensions match.
    pub fn set_rendered_image(
        &mut self,
        image: Arc<RenderImage>,
        natural_size: Option<(u32, u32)>,
        cx: &mut Context<Self>,
    ) {
        self.replace_source(ImageSource::Render(image), natural_size, cx);
    }

    fn replace_source(
        &mut self,
        source: ImageSource,
        natural_size: Option<(u32, u32)>,
        cx: &mut Context<Self>,
    ) {
        let same_dimensions = self.natural_size == natural_size && natural_size.is_some();
        self.source = source;
        self.natural_size = natural_size;
        self.decoded_size = None;
        if !same_dimensions {
            self.reset_to_fit(cx);
        } else {
            cx.notify();
        }
    }

    pub fn natural_size(&self) -> Option<(u32, u32)> {
        self.natural_size
    }

    pub fn focus_on_next_render(&self) {
        self.focus_on_next_render.set(true);
    }

    /// Whether the focus was asked for since the last call.
    pub(crate) fn take_focus_request(&self) -> bool {
        self.focus_on_next_render.replace(false)
    }

    /// The zoom, where 100% is the standard size.
    pub fn zoom_percentage(&self) -> u32 {
        self.placement().percentage()
    }

    /// Distance of the image's centre from the centre of the viewport.
    pub fn pan(&self) -> Point<Pixels> {
        self.placement().pan
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// The image's dimensions, as declared by the file or else as decoded.
    pub(crate) fn image_size(&self) -> Option<(u32, u32)> {
        self.natural_size.or(self.decoded_size)
    }

    fn framing(&self) -> Framing {
        Framing::new(
            self.canvas_bounds.get().size,
            self.fit_inset.get(),
            self.image_size(),
        )
    }

    fn placement(&self) -> Placement {
        self.framing().place(self.view)
    }

    /// Where the image rests at the current zoom and pan, in window coordinates.
    pub(crate) fn image_bounds(&self) -> Bounds<Pixels> {
        let placement = self.placement();
        Bounds::centered_at(
            self.canvas_bounds.get().center() + placement.pan,
            placement.size,
        )
    }

    /// Gives the viewport its place before the first layout measures it, so that nothing is drawn
    /// at a guessed position.
    pub(crate) fn place_viewport(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.canvas_bounds.set(bounds);
        self.resolve_fit_inset(window);
        self.measure_undeclared_size(window, cx);
    }

    /// Reads the dimensions of the drawn image when the file does not declare them, such as an SVG
    /// with neither a size nor a `viewBox`. The limits need them to know where the image ends.
    fn measure_undeclared_size(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.natural_size.is_some() || self.decoded_size.is_some() {
            return;
        }
        let (decoded, is_vector) = match &self.source {
            ImageSource::Render(image) => (Some(Arc::clone(image)), true),
            ImageSource::Image(image) => (
                Arc::clone(image).use_render_image(window, cx),
                image.format() == ImageFormat::Svg,
            ),
            _ => (None, false),
        };
        // GPUI rasterizes vectors at a multiple of their size.
        let scale = if is_vector {
            SMOOTH_SVG_SCALE_FACTOR
        } else {
            1.0
        };
        self.decoded_size = decoded.map(|image| {
            let size = image.size(0);
            let side = |pixels: i32| (pixels as f32 / scale).round().max(1.0) as u32;
            (side(size.width.0), side(size.height.0))
        });
        if self.decoded_size.is_some() {
            // What the window drew before this view, such as a status bar, used the old zoom.
            window.defer(cx, |window, _| window.refresh());
        }
    }

    fn resolve_fit_inset(&self, window: &Window) {
        let inset = match self.surface {
            InspectionSurface::Tab => TAB_FIT_INSET_REMS,
            InspectionSurface::Lightbox => LIGHTBOX_FIT_INSET_REMS,
        };
        let rem = window.rem_size();
        self.fit_inset.set(size(
            rems(inset.width).to_pixels(rem),
            rems(inset.height).to_pixels(rem),
        ));
    }

    /// The palette of the controls: the lightbox is dark whatever the theme.
    fn palette(&self, cx: &App) -> OxidePalette {
        match self.surface {
            InspectionSurface::Tab => OxideTheme::read(cx).palette,
            InspectionSurface::Lightbox => OxidePalette::dark(),
        }
    }

    fn set_view(&mut self, view: ImageView, cx: &mut Context<Self>) {
        self.view = view;
        let placement = self.placement();
        self.panning = self
            .panning
            .filter(|_| placement.can_move)
            .map(|drag| PanDrag {
                pan: placement.pan,
                ..drag
            });
        cx.notify();
    }

    fn reset_to_fit(&mut self, cx: &mut Context<Self>) {
        self.background_press = None;
        self.set_view(ImageView::default(), cx);
    }

    fn set_standard_size(&mut self, cx: &mut Context<Self>) {
        let view = self.framing().standard_view();
        self.set_view(view, cx);
    }

    fn step_zoom(&mut self, factor: f32, cx: &mut Context<Self>) {
        let view = self.framing().zoom_by(self.view, factor, Point::default());
        self.set_view(view, cx);
    }

    fn zoom_at_window_position(
        &mut self,
        factor: f32,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let anchor = position - self.canvas_bounds.get().center();
        let view = self.framing().zoom_by(self.view, factor, anchor);
        self.set_view(view, cx);
    }

    fn pan_by(&mut self, delta: Point<Pixels>, cx: &mut Context<Self>) {
        let view = self.framing().pan_by(self.view, delta);
        self.set_view(view, cx);
    }

    fn start_drag(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let placement = self.placement();
        if placement.can_move {
            self.panning = Some(PanDrag {
                button: event.button,
                position: event.position,
                pan: placement.pan,
            });
            cx.notify();
        }
    }

    fn drag_to(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(mut drag) = self.panning.take() else {
            return;
        };
        if event.pressed_button == Some(drag.button) {
            drag.pan += event.position - drag.position;
            drag.position = event.position;
            self.view = self.framing().pan_to(self.view, drag.pan);
            self.panning = Some(drag);
        }
        cx.notify();
    }

    fn control_id(&self, control: &str) -> SharedString {
        format!("{}-{control}", self.id).into()
    }
}

impl ImageInspectionState {
    /// The keys that work wherever the focus is inside the inspected image's surface.
    pub(crate) fn handle_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "+" | "=" => {
                self.step_zoom(1.25, cx);
                cx.stop_propagation();
            }
            "-" => {
                self.step_zoom(0.8, cx);
                cx.stop_propagation();
            }
            "0" => {
                self.reset_to_fit(cx);
                cx.stop_propagation();
            }
            "1" => {
                self.set_standard_size(cx);
                cx.stop_propagation();
            }
            key @ ("left" | "right" | "up" | "down") if self.placement().can_move => {
                let step = px(PAN_STEP_PX);
                let delta = match key {
                    "left" => point(step, px(0.0)),
                    "right" => point(-step, px(0.0)),
                    "up" => point(px(0.0), step),
                    _ => point(px(0.0), -step),
                };
                self.pan_by(delta, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// Reports a click beside the image, unless the pointer moved in between or ended on the image.
    fn finish_background_press(&mut self, released: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(pressed) = self.background_press.take() else {
            return;
        };
        let moved = (f32::from(released.x) - f32::from(pressed.x))
            .hypot(f32::from(released.y) - f32::from(pressed.y));
        if moved <= CLICK_SLOP_PX && !self.image_bounds().contains(&released) {
            cx.emit(ImageInspectionEvent::BackgroundClicked);
        }
    }

    /// The area the image is inspected in, filling its parent. During a `flight` the image is
    /// drawn where the flight puts it.
    pub(crate) fn render_viewport(
        &mut self,
        flight: Option<ImageFlight>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let canvas_bounds = self.canvas_bounds.get();
        let ImageFlight { image, clip } = flight.unwrap_or_else(|| ImageFlight {
            image: self.image_bounds(),
            clip: canvas_bounds,
        });
        let can_move = self.placement().can_move;
        let is_lightbox = self.surface == InspectionSurface::Lightbox;
        let page_background = OxideTheme::read(cx).palette.background;
        let is_dark = self.palette(cx).is_dark;
        let bounds_cell = Rc::clone(&self.canvas_bounds);

        let viewport = div()
            .id(self.control_id("inspection-viewport"))
            .test_support()
            .aria_label(if is_dark {
                "Image viewport · Dark backdrop"
            } else {
                "Image viewport · Light backdrop"
            })
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .when(!is_lightbox, |element| element.bg(page_background))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let previous = bounds_cell.replace(bounds).size;
                        if (bounds.size.width - previous.width).abs() > px(0.5)
                            || (bounds.size.height - previous.height).abs() > px(0.5)
                        {
                            // A refresh requested while drawing is ignored, so ask for it once
                            // this frame is done.
                            window.defer(cx, |window, _| window.refresh());
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .absolute()
                    .left(clip.origin.x - canvas_bounds.origin.x)
                    .top(clip.origin.y - canvas_bounds.origin.y)
                    .w(clip.size.width)
                    .h(clip.size.height)
                    .overflow_hidden()
                    .child(
                        div()
                            .id(self.control_id("inspection-content"))
                            .test_support()
                            .absolute()
                            .left(image.origin.x - clip.origin.x)
                            .top(image.origin.y - clip.origin.y)
                            .w(image.size.width)
                            .h(image.size.height)
                            // A transparent image or diagram is drawn for the page's background,
                            // not for the dark one here.
                            .when(is_lightbox && self.image_size().is_some(), |element| {
                                element.bg(page_background)
                            })
                            .child(
                                img(self.source.clone())
                                    .id(self.control_id("animated-image"))
                                    .w_full()
                                    .h_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    ),
            );
        Self::with_gestures(viewport, cx)
            .when(can_move, |element| {
                if self.panning.is_some() {
                    element.cursor_grabbing()
                } else {
                    element.cursor_grab()
                }
            })
            .into_any_element()
    }

    fn with_gestures<E: InteractiveElement>(viewport: E, cx: &mut Context<Self>) -> E {
        viewport
            .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| {
                let delta = event.delta;
                if !delta.is_finite() || delta.abs() <= f32::EPSILON {
                    return;
                }
                this.zoom_at_window_position((1.0 + delta).max(0.01), event.position, cx);
                cx.stop_propagation();
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                let is_zoom_modifier = event.modifiers.control || event.modifiers.platform;
                match event.delta {
                    ScrollDelta::Pixels(delta) if !is_zoom_modifier => {
                        if f32::from(delta.x).abs() <= f32::EPSILON
                            && f32::from(delta.y).abs() <= f32::EPSILON
                        {
                            return;
                        }
                        this.pan_by(delta, cx);
                        cx.stop_propagation();
                    }
                    _ => {
                        let delta_y = f32::from(event.delta.pixel_delta(px(32.0)).y);
                        if delta_y.abs() <= f32::EPSILON {
                            return;
                        }
                        let factor = (delta_y * 0.0025).exp();
                        this.zoom_at_window_position(factor, event.position, cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.start_drag(event, cx);
                    cx.stop_propagation();
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.background_press =
                        (!this.image_bounds().contains(&event.position)).then_some(event.position);
                    if event.click_count >= 2 {
                        let anchor = event.position - this.canvas_bounds.get().center();
                        let view = this.framing().toggle_zoom(this.view, anchor);
                        this.panning = None;
                        this.background_press = None;
                        this.set_view(view, cx);
                        cx.stop_propagation();
                        return;
                    }
                    this.start_drag(event, cx);
                    if this.panning.is_some() {
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.drag_to(event, cx);
            }))
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, _, _, cx| {
                    if this.panning.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Middle,
                cx.listener(|this, _, _, cx| {
                    if this.panning.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    if this.panning.take().is_some() {
                        cx.notify();
                    }
                    this.finish_background_press(event.position, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.background_press = None;
                    if this.panning.take().is_some() {
                        cx.notify();
                    }
                }),
            )
    }

    /// The zoom controls: one small group that floats over the image.
    pub(crate) fn render_zoom_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = self.palette(cx);
        let placement = self.placement();
        let is_fit = placement.is_opening;
        let is_standard = !is_fit && placement.percentage() == 100;
        media_overlay(&palette, cx)
            .id(self.control_id("zoom-controls"))
            .test_support()
            .gap_0p5()
            .p_0p5()
            .child(
                media_button(self.control_id("zoom-out"), &palette, false, cx)
                    .icon(IconName::Minus)
                    .accessibility_label("Zoom out")
                    .disabled(is_fit)
                    .tooltip("Zoom out (-)")
                    .on_click(cx.listener(|this, _, _, cx| this.step_zoom(0.8, cx))),
            )
            .child(
                media_button(self.control_id("zoom-readout"), &palette, false, cx)
                    // Wide enough for four characters, so the group keeps still while zooming.
                    .min_w(rems(3.25))
                    .label(format!("{}%", placement.percentage()))
                    .tooltip("Fit to view (0)")
                    .on_click(cx.listener(|this, _, _, cx| this.reset_to_fit(cx))),
            )
            .child(
                media_button(self.control_id("zoom-in"), &palette, false, cx)
                    .icon(IconName::Plus)
                    .accessibility_label("Zoom in")
                    .tooltip("Zoom in (+)")
                    .on_click(cx.listener(|this, _, _, cx| this.step_zoom(1.25, cx))),
            )
            .child(
                media_button(self.control_id("fit"), &palette, is_fit, cx)
                    .ml_2()
                    .label("Fit")
                    .aria_selected(is_fit)
                    .tooltip("Fit to view (0)")
                    .on_click(cx.listener(|this, _, _, cx| this.reset_to_fit(cx))),
            )
            .child(
                media_button(self.control_id("zoom-100"), &palette, is_standard, cx)
                    .label("1:1")
                    .aria_selected(is_standard)
                    .tooltip("Standard size (100%) (1)")
                    .on_click(cx.listener(|this, _, _, cx| this.set_standard_size(cx))),
            )
            .into_any_element()
    }
}

/// The surface of anything that floats over an image: opaque enough to stay readable over a white
/// image and a black one.
pub(crate) fn media_overlay(palette: &OxidePalette, cx: &App) -> Div {
    h_flex()
        .occlude()
        .flex_shrink_0()
        .items_center()
        .rounded(cx.theme().radius_lg)
        .bg(palette.media_overlay())
        .text_color(palette.text)
}

/// A quiet button on a [`media_overlay`], in the colors of `palette` rather than of the theme.
pub(crate) fn media_button(
    id: impl Into<SharedString>,
    palette: &OxidePalette,
    selected: bool,
    cx: &App,
) -> Button {
    let foreground = if selected {
        palette.text_bright
    } else {
        palette.text_muted
    };
    Button::new(id.into())
        .small()
        .custom(
            ButtonCustomVariant::new(cx)
                .foreground(foreground)
                .hover_foreground(palette.text_bright)
                .hover(palette.element_hover)
                .active(palette.border_focused),
        )
        .selected(selected)
}

impl Render for ImageInspectionState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.take_focus_request() {
            self.focus_handle.focus(window, cx);
        }
        let mut bounds = self.canvas_bounds.get();
        if bounds.size == Size::default() {
            // First frame only: the layout below replaces this estimate with the measured viewport.
            let window_size = window.viewport_size();
            bounds.size = size(
                window_size.width.max(px(320.0)),
                (window_size.height - px(160.0)).max(px(240.0)),
            );
        }
        self.place_viewport(bounds, window, cx);
        let viewport = self.render_viewport(None, cx);
        let controls = self.render_zoom_controls(cx);

        div()
            .id(self.control_id("inspection"))
            .track_focus(&self.focus_handle)
            .when(self.focus_handle.is_focused(window), |el| {
                el.focus_ring_style(window, cx)
            })
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .on_key_down(cx.listener(|this, event, _, cx| this.handle_key(event, cx)))
            .child(viewport)
            .child(floating_controls(controls))
    }
}

/// Centers the zoom controls over the bottom of the surface they are placed in.
pub(crate) fn floating_controls(controls: AnyElement) -> Div {
    h_flex()
        .absolute()
        .bottom_3()
        .left_0()
        .right_0()
        .justify_center()
        .child(controls)
}
