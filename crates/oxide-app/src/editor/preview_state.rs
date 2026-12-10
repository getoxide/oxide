//! Retained state for file-preview content, asynchronous assets and native inspection surfaces.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::{
    AnyElement, App, Bounds, Entity, Image, ImageFormat, IntoElement as _, ParentElement as _,
    Pixels, Point, RenderImage, ScrollHandle, Styled as _, Task, div, px,
};

use super::mermaid::MermaidCacheKey;
use super::preview::{
    DELIMITED_PREVIEW_COLUMN_LIMIT, DELIMITED_PREVIEW_ROW_LIMIT, DelimitedBounds, DelimitedKind,
    DelimitedTable, parse_delimited,
};
use crate::shared::image_inspection::ImageInspectionState;
use crate::shared::markdown::MarkdownSegmentId;
use crate::theme::OxideTheme;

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

/// Steps a middle-click autoscroll handle; returns `true` when actively scrolling outside deadzone.
pub(crate) fn step_middle_scroll(
    state: MiddleScrollState,
    handle: &ScrollHandle,
    allow_x: bool,
    allow_y: bool,
) -> bool {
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
    let vx = if allow_x { step(dx) } else { 0.0 };
    let vy = if allow_y { step(dy) } else { 0.0 };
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

/// Renders the subtle circular autoscroll anchor at `origin` inside `viewport_bounds`.
pub(crate) fn render_middle_scroll_indicator(
    origin: Point<Pixels>,
    viewport_bounds: Bounds<Pixels>,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let rel_x = origin.x - viewport_bounds.origin.x - px(11.0);
    let rel_y = origin.y - viewport_bounds.origin.y - px(11.0);
    div()
        .absolute()
        .left(rel_x)
        .top(rel_y)
        .w(px(22.0))
        .h(px(22.0))
        .rounded_full()
        .border_1()
        .border_color(palette.border_focused)
        .bg(palette.tint(palette.elevated, 0.92))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w(px(6.0))
                .h(px(6.0))
                .rounded_full()
                .bg(palette.text_muted),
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

pub(crate) enum LocalMarkdownImage {
    Loading(u64),
    Loaded {
        image: Arc<Image>,
        natural_size: Option<(u32, u32)>,
    },
    Failed(RasterPreviewError),
}

pub(crate) enum LocalMermaidDiagram {
    Loading {
        key: MermaidCacheKey,
        generation: u64,
    },
    Loaded {
        key: MermaidCacheKey,
        image: Arc<RenderImage>,
        natural_size: Option<(u32, u32)>,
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
    pub(crate) delimited_scroll_handle: ScrollHandle,
    pub(crate) delimited_middle_scroll: Option<MiddleScrollState>,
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
