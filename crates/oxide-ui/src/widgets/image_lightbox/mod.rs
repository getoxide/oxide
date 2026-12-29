//! The image lightbox: one image over the darkened window, with its caption and a few quiet
//! controls floating over it.
//!
//! The lightbox is a dialog of the window, which gives it the focus trap, Escape and the return of
//! the focus. A dialog's own surface always keeps a margin to the window's edges, so that surface
//! stays empty and the lightbox draws on a layer above it that fills the window.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::base::motion::{Presence, Transition};
use gpui_kit::base::{POPUP_PRIORITY, layer_priority};
use gpui_kit::component::dialog::{DialogEntrance, DialogId};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, IconName, WindowExt as _, h_flex, window_paddings};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Bounds, ContentMask, Context, Div, Entity, ImageSource,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _, Window,
    WindowControlArea, canvas, deferred, div, point, px, rems, size, transparent_black,
};

use crate::links::open_external_link;
use crate::theme::{OxidePalette, TITLEBAR_HEIGHT};
use crate::widgets::image_inspection::{
    ImageFlight, ImageInspectionEvent, ImageInspectionState, floating_controls, media_button,
    media_overlay,
};

mod origin;
#[cfg(test)]
mod tests;

pub use origin::ImageOrigin;
use origin::{Placement, between, fitted};

/// An image to open in the lightbox.
pub struct ImageLightbox {
    source: ImageSource,
    natural_size: Option<(u32, u32)>,
    caption: SharedString,
    browser_url: Option<String>,
    origin: Option<ImageOrigin>,
}

impl ImageLightbox {
    pub fn new(source: impl Into<ImageSource>, natural_size: Option<(u32, u32)>) -> Self {
        Self {
            source: source.into(),
            natural_size,
            caption: "Image preview".into(),
            browser_url: None,
            origin: None,
        }
    }

    /// Names the image. A blank caption keeps the generic one.
    pub fn caption(mut self, caption: impl Into<SharedString>) -> Self {
        let caption = caption.into();
        if !caption.trim().is_empty() {
            self.caption = caption;
        }
        self
    }

    /// Offers to open the image at `url` in the browser, for images that come from GitHub.
    pub fn browser_url(mut self, url: impl Into<String>) -> Self {
        self.browser_url = Some(url.into());
        self
    }

    /// Lets the image grow out of its place in the page. Without it, the lightbox fades in.
    pub fn origin(mut self, origin: ImageOrigin) -> Self {
        self.origin = Some(origin);
        self
    }

    pub fn open(self, window: &mut Window, cx: &mut App) {
        let caption = self.caption.clone();
        let dialog_id = Rc::new(Cell::new(None));
        let view = cx.new(|cx| ImageLightboxView::new(self, Rc::clone(&dialog_id), window, cx));
        let opened = window.open_dialog(cx, move |dialog, _, _| {
            let content = view.clone();
            let closing = view.clone();
            dialog
                // The title is never seen: it names the dialog for assistive technology.
                .title(caption.clone())
                .w(px(0.0))
                .min_h_0()
                .p_0()
                .gap_0()
                .border_0()
                .shadow_none()
                .bg(transparent_black())
                .overlay(false)
                .close_button(false)
                .entrance(DialogEntrance::Fade)
                .on_ok(|_, _, _| false)
                .on_close(move |_, window, cx| {
                    closing.update(cx, |view, cx| view.leave(window, cx));
                })
                // The footer is the one part that the surface does not clip.
                .footer(content)
        });
        dialog_id.set(Some(opened));
    }
}

/// Reading the image's place in the page.
///
/// The framework can scroll a page without laying it out again, which leaves the measured place
/// behind. Asking for a full redraw brings it up to date in the frame *after* the one asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Measuring {
    Requested,
    Redrawing,
    Done,
}

struct ImageLightboxView {
    inspection: Entity<ImageInspectionState>,
    caption: SharedString,
    browser_url: Option<String>,
    origin: Option<ImageOrigin>,
    measuring: Measuring,
    placement: Option<Placement>,
    closing: bool,
    dialog_id: Rc<Cell<Option<DialogId>>>,
    _subscriptions: [Subscription; 2],
}

impl ImageLightboxView {
    fn new(
        lightbox: ImageLightbox,
        dialog_id: Rc<Cell<Option<DialogId>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let inspection = cx.new(|cx| {
            ImageInspectionState::for_lightbox(lightbox.source, lightbox.natural_size, cx)
        });
        inspection.read(cx).focus_on_next_render();
        let subscriptions = [
            cx.observe(&inspection, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &inspection,
                window,
                |this, _, event, window, cx| match event {
                    ImageInspectionEvent::BackgroundClicked => this.close(window, cx),
                },
            ),
        ];
        window.refresh();
        Self {
            inspection,
            caption: lightbox.caption,
            browser_url: lightbox.browser_url,
            origin: lightbox.origin,
            measuring: Measuring::Requested,
            placement: None,
            closing: false,
            dialog_id,
            _subscriptions: subscriptions,
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave(window, cx);
        if let Some(id) = self.dialog_id.take() {
            window.close_dialog_by_id(id, cx);
        }
    }

    /// Starts the way back, for a dialog that is closing.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.closing {
            self.closing = true;
            self.measuring = Measuring::Requested;
            window.refresh();
            cx.notify();
        }
    }

    /// Follows the image's place in the page. Returns whether it is known for this frame.
    fn measure_origin(&mut self) -> bool {
        match self.measuring {
            Measuring::Requested => {
                self.measuring = Measuring::Redrawing;
                // On the way back the place found while opening stands in for one frame.
                self.closing
            }
            Measuring::Redrawing => {
                self.measuring = Measuring::Done;
                self.placement = self.origin.as_ref().and_then(ImageOrigin::placement);
                true
            }
            Measuring::Done => true,
        }
    }

    fn render_header(&self, palette: &OxidePalette, cx: &Context<Self>) -> Div {
        let caption = self.caption.clone();
        let natural_size = self.inspection.read(cx).natural_size();
        let browser_url = self.browser_url.clone();
        h_flex()
            .absolute()
            .top(TITLEBAR_HEIGHT)
            .left_0()
            .right_0()
            .px_3()
            .pt_1()
            .gap_3()
            .items_center()
            // The two sides grow alike, which keeps the caption centered over the image.
            .child(div().flex_1())
            .child(
                media_overlay(palette, cx)
                    .id("lightbox-caption")
                    .test_support()
                    .flex_shrink(1.0)
                    .min_w_0()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .child(
                        div()
                            .id("lightbox-caption-text")
                            .test_support()
                            .aria_label(caption.clone())
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .tooltip({
                                let caption = caption.clone();
                                move |window, cx| {
                                    let caption = caption.clone();
                                    Tooltip::element(move |window, _| {
                                        div()
                                            .id("lightbox-caption-full")
                                            .test_support()
                                            // A tooltip is one line unless something limits it.
                                            .max_w(
                                                rems(30.0)
                                                    .to_pixels(window.rem_size())
                                                    .min(window.viewport_size().width - px(48.0)),
                                            )
                                            .child(caption.clone())
                                    })
                                    .build(window, cx)
                                }
                            })
                            .child(caption),
                    )
                    .when_some(natural_size, |row, (width, height)| {
                        let dimensions = SharedString::from(format!("{width} × {height}"));
                        row.child(
                            div()
                                .id("lightbox-dimensions")
                                .test_support()
                                .aria_label(dimensions.clone())
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child(dimensions),
                        )
                    }),
            )
            .child(
                h_flex().flex_1().justify_end().child(
                    media_overlay(palette, cx)
                        .gap_0p5()
                        .p_0p5()
                        .when_some(browser_url, |row, url| {
                            row.child(
                                media_button("lightbox-open-browser", palette, false, cx)
                                    .icon(IconName::ExternalLink)
                                    .accessibility_label("Open in browser")
                                    .tooltip("Open in browser")
                                    .on_click(move |_, window, cx| {
                                        open_external_link(&url, window, cx);
                                    }),
                            )
                        })
                        .child(
                            media_button("lightbox-close", palette, false, cx)
                                .icon(IconName::Close)
                                .accessibility_label("Close")
                                .tooltip("Close (Esc)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close(window, cx);
                                })),
                        ),
                ),
            )
    }
}

/// The part of the window the lightbox covers: all of it, without the shadow some Linux desktops
/// draw around it.
fn lightbox_frame(window: &Window) -> Bounds<Pixels> {
    let paddings = window_paddings(window);
    let viewport = window.viewport_size();
    Bounds::new(
        point(paddings.left, paddings.top),
        size(
            viewport.width - paddings.left - paddings.right,
            viewport.height - paddings.top - paddings.bottom,
        ),
    )
}

impl Render for ImageLightboxView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = OxidePalette::dark();
        let frame = lightbox_frame(window);
        // The image stays below the titlebar: the window buttons are there, and on Linux and
        // Windows Oxide draws them itself.
        let titlebar = TITLEBAR_HEIGHT;
        let stage = Bounds::new(
            point(frame.origin.x, frame.origin.y + titlebar),
            size(frame.size.width, frame.size.height - titlebar),
        );

        // The dialog leaves over the same time, then removes this view. Its own curve covers half
        // the way in the first frame, which would look like a jump on something this large.
        let motion = cx.theme().motion_tokens();
        let easing = motion.easing_move.clone();
        let transition = Transition::new(motion.duration_normal)
            .ease(move |delta| easing.sample(delta).clamp(0.0, 1.0));
        let progress = Presence::new("image-lightbox", !self.closing)
            .transition(transition)
            .sample(window, cx)
            .progress;

        let origin_known = self.measure_origin();
        let in_flight = self.closing || progress < 1.0;
        let placement = self.placement;
        let (viewport, controls) = self.inspection.update(cx, |inspection, cx| {
            inspection.place_viewport(stage, window, cx);
            let viewport = (!in_flight || origin_known).then(|| {
                let flight = in_flight.then(|| {
                    let resting = inspection.image_bounds();
                    placement.map_or(
                        ImageFlight {
                            image: resting,
                            clip: stage,
                        },
                        |place| ImageFlight {
                            image: between(
                                fitted(place.bounds, inspection.image_size()),
                                resting,
                                progress,
                            ),
                            clip: between(place.visible, stage, progress),
                        },
                    )
                });
                inspection.render_viewport(flight, cx)
            });
            (viewport, inspection.render_zoom_controls(cx))
        });
        let focus = self.inspection.read(cx).focus_handle().clone();
        if self.inspection.read(cx).take_focus_request() {
            focus.focus(window, cx);
        }
        // While it leaves, the page underneath is already usable again.
        let takes_pointer = !self.closing;

        let lightbox = div()
            .id("github-image-lightbox")
            .test_support()
            .track_focus(&focus)
            .relative()
            .w(frame.size.width)
            .h(frame.size.height)
            .occlude()
            .on_key_down(cx.listener(|this, event, _, cx| {
                this.inspection
                    .update(cx, |inspection, cx| inspection.handle_key(event, cx));
            }))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(OxidePalette::lightbox_scrim())
                    .opacity(progress),
            )
            .child(
                div()
                    .absolute()
                    .top(titlebar)
                    .left_0()
                    .right_0()
                    .bottom_0()
                    // An image with a place in the page moves; any other one fades.
                    .when(in_flight && placement.is_none(), |stage| {
                        stage.opacity(progress)
                    })
                    .children(viewport),
            )
            .child(
                // As under any other dialog, the titlebar still moves the window.
                div()
                    .id("lightbox-titlebar")
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(titlebar)
                    .occlude()
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(self.render_header(&palette, cx).opacity(progress))
            .child(floating_controls(controls).opacity(progress))
            .into_any_element();
        // The lightbox is laid out here and painted on a layer above the dialog. The pointer goes
        // to what was laid out last, and a deferred element is laid out after every dialog and
        // notification: on that layer alone the lightbox would take the clicks meant for those
        // drawn above it. Painted here, it would fade together with the dialog's empty surface.
        //
        // As under any dialog, a popup nested in another popup of the page would still get the
        // pointer. Keep nested views out of the lightbox: they are painted from their own record,
        // which would not follow the content to the other layer.
        let laid_out = Rc::new(RefCell::new(None));
        let to_paint = Rc::clone(&laid_out);
        let layout = canvas(
            move |_, window, cx| {
                let mut lightbox = lightbox;
                // Outside an empty mask nothing can be hovered, clicked or scrolled.
                let mask = (!takes_pointer).then(ContentMask::default);
                window.with_content_mask(mask, |window| {
                    lightbox.prepaint_as_root(frame.origin, frame.size.into(), window, cx);
                });
                laid_out.replace(Some(lightbox));
            },
            |_, (), _, _| {},
        );
        let paint = deferred(canvas(
            |_, _, _| {},
            move |_, (), window, cx| {
                if let Some(mut lightbox) = to_paint.take() {
                    lightbox.paint(window, cx);
                }
            },
        ))
        .with_priority(layer_priority(POPUP_PRIORITY));
        div().child(layout).child(paint)
    }
}
