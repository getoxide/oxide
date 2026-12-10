//! Native renderers for delimited, vector and raster preview capabilities.

use gpui_kit::component::label::Label;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, rems,
};

use super::preview_state::{PreviewState, RasterPreviewError};
use crate::theme::OxideTheme;

pub(crate) fn human_readable_size(size: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    if size < 1024 {
        format!("{size} B")
    } else if (size as f64) < MIB {
        format!("{:.1} KiB", size as f64 / KIB)
    } else {
        format!("{:.1} MiB", size as f64 / MIB)
    }
}

fn render_delimited_row(
    row: &[String],
    row_ix: usize,
    column_count: usize,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let is_header = row_ix == 0;
    let row_element = h_flex()
        .w_full()
        .flex_none()
        .border_b_1()
        .border_color(theme.border)
        .when(is_header, |row| row.bg(theme.muted).font_semibold())
        .when(!is_header && row_ix.is_multiple_of(2), |row| {
            row.bg(theme.muted.opacity(0.35))
        })
        .children((0..column_count).map(|column_ix| {
            let value = row.get(column_ix).map_or("", String::as_str);
            let label = if is_header && value.is_empty() {
                format!("Column {}", column_ix + 1)
            } else {
                value.replace('\n', " ↵ ")
            };
            div()
                .w_48()
                .flex_none()
                .overflow_hidden()
                .px_3()
                .py_1p5()
                .border_r_1()
                .border_color(theme.border)
                .whitespace_nowrap()
                .truncate()
                .text_sm()
                .text_color(theme.foreground)
                .child(
                    Label::new(label)
                        .id(("delimited-cell", row_ix * column_count + column_ix))
                        .w_full()
                        .truncate(),
                )
        }));
    if is_header {
        row_element
            .id("delimited-table-header")
            .test_support()
            .into_any_element()
    } else {
        row_element.into_any_element()
    }
}

pub(crate) fn render_delimited_preview(state: &PreviewState, cx: &App) -> Option<AnyElement> {
    let table = state.delimited_table.as_ref()?;
    let theme = cx.theme();
    let rows_truncated = table.total_rows() > table.rows().len();
    let columns_truncated = table.total_columns() > table.displayed_columns();
    let truncation = match (rows_truncated, columns_truncated) {
        (true, true) => Some(format!(
            "Showing {} of {} rows and {} of {} columns. Remaining data is available in Code.",
            table.rows().len(),
            table.total_rows(),
            table.displayed_columns(),
            table.total_columns()
        )),
        (true, false) => Some(format!(
            "Showing {} of {} rows. Remaining data is available in Code.",
            table.rows().len(),
            table.total_rows()
        )),
        (false, true) => Some(format!(
            "Showing {} of {} columns. Remaining data is available in Code.",
            table.displayed_columns(),
            table.total_columns()
        )),
        (false, false) => None,
    };
    let content = if table.rows().is_empty() {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No rows to preview"),
            )
            .into_any_element()
    } else {
        v_flex()
            .id("delimited-table-content")
            .test_support()
            .w(rems(table.displayed_columns() as f32 * 12.))
            .flex_none()
            .children(table.rows().iter().enumerate().map(|(row_ix, row)| {
                render_delimited_row(row, row_ix, table.displayed_columns(), cx)
            }))
            .into_any_element()
    };
    Some(
        v_flex()
            .id("delimited-table-preview")
            .test_support()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .when_some(truncation, |preview, message| {
                preview.child(
                    h_flex()
                        .id("delimited-truncation-notice")
                        .test_support()
                        .aria_label(message.clone())
                        .w_full()
                        .flex_none()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .items_center()
                        .bg(theme.warning)
                        .text_color(theme.warning_foreground)
                        .text_xs()
                        .child(Icon::new(IconName::TriangleAlert).xsmall())
                        .child(message),
                )
            })
            .child(
                div()
                    .id("delimited-table-viewport")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(div().size_full().overflow_scrollbar().child(content)),
            )
            .into_any_element(),
    )
}

pub(crate) fn render_svg_preview(state: &PreviewState, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let error = state.vector_error.as_ref().map(|details| {
        h_flex()
            .id("svg-image-error")
            .test_support()
            .aria_label(format!(
                "The SVG XML is invalid. Fix the source to restore the preview. {details}"
            ))
            .w_full()
            .flex_shrink_0()
            .px_3()
            .py_2()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.muted)
            .child(Icon::new(IconName::TriangleAlert).text_color(theme.warning))
            .child(
                v_flex()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child("The SVG XML is invalid"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Fix the source to restore the preview."),
                    ),
            )
            .into_any_element()
    });
    if let Some(inspection) = &state.image_inspection {
        return v_flex()
            .id("svg-image-preview")
            .test_support()
            .size_full()
            .min_w_0()
            .min_h_0()
            .when_some(error, |element, banner| element.child(banner))
            .child(div().flex_1().min_w_0().min_h_0().child(inspection.clone()))
            .into_any_element();
    }
    if let Some(error) = error {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(error)
            .into_any_element();
    }
    v_flex()
        .id("svg-image-loading")
        .test_support()
        .aria_label("Rendering SVG…")
        .size_full()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Rendering SVG…"),
        )
        .into_any_element()
}

pub(crate) fn render_mermaid_preview(state: &PreviewState, cx: &App) -> AnyElement {
    let theme = cx.theme();
    if let Some(details) = &state.vector_error {
        return v_flex()
            .size_full()
            .min_w_0()
            .min_h_0()
            .gap_2()
            .p_4()
            .child(
                h_flex()
                    .id("mermaid-image-error")
                    .test_support()
                    .aria_label(format!("Mermaid preview unavailable. {details}"))
                    .w_full()
                    .flex_shrink_0()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.warning)
                    .bg(theme.muted)
                    .child(Icon::new(IconName::TriangleAlert).text_color(theme.warning))
                    .child(
                        v_flex()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child("Couldn’t render the Mermaid diagram"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(details.clone()),
                            ),
                    ),
            )
            .child(
                div()
                    .font_family(theme.mono_font_family.clone())
                    .id("mermaid-source")
                    .test_support()
                    .aria_label(format!("Mermaid source\n{}", state.content))
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted)
                    .text_xs()
                    .text_color(theme.foreground)
                    .child(state.content.clone()),
            )
            .into_any_element();
    }
    if let Some(inspection) = &state.image_inspection {
        return v_flex()
            .id("mermaid-image-preview")
            .test_support()
            .aria_label(if OxideTheme::read(cx).palette.is_dark {
                "Mermaid preview · Dark theme"
            } else {
                "Mermaid preview · Light theme"
            })
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(inspection.clone())
            .into_any_element();
    }
    v_flex()
        .id("mermaid-image-loading")
        .test_support()
        .aria_label("Rendering Mermaid diagram…")
        .size_full()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Rendering Mermaid diagram…"),
        )
        .into_any_element()
}

pub(crate) fn render_raster_preview(state: &PreviewState, loading: bool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    if loading {
        return v_flex()
            .id("raster-image-loading")
            .test_support()
            .aria_label("Loading image…")
            .size_full()
            .items_center()
            .justify_center()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Loading image…"),
            )
            .into_any_element();
    }
    if let Some(error) = &state.raster_error {
        let (id, title, detail) = match error {
            RasterPreviewError::TooLarge { size, limit } => (
                "raster-image-oversized",
                "Image is too large to preview".to_string(),
                format!(
                    "{} exceeds the {} preview limit.",
                    human_readable_size(*size),
                    human_readable_size(*limit)
                ),
            ),
            RasterPreviewError::Decode(details) => (
                "raster-image-error",
                "Couldn’t decode this image".to_string(),
                format!("The file is corrupted or uses an unsupported encoding. {details}"),
            ),
            RasterPreviewError::Read(details) => (
                "raster-image-error",
                "Couldn’t open this image".to_string(),
                details.clone(),
            ),
        };
        return v_flex()
            .id(id)
            .test_support()
            .aria_label(format!("{title}. {detail}"))
            .size_full()
            .items_center()
            .justify_center()
            .child(
                v_flex()
                    .max_w(rems(26.25))
                    .p_4()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(IconName::TriangleAlert).text_color(theme.warning))
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_center()
                            .text_color(theme.muted_foreground)
                            .child(detail),
                    ),
            )
            .into_any_element();
    }
    if let Some(inspection) = &state.image_inspection {
        return div()
            .id("raster-image-preview")
            .test_support()
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(inspection.clone())
            .into_any_element();
    }
    v_flex()
        .id("raster-image-error")
        .test_support()
        .aria_label("Image preview unavailable.")
        .size_full()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Image preview unavailable."),
        )
        .into_any_element()
}
