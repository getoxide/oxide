//! Safe Markdown rendering, label color parsing, and compact ISO date formatting.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::text::TextView;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, Hsla, IntoElement as _, ParentElement as _, SharedString,
    Styled as _, div, px, rgb,
};
use oxide_core::PullRequestLabel;

use crate::workspace::model::WorkspaceModel;

/// Renders GitHub-flavored Markdown with every link routed through [`WorkspaceModel::open_external_link`].
pub fn render_markdown(
    id: impl Into<ElementId>,
    body: &str,
    workspace_model: Entity<WorkspaceModel>,
    cx: &App,
) -> AnyElement {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return div()
            .text_xs()
            .italic()
            .text_color(cx.theme().muted_foreground)
            .child("No description provided.")
            .into_any_element();
    }

    TextView::markdown(id, trimmed.to_string())
        .on_link_click(move |url: &SharedString, _, window, cx| {
            workspace_model.update(cx, |m, cx| m.open_external_link(url.as_ref(), window, cx));
        })
        .into_any_element()
}

/// Parses a 6-digit GitHub label hex color (without `#`) into an [`Hsla`] tint.
pub fn parse_hex_label_color(hex: &str) -> Option<Hsla> {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() != 6 {
        return None;
    }
    let value = u32::from_str_radix(clean, 16).ok()?;
    Some(rgb(value).into())
}

/// Renders a GitHub label pill using its repository hex color.
pub fn render_label_badge(label: &PullRequestLabel, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let tint = parse_hex_label_color(&label.color);
    let bg = tint.map(|c| c.opacity(0.18)).unwrap_or(theme.secondary);
    let border = tint.map(|c| c.opacity(0.45)).unwrap_or(theme.border);

    div()
        .px(px(6.0))
        .py(px(1.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_xs()
        .text_color(theme.foreground)
        .child(label.name.clone())
        .into_any_element()
}

/// Formats an ISO-8601 timestamp (`2026-05-01T12:34:56Z`) into a compact `YYYY-MM-DD` label.
pub fn format_relative_iso(iso: &str) -> String {
    let trimmed = iso.trim();
    if trimmed.len() >= 10 && trimmed.as_bytes()[4] == b'-' && trimmed.as_bytes()[7] == b'-' {
        trimmed[..10].to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_and_invalid_label_hex_colors() {
        assert!(parse_hex_label_color("d73a4a").is_some());
        assert!(parse_hex_label_color("#0e8a16").is_some());
        assert!(parse_hex_label_color("xyz").is_none());
        assert!(parse_hex_label_color("").is_none());
    }

    #[test]
    fn formats_iso_timestamps_compactly() {
        assert_eq!(format_relative_iso("2026-05-01T12:34:56Z"), "2026-05-01");
        assert_eq!(format_relative_iso("yesterday"), "yesterday");
    }
}
