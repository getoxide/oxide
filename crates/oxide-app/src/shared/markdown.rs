//! Safe Markdown rendering, label color parsing, and compact ISO date formatting.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::text::TextView;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, Hsla, IntoElement as _, ParentElement as _, SharedString,
    Styled as _, div, rgb,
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
    let bg = tint.map(|c| c.opacity(0.16)).unwrap_or(theme.secondary);
    let border = tint.map(|c| c.opacity(0.42)).unwrap_or(theme.border);

    Tag::custom(bg, theme.foreground, border)
        .rounded_full()
        .xsmall()
        .child(label.name.clone())
        .into_any_element()
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parse_iso_utc_secs(iso: &str) -> Option<i64> {
    let b = iso.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year: i64 = iso.get(0..4)?.parse().ok()?;
    let month: i64 = iso.get(5..7)?.parse().ok()?;
    let day: i64 = iso.get(8..10)?.parse().ok()?;
    let hour: i64 = iso.get(11..13)?.parse().ok()?;
    let min: i64 = iso.get(14..16)?.parse().ok()?;
    let sec: i64 = iso.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + min * 60 + sec)
}

/// Formats an ISO-8601 timestamp relative to `now_secs` (`"just now"`, `"5m"`, `"2h"`, `"3d"`, `"1w"`, `"2mo"`, `"1y"`).
pub fn format_relative_at(iso: &str, now_secs: i64) -> String {
    let trimmed = iso.trim();
    if let Some(ts) = parse_iso_utc_secs(trimmed) {
        let diff = now_secs - ts;
        if diff >= 0 {
            return if diff < 60 {
                "just now".to_string()
            } else if diff < 3600 {
                format!("{}m", diff / 60)
            } else if diff < 86_400 {
                format!("{}h", diff / 3600)
            } else if diff < 7 * 86_400 {
                format!("{}d", diff / 86_400)
            } else if diff < 30 * 86_400 {
                format!("{}w", diff / (7 * 86_400))
            } else if diff < 365 * 86_400 {
                format!("{}mo", diff / (30 * 86_400))
            } else {
                format!("{}y", diff / (365 * 86_400))
            };
        }
    }
    if trimmed.len() >= 10 && trimmed.as_bytes()[4] == b'-' && trimmed.as_bytes()[7] == b'-' {
        trimmed[..10].to_string()
    } else {
        trimmed.to_string()
    }
}

/// Formats an ISO-8601 timestamp (`2026-05-01T12:34:56Z`) relative to the current wall clock.
pub fn format_relative_iso(iso: &str) -> String {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_relative_at(iso, now_secs)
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
    fn formats_iso_timestamps_relatively() {
        let base = parse_iso_utc_secs("2026-05-01T12:00:00Z").unwrap_or(0);
        assert_eq!(format_relative_at("2026-05-01T11:59:30Z", base), "just now");
        assert_eq!(format_relative_at("2026-05-01T11:55:00Z", base), "5m");
        assert_eq!(format_relative_at("2026-05-01T10:00:00Z", base), "2h");
        assert_eq!(format_relative_at("2026-04-28T12:00:00Z", base), "3d");
        assert_eq!(format_relative_at("2026-04-20T12:00:00Z", base), "1w");
        assert_eq!(format_relative_at("2026-02-20T12:00:00Z", base), "2mo");
        assert_eq!(format_relative_at("2024-05-01T12:00:00Z", base), "2y");
        assert_eq!(
            format_relative_at("2026-05-02T12:00:00Z", base),
            "2026-05-02"
        );
        assert_eq!(format_relative_at("yesterday", base), "yesterday");
    }
}
