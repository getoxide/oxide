//! Shared animated loading indicators and skeleton placeholders for GitHub lists,
//! details, timelines, templates, and embedded images.

use std::time::Duration;

use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, Div, ElementId, Hsla, InteractiveElement as _,
    IntoElement as _, ParentElement as _, Pixels, SharedString, Styled as _, TestSupportExt as _,
    bounce, div, ease_in_out, px, relative,
};

use super::avatar::render_avatar;
use crate::assets::LucideIcon;
use crate::theme::OxideTheme;

const PULSE_DURATION_MS: u64 = 1600;
const PULSE_MIN_OPACITY: f32 = 0.42;

/// List skeleton layout variants matching GitHub Issues and Pull Requests rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GithubListSkeletonKind {
    Issues,
    PullRequests,
}

fn pulse_animation() -> Animation {
    Animation::new(Duration::from_millis(PULSE_DURATION_MS))
        .repeat_synced()
        .with_max_fps(30.0)
        .with_easing(bounce(ease_in_out))
}

fn wrap_pulse(id: impl Into<ElementId>, content: Div) -> AnyElement {
    content
        .with_animation(id, pulse_animation(), |el, delta| {
            el.opacity(PULSE_MIN_OPACITY + (1.0 - PULSE_MIN_OPACITY) * delta)
        })
        .into_any_element()
}

fn skeleton_block(width: impl Into<Option<f32>>, height_px: f32, color: Hsla) -> Div {
    let mut block = div().h(px(height_px)).rounded(px(4.0)).bg(color);
    if let Some(fraction) = width.into() {
        block = block.w(relative(fraction));
    }
    block
}

fn skeleton_px(width_px: f32, height_px: f32, radius_px: f32, color: Hsla) -> Div {
    div()
        .w(px(width_px))
        .h(px(height_px))
        .rounded(px(radius_px))
        .bg(color)
        .flex_shrink_0()
}

fn skeleton_circle(size_px: f32, color: Hsla) -> Div {
    div()
        .size(px(size_px))
        .rounded_full()
        .bg(color)
        .flex_shrink_0()
}

/// Compact spinning indicator for toolbar refreshes and inline loading states.
pub fn render_compact_spinner(cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    Spinner::new()
        .xsmall()
        .color(palette.text_muted)
        .into_any_element()
}

/// Animated skeleton bar suitable for a loading navigation title.
pub fn render_title_skeleton(id_prefix: &str, cx: &App) -> AnyElement {
    let skel = cx.theme().skeleton;
    wrap_pulse(
        SharedString::from(format!("{id_prefix}-title-skeleton")),
        div()
            .w_full()
            .py(px(2.0))
            .child(skeleton_block(0.65, 13.0, skel)),
    )
}

/// Animated skeleton rows matching the geometry of the Issues or Pull Requests sidebar list.
pub fn render_github_list_skeleton(
    id_prefix: &str,
    kind: GithubListSkeletonKind,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let skel = cx.theme().skeleton;
    let subtle = palette.element;
    let radius = cx.theme().radius;

    let title_widths = [0.78_f32, 0.90, 0.64, 0.84, 0.72];
    let meta_widths = [96.0_f32, 120.0, 84.0, 112.0, 92.0];

    let rows =
        title_widths
            .into_iter()
            .zip(meta_widths)
            .enumerate()
            .map(|(idx, (title_w, meta_w))| {
                let show_labels = kind == GithubListSkeletonKind::Issues && idx.is_multiple_of(2);
                let show_assignee = kind == GithubListSkeletonKind::Issues && idx % 3 == 1;
                let show_branches = kind == GithubListSkeletonKind::PullRequests;

                h_flex()
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .gap_2p5()
                    .items_start()
                    .rounded(radius)
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.surface)
                    .child(div().pt(px(2.0)).child(skeleton_circle(16.0, skel)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1p5()
                            .child(skeleton_block(title_w, 13.0, skel))
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(skeleton_px(28.0, 10.0, 4.0, subtle))
                                    .child(skeleton_circle(16.0, subtle))
                                    .child(skeleton_px(meta_w, 10.0, 4.0, subtle)),
                            )
                            .when(show_labels, |col| {
                                col.child(
                                    h_flex()
                                        .gap_1()
                                        .items_center()
                                        .child(skeleton_px(54.0, 18.0, 9.0, subtle))
                                        .child(skeleton_px(68.0, 18.0, 9.0, subtle)),
                                )
                            })
                            .when(show_branches, |col| {
                                col.child(
                                    h_flex()
                                        .gap_1()
                                        .items_center()
                                        .child(skeleton_px(82.0, 17.0, 4.0, subtle))
                                        .child(skeleton_px(10.0, 8.0, 2.0, subtle))
                                        .child(skeleton_px(56.0, 17.0, 4.0, subtle)),
                                )
                            }),
                    )
                    .when(show_assignee, |row| {
                        row.child(div().pt(px(2.0)).child(skeleton_circle(18.0, subtle)))
                    })
            });

    v_flex()
        .id(SharedString::from(format!("{id_prefix}-list-skeleton")))
        .test_support()
        .w_full()
        .gap_2()
        .child(wrap_pulse(
            SharedString::from(format!("{id_prefix}-list-skeleton-pulse")),
            v_flex().w_full().gap_2().children(rows),
        ))
        .into_any_element()
}

/// Animated skeleton chooser rows matching the Issue templates picker.
pub fn render_templates_skeleton(id_prefix: &str, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let skel = cx.theme().skeleton;
    let subtle = palette.element;
    let radius = cx.theme().radius;

    let rows = [0.52_f32, 0.44, 0.38].into_iter().map(|title_w| {
        h_flex()
            .w_full()
            .py_2p5()
            .px_2()
            .gap_3()
            .items_center()
            .justify_between()
            .rounded(radius)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .child(skeleton_block(title_w, 12.0, skel))
                    .child(skeleton_block(0.82, 10.0, subtle)),
            )
            .child(skeleton_px(12.0, 12.0, 3.0, subtle))
    });

    v_flex()
        .id(SharedString::from(format!(
            "{id_prefix}-templates-skeleton"
        )))
        .test_support()
        .w_full()
        .gap_1()
        .child(wrap_pulse(
            SharedString::from(format!("{id_prefix}-templates-skeleton-pulse")),
            v_flex().w_full().gap_1().children(rows),
        ))
        .into_any_element()
}

/// Animated skeleton for the Issue detail body, metadata card, and conversation timeline.
pub fn render_issue_detail_skeleton(
    id_prefix: &str,
    show_hero_skeleton: bool,
    author: Option<&str>,
    project_id: Option<u32>,
    cx: &mut App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let skel = cx.theme().skeleton;
    let subtle = palette.element;
    let radius_lg = cx.theme().radius_lg;

    let avatar_el = match author.filter(|a| !a.is_empty()) {
        Some(login) => render_avatar(login, 24.0, project_id, cx),
        None => skeleton_circle(24.0, skel).into_any_element(),
    };

    let desc_card = h_flex()
        .w_full()
        .gap_2p5()
        .items_start()
        .child(div().mt(px(4.0)).flex_shrink_0().child(avatar_el))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .rounded(radius_lg)
                .border_1()
                .border_color(palette.border)
                .bg(palette.surface)
                .overflow_hidden()
                .child(
                    h_flex()
                        .w_full()
                        .px_2p5()
                        .py_1p5()
                        .gap_1p5()
                        .items_center()
                        .bg(palette.elevated)
                        .border_b_1()
                        .border_color(palette.border)
                        .when_some(author.filter(|a| !a.is_empty()), |row, login| {
                            row.child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(login.to_string()),
                            )
                            .child(super::timeline::author_pill(cx))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child("wrote"),
                            )
                        })
                        .when(author.is_none_or(str::is_empty), |row| {
                            row.child(skeleton_px(88.0, 11.0, 4.0, subtle))
                                .child(skeleton_px(44.0, 16.0, 8.0, subtle))
                        }),
                )
                .child(
                    v_flex()
                        .w_full()
                        .px_2p5()
                        .py_2p5()
                        .gap_2()
                        .child(skeleton_block(0.92, 11.0, skel))
                        .child(skeleton_block(1.0, 11.0, skel))
                        .child(skeleton_block(0.78, 11.0, skel))
                        .child(skeleton_block(0.54, 11.0, subtle)),
                ),
        );

    let details_card = v_flex()
        .w_full()
        .rounded(radius_lg)
        .border_1()
        .border_color(palette.border)
        .bg(palette.surface)
        .p_3()
        .gap_2p5()
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .child(skeleton_px(64.0, 11.0, 4.0, skel))
                .child(skeleton_circle(18.0, subtle)),
        )
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .child(skeleton_px(48.0, 11.0, 4.0, skel))
                .child(
                    h_flex()
                        .gap_1()
                        .child(skeleton_px(56.0, 18.0, 9.0, subtle))
                        .child(skeleton_px(44.0, 18.0, 9.0, subtle)),
                ),
        );

    let content = v_flex()
        .w_full()
        .gap_3()
        .when(show_hero_skeleton, |col| {
            col.child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .child(skeleton_px(64.0, 22.0, 11.0, skel))
                    .child(skeleton_circle(20.0, subtle))
                    .child(skeleton_px(136.0, 12.0, 4.0, skel)),
            )
        })
        .child(desc_card)
        .child(details_card)
        .child(render_timeline_skeleton(cx));

    v_flex()
        .id(SharedString::from(format!("{id_prefix}-detail-skeleton")))
        .test_support()
        .w_full()
        .child(wrap_pulse(
            SharedString::from(format!("{id_prefix}-detail-skeleton-pulse")),
            content,
        ))
        .into_any_element()
}

/// Animated skeleton for the Pull Request detail cards and conversation timeline.
pub fn render_pr_detail_skeleton(
    id_prefix: &str,
    show_hero_skeleton: bool,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let skel = cx.theme().skeleton;
    let subtle = palette.element;
    let radius_lg = cx.theme().radius_lg;

    let status_card = v_flex()
        .w_full()
        .rounded(radius_lg)
        .border_1()
        .border_color(palette.border)
        .bg(palette.surface)
        .overflow_hidden()
        .child(
            h_flex()
                .w_full()
                .px_3()
                .py_2p5()
                .gap_2p5()
                .items_center()
                .child(skeleton_circle(15.0, skel))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .child(skeleton_block(0.58, 11.0, skel))
                        .child(skeleton_block(0.38, 10.0, subtle)),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .px_3()
                .py_2p5()
                .gap_2p5()
                .items_center()
                .border_t_1()
                .border_color(palette.border)
                .child(skeleton_circle(15.0, subtle))
                .child(skeleton_block(0.46, 11.0, skel)),
        );

    let checks_card = v_flex()
        .w_full()
        .rounded(radius_lg)
        .border_1()
        .border_color(palette.border)
        .bg(palette.surface)
        .overflow_hidden()
        .child(
            h_flex()
                .w_full()
                .px_3()
                .py_2p5()
                .gap_2p5()
                .items_center()
                .child(skeleton_px(48.0, 11.0, 4.0, skel))
                .child(div().flex_1().child(skeleton_block(0.42, 10.0, subtle)))
                .child(skeleton_px(84.0, 6.0, 3.0, subtle)),
        )
        .child(
            h_flex()
                .w_full()
                .px_3()
                .py_2p5()
                .gap_2p5()
                .items_center()
                .border_t_1()
                .border_color(palette.border)
                .child(skeleton_circle(14.0, subtle))
                .child(skeleton_block(0.55, 11.0, skel)),
        );

    let content = v_flex()
        .w_full()
        .gap_3()
        .when(show_hero_skeleton, |col| {
            col.child(
                v_flex()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .items_center()
                            .child(skeleton_px(64.0, 22.0, 11.0, skel))
                            .child(skeleton_circle(20.0, subtle))
                            .child(skeleton_px(136.0, 12.0, 4.0, skel)),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(skeleton_px(88.0, 18.0, 4.0, subtle))
                            .child(skeleton_px(10.0, 8.0, 2.0, subtle))
                            .child(skeleton_px(56.0, 18.0, 4.0, subtle)),
                    ),
            )
        })
        .child(status_card)
        .child(checks_card)
        .child(render_timeline_skeleton(cx));

    v_flex()
        .id(SharedString::from(format!("{id_prefix}-detail-skeleton")))
        .test_support()
        .w_full()
        .child(wrap_pulse(
            SharedString::from(format!("{id_prefix}-detail-skeleton-pulse")),
            content,
        ))
        .into_any_element()
}

fn render_timeline_skeleton(cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let skel = cx.theme().skeleton;
    let subtle = palette.element;
    let radius_lg = cx.theme().radius_lg;

    let activity = h_flex()
        .relative()
        .w_full()
        .py(px(6.0))
        .gap_2p5()
        .items_center()
        .child(
            div()
                .size(px(24.0))
                .rounded_full()
                .border_2()
                .border_color(palette.background)
                .bg(palette.elevated)
                .flex_shrink_0(),
        )
        .child(skeleton_block(0.55, 10.0, subtle));

    let comment = |line_a: f32, line_b: f32| {
        h_flex()
            .relative()
            .w_full()
            .py_2()
            .gap_2p5()
            .items_start()
            .child(
                div()
                    .mt(px(4.0))
                    .size(px(24.0))
                    .rounded_full()
                    .border_2()
                    .border_color(palette.background)
                    .bg(skel)
                    .flex_shrink_0(),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .rounded(radius_lg)
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.surface)
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .w_full()
                            .px_2p5()
                            .py_1p5()
                            .gap_1p5()
                            .items_center()
                            .bg(palette.elevated)
                            .border_b_1()
                            .border_color(palette.border)
                            .child(skeleton_px(76.0, 10.0, 4.0, subtle))
                            .child(div().flex_1())
                            .child(skeleton_px(38.0, 10.0, 4.0, subtle)),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .px_2p5()
                            .py_2()
                            .gap_1p5()
                            .child(skeleton_block(line_a, 10.0, skel))
                            .child(skeleton_block(line_b, 10.0, subtle)),
                    ),
            )
    };

    v_flex()
        .w_full()
        .gap_2()
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    Icon::new(LucideIcon::MessageSquare)
                        .xsmall()
                        .text_color(palette.text_disabled),
                )
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(palette.text_bright)
                        .child("Conversation"),
                ),
        )
        .child(
            v_flex()
                .relative()
                .w_full()
                .child(
                    div()
                        .absolute()
                        .top(px(12.0))
                        .bottom(px(16.0))
                        .left(px(11.0))
                        .w(px(2.0))
                        .bg(palette.border),
                )
                .child(activity)
                .child(comment(0.88, 0.62))
                .child(comment(0.74, 0.48)),
        )
        .into_any_element()
}

/// Animated placeholder for an embedded Markdown image while it is loading.
pub fn render_image_loading_placeholder(alt: &str, radius: Pixels, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let label = if alt.is_empty() {
        "Loading image…".to_string()
    } else {
        format!("Loading {alt}…")
    };

    div()
        .w_full()
        .max_w(px(320.0))
        .h(px(96.0))
        .rounded(radius)
        .bg(palette.elevated)
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_center()
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .text_xs()
                .text_color(palette.text_muted)
                .child(render_compact_spinner(cx))
                .child(label),
        )
        .into_any_element()
}
