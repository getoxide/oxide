//! How the state of an issue looks: phase, status badge, blocked badge and labels.

use gpui_kit::component::{Icon, StyledExt as _, h_flex};

use gpui_kit::{
    AnyElement, Hsla, IntoElement, ParentElement as _, SharedString, Styled as _, div, px,
};
use oxide_core::{IssueStatus, PullRequestLabel};

use crate::widgets::state_badge::render_state_badge;
use oxide_ui::assets::LucideIcon;
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::markdown::render_label_badge;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IssuePhase {
    Open,
    Completed,
    NotPlanned,
}

pub(super) fn issue_phase(state: &str, state_reason: &str) -> IssuePhase {
    if state.eq_ignore_ascii_case("OPEN") {
        IssuePhase::Open
    } else if state_reason.eq_ignore_ascii_case("NOT_PLANNED")
        || state_reason.eq_ignore_ascii_case("DUPLICATE")
    {
        IssuePhase::NotPlanned
    } else {
        IssuePhase::Completed
    }
}

pub(super) fn issue_phase_label(phase: IssuePhase) -> &'static str {
    match phase {
        IssuePhase::Open => "Open",
        IssuePhase::Completed => "Completed",
        IssuePhase::NotPlanned => "Not planned",
    }
}

pub(super) fn render_issue_state_icon(
    phase: IssuePhase,
    size_px: f32,
    cx: &gpui_kit::App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let (icon, color) = match phase {
        IssuePhase::Open => (LucideIcon::CircleDot, palette.success),
        IssuePhase::Completed => (LucideIcon::CircleCheck, palette.purple_on_tint()),
        IssuePhase::NotPlanned => (LucideIcon::CircleSlash, palette.text_disabled),
    };
    Icon::new(icon)
        .size(px(size_px))
        .text_color(color)
        .flex_shrink_0()
        .into_any_element()
}

/// The colour and icon of an issue status, as GitHub draws them. A name GitHub does not ship,
/// or a repository without statuses, falls back to the open or closed phase.
pub(super) fn issue_status_look(
    name: Option<&str>,
    phase: IssuePhase,
    cx: &gpui_kit::App,
) -> (Icon, Hsla, Hsla) {
    let palette = OxideTheme::read(cx).palette;
    let green = (palette.tint(palette.success, 0.14), palette.green_on_tint());
    let purple = (palette.tint(palette.hint, 0.14), palette.purple_on_tint());
    let neutral = (palette.element, palette.text_muted);
    let arc = |path: &'static str| Icon::default().path(path);
    let (icon, (bg, fg)) = match name {
        Some("Draft") => (Icon::new(LucideIcon::CircleDashed), neutral),
        Some("Backlog") => (arc("status-icons/issue-backlog.svg"), neutral),
        Some("Todo") => (arc("status-icons/issue-todo.svg"), green),
        Some("In progress") => (arc("status-icons/issue-in-progress.svg"), green),
        Some("In review") => (arc("status-icons/issue-in-review.svg"), green),
        Some("Done") => (Icon::new(LucideIcon::CircleCheck), purple),
        Some("Not planned" | "Duplicate") => (Icon::new(LucideIcon::CircleSlash), neutral),
        _ => match phase {
            IssuePhase::Open => (Icon::new(LucideIcon::CircleDot), green),
            IssuePhase::Completed => (Icon::new(LucideIcon::CircleCheck), purple),
            IssuePhase::NotPlanned => (Icon::new(LucideIcon::CircleSlash), neutral),
        },
    };
    (icon, bg, fg)
}

pub(super) fn is_closing_status(name: &str) -> bool {
    matches!(name, "Done" | "Not planned" | "Duplicate")
}

/// The state of an issue, shaped like the pull request one: its status when it has one.
pub(super) fn render_issue_state_badge(
    id: SharedString,
    phase: IssuePhase,
    status: Option<&IssueStatus>,
    menu: bool,
    cx: &gpui_kit::App,
) -> AnyElement {
    let name = status.map(|s| s.name.as_str());
    let (icon, bg, fg) = issue_status_look(name, phase, cx);
    let label: SharedString = match name {
        Some(name) => name.to_string().into(),
        None => issue_phase_label(phase).into(),
    };
    render_state_badge(id, icon, label, bg, fg, menu)
}

pub(super) fn render_blocked_badge(blocked_by_count: u32, cx: &gpui_kit::App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    h_flex()
        .flex_shrink_0()
        .h(px(20.0))
        .px(px(7.0))
        .gap(px(4.0))
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(palette.tint(palette.error, 0.35))
        .bg(palette.tint(palette.error, 0.14))
        .text_size(px(11.0))
        .font_medium()
        .text_color(palette.red_on_tint())
        .child(Icon::new(LucideIcon::OctagonMinus).size(px(11.0)))
        .child(if blocked_by_count > 1 {
            format!("Blocked · {blocked_by_count}")
        } else {
            "Blocked".to_string()
        })
        .into_any_element()
}

/// The labels of an issue as the third row of a card or header, where a pull request has its
/// branches. The row keeps its height when there is none.
pub(super) fn render_labels_row(
    labels: &[PullRequestLabel],
    cx: &gpui_kit::App,
) -> Vec<AnyElement> {
    if labels.is_empty() {
        let palette = OxideTheme::read(cx).palette;
        return vec![
            div()
                .text_xs()
                .text_color(palette.text_disabled)
                .child("No labels")
                .into_any_element(),
        ];
    }
    labels
        .iter()
        .map(|label| {
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .child(render_label_badge(label, cx))
                .into_any_element()
        })
        .collect()
}
