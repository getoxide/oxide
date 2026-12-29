//! Retained state for file-preview content, asynchronous assets and native inspection surfaces.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::{
    AnyElement, App, Bounds, DevicePixels, Entity, Image, ImageFormat, IntoElement as _,
    ParentElement as _, PathBuilder, Pixels, Point, RenderImage, ScrollHandle, Size, Styled as _,
    Task, Window, canvas, div, fill, point, px, size,
};

use super::mermaid::{MermaidCacheKey, MermaidSvg};
use super::preview::{
    DELIMITED_PREVIEW_COLUMN_LIMIT, DELIMITED_PREVIEW_ROW_LIMIT, DelimitedBounds, DelimitedKind,
    DelimitedTable, parse_delimited,
};
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::image_inspection::ImageInspectionState;
use oxide_ui::widgets::markdown::MarkdownSegmentId;

#[derive(Clone, Copy, Debug)]
pub(crate) struct MiddleScrollState {
    pub(crate) origin: Point<Pixels>,
    pub(crate) cursor: Point<Pixels>,
    pub(crate) moved_while_held: bool,
    pub(crate) locked: bool,
}

const MIDDLE_SCROLL_DEADZONE: f32 = 10.0;
const MIDDLE_SCROLL_GAIN: f32 = 0.24;
const MIDDLE_SCROLL_MAX_STEP: f32 = 48.0;

/// Computes per-frame `(vx, vy)` scroll deltas for a middle-click autoscroll state.
pub(crate) fn middle_scroll_velocity(
    state: MiddleScrollState,
    allow_x: bool,
    allow_y: bool,
) -> (f32, f32) {
    let dx = f32::from(state.cursor.x - state.origin.x);
    let dy = f32::from(state.cursor.y - state.origin.y);
    let step = |delta: f32| -> f32 {
        let abs = delta.abs();
        if abs <= MIDDLE_SCROLL_DEADZONE {
            0.0
        } else {
            delta.signum()
                * ((abs - MIDDLE_SCROLL_DEADZONE) * MIDDLE_SCROLL_GAIN)
                    .clamp(0.0, MIDDLE_SCROLL_MAX_STEP)
        }
    };
    (
        if allow_x { step(dx) } else { 0.0 },
        if allow_y { step(dy) } else { 0.0 },
    )
}

/// Steps a middle-click autoscroll handle; returns `true` when actively scrolling outside deadzone.
pub(crate) fn step_middle_scroll(
    state: MiddleScrollState,
    handle: &ScrollHandle,
    allow_x: bool,
    allow_y: bool,
) -> bool {
    let (vx, vy) = middle_scroll_velocity(state, allow_x, allow_y);
    if vx == 0.0 && vy == 0.0 {
        return false;
    }
    let max = handle.max_offset();
    let mut offset = handle.offset();
    if allow_x && max.x > px(0.0) {
        offset.x = (offset.x - px(vx)).clamp(-max.x, px(0.0));
    }
    if allow_y && max.y > px(0.0) {
        offset.y = (offset.y - px(vy)).clamp(-max.y, px(0.0));
    }
    handle.set_offset(offset);
    true
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SmoothScrollTarget {
    pub(crate) start_y: f32,
    pub(crate) target_y: f32,
    pub(crate) started_at: Instant,
    pub(crate) duration_secs: f32,
}

#[derive(Debug, Default)]
pub(crate) struct SmoothScrollAnimator {
    pub(crate) active: Option<SmoothScrollTarget>,
    pub(crate) tick_scheduled: bool,
}

pub(crate) fn cancel_smooth_scroll(animator: &Rc<RefCell<SmoothScrollAnimator>>) {
    animator.borrow_mut().active = None;
}

pub(crate) fn smooth_scroll_anchor_y(
    animator: &Rc<RefCell<SmoothScrollAnimator>>,
    scroll_handle: &ScrollHandle,
) -> f32 {
    animator
        .borrow()
        .active
        .map_or_else(|| f32::from(scroll_handle.offset().y), |anim| anim.target_y)
}

pub(crate) fn start_smooth_scroll(
    animator: &Rc<RefCell<SmoothScrollAnimator>>,
    scroll_handle: &ScrollHandle,
    target_y: f32,
    duration_secs: f32,
    window: &mut Window,
    cx: &App,
) {
    let max_y = f32::from(scroll_handle.max_offset().y.max(px(0.0)));
    let clamped_target = target_y.clamp(-max_y, 0.0);
    let mut offset = scroll_handle.offset();
    let start_y = f32::from(offset.y);
    if (clamped_target - start_y).abs() < 0.5 || cx.reduce_motion() {
        cancel_smooth_scroll(animator);
        offset.y = px(clamped_target);
        scroll_handle.set_offset(offset);
        window.refresh();
        return;
    }

    let should_schedule = {
        let mut state = animator.borrow_mut();
        state.active = Some(SmoothScrollTarget {
            start_y,
            target_y: clamped_target,
            started_at: cx.background_executor().now(),
            duration_secs: duration_secs.max(0.05),
        });
        if !state.tick_scheduled {
            state.tick_scheduled = true;
            true
        } else {
            false
        }
    };
    if should_schedule {
        schedule_smooth_scroll_tick(Rc::clone(animator), scroll_handle.clone(), window);
    }
}

fn schedule_smooth_scroll_tick(
    animator: Rc<RefCell<SmoothScrollAnimator>>,
    scroll_handle: ScrollHandle,
    window: &Window,
) {
    window.on_next_frame(move |window, cx| {
        let now = cx.background_executor().now();
        let next_step = {
            let mut state = animator.borrow_mut();
            state.tick_scheduled = false;
            let Some(anim) = state.active else {
                return;
            };
            if cx.reduce_motion() {
                state.active = None;
                Some((anim.target_y, false))
            } else {
                let elapsed = now.saturating_duration_since(anim.started_at).as_secs_f32();
                let t = (elapsed / anim.duration_secs).clamp(0.0, 1.0);
                let eased = 1.0 - (1.0 - t).powi(3);
                let next_y = anim.start_y + (anim.target_y - anim.start_y) * eased;
                if t >= 1.0 || (anim.target_y - next_y).abs() < 0.25 {
                    state.active = None;
                    Some((anim.target_y, false))
                } else {
                    state.tick_scheduled = true;
                    Some((next_y, true))
                }
            }
        };

        let Some((next_y, reschedule)) = next_step else {
            return;
        };
        let mut offset = scroll_handle.offset();
        offset.y = px(next_y);
        scroll_handle.set_offset(offset);
        window.refresh();
        if reschedule {
            schedule_smooth_scroll_tick(animator, scroll_handle, window);
        }
    });
}

/// Renders a browser-style circular autoscroll indicator at `state.origin` inside `viewport_bounds`.
pub(crate) fn render_middle_scroll_indicator(
    state: MiddleScrollState,
    viewport_bounds: Bounds<Pixels>,
    allow_x: bool,
    allow_y: bool,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let rel_x = px((f32::from(state.origin.x - viewport_bounds.origin.x) - 14.0).round());
    let rel_y = px((f32::from(state.origin.y - viewport_bounds.origin.y) - 14.0).round());
    let dx = f32::from(state.cursor.x - state.origin.x);
    let dy = f32::from(state.cursor.y - state.origin.y);
    let bg = if palette.is_dark {
        palette.elevated.opacity(0.92)
    } else {
        palette.surface.opacity(0.95)
    };
    let idle_color = palette.text_muted.opacity(0.85);
    let active_color = palette.text_bright;
    let dot_color = palette.text_bright.opacity(0.88);
    let paint_triangle = |window: &mut Window,
                          p0: Point<Pixels>,
                          p1: Point<Pixels>,
                          p2: Point<Pixels>,
                          color: gpui_kit::Hsla| {
        let mut builder = PathBuilder::fill();
        builder.move_to(p0);
        builder.line_to(p1);
        builder.line_to(p2);
        builder.close();
        if let Ok(path) = builder.build() {
            window.paint_path(path, color);
        }
    };

    div()
        .absolute()
        .left(rel_x)
        .top(rel_y)
        .w(px(28.0))
        .h(px(28.0))
        .rounded_full()
        .border_1()
        .border_color(palette.text_muted.opacity(0.45))
        .bg(bg)
        .shadow_md()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let center = bounds.center();
                    window.paint_quad(
                        fill(
                            Bounds::centered_at(center, size(px(4.0), px(4.0))),
                            dot_color,
                        )
                        .corner_radii(px(2.0)),
                    );
                    if allow_y {
                        let up_color = if dy < -MIDDLE_SCROLL_DEADZONE {
                            active_color
                        } else {
                            idle_color
                        };
                        let down_color = if dy > MIDDLE_SCROLL_DEADZONE {
                            active_color
                        } else {
                            idle_color
                        };
                        paint_triangle(
                            window,
                            point(center.x, center.y - px(9.5)),
                            point(center.x - px(3.2), center.y - px(5.5)),
                            point(center.x + px(3.2), center.y - px(5.5)),
                            up_color,
                        );
                        paint_triangle(
                            window,
                            point(center.x, center.y + px(9.5)),
                            point(center.x - px(3.2), center.y + px(5.5)),
                            point(center.x + px(3.2), center.y + px(5.5)),
                            down_color,
                        );
                    }
                    if allow_x {
                        let left_color = if dx < -MIDDLE_SCROLL_DEADZONE {
                            active_color
                        } else {
                            idle_color
                        };
                        let right_color = if dx > MIDDLE_SCROLL_DEADZONE {
                            active_color
                        } else {
                            idle_color
                        };
                        paint_triangle(
                            window,
                            point(center.x - px(9.5), center.y),
                            point(center.x - px(5.5), center.y - px(3.2)),
                            point(center.x - px(5.5), center.y + px(3.2)),
                            left_color,
                        );
                        paint_triangle(
                            window,
                            point(center.x + px(9.5), center.y),
                            point(center.x + px(5.5), center.y - px(3.2)),
                            point(center.x + px(5.5), center.y + px(3.2)),
                            right_color,
                        );
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

#[derive(Clone, Debug)]
pub(crate) enum RasterPreviewError {
    TooLarge { size: u64, limit: u64 },
    Decode(String),
    Read(String),
}

pub(crate) enum RasterLoad {
    Loaded {
        image: Arc<Image>,
        natural_size: Option<(u32, u32)>,
        size: u64,
    },
    TooLarge {
        size: u64,
        limit: u64,
    },
}

/// Fast non-cryptographic `(len, hash)` fingerprint for detecting binary image changes on disk
/// without retaining full image bytes in memory.
pub(crate) fn bytes_fingerprint(bytes: &[u8]) -> (u64, u64) {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    (bytes.len() as u64, hasher.finish())
}

pub(crate) enum LocalMarkdownImage {
    Loading(u64),
    Loaded {
        image: Arc<Image>,
        natural_size: Option<(u32, u32)>,
        fingerprint: (u64, u64),
    },
    Failed(RasterPreviewError),
}

/// A diagram rasterized at the exact size it has in the page. Scaling a larger raster down makes
/// thin labels ragged.
#[derive(Default)]
pub(crate) struct InlineRaster {
    /// The size last asked for, in device pixels.
    pub(crate) requested: Option<Size<DevicePixels>>,
    /// The last raster ready to draw. While a pane is resized it can have another size.
    pub(crate) image: Option<Arc<RenderImage>>,
    /// Present while a raster is being made, so that a resize makes one at a time.
    pub(crate) task: Option<Task<()>>,
}

pub(crate) enum LocalMermaidDiagram {
    Loading {
        key: MermaidCacheKey,
        generation: u64,
    },
    Loaded {
        key: MermaidCacheKey,
        rendered: MermaidSvg,
        /// The diagram at twice its natural size, for the image viewer.
        image: Arc<RenderImage>,
        inline: InlineRaster,
    },
    Failed {
        key: MermaidCacheKey,
        error: String,
    },
}

impl LocalMermaidDiagram {
    pub(crate) fn key(&self) -> MermaidCacheKey {
        match self {
            Self::Loading { key, .. } | Self::Loaded { key, .. } | Self::Failed { key, .. } => *key,
        }
    }

    /// Frees the textures of a diagram that is no longer shown. GPUI keeps the texture of every
    /// image it drew until it is told to drop it.
    pub(crate) fn release_textures(&self, cx: &mut App) {
        if let Self::Loaded { image, inline, .. } = self {
            cx.drop_image(Arc::clone(image), None);
            if let Some(image) = &inline.image {
                cx.drop_image(Arc::clone(image), None);
            }
        }
    }
}

/// Preview-owned state. Editor tabs keep navigation and text-buffer state separately.
#[derive(Default)]
pub(crate) struct PreviewState {
    pub(crate) content: String,
    pub(crate) delimited_table: Option<DelimitedTable>,
    pub(crate) markdown_images: HashMap<String, LocalMarkdownImage>,
    pub(crate) markdown_image_generation: u64,
    pub(crate) mermaid_diagrams: HashMap<MarkdownSegmentId, LocalMermaidDiagram>,
    pub(crate) mermaid_generation: u64,
    pub(crate) update_generation: u64,
    pub(crate) update_task: Option<Task<()>>,
    pub(crate) raster_error: Option<RasterPreviewError>,
    pub(crate) vector_error: Option<String>,
    pub(crate) vector_generation: u64,
    pub(crate) vector_task: Option<Task<()>>,
    pub(crate) image_inspection: Option<Entity<ImageInspectionState>>,
    pub(crate) markdown_scroll_handle: ScrollHandle,
    pub(crate) markdown_middle_scroll: Option<MiddleScrollState>,
    pub(crate) markdown_smooth_scroll: Rc<RefCell<SmoothScrollAnimator>>,
    pub(crate) delimited_scroll_handle: ScrollHandle,
    pub(crate) delimited_middle_scroll: Option<MiddleScrollState>,
    pub(crate) delimited_smooth_scroll: Rc<RefCell<SmoothScrollAnimator>>,
}

impl PreviewState {
    pub(crate) fn refresh_delimited_table(&mut self, kind: Option<DelimitedKind>) {
        self.delimited_table = kind.map(|kind| {
            parse_delimited(
                &self.content,
                kind,
                DelimitedBounds::new(DELIMITED_PREVIEW_ROW_LIMIT, DELIMITED_PREVIEW_COLUMN_LIMIT),
            )
        });
    }

    pub(crate) fn image_format_label(format: ImageFormat) -> &'static str {
        match format {
            ImageFormat::Png => "PNG",
            ImageFormat::Jpeg => "JPEG",
            ImageFormat::Gif => "GIF",
            ImageFormat::Webp => "WebP",
            ImageFormat::Bmp => "BMP",
            ImageFormat::Ico => "ICO",
            ImageFormat::Tiff => "TIFF",
            ImageFormat::Svg => "SVG",
            ImageFormat::Pnm => "PNM",
        }
    }
}
