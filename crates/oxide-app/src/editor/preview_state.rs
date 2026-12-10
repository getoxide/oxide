//! Retained state for file-preview content, asynchronous assets and native inspection surfaces.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::{Entity, Image, ImageFormat, RenderImage, Task};

use super::mermaid::MermaidCacheKey;
use super::preview::{
    DELIMITED_PREVIEW_COLUMN_LIMIT, DELIMITED_PREVIEW_ROW_LIMIT, DelimitedBounds, DelimitedKind,
    DelimitedTable, parse_delimited,
};
use crate::shared::image_inspection::ImageInspectionState;
use crate::shared::markdown::MarkdownSegmentId;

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
