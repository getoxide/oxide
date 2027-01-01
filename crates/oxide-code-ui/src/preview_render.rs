//! Native renderers for delimited, vector and raster preview capabilities.

use gpui_kit::component::label::Label;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement as _, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, WeakEntity, Window, div, px, rems,
};

use std::time::Instant;

use super::preview::DelimitedTable;
use super::preview_state::{
    MiddleScrollState, PreviewState, RasterPreviewError, cancel_smooth_scroll,
    render_middle_scroll_indicator, step_middle_scroll_at,
};
use super::workbench::CodeWorkbenchView;
use oxide_ui::theme::OxideTheme;

const DELIMITED_GUTTER_REMS: f32 = 3.5;
const DELIMITED_ROW_HEIGHT_PX: f32 = 24.0;
const DELIMITED_OVERSCAN_ROWS: usize = 6;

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

fn delimited_column_widths(table: &DelimitedTable) -> Vec<f32> {
    table
        .column_widths()
        .iter()
        .map(|&chars| (chars as f32 * 0.52 + 2.0).clamp(6.0, 20.0))
        .collect()
}

fn render_delimited_row(
    row: &[String],
    row_ix: usize,
    column_widths: &[f32],
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let palette = OxideTheme::read(cx).palette;
    let is_header = row_ix == 0;
    let column_count = column_widths.len();
    let gutter_label = if is_header {
        "#".to_string()
    } else {
        row_ix.to_string()
    };
    let row_element = h_flex()
        .w_full()
        .flex_none()
        .h(px(DELIMITED_ROW_HEIGHT_PX))
        .border_b_1()
        .border_color(if is_header {
            palette.border_focused
        } else {
            palette.tint(palette.border, 0.65)
        })
        .when(is_header, |row| {
            row.bg(palette.surface)
                .font_semibold()
                .text_color(palette.text_bright)
        })
        .when(!is_header, |row| {
            row.text_color(palette.text)
                .when(row_ix.is_multiple_of(2), |row| {
                    row.bg(palette.tint(palette.surface, 0.40))
                })
                .hover(|style| style.bg(palette.tint(palette.element_hover, 0.50)))
        })
        .child(
            div()
                .w(rems(DELIMITED_GUTTER_REMS))
                .flex_none()
                .px_2p5()
                .py_1p5()
                .border_r_1()
                .border_color(palette.border)
                .bg(palette.surface)
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .text_right()
                .text_color(if is_header {
                    palette.text_muted
                } else {
                    palette.editor_line_number
                })
                .child(gutter_label),
        )
        .children(column_widths.iter().enumerate().map(|(column_ix, &col_w)| {
            let value = row.get(column_ix).map_or("", String::as_str);
            let is_placeholder_header = is_header && value.is_empty();
            let label = if is_placeholder_header {
                format!("Column {}", column_ix + 1)
            } else {
                value.to_string()
            };
            div()
                .w(rems(col_w))
                .flex_none()
                .overflow_hidden()
                .px_3()
                .py_1p5()
                .border_r_1()
                .border_color(palette.tint(palette.border, 0.65))
                .whitespace_nowrap()
                .truncate()
                .text_xs()
                .when(is_placeholder_header, |cell| {
                    cell.text_color(palette.text_muted)
                })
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

pub(crate) fn render_delimited_preview(
    state: &mut PreviewState,
    view: &WeakEntity<CodeWorkbenchView>,
    window: &mut Window,
    cx: &App,
) -> Option<AnyElement> {
    let palette = OxideTheme::read(cx).palette;
    let scroll_handle = state.delimited_scroll_handle.clone();
    let middle_scroll = state.delimited_middle_scroll;
    if let Some(ms) = state.delimited_middle_scroll.as_mut() {
        let now = Instant::now();
        if step_middle_scroll_at(ms, now, &scroll_handle, true, true) {
            window.request_animation_frame();
        }
    }
    let table = state.delimited_table.as_ref()?;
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
    let column_widths = delimited_column_widths(table);
    let total_width_rems = DELIMITED_GUTTER_REMS + column_widths.iter().sum::<f32>();
    let content = if table.rows().is_empty() {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("No rows to preview"),
            )
            .into_any_element()
    } else {
        let rows = table.display_rows();
        let body_count = rows.len().saturating_sub(1);
        let scroll_y = (-f32::from(scroll_handle.offset().y)).max(0.0);
        let viewport_h = {
            let h = f32::from(scroll_handle.bounds().size.height);
            if h > 1.0 { h } else { 600.0 }
        };
        let body_scroll_y = (scroll_y - DELIMITED_ROW_HEIGHT_PX).max(0.0);
        let first_visible = ((body_scroll_y / DELIMITED_ROW_HEIGHT_PX).floor() as usize)
            .saturating_sub(DELIMITED_OVERSCAN_ROWS);
        let visible_count =
            ((viewport_h / DELIMITED_ROW_HEIGHT_PX).ceil() as usize) + DELIMITED_OVERSCAN_ROWS * 2;
        let first_visible = first_visible.min(body_count);
        let last_visible = first_visible.saturating_add(visible_count).min(body_count);
        let top_spacer_px = first_visible as f32 * DELIMITED_ROW_HEIGHT_PX;
        let bottom_spacer_px = (body_count - last_visible) as f32 * DELIMITED_ROW_HEIGHT_PX;

        v_flex()
            .id("delimited-table-content")
            .test_support()
            .w(rems(total_width_rems))
            .h(px(rows.len() as f32 * DELIMITED_ROW_HEIGHT_PX))
            .flex_none()
            .child(render_delimited_row(&rows[0], 0, &column_widths, cx))
            .when(top_spacer_px > 0.0, |el| {
                el.child(div().w_full().h(px(top_spacer_px)).flex_none())
            })
            .children((first_visible..last_visible).map(|body_ix| {
                let row_ix = body_ix + 1;
                render_delimited_row(&rows[row_ix], row_ix, &column_widths, cx)
            }))
            .when(bottom_spacer_px > 0.0, |el| {
                el.child(div().w_full().h(px(bottom_spacer_px)).flex_none())
            })
            .into_any_element()
    };
    Some(
        v_flex()
            .id("delimited-table-preview")
            .test_support()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(palette.background)
            .text_color(palette.text)
            .when_some(truncation, |preview, message| {
                preview.child(
                    h_flex()
                        .id("delimited-truncation-notice")
                        .test_support()
                        .aria_label(message.clone())
                        .w_full()
                        .flex_none()
                        .px_3()
                        .py_1p5()
                        .gap_2()
                        .items_center()
                        .border_b_1()
                        .border_color(palette.tint(palette.warning, 0.30))
                        .bg(palette.tint(palette.warning, 0.12))
                        .text_xs()
                        .text_color(palette.text)
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .xsmall()
                                .text_color(palette.warning),
                        )
                        .child(message),
                )
            })
            .child({
                let view_down = view.clone();
                let view_left = view.clone();
                let view_right = view.clone();
                let view_move = view.clone();
                let view_up = view.clone();
                let view_up_out = view.clone();
                let smooth_scroll = state.delimited_smooth_scroll.clone();
                let viewport_bounds = scroll_handle.bounds();
                div()
                    .id("delimited-table-viewport")
                    .test_support()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .id("delimited-table-scroll-area")
                            .size_full()
                            .overflow_scroll()
                            .track_scroll(&scroll_handle)
                            .on_scroll(move |_, _, _| {
                                cancel_smooth_scroll(&smooth_scroll);
                            })
                            .on_mouse_down(
                                MouseButton::Middle,
                                move |ev: &MouseDownEvent, window, cx| {
                                    let _res = view_down.update(cx, |this, cx| {
                                        this.focus_preview(window, cx);
                                        this.toggle_delimited_middle_scroll(ev.position, cx);
                                    });
                                    cx.stop_propagation();
                                },
                            )
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                let _res = view_left.update(cx, |this, cx| {
                                    this.focus_preview(window, cx);
                                    this.clear_delimited_middle_scroll(cx);
                                });
                            })
                            .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                                let _res = view_right.update(cx, |this, cx| {
                                    this.focus_preview(window, cx);
                                    this.clear_delimited_middle_scroll(cx);
                                });
                            })
                            .on_mouse_move(move |ev: &MouseMoveEvent, _, cx| {
                                let _res = view_move.update(cx, |this, cx| {
                                    this.update_delimited_middle_scroll(
                                        ev.position,
                                        ev.pressed_button == Some(MouseButton::Middle),
                                        cx,
                                    );
                                });
                            })
                            .on_mouse_up(MouseButton::Middle, move |_, _, cx| {
                                let _res = view_up.update(cx, |this, cx| {
                                    this.finish_delimited_middle_scroll(cx);
                                });
                            })
                            .on_mouse_up_out(MouseButton::Middle, move |_, _, cx| {
                                let _res = view_up_out.update(cx, |this, cx| {
                                    this.finish_delimited_middle_scroll(cx);
                                });
                            })
                            .child(content),
                    )
                    .child(Scrollbar::vertical(&scroll_handle))
                    .child(Scrollbar::horizontal(&scroll_handle))
                    .when_some(
                        middle_scroll.filter(|_| f32::from(viewport_bounds.size.width) > 1.0),
                        |el, ms: MiddleScrollState| {
                            el.child(render_middle_scroll_indicator(
                                ms,
                                viewport_bounds,
                                true,
                                true,
                                cx,
                            ))
                        },
                    )
            })
            .into_any_element(),
    )
}

pub(crate) fn render_svg_preview(state: &PreviewState, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let palette = OxideTheme::read(cx).palette;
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
            .border_color(palette.tint(palette.warning, 0.32))
            .bg(palette.tint(palette.warning, 0.10))
            .child(Icon::new(IconName::TriangleAlert).text_color(palette.warning))
            .child(
                v_flex()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child("The SVG XML is invalid"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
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
            .p_6()
            .bg(palette.background)
            .child(
                div()
                    .max_w(rems(28.0))
                    .w_full()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(palette.border)
                    .overflow_hidden()
                    .child(error),
            )
            .into_any_element();
    }
    v_flex()
        .id("svg-image-loading")
        .test_support()
        .aria_label("Rendering SVG…")
        .size_full()
        .items_center()
        .justify_center()
        .bg(palette.background)
        .child(
            div()
                .text_sm()
                .text_color(palette.text_muted)
                .child("Rendering SVG…"),
        )
        .into_any_element()
}

pub(crate) fn render_mermaid_preview(state: &PreviewState, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let palette = OxideTheme::read(cx).palette;
    if let Some(details) = &state.vector_error {
        let scroll_handle = state.markdown_scroll_handle.clone();
        return div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(palette.background)
            .child(
                div()
                    .id("mermaid-error-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll_handle)
                    .child(
                        v_flex().w_full().items_center().p_6().child(
                            v_flex()
                                .w_full()
                                .max_w(rems(48.0))
                                .min_w_0()
                                .gap_3()
                                .child(
                                    h_flex()
                                        .id("mermaid-image-error")
                                        .test_support()
                                        .aria_label(format!(
                                            "Mermaid preview unavailable. {details}"
                                        ))
                                        .w_full()
                                        .flex_shrink_0()
                                        .px_3p5()
                                        .py_2p5()
                                        .gap_2p5()
                                        .items_center()
                                        .rounded_r(theme.radius)
                                        .border_l(px(3.0))
                                        .border_color(palette.warning)
                                        .bg(palette.tint(palette.warning, 0.10))
                                        .child(
                                            Icon::new(IconName::TriangleAlert)
                                                .text_color(palette.warning),
                                        )
                                        .child(
                                            v_flex()
                                                .min_w_0()
                                                .gap_0p5()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_semibold()
                                                        .text_color(palette.text_bright)
                                                        .child(
                                                            "Couldn’t render the Mermaid diagram",
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(palette.text_muted)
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
                                        .px_3p5()
                                        .py_3()
                                        .rounded(theme.radius_lg)
                                        .border_1()
                                        .border_color(palette.border)
                                        .bg(palette.surface)
                                        .text_xs()
                                        .text_color(palette.text)
                                        .child(state.content.clone()),
                                ),
                        ),
                    ),
            )
            .child(Scrollbar::vertical(&scroll_handle))
            .into_any_element();
    }
    if let Some(inspection) = &state.image_inspection {
        return v_flex()
            .id("mermaid-image-preview")
            .test_support()
            .aria_label(if palette.is_dark {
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
        .bg(palette.background)
        .child(
            div()
                .text_sm()
                .text_color(palette.text_muted)
                .child("Rendering Mermaid diagram…"),
        )
        .into_any_element()
}

pub(crate) fn render_raster_preview(state: &PreviewState, loading: bool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let palette = OxideTheme::read(cx).palette;
    if loading {
        return v_flex()
            .id("raster-image-loading")
            .test_support()
            .aria_label("Loading image…")
            .size_full()
            .items_center()
            .justify_center()
            .bg(palette.background)
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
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
            .p_6()
            .bg(palette.background)
            .child(
                v_flex()
                    .max_w(rems(26.25))
                    .w_full()
                    .p_5()
                    .gap_2()
                    .items_center()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.surface)
                    .child(Icon::new(IconName::TriangleAlert).text_color(palette.warning))
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_center()
                            .text_color(palette.text_muted)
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
        .bg(palette.background)
        .child(
            div()
                .text_sm()
                .text_color(palette.text_muted)
                .child("Image preview unavailable."),
        )
        .into_any_element()
}
