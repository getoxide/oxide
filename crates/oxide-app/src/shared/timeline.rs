//! Shared Activity Timeline renderer for Issues and Pull Requests.

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Entity, IntoElement as _, ParentElement as _, SharedString, Styled as _, div,
    px,
};
use oxide_core::{CheckState, ReviewState, TimelineItem};

use super::markdown::{format_relative_iso, render_label_badge, render_markdown};
use super::reactions::{ReactionToggleCallback, render_reaction_bar};
use crate::workspace::model::WorkspaceModel;

pub type CommentIdCallback = Arc<dyn Fn(String, &mut App) + Send + Sync>;
pub type CommentSaveCallback = Arc<dyn Fn(String, String, &mut App) + Send + Sync>;
pub type ReferenceCallback = Arc<dyn Fn(u32, bool, &mut App) + Send + Sync>;

#[derive(Clone)]
pub struct TimelineCallbacks {
    pub on_start_edit_comment: CommentIdCallback,
    pub on_save_edit_comment: CommentSaveCallback,
    pub on_cancel_edit_comment: Arc<dyn Fn(&mut App) + Send + Sync>,
    pub on_delete_comment: CommentIdCallback,
    pub on_toggle_reaction: ReactionToggleCallback,
    pub on_open_reference: ReferenceCallback,
}

fn review_state_label(state: ReviewState) -> &'static str {
    match state {
        ReviewState::Requested => "Requested",
        ReviewState::Approved => "Approved",
        ReviewState::ChangesRequested => "Changes requested",
        ReviewState::Commented => "Reviewed",
        ReviewState::Dismissed => "Dismissed",
    }
}

fn check_state_dot(state: CheckState) -> &'static str {
    match state {
        CheckState::Success => "✓",
        CheckState::Failure => "✕",
        CheckState::Pending => "●",
        CheckState::Neutral | CheckState::Skipped => "○",
    }
}

/// Renders an Issue or Pull Request Activity Timeline exhaustively.
pub fn render_timeline(
    id_prefix: &str,
    items: &[TimelineItem],
    viewer: &str,
    workspace_model: &Entity<WorkspaceModel>,
    editing_comment: Option<(&str, &Entity<InputState>)>,
    callbacks: &TimelineCallbacks,
    cx: &App,
) -> Vec<AnyElement> {
    let theme = cx.theme();
    items
        .iter()
        .enumerate()
        .map(|(idx, item)| match item {
            TimelineItem::Comment(comment) => {
                let is_author = !viewer.is_empty() && comment.author == viewer;
                let is_editing = editing_comment.is_some_and(|(id, _)| id == comment.id);
                let cid_edit = comment.id.clone();
                let cid_del = comment.id.clone();
                let on_start_edit = Arc::clone(&callbacks.on_start_edit_comment);
                let on_del = Arc::clone(&callbacks.on_delete_comment);

                v_flex()
                    .w_full()
                    .p(px(8.0))
                    .gap(px(6.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(
                                h_flex()
                                    .gap(px(6.0))
                                    .items_center()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(theme.foreground)
                                            .child(format!("@{}", comment.author)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(format_relative_iso(&comment.created_at)),
                                    ),
                            )
                            .when(is_author && !is_editing, |row| {
                                row.child(
                                    h_flex()
                                        .gap(px(2.0))
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "{id_prefix}-edit-{idx}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .label("Edit")
                                            .on_click(move |_, _, cx| {
                                                on_start_edit(cid_edit.clone(), cx);
                                            }),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "{id_prefix}-del-{idx}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Close)
                                            .on_click(move |_, _, cx| {
                                                on_del(cid_del.clone(), cx);
                                            }),
                                        ),
                                )
                            }),
                    )
                    .child(
                        if let Some((_, edit_input)) =
                            editing_comment.filter(|(id, _)| *id == comment.id)
                        {
                            let cid_save = comment.id.clone();
                            let input_for_save = edit_input.clone();
                            let on_save = Arc::clone(&callbacks.on_save_edit_comment);
                            let on_cancel = Arc::clone(&callbacks.on_cancel_edit_comment);
                            v_flex()
                                .gap(px(6.0))
                                .child(Input::new(edit_input).small())
                                .child(
                                    h_flex()
                                        .gap(px(4.0))
                                        .justify_end()
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "{id_prefix}-edit-cancel-{idx}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .label("Cancel")
                                            .on_click(move |_, _, cx| on_cancel(cx)),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "{id_prefix}-edit-save-{idx}"
                                            )))
                                            .primary()
                                            .xsmall()
                                            .label("Save")
                                            .on_click(move |_, _, cx| {
                                                let body =
                                                    input_for_save.read(cx).value().to_string();
                                                on_save(cid_save.clone(), body, cx);
                                            }),
                                        ),
                                )
                                .into_any_element()
                        } else {
                            render_markdown(
                                SharedString::from(format!("{id_prefix}-md-{idx}")),
                                &comment.body,
                                workspace_model.clone(),
                                cx,
                            )
                        },
                    )
                    .when_some(comment.reactions.as_ref(), |col, reactions| {
                        col.child(render_reaction_bar(
                            &format!("{id_prefix}-c-{idx}"),
                            &comment.id,
                            reactions,
                            &callbacks.on_toggle_reaction,
                            cx,
                        ))
                    })
                    .into_any_element()
            }
            TimelineItem::Review(review) => {
                let badge_color = match review.state {
                    ReviewState::Approved => theme.success,
                    ReviewState::ChangesRequested => theme.danger,
                    _ => theme.muted_foreground,
                };
                v_flex()
                    .w_full()
                    .p(px(8.0))
                    .gap(px(6.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap(px(6.0))
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child(format!("@{}", review.author)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(badge_color)
                                    .child(review_state_label(review.state)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format_relative_iso(&review.created_at)),
                            ),
                    )
                    .when(!review.body.trim().is_empty(), |col| {
                        col.child(render_markdown(
                            SharedString::from(format!("{id_prefix}-rev-md-{idx}")),
                            &review.body,
                            workspace_model.clone(),
                            cx,
                        ))
                    })
                    .when_some(review.reactions.as_ref(), |col, reactions| {
                        col.child(render_reaction_bar(
                            &format!("{id_prefix}-r-{idx}"),
                            &review.id,
                            reactions,
                            &callbacks.on_toggle_reaction,
                            cx,
                        ))
                    })
                    .into_any_element()
            }
            TimelineItem::Commit(commit) => {
                let wm = workspace_model.clone();
                let url = commit.url.clone();
                h_flex()
                    .w_full()
                    .px(px(6.0))
                    .py(px(3.0))
                    .gap(px(6.0))
                    .items_center()
                    .justify_between()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(6.0))
                            .items_center()
                            .when_some(commit.status, |row, st| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(check_state_dot(st)),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .child(commit.headline.clone()),
                            ),
                    )
                    .child(if url.is_empty() {
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(commit.abbreviated_oid.clone())
                            .into_any_element()
                    } else {
                        Button::new(SharedString::from(format!("{id_prefix}-commit-{idx}")))
                            .ghost()
                            .xsmall()
                            .label(commit.abbreviated_oid.clone())
                            .on_click(move |_, window, cx| {
                                wm.update(cx, |m, cx| m.open_external_link(&url, window, cx));
                            })
                            .into_any_element()
                    })
                    .into_any_element()
            }
            TimelineItem::ForcePush(fp) => event_line(
                format!(
                    "@{} force-pushed {} ({} -> {}) on {}",
                    fp.actor,
                    fp.branch,
                    fp.before,
                    fp.after,
                    format_relative_iso(&fp.created_at)
                ),
                cx,
            ),
            TimelineItem::Assigned(p) => event_line(
                format!(
                    "@{} assigned @{} on {}",
                    p.actor,
                    p.login,
                    format_relative_iso(&p.created_at)
                ),
                cx,
            ),
            TimelineItem::Unassigned(p) => event_line(
                format!(
                    "@{} unassigned @{} on {}",
                    p.actor,
                    p.login,
                    format_relative_iso(&p.created_at)
                ),
                cx,
            ),
            TimelineItem::Labeled(l) => h_flex()
                .px(px(6.0))
                .py(px(2.0))
                .gap(px(6.0))
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("@{} added", l.actor)),
                )
                .child(render_label_badge(&l.label, cx))
                .into_any_element(),
            TimelineItem::Unlabeled(l) => h_flex()
                .px(px(6.0))
                .py(px(2.0))
                .gap(px(6.0))
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("@{} removed", l.actor)),
                )
                .child(render_label_badge(&l.label, cx))
                .into_any_element(),
            TimelineItem::ReviewRequested(p) => event_line(
                format!(
                    "@{} requested review from @{} on {}",
                    p.actor,
                    p.login,
                    format_relative_iso(&p.created_at)
                ),
                cx,
            ),
            TimelineItem::ReviewRequestRemoved(p) => event_line(
                format!(
                    "@{} removed review request for @{} on {}",
                    p.actor,
                    p.login,
                    format_relative_iso(&p.created_at)
                ),
                cx,
            ),
            TimelineItem::Closed(c) => event_line(
                if c.state_reason.is_empty() {
                    format!(
                        "@{} closed this on {}",
                        c.actor,
                        format_relative_iso(&c.created_at)
                    )
                } else {
                    format!(
                        "@{} closed this ({}) on {}",
                        c.actor,
                        c.state_reason.to_lowercase(),
                        format_relative_iso(&c.created_at)
                    )
                },
                cx,
            ),
            TimelineItem::Reopened(a) => event_line(
                format!(
                    "@{} reopened this on {}",
                    a.actor,
                    format_relative_iso(&a.created_at)
                ),
                cx,
            ),
            TimelineItem::Merged(m) => event_line(
                format!(
                    "@{} merged commit {} into {} on {}",
                    m.actor,
                    m.commit,
                    m.base,
                    format_relative_iso(&m.created_at)
                ),
                cx,
            ),
            TimelineItem::ConvertedToDraft(a) => event_line(
                format!(
                    "@{} marked this as draft on {}",
                    a.actor,
                    format_relative_iso(&a.created_at)
                ),
                cx,
            ),
            TimelineItem::ReadyForReview(a) => event_line(
                format!(
                    "@{} marked this ready for review on {}",
                    a.actor,
                    format_relative_iso(&a.created_at)
                ),
                cx,
            ),
            TimelineItem::Renamed(r) => event_line(
                format!(
                    "@{} renamed \"{}\" to \"{}\" on {}",
                    r.actor,
                    r.from,
                    r.to,
                    format_relative_iso(&r.created_at)
                ),
                cx,
            ),
            TimelineItem::HeadRefDeleted(a) => event_line(
                format!(
                    "@{} deleted the head branch on {}",
                    a.actor,
                    format_relative_iso(&a.created_at)
                ),
                cx,
            ),
            TimelineItem::HeadRefRestored(a) => event_line(
                format!(
                    "@{} restored the head branch on {}",
                    a.actor,
                    format_relative_iso(&a.created_at)
                ),
                cx,
            ),
            TimelineItem::CrossReferenced(xref) => {
                let on_ref = Arc::clone(&callbacks.on_open_reference);
                let wm = workspace_model.clone();
                let num = xref.number;
                let is_pr = xref.pull_request;
                let cross = xref.cross_repository;
                let url = xref.url.clone();
                h_flex()
                    .px(px(6.0))
                    .py(px(2.0))
                    .gap(px(4.0))
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("@{} referenced", xref.actor)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{id_prefix}-xref-{idx}")))
                            .ghost()
                            .xsmall()
                            .label(format!("#{} {}", xref.number, xref.title))
                            .on_click(move |_, window, cx| {
                                if cross && !url.is_empty() {
                                    wm.update(cx, |m, cx| m.open_external_link(&url, window, cx));
                                } else {
                                    on_ref(num, is_pr, cx);
                                }
                            }),
                    )
                    .into_any_element()
            }
        })
        .collect()
}

fn event_line(text: String, cx: &App) -> AnyElement {
    div()
        .px(px(6.0))
        .py(px(2.0))
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
        .into_any_element()
}
