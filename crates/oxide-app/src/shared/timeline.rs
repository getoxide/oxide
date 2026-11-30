//! Shared Activity Timeline renderer for Issues and Pull Requests.

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Entity, Hsla, IntoElement as _, ParentElement as _, SharedString, Styled as _,
    Window, div, px,
};
use oxide_core::{CheckState, ReviewState, TimelineItem};

use super::markdown::{format_relative_iso, render_label_badge, render_markdown};
use super::reactions::{ReactionToggleCallback, render_reaction_bar};
use crate::assets::LucideIcon;
use crate::theme::OxideTheme;
use crate::workspace::model::WorkspaceModel;

pub type CommentIdCallback = Arc<dyn Fn(String, &mut App) + Send + Sync>;
pub type CommentStartEditCallback =
    Arc<dyn Fn(String, String, &mut Window, &mut App) + Send + Sync>;
pub type CommentSaveCallback = Arc<dyn Fn(String, String, &mut App) + Send + Sync>;
pub type ReferenceCallback = Arc<dyn Fn(u32, bool, &mut App) + Send + Sync>;

#[derive(Clone)]
pub struct TimelineCallbacks {
    pub on_start_edit_comment: CommentStartEditCallback,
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
    editing_comment: Option<(&str, &Entity<TextareaState>)>,
    callbacks: &TimelineCallbacks,
    cx: &App,
) -> Vec<AnyElement> {
    let theme = cx.theme();
    let palette = OxideTheme::read(cx).palette;
    items
        .iter()
        .enumerate()
        .map(|(idx, item)| match item {
            TimelineItem::Comment(comment) => {
                let is_author = !viewer.is_empty() && comment.author == viewer;
                let is_editing = editing_comment.is_some_and(|(id, _)| id == comment.id);
                let cid_edit = comment.id.clone();
                let cbody_edit = comment.body.clone();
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
                                            .icon(LucideIcon::Pencil)
                                            .on_click(move |_, window, cx| {
                                                on_start_edit(
                                                    cid_edit.clone(),
                                                    cbody_edit.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "{id_prefix}-del-{idx}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Close)
                                            .on_click(move |_, window, cx| {
                                                let cid = cid_del.clone();
                                                let on_del = Arc::clone(&on_del);
                                                window.open_alert_dialog(cx, move |alert, _, _| {
                                                    let cid = cid.clone();
                                                    let on_del = Arc::clone(&on_del);
                                                    alert
                                                        .confirm()
                                                        .title("Delete comment?")
                                                        .description(
                                                            "This action cannot be undone.",
                                                        )
                                                        .ok_text("Delete")
                                                        .ok_variant(ButtonVariant::Danger)
                                                        .on_ok(move |_, _, cx| {
                                                            on_del(cid.clone(), cx);
                                                            true
                                                        })
                                                });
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
                                .child(Textarea::new(edit_input).small())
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
                    .ml(px(10.0))
                    .pl(px(10.0))
                    .border_l_1()
                    .border_color(theme.border)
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
                            .child(
                                Icon::new(LucideIcon::GitCommitHorizontal)
                                    .xsmall()
                                    .text_color(theme.muted_foreground),
                            )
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
            TimelineItem::ForcePush(fp) => event_line_with_icon(
                Icon::new(LucideIcon::GitBranch).xsmall(),
                theme.muted_foreground,
                format!(
                    "@{} force-pushed {} ({} -> {}) · {}",
                    fp.actor,
                    fp.branch,
                    fp.before,
                    fp.after,
                    format_relative_iso(&fp.created_at)
                ),
                cx,
            ),
            TimelineItem::Assigned(p) => event_line_with_icon(
                Icon::new(LucideIcon::Users).xsmall(),
                theme.muted_foreground,
                format!(
                    "@{} assigned @{} · {}",
                    p.actor,
                    p.login,
                    format_relative_iso(&p.created_at)
                ),
                cx,
            ),
            TimelineItem::Unassigned(p) => event_line_with_icon(
                Icon::new(LucideIcon::Users).xsmall(),
                theme.muted_foreground,
                format!(
                    "@{} unassigned @{} · {}",
                    p.actor,
                    p.login,
                    format_relative_iso(&p.created_at)
                ),
                cx,
            ),
            TimelineItem::Labeled(l) => h_flex()
                .ml(px(10.0))
                .pl(px(10.0))
                .border_l_1()
                .border_color(theme.border)
                .py(px(2.0))
                .gap(px(6.0))
                .items_center()
                .child(
                    Icon::new(LucideIcon::Tag)
                        .xsmall()
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("@{} added", l.actor)),
                )
                .child(render_label_badge(&l.label, cx))
                .into_any_element(),
            TimelineItem::Unlabeled(l) => h_flex()
                .ml(px(10.0))
                .pl(px(10.0))
                .border_l_1()
                .border_color(theme.border)
                .py(px(2.0))
                .gap(px(6.0))
                .items_center()
                .child(
                    Icon::new(LucideIcon::Tag)
                        .xsmall()
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("@{} removed", l.actor)),
                )
                .child(render_label_badge(&l.label, cx))
                .into_any_element(),
            TimelineItem::ReviewRequested(p) => event_line_with_icon(
                Icon::new(LucideIcon::Users).xsmall(),
                theme.muted_foreground,
                format!(
                    "@{} requested review from @{} · {}",
                    p.actor,
                    p.login,
                    format_relative_iso(&p.created_at)
                ),
                cx,
            ),
            TimelineItem::ReviewRequestRemoved(p) => event_line_with_icon(
                Icon::new(LucideIcon::Users).xsmall(),
                theme.muted_foreground,
                format!(
                    "@{} removed review request for @{} · {}",
                    p.actor,
                    p.login,
                    format_relative_iso(&p.created_at)
                ),
                cx,
            ),
            TimelineItem::Closed(c) => event_line_with_icon(
                Icon::new(LucideIcon::CircleSlash).xsmall(),
                palette.purple_on_tint(),
                if c.state_reason.is_empty() {
                    format!(
                        "@{} closed this · {}",
                        c.actor,
                        format_relative_iso(&c.created_at)
                    )
                } else {
                    format!(
                        "@{} closed this ({}) · {}",
                        c.actor,
                        c.state_reason.to_lowercase(),
                        format_relative_iso(&c.created_at)
                    )
                },
                cx,
            ),
            TimelineItem::Reopened(a) => event_line_with_icon(
                Icon::new(LucideIcon::CircleDot).xsmall(),
                theme.success,
                format!(
                    "@{} reopened this · {}",
                    a.actor,
                    format_relative_iso(&a.created_at)
                ),
                cx,
            ),
            TimelineItem::Merged(m) => event_line_with_icon(
                Icon::new(LucideIcon::GitMerge).xsmall(),
                palette.purple_on_tint(),
                format!(
                    "@{} merged commit {} into {} · {}",
                    m.actor,
                    m.commit,
                    m.base,
                    format_relative_iso(&m.created_at)
                ),
                cx,
            ),
            TimelineItem::ConvertedToDraft(a) => event_line_with_icon(
                Icon::new(LucideIcon::GitPullRequestDraft).xsmall(),
                theme.muted_foreground,
                format!(
                    "@{} marked this as draft · {}",
                    a.actor,
                    format_relative_iso(&a.created_at)
                ),
                cx,
            ),
            TimelineItem::ReadyForReview(a) => event_line_with_icon(
                Icon::new(IconName::Check).xsmall(),
                theme.success,
                format!(
                    "@{} marked this ready for review · {}",
                    a.actor,
                    format_relative_iso(&a.created_at)
                ),
                cx,
            ),
            TimelineItem::Renamed(r) => event_line_with_icon(
                Icon::new(LucideIcon::Pencil).xsmall(),
                theme.muted_foreground,
                format!(
                    "@{} renamed \"{}\" to \"{}\" · {}",
                    r.actor,
                    r.from,
                    r.to,
                    format_relative_iso(&r.created_at)
                ),
                cx,
            ),
            TimelineItem::HeadRefDeleted(a) => event_line_with_icon(
                Icon::new(LucideIcon::GitBranch).xsmall(),
                theme.muted_foreground,
                format!(
                    "@{} deleted the head branch · {}",
                    a.actor,
                    format_relative_iso(&a.created_at)
                ),
                cx,
            ),
            TimelineItem::HeadRefRestored(a) => event_line_with_icon(
                Icon::new(LucideIcon::GitBranch).xsmall(),
                theme.muted_foreground,
                format!(
                    "@{} restored the head branch · {}",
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
                    .ml(px(10.0))
                    .pl(px(10.0))
                    .border_l_1()
                    .border_color(theme.border)
                    .py(px(2.0))
                    .gap(px(4.0))
                    .items_center()
                    .child(
                        Icon::new(LucideIcon::Link)
                            .xsmall()
                            .text_color(theme.muted_foreground),
                    )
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

fn event_line_with_icon(icon: Icon, color: Hsla, text: String, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .ml(px(10.0))
        .pl(px(10.0))
        .border_l_1()
        .border_color(theme.border)
        .py(px(2.0))
        .gap(px(6.0))
        .items_center()
        .child(icon.text_color(color))
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text),
        )
        .into_any_element()
}
