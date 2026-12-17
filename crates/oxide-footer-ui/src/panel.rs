//! The parts every Footer popover is built from, so the four read as one family: a header with
//! a tile and a live status line, uppercase section labels, and mono port chips.

use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Div, FontWeight, Hsla, IntoElement, ParentElement as _, SharedString,
    Styled as _, div, px,
};

use oxide_ui::assets::LucideIcon;
use oxide_ui::theme::OxideTheme;

/// The width of every Footer popover but the widest lists.
pub(super) const WIDTH: f32 = 320.0;

/// The text of a popover's rows.
pub(super) const ROW_TEXT: f32 = 12.0;

/// The size of secondary text: descriptions, values and section labels.
pub(super) const DETAIL_TEXT: f32 = 11.0;

/// A rounded tile around an icon or a mark, filled with the accent while `lit`.
pub(super) fn tile(content: impl IntoElement, lit: bool, cx: &App) -> Div {
    let palette = OxideTheme::read(cx).palette;
    div()
        .flex_none()
        .size(px(30.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .border_1()
        .map(|tile| {
            if lit {
                tile.bg(palette.tint(palette.accent, 0.18))
                    .border_color(palette.tint(palette.accent, 0.5))
            } else {
                tile.bg(palette.element)
                    .border_color(palette.element_border)
            }
        })
        .child(content)
}

/// A Lucide icon in a [`tile`].
pub(super) fn icon_tile(icon: LucideIcon, lit: bool, cx: &App) -> Div {
    let palette = OxideTheme::read(cx).palette;
    tile(
        Icon::new(icon).small().text_color(if lit {
            palette.text_accent
        } else {
            palette.text_muted
        }),
        lit,
        cx,
    )
}

/// The top of a popover: its tile, its title, one line of live status, and an optional value
/// at the trailing edge.
pub(super) fn header(
    tile: Div,
    title: impl Into<SharedString>,
    status: impl Into<SharedString>,
    trailing: Option<AnyElement>,
    cx: &App,
) -> Div {
    let palette = OxideTheme::read(cx).palette;
    h_flex()
        .w_full()
        .gap_3()
        .p_2()
        .items_center()
        .child(tile)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_bright)
                        .child(title.into()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(DETAIL_TEXT))
                        .text_color(palette.text_muted)
                        .child(status.into()),
                ),
        )
        .children(trailing)
}

/// A short section label, in capitals.
pub(super) fn section(title: &str, cx: &App) -> Div {
    div()
        .flex_none()
        .w_full()
        .px_2()
        .pt_2()
        .pb_1()
        .text_size(px(9.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(OxideTheme::read(cx).palette.text_muted)
        .child(title.to_uppercase())
}

/// The hairline between a popover's header and its body.
pub(super) fn divider(cx: &App) -> Div {
    div().flex_none().h(px(1.0)).w_full().bg(cx.theme().border)
}

/// The band along the bottom of a popover.
pub(super) fn footer_band(cx: &App) -> Div {
    h_flex()
        .flex_none()
        .w_full()
        .px_2()
        .py_1p5()
        .gap_2()
        .items_center()
        .border_t_1()
        .border_color(cx.theme().border)
        .text_size(px(DETAIL_TEXT))
        .text_color(OxideTheme::read(cx).palette.text_muted)
}

/// A port as a mono chip, in the accent for a program of Oxide's, a dash without a port.
pub(super) fn port_chip(port: Option<u16>, in_oxide: bool, cx: &App) -> Div {
    let palette = OxideTheme::read(cx).palette;
    div()
        .flex_none()
        .min_w(px(52.0))
        .px_1p5()
        .py(px(1.0))
        .rounded(px(4.0))
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(px(DETAIL_TEXT))
        .map(|chip| match (port, in_oxide) {
            (Some(_), true) => chip
                .bg(palette.tint(palette.accent, 0.16))
                .text_color(palette.text_accent),
            (Some(_), false) => chip.bg(palette.element).text_color(palette.text),
            (None, _) => chip.text_color(palette.text_disabled),
        })
        .child(port.map_or_else(|| "—".to_string(), |port| format!(":{port}")))
}

/// The fill of the `index`-th part of a breakdown: Oxide itself in grey, then the accent fading.
pub(super) fn shade(index: usize, cx: &App) -> Hsla {
    const SHARES: [f32; 6] = [1.0, 0.75, 0.56, 0.42, 0.32, 0.24];
    let palette = OxideTheme::read(cx).palette;
    match index.checked_sub(1) {
        None => palette.tint(palette.text_muted, 0.7),
        Some(terminal) => palette.tint(palette.accent, SHARES[terminal.min(SHARES.len() - 1)]),
    }
}

/// What every highlighted row of a popover shows: the hover fill and the focus ring.
pub(super) fn highlight(row: Div, highlighted: bool, cx: &App) -> Div {
    let palette = OxideTheme::read(cx).palette;
    row.rounded(px(6.0))
        .border_1()
        .border_color(if highlighted {
            palette.focus_ring
        } else {
            gpui_kit::transparent_black()
        })
        .when(highlighted, |row| row.bg(palette.element_hover))
}
