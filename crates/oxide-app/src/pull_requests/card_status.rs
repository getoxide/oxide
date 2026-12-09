//! How a Pull request card in the list shows its merge readiness: an accent bar for the verdict
//! and one glyph each for CI, Conflicts and Review, tinted like the merge box rows.

use gpui_kit::component::{Icon, Sizable as _, Size, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{AnyElement, IntoElement, ParentElement as _, SharedString, Styled as _, div, px};
use oxide_core::{PullRequest, PullRequestPhase};

use super::logic::{MergeBox, MergeRowKind, RowState, merge_box_as};
use super::surface::tone_color;
use crate::assets::LucideIcon;
use crate::shared::loading::MaterialSpinner;
use crate::theme::OxidePalette;

/// The merge box of a listed pull request, for the signed-in viewer; `None` when the list came
/// without CI, conflict and review data.
pub fn status_box(pr: &PullRequest) -> Option<MergeBox> {
    let st = pr.status.as_ref()?;
    let phase = if pr.draft {
        PullRequestPhase::Draft
    } else {
        PullRequestPhase::Open
    };
    Some(merge_box_as(
        phase,
        &st.checks,
        st.merge_state,
        st.review_decision,
        st.viewer_is_admin,
    ))
}

/// Vertical bar at the left edge of the card, in the colour of the verdict.
pub fn accent_bar(mb: &MergeBox, palette: &OxidePalette) -> AnyElement {
    div()
        .w(px(3.0))
        .self_stretch()
        .rounded_full()
        .bg(tone_color(mb.verdict.tone(), palette))
        .flex_shrink_0()
        .into_any_element()
}

/// CI, Conflicts and Review at the right of the card. A row still in progress keeps its icon and
/// gets a spinning ring around it, so it says both what and that it is loading.
pub fn glyph_strip(number: u32, mb: &MergeBox, palette: &OxidePalette) -> AnyElement {
    h_flex()
        .gap(px(6.0))
        .pt(px(2.0))
        .flex_shrink_0()
        .children(mb.rows.iter().map(|row| {
            let color = tone_color(row.state.tone(), palette);
            let (icon, kind) = match row.kind {
                MergeRowKind::Ci => (LucideIcon::ListChecks, "ci"),
                MergeRowKind::Conflicts => (LucideIcon::GitMerge, "conflicts"),
                MergeRowKind::Review => (LucideIcon::Eye, "review"),
            };
            let in_progress = row.state == RowState::Progress;
            let dim = row.state == RowState::NotApplicable;
            div()
                .relative()
                .size(px(22.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .when(!dim, |d| d.bg(palette.tint(color, 0.14)))
                .child(
                    Icon::new(icon)
                        .size(if in_progress { px(9.0) } else { px(14.0) })
                        .text_color(color)
                        .flex_shrink_0(),
                )
                .when(in_progress, |d| {
                    d.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                MaterialSpinner::new(SharedString::from(format!(
                                    "pr-card-spinner-{number}-{kind}"
                                )))
                                .with_size(Size::Medium)
                                .color(color),
                            ),
                    )
                })
        }))
        .into_any_element()
}
