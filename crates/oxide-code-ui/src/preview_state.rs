//! Retained state for file-preview content, asynchronous assets and native inspection surfaces.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::{
    AnyElement, App, Bounds, DevicePixels, Entity, Image, ImageFormat, IntoElement as _,
    ListAlignment, ListState, ParentElement as _, PathBuilder, Pixels, Point, RenderImage,
    ScrollHandle, Size, Styled as _, Task, Window, canvas, div, fill, point, px, size,
};

use super::mermaid::{MermaidCacheKey, MermaidSvg};
use super::preview::{
    DELIMITED_PREVIEW_COLUMN_LIMIT, DELIMITED_PREVIEW_ROW_LIMIT, DelimitedBounds, DelimitedKind,
    DelimitedTable, parse_delimited,
};
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::image_inspection::ImageInspectionState;
use oxide_ui::widgets::markdown::MarkdownSegmentId;

/// One virtualized Markdown preview block: the frontmatter properties card, or a
/// single renderable unit of the document.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MarkdownListEntry {
    Metadata,
    CenteredLinks {
        idx: usize,
    },
    Text {
        idx: usize,
    },
    TablePart {
        idx: usize,
        part_ix: usize,
    },
    /// Consecutive inline badge images drawn as one wrapping row; `end` is exclusive.
    InlineRemoteRow {
        start: usize,
        end: usize,
    },
    Image {
        idx: usize,
    },
    Mermaid {
        idx: usize,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MiddleScrollState {
    pub(crate) origin: Point<Pixels>,
    pub(crate) cursor: Point<Pixels>,
    pub(crate) moved_while_held: bool,
    pub(crate) locked: bool,
    pub(crate) last_tick: Option<Instant>,
}

const MIDDLE_SCROLL_DEADZONE: f32 = 10.0;
/// Matches the original 60Hz feel: 0.24px per frame per overshoot pixel * 60 frames.
const MIDDLE_SCROLL_GAIN_PER_SEC: f32 = 14.4;
/// Matches the original 60Hz feel: 48px per frame * 60 frames.
const MIDDLE_SCROLL_MAX_SPEED_PER_SEC: f32 = 2880.0;

/// Computes `(vx, vy)` scroll deltas in pixels for `dt_secs` of elapsed time.
pub(crate) fn middle_scroll_delta_for_dt(
    state: MiddleScrollState,
    dt_secs: f32,
    allow_x: bool,
    allow_y: bool,
) -> (f32, f32) {
    let dx = f32::from(state.cursor.x - state.origin.x);
    let dy = f32::from(state.cursor.y - state.origin.y);
    let speed = |delta: f32| -> f32 {
        let abs = delta.abs();
        if abs <= MIDDLE_SCROLL_DEADZONE {
            0.0
        } else {
            delta.signum()
                * ((abs - MIDDLE_SCROLL_DEADZONE) * MIDDLE_SCROLL_GAIN_PER_SEC)
                    .clamp(0.0, MIDDLE_SCROLL_MAX_SPEED_PER_SEC)
        }
    };
    (
        if allow_x { speed(dx) * dt_secs } else { 0.0 },
        if allow_y { speed(dy) * dt_secs } else { 0.0 },
    )
}

/// Elapsed seconds since the previous middle-scroll tick, clamped to `[0.0, 0.05]`; the very
/// first tick defaults to one 60Hz frame. Advances `last_tick` to `now`. A zero floor keeps an
/// extra render from fabricating 1ms of movement.
pub(crate) fn middle_scroll_dt(state: &mut MiddleScrollState, now: Instant) -> f32 {
    let dt_secs = match state.last_tick {
        None => 1.0 / 60.0,
        Some(prev) => now
            .saturating_duration_since(prev)
            .as_secs_f32()
            .clamp(0.0, 0.05),
    };
    state.last_tick = Some(now);
    dt_secs
}

/// Steps a middle-click autoscroll handle by wall-clock elapsed time; returns `true` when
/// actively scrolling outside deadzone.
pub(crate) fn step_middle_scroll_at(
    state: &mut MiddleScrollState,
    now: Instant,
    handle: &ScrollHandle,
    allow_x: bool,
    allow_y: bool,
) -> bool {
    let dt_secs = middle_scroll_dt(state, now);
    let (vx, vy) = middle_scroll_delta_for_dt(*state, dt_secs, allow_x, allow_y);
    if vx == 0.0 && vy == 0.0 {
        // Inside the deadzone the tick carried no motion: forget it, so pausing there and then
        // moving out never charges the pause's elapsed time as one frame.
        state.last_tick = None;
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

pub(crate) enum SmoothScrollDriver {
    Handle(ScrollHandle),
    List(ListState),
}

impl SmoothScrollDriver {
    fn max_y(&self) -> f32 {
        match self {
            Self::Handle(handle) => f32::from(handle.max_offset().y.max(px(0.0))),
            Self::List(list) => f32::from(list.max_offset_for_scrollbar().y.max(px(0.0))),
        }
    }

    fn current_y(&self) -> f32 {
        match self {
            Self::Handle(handle) => f32::from(handle.offset().y),
            Self::List(list) => f32::from(list.scroll_px_offset_for_scrollbar().y),
        }
    }

    fn set_y(&self, y: f32) {
        match self {
            Self::Handle(handle) => {
                let mut offset = handle.offset();
                offset.y = px(y);
                handle.set_offset(offset);
            }
            Self::List(list) => {
                list.set_offset_from_scrollbar(point(px(0.0), px(y)));
            }
        }
    }
}

pub(crate) fn smooth_scroll_anchor_list_y(
    animator: &Rc<RefCell<SmoothScrollAnimator>>,
    list_state: &ListState,
) -> f32 {
    animator.borrow().active.map_or_else(
        || f32::from(list_state.scroll_px_offset_for_scrollbar().y),
        |anim| anim.target_y,
    )
}

pub(crate) fn start_smooth_list_scroll(
    animator: &Rc<RefCell<SmoothScrollAnimator>>,
    list_state: &ListState,
    target_y: f32,
    duration_secs: f32,
    window: &mut Window,
    cx: &App,
) {
    start_smooth_scroll_with_driver(
        animator,
        SmoothScrollDriver::List(list_state.clone()),
        target_y,
        duration_secs,
        window,
        cx,
    );
}

pub(crate) fn start_smooth_scroll(
    animator: &Rc<RefCell<SmoothScrollAnimator>>,
    scroll_handle: &ScrollHandle,
    target_y: f32,
    duration_secs: f32,
    window: &mut Window,
    cx: &App,
) {
    start_smooth_scroll_with_driver(
        animator,
        SmoothScrollDriver::Handle(scroll_handle.clone()),
        target_y,
        duration_secs,
        window,
        cx,
    );
}

fn start_smooth_scroll_with_driver(
    animator: &Rc<RefCell<SmoothScrollAnimator>>,
    driver: SmoothScrollDriver,
    target_y: f32,
    duration_secs: f32,
    window: &mut Window,
    cx: &App,
) {
    let max_y = driver.max_y();
    let clamped_target = target_y.clamp(-max_y, 0.0);
    let start_y = driver.current_y();
    if (clamped_target - start_y).abs() < 0.5 || cx.reduce_motion() {
        cancel_smooth_scroll(animator);
        driver.set_y(clamped_target);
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
        schedule_smooth_scroll_tick(Rc::clone(animator), driver, window);
    }
}

fn schedule_smooth_scroll_tick(
    animator: Rc<RefCell<SmoothScrollAnimator>>,
    driver: SmoothScrollDriver,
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
        driver.set_y(next_y);
        window.refresh();
        if reschedule {
            schedule_smooth_scroll_tick(animator, driver, window);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn middle_scroll_state_with_dy(dy: f32) -> MiddleScrollState {
        MiddleScrollState {
            origin: point(px(0.0), px(0.0)),
            cursor: point(px(0.0), px(dy)),
            moved_while_held: false,
            locked: false,
            last_tick: None,
        }
    }

    #[test]
    fn middle_scroll_distance_is_frame_rate_independent() {
        // A 100px cursor offset sits 90px past the deadzone, so the autoscroll speed is
        // 90 * 14.4 = 1296px/s regardless of the display refresh rate.
        let state = middle_scroll_state_with_dy(100.0);
        let expected = (100.0 - MIDDLE_SCROLL_DEADZONE) * MIDDLE_SCROLL_GAIN_PER_SEC;
        for (hz, dt_secs) in [
            (60.0, 1.0 / 60.0),
            (144.0, 1.0 / 144.0),
            (240.0, 1.0 / 240.0),
        ] {
            let mut total = 0.0;
            for _ in 0..hz as usize {
                let (_, vy) = middle_scroll_delta_for_dt(state, dt_secs, false, true);
                total += vy.abs();
            }
            assert!(
                (total - expected).abs() < 0.01,
                "{hz}Hz traveled {total:.2}px over 1.0s, expected {expected:.2}px"
            );
        }
    }

    #[test]
    fn middle_scroll_deadzone_suppresses_motion() {
        let at_deadzone = middle_scroll_state_with_dy(MIDDLE_SCROLL_DEADZONE);
        let (vx, vy) = middle_scroll_delta_for_dt(at_deadzone, 1.0, true, true);
        assert_eq!(vx, 0.0);
        assert_eq!(vy, 0.0);

        // 0.5px past the deadzone: 0.5 * 14.4 = 7.2px per second.
        let outside = middle_scroll_state_with_dy(MIDDLE_SCROLL_DEADZONE + 0.5);
        let (_, vy) = middle_scroll_delta_for_dt(outside, 1.0, false, true);
        assert!((vy - 7.2).abs() < 1e-4);
    }

    #[test]
    fn middle_scroll_speed_clamps_at_max() {
        // (1000 - 10) * 14.4 = 14256px/s, far above the 2880px/s ceiling.
        let state = middle_scroll_state_with_dy(1000.0);
        let (_, vy) = middle_scroll_delta_for_dt(state, 1.0, false, true);
        assert!((vy - MIDDLE_SCROLL_MAX_SPEED_PER_SEC).abs() < 1e-3);
    }

    #[test]
    fn middle_scroll_respects_axis_gating() {
        let state = middle_scroll_state_with_dy(100.0);
        let (vx, vy) = middle_scroll_delta_for_dt(state, 1.0, false, false);
        assert_eq!(vx, 0.0);
        assert_eq!(vy, 0.0);
        let (vx, _) = middle_scroll_delta_for_dt(state, 1.0, true, false);
        assert_eq!(vx, 0.0);
        let (_, vy) = middle_scroll_delta_for_dt(state, 1.0, false, true);
        assert!(vy != 0.0);
    }

    #[test]
    fn middle_scroll_dt_defaults_on_first_tick() {
        let mut state = middle_scroll_state_with_dy(100.0);
        let now = Instant::now();
        let dt_secs = middle_scroll_dt(&mut state, now);
        assert!((dt_secs - 1.0 / 60.0).abs() < 1e-6);
        assert_eq!(state.last_tick, Some(now));
    }

    #[test]
    fn middle_scroll_deadzone_pause_never_jumps_when_leaving() {
        use std::time::Duration;

        let handle = ScrollHandle::default();
        let mut state = middle_scroll_state_with_dy(0.0);

        // A tick inside the deadzone carries no motion and forgets its tick.
        assert!(!step_middle_scroll_at(
            &mut state,
            Instant::now(),
            &handle,
            true,
            true
        ));
        assert_eq!(
            state.last_tick, None,
            "a deadzone tick must not be charged later"
        );

        // Rest inside the deadzone for longer than the 0.05s dt ceiling.
        std::thread::sleep(Duration::from_millis(120));

        // Move outside the deadzone: the first tick outside charges the default first-frame dt,
        // not the pause's elapsed time.
        state.cursor = point(px(0.0), px(100.0));
        let dt_secs = middle_scroll_dt(&mut state, Instant::now());
        assert!(
            (dt_secs - 1.0 / 60.0).abs() < 1e-6,
            "leaving the deadzone charged {dt_secs:.4}s instead of one 60Hz frame"
        );
        let (_, vy) = middle_scroll_delta_for_dt(state, dt_secs, false, true);
        let lurch = 90.0 * MIDDLE_SCROLL_GAIN_PER_SEC * 0.05;
        assert!(
            vy.abs() < lurch / 2.0,
            "one frame moved {vy:.1}px; the 0.05s lurch would be {lurch:.1}px"
        );
    }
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
    pub(crate) markdown_list_state: ListState,
    pub(crate) markdown_list_entries: Rc<RefCell<Vec<MarkdownListEntry>>>,
    pub(crate) markdown_scroll_handle: ScrollHandle,
    pub(crate) markdown_middle_scroll: Option<MiddleScrollState>,
    pub(crate) markdown_smooth_scroll: Rc<RefCell<SmoothScrollAnimator>>,
    pub(crate) delimited_scroll_handle: ScrollHandle,
    pub(crate) delimited_middle_scroll: Option<MiddleScrollState>,
    pub(crate) delimited_smooth_scroll: Rc<RefCell<SmoothScrollAnimator>>,
}

impl Default for PreviewState {
    fn default() -> Self {
        Self {
            content: String::new(),
            delimited_table: None,
            markdown_images: HashMap::new(),
            markdown_image_generation: 0,
            mermaid_diagrams: HashMap::new(),
            mermaid_generation: 0,
            update_generation: 0,
            update_task: None,
            raster_error: None,
            vector_error: None,
            vector_generation: 0,
            vector_task: None,
            image_inspection: None,
            markdown_list_state: ListState::new(0, ListAlignment::Top, px(240.0)).measure_all(),
            markdown_list_entries: Rc::default(),
            markdown_scroll_handle: ScrollHandle::default(),
            markdown_middle_scroll: None,
            markdown_smooth_scroll: Rc::default(),
            delimited_scroll_handle: ScrollHandle::default(),
            delimited_middle_scroll: None,
            delimited_smooth_scroll: Rc::default(),
        }
    }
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
