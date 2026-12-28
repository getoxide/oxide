//! Reusable native image inspection with fit/actual-size zoom, cursor anchoring and pan.
//!
//! [`ImageInspectionState`] renders itself in a **Code workspace** tab. The image lightbox places the
//! same viewport and zoom controls on its own layer, so the two never drift apart.
//!
//! Pixel geometry is limited to measured viewports, natural raster dimensions and cursor deltas.
//! Layout minima and inspection spacing are resolved from `rem`.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Selectable as _, Sizable as _, ThemeStyled as _, h_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Bounds, Context, Div, EventEmitter, FocusHandle, Image, ImageSource,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ObjectFit, ParentElement as _, PinchEvent, Pixels, Point, Render, RenderImage,
    ScrollDelta, ScrollEvent, SharedString, Size, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, TestSupportExt as _, Window, canvas, div, img, point, px, rems, size,
};

use crate::theme::{OxidePalette, OxideTheme};

const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 8.0;
const PAN_STEP_PX: f32 = 40.0;
/// How far the pointer may travel between press and release for a click on the background: beyond
/// it, the gesture was a drag.
const CLICK_SLOP_PX: f32 = 4.0;
/// The room a tab keeps free around a fitted image, both sides together: the zoom controls float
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ImageZoomMode {
    Fit,
    Custom(f32),
}

#[derive(Clone, Copy)]
struct PanDrag {
    button: MouseButton,
    start_pos: Point<Pixels>,
    start_pan: Point<Pixels>,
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

/// Computes the pan that keeps the source pixel under `cursor_rel` stationary across a zoom.
pub fn zoom_around_cursor(
    old_scale: f32,
    new_scale: f32,
    old_pan: Point<Pixels>,
    cursor_rel: Point<Pixels>,
) -> Point<Pixels> {
    if old_scale <= f32::EPSILON {
        return old_pan;
    }
    let ratio = new_scale / old_scale;
    let cursor_x = f32::from(cursor_rel.x);
    let cursor_y = f32::from(cursor_rel.y);
    let pan_x = f32::from(old_pan.x);
    let pan_y = f32::from(old_pan.y);
    point(
        px(cursor_x - (cursor_x - pan_x) * ratio),
        px(cursor_y - (cursor_y - pan_y) * ratio),
    )
}

/// Retained image-inspection behavior. Owners embed the entity and may replace its image without
/// recreating zoom, pan or focus state.
pub struct ImageInspectionState {
    id: SharedString,
    source: ImageSource,
    natural_size: Option<(u32, u32)>,
    zoom_mode: ImageZoomMode,
    pan: Point<Pixels>,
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
            zoom_mode: ImageZoomMode::Fit,
            pan: point(px(0.0), px(0.0)),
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

    pub fn zoom_percentage(&self) -> u32 {
        let (canvas_w, canvas_h) = self.measured_canvas_size();
        let scale = self.effective_scale(canvas_w, canvas_h);
        (scale * 100.0).round() as u32
    }

    pub fn pan(&self) -> Point<Pixels> {
        self.pan
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// Uses the exact measured viewport after layout; the fallback only covers the first frame.
    fn measured_canvas_size(&self) -> (f32, f32) {
        let bounds = self.canvas_bounds.get();
        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        (
            if width > 1.0 { width } else { 320.0 },
            if height > 1.0 { height } else { 240.0 },
        )
    }

    fn compute_fit_scale(&self, canvas_w: f32, canvas_h: f32) -> f32 {
        let (usable_w, usable_h) = self.usable_size(canvas_w, canvas_h);
        match self.natural_size {
            Some((width, height)) if width > 0 && height > 0 => (usable_w / width as f32)
                .min(usable_h / height as f32)
                .min(1.0),
            _ => 1.0,
        }
    }

    fn usable_size(&self, canvas_w: f32, canvas_h: f32) -> (f32, f32) {
        let inset = self.fit_inset.get();
        (
            (canvas_w - f32::from(inset.width)).max(1.0),
            (canvas_h - f32::from(inset.height)).max(1.0),
        )
    }

    fn known_natural_size(&self) -> Option<(f32, f32)> {
        self.natural_size
            .filter(|(width, height)| *width > 0 && *height > 0)
            .map(|(width, height)| (width as f32, height as f32))
    }

    /// Where the image rests at the current zoom and pan, in window coordinates.
    pub(crate) fn image_bounds(&self) -> Bounds<Pixels> {
        let (canvas_w, canvas_h) = self.measured_canvas_size();
        let scale = self.effective_scale(canvas_w, canvas_h);
        let (base_w, base_h) = self
            .known_natural_size()
            .unwrap_or_else(|| self.usable_size(canvas_w, canvas_h));
        let (width, height) = ((base_w * scale).max(1.0), (base_h * scale).max(1.0));
        let origin = self.canvas_bounds.get().origin;
        Bounds::new(
            point(
                origin.x + self.pan.x + px((canvas_w - width) * 0.5),
                origin.y + self.pan.y + px((canvas_h - height) * 0.5),
            ),
            size(px(width), px(height)),
        )
    }

    /// Gives the viewport its place before the first layout measures it, so that nothing is drawn
    /// at a guessed position.
    pub(crate) fn place_viewport(&self, bounds: Bounds<Pixels>) {
        self.canvas_bounds.set(bounds);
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

    fn effective_scale(&self, canvas_w: f32, canvas_h: f32) -> f32 {
        match self.zoom_mode {
            ImageZoomMode::Fit => self.compute_fit_scale(canvas_w, canvas_h),
            ImageZoomMode::Custom(zoom) => zoom,
        }
    }

    fn reset_to_fit(&mut self, cx: &mut Context<Self>) {
        self.zoom_mode = ImageZoomMode::Fit;
        self.pan = point(px(0.0), px(0.0));
        self.panning = None;
        self.background_press = None;
        cx.notify();
    }

    fn set_custom_zoom(&mut self, next: f32, cx: &mut Context<Self>) {
        self.zoom_mode = ImageZoomMode::Custom(next.clamp(MIN_ZOOM, MAX_ZOOM));
        cx.notify();
    }

    fn set_actual_size(&mut self, cx: &mut Context<Self>) {
        self.pan = point(px(0.0), px(0.0));
        self.set_custom_zoom(1.0, cx);
    }

    fn step_zoom(&mut self, factor: f32, cx: &mut Context<Self>) {
        let (canvas_w, canvas_h) = self.measured_canvas_size();
        let old_scale = self.effective_scale(canvas_w, canvas_h);
        let new_scale = (old_scale * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.pan = zoom_around_cursor(old_scale, new_scale, self.pan, point(px(0.0), px(0.0)));
        self.zoom_mode = ImageZoomMode::Custom(new_scale);
        cx.notify();
    }

    fn zoom_at_window_position(
        &mut self,
        new_scale: f32,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let bounds = self.canvas_bounds.get();
        let (canvas_w, canvas_h) = self.measured_canvas_size();
        let old_scale = self.effective_scale(canvas_w, canvas_h);
        let clamped_scale = new_scale.clamp(MIN_ZOOM, MAX_ZOOM);
        let center = bounds.center();
        let cursor_rel = point(position.x - center.x, position.y - center.y);
        self.pan = zoom_around_cursor(old_scale, clamped_scale, self.pan, cursor_rel);
        self.zoom_mode = ImageZoomMode::Custom(clamped_scale);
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
                self.set_actual_size(cx);
                cx.stop_propagation();
            }
            key @ ("left" | "right" | "up" | "down") => {
                let (canvas_w, canvas_h) = self.measured_canvas_size();
                let is_zoomed = self.effective_scale(canvas_w, canvas_h)
                    > self.compute_fit_scale(canvas_w, canvas_h) + 0.01;
                if is_zoomed {
                    match key {
                        "left" => self.pan.x += px(PAN_STEP_PX),
                        "right" => self.pan.x -= px(PAN_STEP_PX),
                        "up" => self.pan.y += px(PAN_STEP_PX),
                        "down" => self.pan.y -= px(PAN_STEP_PX),
                        _ => {}
                    }
                    cx.notify();
                    cx.stop_propagation();
                }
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
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.resolve_fit_inset(window);
        if f32::from(self.canvas_bounds.get().size.width) <= 1.0 {
            // Only the first frame of a tab gets here: the measurement below replaces the guess.
            let window_size = window.viewport_size();
            self.canvas_bounds.set(Bounds::new(
                Point::default(),
                size(
                    window_size.width.max(px(320.0)),
                    (window_size.height - px(160.0)).max(px(240.0)),
                ),
            ));
        }
        let canvas_bounds = self.canvas_bounds.get();
        let ImageFlight { image, clip } = flight.unwrap_or_else(|| ImageFlight {
            image: self.image_bounds(),
            clip: canvas_bounds,
        });
        let (canvas_w, canvas_h) = self.measured_canvas_size();
        let is_zoomed_beyond_fit = self.effective_scale(canvas_w, canvas_h)
            > self.compute_fit_scale(canvas_w, canvas_h) + 0.01;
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
                    move |bounds, window, _| {
                        let previous = bounds_cell.replace(bounds);
                        let resized = |now: Pixels, before: Pixels| {
                            (f32::from(now) - f32::from(before)).abs() > 0.5
                        };
                        if resized(bounds.size.width, previous.size.width)
                            || resized(bounds.size.height, previous.size.height)
                        {
                            window.refresh();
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
                            .when(
                                is_lightbox && self.known_natural_size().is_some(),
                                |element| element.bg(page_background),
                            )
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
            .when(self.panning.is_some(), |element| element.cursor_grabbing())
            .when(self.panning.is_none() && is_zoomed_beyond_fit, |element| {
                element.cursor_grab()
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
                let (canvas_w, canvas_h) = this.measured_canvas_size();
                let old_scale = this.effective_scale(canvas_w, canvas_h);
                let factor = (1.0 + delta).max(0.01);
                this.zoom_at_window_position(old_scale * factor, event.position, cx);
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
                        this.pan = point(this.pan.x + delta.x, this.pan.y + delta.y);
                        cx.stop_propagation();
                        cx.notify();
                    }
                    _ => {
                        let delta_y = f32::from(event.delta.pixel_delta(px(32.0)).y);
                        if delta_y.abs() <= f32::EPSILON {
                            return;
                        }
                        let (canvas_w, canvas_h) = this.measured_canvas_size();
                        let old_scale = this.effective_scale(canvas_w, canvas_h);
                        let new_scale = old_scale * (delta_y * 0.0025).exp();
                        this.zoom_at_window_position(new_scale, event.position, cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.panning = Some(PanDrag {
                        button: MouseButton::Middle,
                        start_pos: event.position,
                        start_pan: this.pan,
                    });
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.background_press =
                        (!this.image_bounds().contains(&event.position)).then_some(event.position);
                    let (canvas_w, canvas_h) = this.measured_canvas_size();
                    if event.click_count >= 2 {
                        let fit = this.compute_fit_scale(canvas_w, canvas_h);
                        if matches!(this.zoom_mode, ImageZoomMode::Fit) {
                            this.pan = point(px(0.0), px(0.0));
                            this.set_custom_zoom(if fit >= 0.99 { 2.0 } else { 1.0 }, cx);
                        } else {
                            this.reset_to_fit(cx);
                        }
                        cx.stop_propagation();
                        return;
                    }
                    let fit = this.compute_fit_scale(canvas_w, canvas_h);
                    if this.effective_scale(canvas_w, canvas_h) > fit + 0.01 {
                        this.panning = Some(PanDrag {
                            button: MouseButton::Left,
                            start_pos: event.position,
                            start_pan: this.pan,
                        });
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let Some(drag) = this.panning else {
                    return;
                };
                if event.pressed_button == Some(drag.button) {
                    this.pan = point(
                        drag.start_pan.x + (event.position.x - drag.start_pos.x),
                        drag.start_pan.y + (event.position.y - drag.start_pos.y),
                    );
                } else {
                    this.panning = None;
                }
                cx.notify();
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
        let is_fit = matches!(self.zoom_mode, ImageZoomMode::Fit);
        let is_actual_size =
            matches!(self.zoom_mode, ImageZoomMode::Custom(zoom) if (zoom - 1.0).abs() < 0.01);
        media_overlay(&palette, cx)
            .id(self.control_id("zoom-controls"))
            .test_support()
            .gap_0p5()
            .p_0p5()
            .child(
                media_button(self.control_id("zoom-out"), &palette, false, cx)
                    .icon(IconName::Minus)
                    .accessibility_label("Zoom out")
                    .tooltip("Zoom out (-)")
                    .on_click(cx.listener(|this, _, _, cx| this.step_zoom(0.8, cx))),
            )
            .child(
                media_button(self.control_id("zoom-readout"), &palette, false, cx)
                    // Wide enough for four characters, so the group keeps still while zooming.
                    .min_w(rems(3.25))
                    .label(format!("{}%", self.zoom_percentage()))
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
                media_button(self.control_id("zoom-100"), &palette, is_actual_size, cx)
                    .label("1:1")
                    .aria_selected(is_actual_size)
                    .tooltip("Actual size (1)")
                    .on_click(cx.listener(|this, _, _, cx| this.set_actual_size(cx))),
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
        let viewport = self.render_viewport(None, window, cx);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_around_cursor_keeps_cursor_anchor_stationary() {
        let old_pan = point(px(10.0), px(-20.0));
        let cursor = point(px(50.0), px(40.0));
        let new_pan = zoom_around_cursor(1.0, 2.0, old_pan, cursor);
        assert!((f32::from(new_pan.x) - (-30.0)).abs() < 0.01);
        assert!((f32::from(new_pan.y) - (-80.0)).abs() < 0.01);
    }
}
