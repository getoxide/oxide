//! Reusable native image inspection with fit/actual-size zoom, cursor anchoring and pan.
//!
//! Pixel geometry is limited to measured viewports, natural raster dimensions and cursor deltas.
//! Layout minima and inspection spacing are resolved from `rem`.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Selectable as _, Sizable as _, ThemeStyled as _, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Bounds, Context, FocusHandle, Image, ImageSource, InteractiveElement as _, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, ParentElement as _,
    PinchEvent, Pixels, Point, Render, RenderImage, ScrollDelta, ScrollEvent, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, TestSupportExt as _, Window,
    canvas, div, img, point, px, rems,
};

use crate::theme::OxideTheme;

const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 8.0;
const PAN_STEP_PX: f32 = 40.0;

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
    show_footer: bool,
    canvas_bounds: Rc<Cell<Bounds<Pixels>>>,
    canvas_margin: Cell<Option<Pixels>>,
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
            zoom_mode: ImageZoomMode::Fit,
            pan: point(px(0.0), px(0.0)),
            panning: None,
            show_footer: false,
            canvas_bounds: Rc::new(Cell::new(Bounds::default())),
            canvas_margin: Cell::new(None),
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

    fn canvas_margin_px(&self) -> f32 {
        // First-frame fallback: 2.5 rem at Oxide's standard 16 px base. Render replaces it with
        // the actual rem-resolved margin before any measured viewport is used.
        self.canvas_margin.get().map_or(40.0, f32::from)
    }

    fn compute_fit_scale(&self, canvas_w: f32, canvas_h: f32) -> f32 {
        let margin = self.canvas_margin_px();
        let usable_w = (canvas_w - margin).max(1.0);
        let usable_h = (canvas_h - margin).max(1.0);
        match self.natural_size {
            Some((width, height)) if width > 0 && height > 0 => (usable_w / width as f32)
                .min(usable_h / height as f32)
                .min(1.0),
            _ => 1.0,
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

impl Render for ImageInspectionState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus_on_next_render.replace(false) {
            self.focus_handle.focus(window, cx);
        }

        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let viewport = window.viewport_size();
        self.canvas_margin
            .set(Some(rems(2.5).to_pixels(window.rem_size())));
        let stored_bounds = self.canvas_bounds.get();
        let canvas_w = if f32::from(stored_bounds.size.width) > 1.0 {
            f32::from(stored_bounds.size.width)
        } else {
            f32::from(viewport.width).max(320.0)
        };
        let canvas_h = if f32::from(stored_bounds.size.height) > 1.0 {
            f32::from(stored_bounds.size.height)
        } else {
            (f32::from(viewport.height) - 160.0).max(240.0)
        };
        let fit_scale = self.compute_fit_scale(canvas_w, canvas_h);
        let effective_scale = self.effective_scale(canvas_w, canvas_h);
        let is_fit = matches!(self.zoom_mode, ImageZoomMode::Fit);
        let is_100 =
            matches!(self.zoom_mode, ImageZoomMode::Custom(zoom) if (zoom - 1.0).abs() < 0.01);
        let is_zoomed_beyond_fit = effective_scale > fit_scale + 0.01;
        let zoom_pct = (effective_scale * 100.0).round() as u32;
        let (base_w, base_h) = match self.natural_size {
            Some((width, height)) if width > 0 && height > 0 => (width as f32, height as f32),
            _ => {
                let margin = self.canvas_margin_px();
                ((canvas_w - margin).max(1.0), (canvas_h - margin).max(1.0))
            }
        };
        let display_w = (base_w * effective_scale).max(1.0);
        let display_h = (base_h * effective_scale).max(1.0);
        let image_left = canvas_w * 0.5 + f32::from(self.pan.x) - display_w * 0.5;
        let image_top = canvas_h * 0.5 + f32::from(self.pan.y) - display_h * 0.5;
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
                        this.set_actual_size(cx);
                        cx.stop_propagation();
                    }
                    key @ ("left" | "right" | "up" | "down") => {
                        let (cw, ch) = this.measured_canvas_size();
                        let is_zoomed =
                            this.effective_scale(cw, ch) > this.compute_fit_scale(cw, ch) + 0.01;
                        if is_zoomed {
                            match key {
                                "left" => this.pan.x += px(PAN_STEP_PX),
                                "right" => this.pan.x -= px(PAN_STEP_PX),
                                "up" => this.pan.y += px(PAN_STEP_PX),
                                "down" => this.pan.y -= px(PAN_STEP_PX),
                                _ => {}
                            }
                            cx.notify();
                            cx.stop_propagation();
                        }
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
                                            .selected(is_100)
                                            .label("1:1")
                                            .tooltip("Actual size (100%) (1)")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.set_actual_size(cx)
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
                    .when(self.panning.is_some(), |element| element.cursor_grabbing())
                    .when(self.panning.is_none() && is_zoomed_beyond_fit, |element| {
                        element.cursor_grab()
                    })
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
                            move |bounds, window, _| {
                                let prev = bounds_cell.get();
                                bounds_cell.set(bounds);
                                if (f32::from(bounds.size.width) - f32::from(prev.size.width)).abs()
                                    > 0.5
                                    || (f32::from(bounds.size.height) - f32::from(prev.size.height))
                                        .abs()
                                        > 0.5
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
                            .id(self.control_id("inspection-content"))
                            .test_support()
                            .absolute()
                            .left(px(image_left))
                            .top(px(image_top))
                            .w(px(display_w))
                            .h(px(display_h))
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
