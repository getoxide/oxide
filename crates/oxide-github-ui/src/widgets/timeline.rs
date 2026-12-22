//! Shared Activity Timeline renderer for Issues and Pull Requests with a continuous
//! vertical rail, entry cards, and activity rows.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::ElementExt as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::TextareaState;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, Size, StyledExt as _,
    WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Entity, Hsla, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div,
    px,
};
use oxide_core::{CheckState, GithubTarget, ReviewState, SignedImage, TimelineItem};

use super::avatar::render_avatar_for_target;
use super::markdown_editor::{MarkdownEditorProps, render_markdown_editor};
use super::people::render_review_state_icon;
use super::reactions::{ReactionToggleCallback, render_reaction_bar};
use oxide_ui::assets::LucideIcon;
use oxide_ui::links::open_external_link;
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::loading::ButtonLoadingExt as _;
use oxide_ui::widgets::markdown::{
    MarkdownContext, MarkdownLinkHandler, MarkdownViewCache, format_relative_iso,
    github_repo_slug_from_url, parse_github_issue_or_pr_url, render_label_badge, render_markdown,
};

/// Builds a Markdown link handler that navigates same-repo issue/PR references in-app
/// and opens all other links externally.
pub fn github_markdown_link_handler(
    repo_slug: Option<&str>,
    on_open_reference: ReferenceCallback,
) -> MarkdownLinkHandler {
    let expected_slug = repo_slug.map(str::to_string);
    Arc::new(move |url: String, window: &mut Window, cx: &mut App| {
        if let Some(expected) = expected_slug.as_deref()
            && let Some((slug, number, is_pr)) = parse_github_issue_or_pr_url(&url)
            && slug.eq_ignore_ascii_case(expected)
        {
            on_open_reference(number, is_pr, cx);
            return;
        }
        open_external_link(&url, window, cx);
    })
}

pub type CommentIdCallback = Arc<dyn Fn(String, &mut App) + Send + Sync>;
pub type CommentToggleCollapseCallback = Arc<dyn Fn(String, usize, &mut App) + Send + Sync>;
pub type CommentStartEditCallback =
    Arc<dyn Fn(String, String, &mut Window, &mut App) + Send + Sync>;
pub type CommentSaveCallback = Arc<dyn Fn(String, String, &mut App) + Send + Sync>;
pub type ReferenceCallback = Arc<dyn Fn(u32, bool, &mut App) + Send + Sync>;

pub type CommentCancelCallback = Arc<dyn Fn(&mut App) + Send + Sync>;
pub type EditPreviewToggleCallback = Arc<dyn Fn(bool, &mut Window, &mut App) + Send + Sync>;

#[derive(Clone)]
pub struct TimelineCallbacks {
    pub on_start_edit_comment: CommentStartEditCallback,
    pub on_save_edit_comment: CommentSaveCallback,
    pub on_cancel_edit_comment: CommentCancelCallback,
    pub on_toggle_edit_preview: EditPreviewToggleCallback,
    pub on_delete_comment: CommentIdCallback,
    pub on_toggle_comment_collapse: CommentToggleCollapseCallback,
    pub on_toggle_reaction: ReactionToggleCallback,
    pub on_open_reference: ReferenceCallback,
}

pub struct TimelineRenderProps<'a> {
    pub id_prefix: &'a str,
    pub target: Option<GithubTarget>,
    pub items: &'a [TimelineItem],
    pub truncated: bool,
    pub root_url: &'a str,
    pub root_author: &'a str,
    pub viewer: &'a str,
    pub signed_images: &'a [SignedImage],
    pub text_views: Option<Rc<RefCell<MarkdownViewCache>>>,
    pub editing_comment: Option<(&'a str, &'a Entity<TextareaState>, bool)>,
    pub collapsed_comments: &'a HashSet<String>,
    pub submitting: bool,
    pub callbacks: &'a TimelineCallbacks,
}

fn review_action_label(state: ReviewState) -> &'static str {
    match state {
        ReviewState::Requested => "was asked to review",
        ReviewState::Approved => "approved these changes",
        ReviewState::ChangesRequested => "requested changes",
        ReviewState::Commented => "reviewed",
        ReviewState::Dismissed => "had a review dismissed",
    }
}

fn close_reason_suffix(reason: &str) -> &'static str {
    match reason {
        "COMPLETED" => " as completed",
        "NOT_PLANNED" => " as not planned",
        "DUPLICATE" => " as a duplicate",
        _ => "",
    }
}

pub struct TimelineItemProps<'a> {
    pub id_prefix: &'a str,
    pub target: Option<GithubTarget>,
    pub repo_slug: Option<&'a str>,
    pub root_author: &'a str,
    pub viewer: &'a str,
    pub signed_images: &'a [SignedImage],
    pub text_views: Option<Rc<RefCell<MarkdownViewCache>>>,
    pub editing_comment: Option<(&'a str, &'a Entity<TextareaState>, bool)>,
    pub collapsed_comments: &'a HashSet<String>,
    pub submitting: bool,
    pub callbacks: &'a TimelineCallbacks,
}

/// Stable per-item key for tracking collapsed comments and reviews in a timeline.
pub fn comment_collapse_key(idx: usize, id: &str) -> String {
    if id.is_empty() {
        format!("idx:{idx}")
    } else {
        id.to_string()
    }
}

fn collapse_toggle_button(
    id: String,
    is_collapsed: bool,
    collapse_key: String,
    idx: usize,
    on_toggle: CommentToggleCollapseCallback,
) -> AnyElement {
    let btn_id = format!("{id}-btn");
    div()
        .id(SharedString::from(id))
        .test_support()
        .child(
            Button::new(SharedString::from(btn_id))
                .ghost()
                .xsmall()
                .icon(if is_collapsed {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronUp
                })
                .tooltip(if is_collapsed {
                    "Expand comment"
                } else {
                    "Collapse comment"
                })
                .on_click(move |_, _, cx| {
                    on_toggle(collapse_key.clone(), idx, cx);
                }),
        )
        .into_any_element()
}

fn timeline_rail_row(idx: usize, total_rows: usize, inner: AnyElement, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let is_last = idx + 1 >= total_rows;
    div()
        .relative()
        .w_full()
        .when(is_last, |d| {
            d.pb_2().border_b_1().border_color(palette.border)
        })
        .child(
            div()
                .absolute()
                .left(px(11.0))
                .w(px(2.0))
                .bg(palette.border)
                .bottom_0()
                .when_else(idx == 0, |r| r.top(px(12.0)), |r| r.top_0()),
        )
        .child(inner)
        .into_any_element()
}

/// Renders a single timeline item wrapped with its continuous vertical rail segment.
pub fn render_timeline_item(
    idx: usize,
    total_rows: usize,
    item: &TimelineItem,
    props: &TimelineItemProps<'_>,
    cx: &mut App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let id_prefix = props.id_prefix;
    let pid = props.target.as_ref();
    let md_ctx = MarkdownContext {
        project_id: pid.and_then(|t| match t {
            GithubTarget::Project(id) => Some(*id),
            GithubTarget::RemoteRepo(_) => None,
        }),
        repo_slug: props.repo_slug,
        signed_images: props.signed_images,
        text_views: props.text_views.clone(),
        on_link_click: Some(github_markdown_link_handler(
            props.repo_slug,
            Arc::clone(&props.callbacks.on_open_reference),
        )),
    };

    let row = match item {
        TimelineItem::Comment(comment) => {
            let is_viewer = !props.viewer.is_empty() && comment.author == props.viewer;
            let is_root_author =
                !props.root_author.is_empty() && comment.author == props.root_author;
            let is_editing = props
                .editing_comment
                .is_some_and(|(id, _, _)| id == comment.id);
            let collapse_key = comment_collapse_key(idx, &comment.id);
            let is_collapsed = !is_editing && props.collapsed_comments.contains(&collapse_key);
            let cid_edit = comment.id.clone();
            let cbody_edit = comment.body.clone();
            let cid_del = comment.id.clone();
            let on_start_edit = Arc::clone(&props.callbacks.on_start_edit_comment);
            let on_del = Arc::clone(&props.callbacks.on_delete_comment);
            let on_toggle_collapse = Arc::clone(&props.callbacks.on_toggle_comment_collapse);

            let header = h_flex()
                    .w_full()
                    .px_2p5()
                    .py_1p5()
                    .gap_1p5()
                    .flex_wrap()
                    .items_center()
                    .bg(palette.elevated)
                    .when(!is_collapsed, |h| h.border_b_1().border_color(palette.border))
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child(comment.author.clone()),
                    )
                    .when(is_root_author, |row| row.child(author_pill(cx)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("commented"),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_disabled)
                            .child(format_relative_iso(&comment.created_at)),
                    )
                    .when(is_viewer && !is_editing && !comment.id.is_empty(), |row| {
                        row.child(
                            h_flex()
                                .gap(px(2.0))
                                .items_center()
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "{id_prefix}-edit-{idx}"
                                    )))
                                    .ghost()
                                    .xsmall()
                                    .icon(LucideIcon::Pencil)
                                    .tooltip("Edit comment")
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
                                    .icon(LucideIcon::Trash)
                                    .tooltip("Delete comment")
                                    .on_click(move |_, window, cx| {
                                        let cid = cid_del.clone();
                                        let on_del = Arc::clone(&on_del);
                                        window.open_alert_dialog(cx, move |alert, _, _| {
                                            let cid = cid.clone();
                                            let on_del = Arc::clone(&on_del);
                                            alert
                                                .confirm()
                                                .title("Delete this comment?")
                                                .description(
                                                    "It is removed from GitHub for everyone. This cannot be undone.",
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
                    })
                    .when(!is_editing, |row| {
                        row.child(collapse_toggle_button(
                            format!("{id_prefix}-collapse-{idx}"),
                            is_collapsed,
                            collapse_key,
                            idx,
                            on_toggle_collapse,
                        ))
                    });

            let body_el = if is_collapsed {
                None
            } else if let Some((_, edit_input, preview)) =
                props.editing_comment.filter(|(id, _, _)| *id == comment.id)
            {
                let cid_save = comment.id.clone();
                let input_for_save = edit_input.clone();
                let input_for_submit = edit_input.clone();
                let on_save = Arc::clone(&props.callbacks.on_save_edit_comment);
                let on_save_submit = Arc::clone(&props.callbacks.on_save_edit_comment);
                let cid_submit = comment.id.clone();
                let on_cancel = Arc::clone(&props.callbacks.on_cancel_edit_comment);
                let edit_prefix = format!("{id_prefix}-edit-box-{idx}");
                Some(
                    v_flex()
                        .w_full()
                        .p_2p5()
                        .gap_2()
                        .child(render_markdown_editor(
                            MarkdownEditorProps {
                                id_prefix: &edit_prefix,
                                label: "Comment",
                                textarea: edit_input,
                                preview_active: preview,
                                disabled: false,
                                md: md_ctx.clone(),
                                on_toggle_preview: Arc::clone(
                                    &props.callbacks.on_toggle_edit_preview,
                                ),
                                on_submit: Some(Arc::new(move |_, cx| {
                                    let body = input_for_submit.read(cx).value().to_string();
                                    if !body.trim().is_empty() {
                                        on_save_submit(cid_submit.clone(), body, cx);
                                    }
                                })),
                            },
                            cx,
                        ))
                        .child(
                            h_flex()
                                .gap_1p5()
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
                                    .disabled(props.submitting)
                                    .material_loading(
                                        SharedString::from(format!(
                                            "{id_prefix}-edit-save-spinner-{idx}"
                                        )),
                                        props.submitting,
                                        None,
                                        "Save",
                                        Size::XSmall,
                                    )
                                    .on_click(
                                        move |_, _, cx| {
                                            let body = input_for_save.read(cx).value().to_string();
                                            on_save(cid_save.clone(), body, cx);
                                        },
                                    ),
                                ),
                        )
                        .into_any_element(),
                )
            } else {
                let has_body = !comment.body.trim().is_empty();
                let has_reactions = comment
                    .reactions
                    .as_ref()
                    .is_some_and(|r| !r.is_empty() || !comment.id.is_empty());
                Some(
                    v_flex()
                        .id(SharedString::from(format!("{id_prefix}-body-{idx}")))
                        .test_support()
                        .w_full()
                        .when(has_body || has_reactions, |col| col.px_2p5().py_2().gap_2())
                        .when(has_body, |col| {
                            col.child(render_markdown(
                                SharedString::from(format!("{id_prefix}-md-{idx}")),
                                &comment.body,
                                &md_ctx,
                                cx,
                            ))
                        })
                        .when_some(comment.reactions.as_ref(), |col, reactions| {
                            col.child(render_reaction_bar(
                                &format!("{id_prefix}-c-{idx}"),
                                &comment.id,
                                reactions,
                                &props.callbacks.on_toggle_reaction,
                                cx,
                            ))
                        })
                        .into_any_element(),
                )
            };

            entry_row(
                SharedString::from(format!("{id_prefix}-card-{idx}")),
                &comment.author,
                pid,
                palette.border,
                header.into_any_element(),
                body_el,
                cx,
            )
        }
        TimelineItem::Review(review) => {
            let is_root_author =
                !props.root_author.is_empty() && review.author == props.root_author;
            let border_color = match review.state {
                ReviewState::Approved => palette.tint(palette.success, 0.40),
                ReviewState::ChangesRequested => palette.tint(palette.error, 0.40),
                _ => palette.border,
            };
            let has_body = !review.body.trim().is_empty();
            let has_reactions = review
                .reactions
                .as_ref()
                .is_some_and(|r| !r.is_empty() || !review.id.is_empty());
            let can_collapse = has_body || has_reactions;
            let collapse_key = comment_collapse_key(idx, &review.id);
            let is_collapsed = can_collapse && props.collapsed_comments.contains(&collapse_key);
            let on_toggle_collapse = Arc::clone(&props.callbacks.on_toggle_comment_collapse);

            let header = h_flex()
                .w_full()
                .px_2p5()
                .py_1p5()
                .gap_1p5()
                .flex_wrap()
                .items_center()
                .bg(palette.elevated)
                .when(can_collapse && !is_collapsed, |h| {
                    h.border_b_1().border_color(palette.border)
                })
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(palette.text_bright)
                        .child(review.author.clone()),
                )
                .when(is_root_author, |row| row.child(author_pill(cx)))
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(render_review_state_icon(
                            SharedString::from(format!("{id_prefix}-rev-icon-{idx}")),
                            review.state,
                            cx,
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child(review_action_label(review.state)),
                        ),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_disabled)
                        .child(format_relative_iso(&review.created_at)),
                )
                .when(can_collapse, |row| {
                    row.child(collapse_toggle_button(
                        format!("{id_prefix}-rev-collapse-{idx}"),
                        is_collapsed,
                        collapse_key,
                        idx,
                        on_toggle_collapse,
                    ))
                });

            let body_el = if !can_collapse || is_collapsed {
                None
            } else {
                Some(
                    v_flex()
                        .id(SharedString::from(format!("{id_prefix}-rev-body-{idx}")))
                        .test_support()
                        .w_full()
                        .px_2p5()
                        .py_2()
                        .gap_2()
                        .when(has_body, |col| {
                            col.child(render_markdown(
                                SharedString::from(format!("{id_prefix}-rev-md-{idx}")),
                                &review.body,
                                &md_ctx,
                                cx,
                            ))
                        })
                        .when_some(review.reactions.as_ref(), |col, reactions| {
                            col.child(render_reaction_bar(
                                &format!("{id_prefix}-r-{idx}"),
                                &review.id,
                                reactions,
                                &props.callbacks.on_toggle_reaction,
                                cx,
                            ))
                        })
                        .into_any_element(),
                )
            };

            entry_row(
                SharedString::from(format!("{id_prefix}-rev-card-{idx}")),
                &review.author,
                pid,
                border_color,
                header.into_any_element(),
                body_el,
                cx,
            )
        }
        TimelineItem::Commit(commit) => {
            let url = commit.url.clone();
            let status_dot = commit.status.map(|st| {
                let color = match st {
                    CheckState::Success => palette.success,
                    CheckState::Failure => palette.error,
                    CheckState::Pending => palette.warning,
                    _ => palette.text_disabled,
                };
                div().size(px(7.0)).rounded_full().bg(color).flex_shrink_0()
            });
            let sha_el = if url.is_empty() {
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(11.0))
                    .text_color(palette.text_disabled)
                    .child(commit.abbreviated_oid.clone())
                    .into_any_element()
            } else {
                div()
                    .id(SharedString::from(format!("{id_prefix}-commit-{idx}")))
                    .cursor_pointer()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(11.0))
                    .text_color(palette.text_accent)
                    .hover(|s| s.underline())
                    .active(|s| s.opacity(0.7))
                    .on_click(move |_, window, cx| {
                        open_external_link(&url, window, cx);
                    })
                    .child(commit.abbreviated_oid.clone())
                    .into_any_element()
            };

            activity_row(
                LucideIcon::GitCommitHorizontal,
                ActivityTone::Default,
                h_flex()
                    .w_full()
                    .gap_1p5()
                    .items_center()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1p5()
                            .items_center()
                            .when(!commit.author.is_empty(), |row| {
                                row.child(render_avatar_for_target(&commit.author, 16.0, pid, cx))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(palette.text_bright)
                                    .child(commit.headline.clone()),
                            ),
                    )
                    .when(commit.verified, |row| {
                        row.child(
                            h_flex()
                                .px_1p5()
                                .gap(px(3.0))
                                .items_center()
                                .rounded_full()
                                .border_1()
                                .border_color(palette.success)
                                .text_size(px(10.5))
                                .text_color(palette.success)
                                .child(Icon::new(LucideIcon::BadgeCheck).xsmall())
                                .child("Verified"),
                        )
                    })
                    .when_some(status_dot, |row, dot| row.child(dot))
                    .child(sha_el)
                    .into_any_element(),
                cx,
            )
        }
        TimelineItem::ForcePush(fp) => {
            let cmp = fp.compare_url.clone();
            let before = if fp.before.is_empty() {
                "unknown".to_string()
            } else {
                fp.before.clone()
            };
            let after = if fp.after.is_empty() {
                "unknown".to_string()
            } else {
                fp.after.clone()
            };
            activity_actor_row(
                LucideIcon::Upload,
                ActivityTone::Default,
                &fp.actor,
                &fp.created_at,
                pid,
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .items_center()
                    .child("force-pushed")
                    .child(mono_chip(&fp.branch, cx))
                    .child("from")
                    .child(mono_chip(&before, cx))
                    .child("to")
                    .child(mono_chip(&after, cx))
                    .when(!cmp.is_empty(), |row| {
                        row.child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-fp-{idx}")))
                                .cursor_pointer()
                                .text_color(palette.text_accent)
                                .hover(|s| s.underline())
                                .active(|s| s.opacity(0.7))
                                .on_click(move |_, window, cx| {
                                    open_external_link(&cmp, window, cx);
                                })
                                .child("Compare"),
                        )
                    })
                    .into_any_element(),
                cx,
            )
        }
        TimelineItem::Assigned(p) => activity_actor_row(
            LucideIcon::User,
            ActivityTone::Default,
            &p.actor,
            &p.created_at,
            pid,
            if p.actor == p.login {
                div().child("self-assigned this").into_any_element()
            } else {
                h_flex()
                    .gap_1()
                    .child("assigned")
                    .child(
                        div()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child(p.login.clone()),
                    )
                    .into_any_element()
            },
            cx,
        ),
        TimelineItem::Unassigned(p) => activity_actor_row(
            LucideIcon::User,
            ActivityTone::Default,
            &p.actor,
            &p.created_at,
            pid,
            if p.actor == p.login {
                div().child("removed their assignment").into_any_element()
            } else {
                h_flex()
                    .gap_1()
                    .child("unassigned")
                    .child(
                        div()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child(p.login.clone()),
                    )
                    .into_any_element()
            },
            cx,
        ),
        TimelineItem::Labeled(l) => activity_actor_row(
            LucideIcon::Tag,
            ActivityTone::Default,
            &l.actor,
            &l.created_at,
            pid,
            h_flex()
                .flex_wrap()
                .gap_1()
                .items_center()
                .child("added the")
                .child(render_label_badge(&l.label, cx))
                .child("label")
                .into_any_element(),
            cx,
        ),
        TimelineItem::Unlabeled(l) => activity_actor_row(
            LucideIcon::Tag,
            ActivityTone::Default,
            &l.actor,
            &l.created_at,
            pid,
            h_flex()
                .flex_wrap()
                .gap_1()
                .items_center()
                .child("removed the")
                .child(render_label_badge(&l.label, cx))
                .child("label")
                .into_any_element(),
            cx,
        ),
        TimelineItem::ReviewRequested(p) => activity_actor_row(
            LucideIcon::Eye,
            ActivityTone::Default,
            &p.actor,
            &p.created_at,
            pid,
            h_flex()
                .gap_1()
                .child("requested a review from")
                .child(
                    div()
                        .font_semibold()
                        .text_color(palette.text_bright)
                        .child(p.login.clone()),
                )
                .into_any_element(),
            cx,
        ),
        TimelineItem::ReviewRequestRemoved(p) => activity_actor_row(
            LucideIcon::EyeOff,
            ActivityTone::Default,
            &p.actor,
            &p.created_at,
            pid,
            h_flex()
                .gap_1()
                .child("removed the review request for")
                .child(
                    div()
                        .font_semibold()
                        .text_color(palette.text_bright)
                        .child(p.login.clone()),
                )
                .into_any_element(),
            cx,
        ),
        TimelineItem::Closed(c) => {
            let not_planned = c.state_reason == "NOT_PLANNED";
            activity_actor_row(
                if not_planned {
                    LucideIcon::CircleSlash
                } else {
                    LucideIcon::CircleCheck
                },
                if not_planned {
                    ActivityTone::Neutral
                } else {
                    ActivityTone::Purple
                },
                &c.actor,
                &c.created_at,
                pid,
                div()
                    .child(format!(
                        "closed this{}",
                        close_reason_suffix(&c.state_reason)
                    ))
                    .into_any_element(),
                cx,
            )
        }
        TimelineItem::Reopened(a) => activity_actor_row(
            LucideIcon::CircleDot,
            ActivityTone::Open,
            &a.actor,
            &a.created_at,
            pid,
            div().child("reopened this").into_any_element(),
            cx,
        ),
        TimelineItem::Merged(m) => activity_actor_row(
            LucideIcon::GitMerge,
            ActivityTone::Purple,
            &m.actor,
            &m.created_at,
            pid,
            h_flex()
                .flex_wrap()
                .gap_1()
                .items_center()
                .child("merged commit")
                .child(mono_chip(&m.commit, cx))
                .child("into")
                .child(mono_chip(&m.base, cx))
                .into_any_element(),
            cx,
        ),
        TimelineItem::ConvertedToDraft(a) => activity_actor_row(
            LucideIcon::GitPullRequestDraft,
            ActivityTone::Default,
            &a.actor,
            &a.created_at,
            pid,
            div()
                .child("marked this pull request as draft")
                .into_any_element(),
            cx,
        ),
        TimelineItem::ReadyForReview(a) => activity_actor_row(
            LucideIcon::Eye,
            ActivityTone::Open,
            &a.actor,
            &a.created_at,
            pid,
            div()
                .child("marked this pull request as ready for review")
                .into_any_element(),
            cx,
        ),
        TimelineItem::Renamed(r) => activity_actor_row(
            LucideIcon::Pencil,
            ActivityTone::Default,
            &r.actor,
            &r.created_at,
            pid,
            h_flex()
                .flex_wrap()
                .gap_1()
                .items_center()
                .child("changed the title")
                .child(
                    div()
                        .line_through()
                        .text_color(palette.text_disabled)
                        .child(r.from.clone()),
                )
                .child(div().text_color(palette.text_bright).child(r.to.clone()))
                .into_any_element(),
            cx,
        ),
        TimelineItem::HeadRefDeleted(a) => activity_actor_row(
            LucideIcon::GitBranch,
            ActivityTone::Default,
            &a.actor,
            &a.created_at,
            pid,
            div().child("deleted the head branch").into_any_element(),
            cx,
        ),
        TimelineItem::HeadRefRestored(a) => activity_actor_row(
            LucideIcon::GitBranch,
            ActivityTone::Default,
            &a.actor,
            &a.created_at,
            pid,
            div().child("restored the head branch").into_any_element(),
            cx,
        ),
        TimelineItem::CrossReferenced(xref) => {
            let on_ref = Arc::clone(&props.callbacks.on_open_reference);
            let num = xref.number;
            let is_pr = xref.pull_request;
            let cross = xref.cross_repository;
            let url = xref.url.clone();
            let lower_state = xref.state.to_ascii_lowercase();
            let state_label = match lower_state.as_str() {
                "open" => "Open",
                "merged" => "Merged",
                "closed" => "Closed",
                _ => xref.state.as_str(),
            };
            let (state_bg, state_fg) = match lower_state.as_str() {
                "open" => (palette.tint(palette.success, 0.14), palette.green_on_tint()),
                "merged" | "closed" => (palette.tint(palette.hint, 0.14), palette.purple_on_tint()),
                _ => (palette.element, palette.text_muted),
            };

            activity_row(
                LucideIcon::CornerDownRight,
                ActivityTone::Default,
                v_flex()
                    .w_full()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .items_center()
                            .when(!xref.actor.is_empty(), |row| {
                                row.child(render_avatar_for_target(&xref.actor, 16.0, pid, cx))
                                    .child(
                                        div()
                                            .font_semibold()
                                            .text_color(palette.text_bright)
                                            .child(xref.actor.clone()),
                                    )
                            })
                            .child("mentioned this")
                            .child(
                                div()
                                    .text_color(palette.text_disabled)
                                    .child(format_relative_iso(&xref.created_at)),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .p_2()
                            .gap_2()
                            .items_center()
                            .justify_between()
                            .rounded(cx.theme().radius)
                            .border_1()
                            .border_color(palette.border)
                            .bg(palette.surface)
                            .child(
                                div()
                                    .id(SharedString::from(format!("{id_prefix}-xref-{idx}")))
                                    .flex_1()
                                    .min_w_0()
                                    .cursor_pointer()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(palette.text)
                                    .hover(|s| s.text_color(palette.text_accent))
                                    .active(|s| s.opacity(0.7))
                                    .on_click(move |_, window, cx| {
                                        if cross && !url.is_empty() {
                                            open_external_link(&url, window, cx);
                                        } else {
                                            on_ref(num, is_pr, cx);
                                        }
                                    })
                                    .child(format!(
                                        "{} {}#{}",
                                        xref.title,
                                        if xref.cross_repository {
                                            xref.repository.as_str()
                                        } else {
                                            ""
                                        },
                                        xref.number
                                    )),
                            )
                            .when(!state_label.is_empty(), |row| {
                                row.child(
                                    div()
                                        .h(px(18.0))
                                        .px(px(6.0))
                                        .rounded_full()
                                        .bg(state_bg)
                                        .flex()
                                        .items_center()
                                        .text_size(px(11.0))
                                        .font_semibold()
                                        .text_color(state_fg)
                                        .child(state_label.to_string()),
                                )
                            }),
                    )
                    .into_any_element(),
                cx,
            )
        }
    };
    timeline_rail_row(idx, total_rows, row, cx)
}

/// Renders the trailing "See more activity on GitHub" row when a timeline is truncated.
pub fn render_timeline_truncated_row(
    id_prefix: &str,
    idx: usize,
    total_rows: usize,
    root_url: &str,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let url = root_url.to_string();
    let row = activity_row(
        LucideIcon::CircleSlash,
        ActivityTone::Neutral,
        div()
            .id(SharedString::from(format!("{id_prefix}-more-gh")))
            .cursor_pointer()
            .text_xs()
            .text_color(palette.text_accent)
            .hover(|s| s.underline())
            .active(|s| s.opacity(0.7))
            .on_click(move |_, window, cx| {
                open_external_link(&url, window, cx);
            })
            .child("See more activity on GitHub")
            .into_any_element(),
        cx,
    );
    timeline_rail_row(idx, total_rows, row, cx)
}

/// Renders the complete Conversation timeline with a continuous vertical rail connecting
/// comment/review cards and compact activity rows.
pub fn render_timeline(props: &TimelineRenderProps<'_>, cx: &mut App) -> AnyElement {
    let has_truncated = props.truncated && !props.root_url.is_empty();
    let total_rows = props.items.len() + usize::from(has_truncated);
    if total_rows == 0 {
        return div().into_any_element();
    }
    let item_props = TimelineItemProps {
        id_prefix: props.id_prefix,
        target: props.target.clone(),
        repo_slug: github_repo_slug_from_url(props.root_url),
        root_author: props.root_author,
        viewer: props.viewer,
        signed_images: props.signed_images,
        text_views: props.text_views.clone(),
        editing_comment: props.editing_comment,
        collapsed_comments: props.collapsed_comments,
        submitting: props.submitting,
        callbacks: props.callbacks,
    };
    let mut rows: Vec<AnyElement> = props
        .items
        .iter()
        .enumerate()
        .map(|(idx, item)| render_timeline_item(idx, total_rows, item, &item_props, cx))
        .collect();
    if has_truncated {
        rows.push(render_timeline_truncated_row(
            props.id_prefix,
            props.items.len(),
            total_rows,
            props.root_url,
            cx,
        ));
    }

    v_flex().w_full().children(rows).into_any_element()
}

pub fn author_pill(cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    div()
        .h(px(18.0))
        .px(px(7.0))
        .rounded_full()
        .border_1()
        .border_color(palette.element_border)
        .flex()
        .items_center()
        .text_size(px(11.0))
        .text_color(palette.text_muted)
        .child("Author")
        .into_any_element()
}

fn mono_chip(text: &str, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    h_flex()
        .h(px(20.0))
        .px(px(5.0))
        .items_center()
        .rounded(px(4.0))
        .bg(palette.elevated)
        .border_1()
        .border_color(palette.border)
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(px(11.0))
        .line_height(px(14.0))
        .text_color(palette.text)
        .child(text.to_string())
        .into_any_element()
}

fn entry_row(
    card_id: SharedString,
    author: &str,
    project_id: Option<&GithubTarget>,
    border_color: Hsla,
    header: AnyElement,
    body: Option<AnyElement>,
    cx: &mut App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    h_flex()
        .relative()
        .w_full()
        .py_2()
        .gap_2p5()
        .items_start()
        .child(
            div()
                .mt(px(4.0))
                .rounded_full()
                .border_2()
                .border_color(palette.background)
                .bg(palette.background)
                .flex_shrink_0()
                .child(render_avatar_for_target(author, 24.0, project_id, cx)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .rounded(cx.theme().radius_lg)
                .border_1()
                .border_color(border_color)
                .bg(palette.surface)
                .overflow_hidden()
                .child(header)
                .when_some(body, |card, body| card.child(body))
                .contain_text_selection(card_id),
        )
        .into_any_element()
}

#[derive(Clone, Copy)]
enum ActivityTone {
    Default,
    Open,
    Purple,
    Neutral,
}

fn activity_row(icon: LucideIcon, tone: ActivityTone, content: AnyElement, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let (bg, fg) = match tone {
        ActivityTone::Default => (palette.elevated, palette.text_muted),
        ActivityTone::Open => (palette.tint(palette.success, 0.18), palette.success),
        ActivityTone::Purple => (palette.tint(palette.hint, 0.18), palette.hint),
        ActivityTone::Neutral => (palette.element, palette.text_disabled),
    };

    h_flex()
        .relative()
        .w_full()
        .py(px(6.0))
        .gap_2p5()
        .items_start()
        .child(
            div()
                .size(px(24.0))
                .rounded_full()
                .border_2()
                .border_color(palette.background)
                .bg(bg)
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(icon).size(px(12.0)).text_color(fg)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pt(px(3.0))
                .text_xs()
                .text_color(palette.text_muted)
                .child(content),
        )
        .into_any_element()
}

fn activity_actor_row(
    icon: LucideIcon,
    tone: ActivityTone,
    actor: &str,
    created_at: &str,
    project_id: Option<&GithubTarget>,
    detail: AnyElement,
    cx: &mut App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    activity_row(
        icon,
        tone,
        h_flex()
            .flex_wrap()
            .gap_1()
            .items_center()
            .when(!actor.is_empty(), |row| {
                row.child(render_avatar_for_target(actor, 16.0, project_id, cx))
                    .child(
                        div()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child(actor.to_string()),
                    )
            })
            .child(detail)
            .when(!created_at.is_empty(), |row| {
                row.child(
                    div()
                        .text_color(palette.text_disabled)
                        .child(format_relative_iso(created_at)),
                )
            })
            .into_any_element(),
        cx,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_core::LockExt as _;
    use std::sync::Mutex;

    #[gpui_kit::test]
    fn github_markdown_link_handler_routes_same_repo_links_in_app(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let opened: Arc<Mutex<Vec<(u32, bool)>>> = Arc::new(Mutex::new(Vec::new()));
        let opened_cb = Arc::clone(&opened);
        let handler = github_markdown_link_handler(
            Some("getoxide/oxide"),
            Arc::new(move |num, is_pr, _| {
                opened_cb.lock_recover().push((num, is_pr));
            }),
        );
        let (_, window) = cx.add_window_view(|_, _| gpui_kit::Empty);
        window.update(|window, cx| {
            handler(
                "https://github.com/getoxide/oxide/issues/916".to_string(),
                window,
                cx,
            );
            handler(
                "https://github.com/getoxide/oxide/pull/915".to_string(),
                window,
                cx,
            );
        });
        assert_eq!(*opened.lock_recover(), vec![(916, false), (915, true)]);
    }
}
