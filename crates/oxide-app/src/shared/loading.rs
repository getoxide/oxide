//! Shared animated loading indicators and skeleton placeholders for GitHub lists,
//! details, timelines, templates, and embedded images.

use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable, Size, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, Bounds, Div, ElementId, Hsla,
    InteractiveElement as _, IntoElement, LineCap, LineJoin, ParentElement as _, PathBuilder,
    PathStyle, Pixels, RenderOnce, SharedString, StrokeOptions, Styled as _, TestSupportExt as _,
    Window, bounce, canvas, div, ease_in_out, point, px, relative,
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

const MATERIAL_SPINNER_PERIOD_MS: u64 = 4000;
const MATERIAL_MIN_SWEEP_RAD: f32 = 24.0 * PI / 180.0;
const MATERIAL_SWEEP_ADVANCE_RAD: f32 = 240.0 * PI / 180.0;

/// Solves cubic-bezier(0.4, 0.0, 0.2, 1.0) (Material Design standard easing) for `x in [0, 1]`.
pub(crate) fn material_standard_ease(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    // Cubic Bezier with P0=(0,0), P1=(0.4, 0.0), P2=(0.2, 1.0), P3=(1,1)
    // x(t) = 3*(1-t)^2*t*0.4 + 3*(1-t)*t^2*0.2 + t^3
    // y(t) = 3*(1-t)^2*t*0.0 + 3*(1-t)*t^2*1.0 + t^3 = 3*(1-t)*t^2 + t^3
    let mut t = x;
    for _ in 0..4 {
        let u = 1.0 - t;
        let bx = 3.0 * u * u * t * 0.4 + 3.0 * u * t * t * 0.2 + t * t * t;
        let dbx = 3.0 * u * u * 0.4 + 6.0 * u * t * (0.2 - 0.4) + 3.0 * t * t * (1.0 - 0.2);
        if dbx.abs() < 1e-6 {
            break;
        }
        t = (t - (bx - x) / dbx).clamp(0.0, 1.0);
    }
    let u = 1.0 - t;
    3.0 * u * t * t + t * t * t
}

/// Computes `(start_angle, sweep_angle)` in radians for a Google Material indeterminate spinner
/// at normalized cycle progress `delta in [0.0, 1.0]` over a 4000ms (3-cycle) period.
pub(crate) fn material_spinner_angles(delta: f32) -> (f32, f32) {
    let delta = delta.rem_euclid(1.0);
    let u = delta * 3.0;
    let cycle = u.floor().min(2.0);
    let t = u - cycle;

    let (tail, head) = if t < 0.5 {
        (
            0.0,
            MATERIAL_MIN_SWEEP_RAD + material_standard_ease(t * 2.0) * MATERIAL_SWEEP_ADVANCE_RAD,
        )
    } else {
        (
            material_standard_ease((t - 0.5) * 2.0) * MATERIAL_SWEEP_ADVANCE_RAD,
            MATERIAL_MIN_SWEEP_RAD + MATERIAL_SWEEP_ADVANCE_RAD,
        )
    };

    let container_rot = delta * 3.0 * TAU;
    let start_angle = -FRAC_PI_2 + container_rot + cycle * MATERIAL_SWEEP_ADVANCE_RAD + tail;
    let sweep_angle = (head - tail).clamp(MATERIAL_MIN_SWEEP_RAD, TAU - 0.01);
    (start_angle, sweep_angle)
}

fn paint_material_arc(
    bounds: Bounds<Pixels>,
    start_angle: f32,
    sweep_angle: f32,
    color: Hsla,
    window: &mut Window,
) {
    let actual_size = bounds.size.width.min(bounds.size.height).as_f32();
    let stroke_width = (actual_size * 0.14).clamp(1.5, 2.6);
    let radius = ((actual_size - stroke_width) / 2.0 - 0.5).max(1.0);
    let center = bounds.center();

    let pt = |angle: f32| {
        let (sin, cos) = angle.sin_cos();
        point(center.x + px(radius * cos), center.y + px(radius * sin))
    };

    let mut path = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
        line_width: stroke_width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }));

    path.move_to(pt(start_angle));
    let radii = point(px(radius), px(radius));
    if sweep_angle > PI {
        let mid_angle = start_angle + sweep_angle * 0.5;
        let end_angle = start_angle + sweep_angle;
        path.arc_to(radii, px(0.0), false, true, pt(mid_angle));
        path.arc_to(radii, px(0.0), false, true, pt(end_angle));
    } else {
        let end_angle = start_angle + sweep_angle;
        path.arc_to(radii, px(0.0), false, true, pt(end_angle));
    }

    if let Ok(built) = path.build() {
        window.paint_path(built, color);
    }
}

/// Google Material Design indeterminate circular loading indicator.
#[derive(IntoElement)]
pub struct MaterialSpinner {
    id: ElementId,
    size: Size,
    color: Option<Hsla>,
}

impl MaterialSpinner {
    /// Creates a new Material circular spinner with the given element ID.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            size: Size::Medium,
            color: None,
        }
    }

    /// Sets an explicit stroke color; when unset, inherits `window.text_style().color`.
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
}

impl Sizable for MaterialSpinner {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl RenderOnce for MaterialSpinner {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let size_px = match self.size {
            Size::XSmall => px(12.0),
            Size::Small => px(14.0),
            Size::Medium => px(16.0),
            Size::Large => px(20.0),
            Size::Size(s) => s,
        };
        let explicit_color = self.color;
        let reduce_motion = cx.reduce_motion();

        div()
            .id(self.id)
            .flex_shrink_0()
            .size(size_px)
            .with_animation(
                "material-spinner-spin",
                Animation::new(Duration::from_millis(MATERIAL_SPINNER_PERIOD_MS)).repeat_synced(),
                move |el, delta| {
                    let (start_angle, sweep_angle) = if reduce_motion {
                        (-FRAC_PI_2, MATERIAL_SWEEP_ADVANCE_RAD)
                    } else {
                        material_spinner_angles(delta)
                    };
                    el.child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                let color =
                                    explicit_color.unwrap_or_else(|| window.text_style().color);
                                paint_material_arc(bounds, start_angle, sweep_angle, color, window);
                            },
                        )
                        .size_full(),
                    )
                },
            )
    }
}

/// Compact spinning indicator for toolbar refreshes and inline loading states.
pub fn render_compact_spinner(cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    MaterialSpinner::new("compact-material-spinner")
        .xsmall()
        .color(palette.text_muted)
        .into_any_element()
}

/// Extension trait for rendering a [`Button`] with a [`MaterialSpinner`] when loading.
pub trait ButtonLoadingExt {
    fn material_loading(
        self,
        spinner_id: impl Into<ElementId>,
        loading: bool,
        icon: Option<LucideIcon>,
        label: impl Into<SharedString>,
        spinner_size: Size,
    ) -> Self;
}

impl ButtonLoadingExt for Button {
    fn material_loading(
        self,
        spinner_id: impl Into<ElementId>,
        loading: bool,
        icon: Option<LucideIcon>,
        label: impl Into<SharedString>,
        spinner_size: Size,
    ) -> Self {
        let label: SharedString = label.into();
        if loading {
            self.disabled(true)
                .accessibility_label(label.clone())
                .child(MaterialSpinner::new(spinner_id).with_size(spinner_size))
                .child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(label),
                )
        } else {
            self.when_some(icon, |b, ic| b.icon(ic)).label(label)
        }
    }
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

    if kind == GithubListSkeletonKind::PullRequests {
        let cards = title_widths
            .into_iter()
            .zip(meta_widths)
            .map(|(title_w, meta_w)| {
                v_flex()
                    .w_full()
                    .p_3()
                    .gap_2()
                    .rounded(radius)
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.surface)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(skeleton_px(58.0, 22.0, 6.0, skel))
                            .child(skeleton_circle(16.0, subtle))
                            .child(skeleton_px(meta_w, 10.0, 4.0, subtle)),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(skeleton_block(title_w, 14.0, skel))
                            .child(skeleton_px(28.0, 10.0, 4.0, subtle)),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(skeleton_px(120.0, 18.0, 4.0, subtle))
                            .child(skeleton_px(10.0, 8.0, 2.0, subtle))
                            .child(skeleton_px(44.0, 18.0, 4.0, subtle)),
                    )
            });
        return list_skeleton(id_prefix, v_flex().w_full().gap_2().children(cards));
    }

    let rows =
        title_widths
            .into_iter()
            .zip(meta_widths)
            .enumerate()
            .map(|(idx, (title_w, meta_w))| {
                let show_labels = kind == GithubListSkeletonKind::Issues && idx.is_multiple_of(2);
                let show_assignee = kind == GithubListSkeletonKind::Issues && idx % 3 == 1;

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
                            }),
                    )
                    .when(show_assignee, |row| {
                        row.child(div().pt(px(2.0)).child(skeleton_circle(18.0, subtle)))
                    })
            });

    list_skeleton(id_prefix, v_flex().w_full().gap_2().children(rows))
}

fn list_skeleton(id_prefix: &str, rows: Div) -> AnyElement {
    v_flex()
        .id(SharedString::from(format!("{id_prefix}-list-skeleton")))
        .test_support()
        .w_full()
        .gap_2()
        .child(wrap_pulse(
            SharedString::from(format!("{id_prefix}-list-skeleton-pulse")),
            rows,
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

/// Animated skeleton for the Pull Request detail's Overview cards.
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
                            .child(skeleton_px(64.0, 22.0, 6.0, skel))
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
        .child(checks_card);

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

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Context, Render, size};

    #[test]
    fn material_spinner_angles_loop_seamlessly_across_cycles() {
        let (start_0, sweep_0) = material_spinner_angles(0.0);
        let (start_1, sweep_1) = material_spinner_angles(1.0);
        assert!(
            (start_0 - start_1).abs() < 1e-4,
            "start angle should wrap smoothly: {start_0} vs {start_1}"
        );
        assert!(
            (sweep_0 - sweep_1).abs() < 1e-4,
            "sweep angle should wrap smoothly: {sweep_0} vs {sweep_1}"
        );

        for i in 0..=300 {
            let delta = i as f32 / 300.0;
            let (start, sweep) = material_spinner_angles(delta);
            assert!(start.is_finite());
            assert!(
                (MATERIAL_MIN_SWEEP_RAD - 1e-4..TAU).contains(&sweep),
                "sweep out of range at delta={delta}: {sweep}"
            );
        }

        // Cycle boundaries at 1/3 and 2/3 should be continuous.
        let eps = 1e-4;
        for boundary in [1.0 / 3.0, 2.0 / 3.0] {
            let (s_before, w_before) = material_spinner_angles(boundary - eps);
            let (s_after, w_after) = material_spinner_angles(boundary + eps);
            assert!(
                (s_before - s_after).abs() < 0.05,
                "start discontinuity at {boundary}: {s_before} vs {s_after}"
            );
            assert!(
                (w_before - w_after).abs() < 0.05,
                "sweep discontinuity at {boundary}: {w_before} vs {w_after}"
            );
        }
    }

    struct SpinnerTestHost;

    impl Render for SpinnerTestHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().child(MaterialSpinner::new("test-material-spinner"))
        }
    }

    #[gpui_kit::test]
    fn material_spinner_respects_reduce_motion(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let window = cx.open_window(size(px(100.), px(100.)), |_, _| SpinnerTestHost);
        cx.run_until_parked();

        assert_eq!(
            window
                .update(cx, |_, window, cx| window.simulate_next_frame(cx))
                .expect("window update"),
            0
        );

        cx.update(|cx| cx.set_reduce_motion(false));
        window
            .update(cx, |_, _, cx| cx.notify())
            .expect("notify spinner host");
        cx.run_until_parked();
        assert!(
            window
                .update(cx, |_, window, cx| window.simulate_next_frame(cx))
                .expect("window update")
                > 0
        );
    }
}
