//! Reusable native image inspection: input, focus and drawing. The size, zoom and movement rules
//! live in [`model`].
//!
//! Pixel geometry is limited to measured viewports, natural raster dimensions and cursor deltas.

mod model;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _, ThemeStyled as _,
    h_flex, scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Bounds, Context, FocusHandle, Image, ImageFormat, ImageSource, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit,
    ParentElement as _, PinchEvent, Pixels, Point, Render, RenderImage, SMOOTH_SVG_SCALE_FACTOR,
    ScrollDelta, ScrollEvent, SharedString, Size, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, TestSupportExt as _, Window, canvas, div, img, point, px, size,
};

use self::model::{Framing, ImageView, Placement};
use crate::theme::OxideTheme;

const PAN_STEP_PX: f32 = 40.0;

/// A drag in progress. `pan` follows the pointer past the edges of the image, so the image starts
/// moving back only when the pointer is back where it stopped.
#[derive(Clone, Copy)]
struct PanDrag {
    button: MouseButton,
    position: Point<Pixels>,
    pan: Point<Pixels>,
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
    show_footer: bool,
    canvas_bounds: Rc<Cell<Bounds<Pixels>>>,
    focus_handle: FocusHandle,
    focus_on_next_render: Cell<bool>,
}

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
            show_footer: false,
            canvas_bounds: Rc::new(Cell::new(Bounds::default())),
            focus_handle: cx.focus_handle(),
            focus_on_next_render: Cell::new(false),
        }
    }

    pub fn with_footer(mut self, show: bool) -> Self {
        self.show_footer = show;
        self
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

    fn framing(&self) -> Framing {
        Framing::new(
            self.canvas_bounds.get().size,
            self.natural_size.or(self.decoded_size),
        )
    }

    fn placement(&self) -> Placement {
        self.framing().place(self.view)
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

    fn control_id(&self, control: &str) -> SharedString {
        format!("{}-{control}", self.id).into()
    }
}

impl Render for ImageInspectionState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus_on_next_render.replace(false) {
            self.focus_handle.focus(window, cx);
        }

        self.measure_undeclared_size(window, cx);

        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        if self.canvas_bounds.get().size == Size::default() {
            // First frame only: the layout below replaces this estimate with the measured viewport.
            let viewport = window.viewport_size();
            self.canvas_bounds.set(Bounds {
                origin: Point::default(),
                size: size(
                    viewport.width.max(px(320.0)),
                    (viewport.height - px(160.0)).max(px(240.0)),
                ),
            });
        }
        let placement = self.placement();
        let zoom_pct = placement.percentage();
        let is_fit = placement.is_opening;
        let is_standard = !is_fit && zoom_pct == 100;
        let canvas_size = self.canvas_bounds.get().size;
        let image_left = (canvas_size.width - placement.size.width) / 2.0 + placement.pan.x;
        let image_top = (canvas_size.height - placement.size.height) / 2.0 + placement.pan.y;
        let bounds_cell = Rc::clone(&self.canvas_bounds);
        let canvas_background = palette.background;

        v_flex()
            .id(self.control_id("inspection"))
            .track_focus(&self.focus_handle)
            .when(self.focus_handle.is_focused(window), |el| {
                el.focus_ring_style(window, cx)
            })
            .size_full()
            .min_w_0()
            .min_h_0()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "+" | "=" => {
                        this.step_zoom(1.25, cx);
                        cx.stop_propagation();
                    }
                    "-" => {
                        this.step_zoom(0.8, cx);
                        cx.stop_propagation();
                    }
                    "0" => {
                        this.reset_to_fit(cx);
                        cx.stop_propagation();
                    }
                    "1" => {
                        this.set_standard_size(cx);
                        cx.stop_propagation();
                    }
                    key @ ("left" | "right" | "up" | "down") if this.placement().can_move => {
                        let step = px(PAN_STEP_PX);
                        let delta = match key {
                            "left" => point(step, px(0.0)),
                            "right" => point(-step, px(0.0)),
                            "up" => point(px(0.0), step),
                            _ => point(px(0.0), -step),
                        };
                        this.pan_by(delta, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                h_flex()
                    .w_full()
                    .h_8()
                    .flex_shrink_0()
                    .px_3()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .overflow_x_scrollbar()
                    .border_b_1()
                    .border_color(palette.border)
                    .bg(palette.surface)
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .flex_shrink_0()
                            .child(
                                Button::new(self.control_id("zoom-out"))
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Minus)
                                    .disabled(placement.is_opening)
                                    .tooltip("Zoom out (-)")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.step_zoom(0.8, cx)),
                                    ),
                            )
                            .child(
                                Button::new(self.control_id("zoom-readout"))
                                    .xsmall()
                                    .ghost()
                                    .label(format!("{zoom_pct}%"))
                                    .tooltip("Fit to view (0)")
                                    .on_click(cx.listener(|this, _, _, cx| this.reset_to_fit(cx))),
                            )
                            .child(
                                Button::new(self.control_id("zoom-in"))
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Plus)
                                    .tooltip("Zoom in (+)")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.step_zoom(1.25, cx)),
                                    ),
                            )
                            .child(div().w(px(1.0)).h_3p5().bg(palette.border).mx_1())
                            .child(
                                h_flex()
                                    .items_center()
                                    .p(px(2.0))
                                    .gap(px(2.0))
                                    .rounded(theme.radius)
                                    .bg(palette.background)
                                    .border_1()
                                    .border_color(palette.border)
                                    .child(
                                        Button::new(self.control_id("fit"))
                                            .xsmall()
                                            .ghost()
                                            .selected(is_fit)
                                            .label("Fit")
                                            .tooltip("Fit to view (0)")
                                            .on_click(
                                                cx.listener(|this, _, _, cx| this.reset_to_fit(cx)),
                                            ),
                                    )
                                    .child(
                                        Button::new(self.control_id("zoom-100"))
                                            .xsmall()
                                            .ghost()
                                            .selected(is_standard)
                                            .label("1:1")
                                            .tooltip("Standard size (100%) (1)")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.set_standard_size(cx)
                                            })),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .id(self.control_id("inspection-viewport"))
                    .test_support()
                    .aria_label(if palette.is_dark {
                        "Image viewport · Dark backdrop"
                    } else {
                        "Image viewport · Light backdrop"
                    })
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .bg(canvas_background)
                    .when(placement.can_move, |element| {
                        if self.panning.is_some() {
                            element.cursor_grabbing()
                        } else {
                            element.cursor_grab()
                        }
                    })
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
                            if event.click_count >= 2 {
                                let anchor = event.position - this.canvas_bounds.get().center();
                                let view = this.framing().toggle_zoom(this.view, anchor);
                                this.panning = None;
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
                        cx.listener(|this, _, _, cx| {
                            if this.panning.take().is_some() {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.panning.take().is_some() {
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        canvas(
                            move |bounds, window, cx| {
                                let previous = bounds_cell.replace(bounds).size;
                                if (bounds.size.width - previous.width).abs() > px(0.5)
                                    || (bounds.size.height - previous.height).abs() > px(0.5)
                                {
                                    // A refresh requested while drawing is ignored, so ask for it
                                    // once this frame is done.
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
                            .id(self.control_id("inspection-content"))
                            .test_support()
                            .absolute()
                            .left(image_left)
                            .top(image_top)
                            .w(placement.size.width)
                            .h(placement.size.height)
                            .child(
                                img(self.source.clone())
                                    .id(self.control_id("animated-image"))
                                    .w_full()
                                    .h_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    ),
            )
            .when(self.show_footer, |root| {
                root.child(
                    h_flex()
                        .w_full()
                        .h_7()
                        .flex_shrink_0()
                        .px_3()
                        .justify_between()
                        .items_center()
                        .border_t_1()
                        .border_color(palette.border)
                        .bg(palette.surface)
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("Pinch or scroll wheel to zoom · Two-finger scroll or drag to pan · Double-click to reset")
                        .child(if is_fit {
                            format!("Fit ({zoom_pct}%)")
                        } else {
                            format!("{zoom_pct}%")
                        }),
                )
            })
    }
}
