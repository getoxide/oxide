//! Upstream-style Details card (`Reviewers`, `Assignees`, `Labels`) and gear Popover pickers.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, ThemeStyled as _, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, ElementId, Entity, Focusable as _, InteractiveElement as _,
    IntoElement as _, ParentElement as _, SharedString, StatefulInteractiveElement as _,
    Styled as _, TestSupportExt as _, div, px,
};
use oxide_core::{PullRequestCandidates, PullRequestLabel, PullRequestReviewer, ReviewState};

use super::avatar::render_avatar;
use super::loading::render_compact_spinner;
use super::markdown::{parse_hex_label_color, render_label_badge};
use crate::assets::LucideIcon;
use crate::theme::OxideTheme;

/// Renders the upstream review-state icon (`Approved`, `ChangesRequested`, `Commented`, `Dismissed`, `Requested`).
pub fn render_review_state_icon(
    id: impl Into<ElementId>,
    state: ReviewState,
    cx: &App,
) -> AnyElement {
    render_review_state_icon_sized(id, state, None, cx)
}

fn render_review_state_icon_sized(
    id: impl Into<ElementId>,
    state: ReviewState,
    size_px: Option<f32>,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let (icon, color, tip) = match state {
        ReviewState::Approved => (LucideIcon::CircleCheck, palette.success, "Approved"),
        ReviewState::ChangesRequested => (LucideIcon::CircleX, palette.error, "Requested changes"),
        ReviewState::Commented => (
            LucideIcon::MessageSquare,
            palette.text_disabled,
            "Commented",
        ),
        ReviewState::Dismissed => (
            LucideIcon::CircleSlash,
            palette.text_disabled,
            "Review dismissed",
        ),
        ReviewState::Requested => (LucideIcon::Clock, palette.text_disabled, "Awaiting review"),
    };
    let icon_el = match size_px {
        Some(s) => Icon::new(icon).size(px(s)).text_color(color),
        None => Icon::new(icon).xsmall().text_color(color),
    };
    div()
        .id(id)
        .flex_shrink_0()
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .child(icon_el)
        .into_any_element()
}

pub type ToggleCandidateCallback = Rc<dyn Fn(String, bool, &mut App)>;
pub type SimpleActionCallback = Rc<dyn Fn(&mut App)>;

pub struct PeopleCardProps<'a> {
    pub id_prefix: &'a str,
    pub project_id: Option<u32>,
    pub editable: bool,
    pub busy: bool,
    pub viewer: &'a str,
    pub author: &'a str,
    pub assignees: &'a [String],
    pub labels: &'a [PullRequestLabel],
    /// Present for Pull Requests (`Some(...)`), `None` for Issues.
    pub reviewers: Option<&'a [PullRequestReviewer]>,
    pub show_convert_to_draft: bool,
    pub candidates: Option<&'a Arc<PullRequestCandidates>>,
    pub reviewer_filter: Option<&'a Entity<InputState>>,
    pub assignee_filter: &'a Entity<InputState>,
    pub label_filter: &'a Entity<InputState>,
    pub on_toggle_reviewer: Option<ToggleCandidateCallback>,
    pub on_toggle_assignee: ToggleCandidateCallback,
    pub on_toggle_label: ToggleCandidateCallback,
    pub on_convert_to_draft: Option<SimpleActionCallback>,
}

/// Renders the upstream `.pr-details` bordered card with Reviewers (PRs), Assignees, and Labels.
pub fn render_people_card(props: PeopleCardProps<'_>, cx: &mut App) -> AnyElement {
    let radius_lg = cx.theme().radius_lg;
    let palette = OxideTheme::read(cx).palette;
    let id_prefix = props.id_prefix;
    let pid = props.project_id;
    let editable = props.editable;
    let busy = props.busy;

    let mut sections: Vec<AnyElement> = Vec::new();

    // 1. Reviewers (PRs only)
    if let Some(reviewers) = props.reviewers {
        let picker_el = if editable
            && let (Some(cand), Some(filter), Some(on_toggle)) = (
                props.candidates,
                props.reviewer_filter,
                props.on_toggle_reviewer.clone(),
            ) {
            let selected: Vec<String> = reviewers.iter().map(|r| r.login.clone()).collect();
            Some(render_user_picker_popover(
                format!("{id_prefix}-reviewers"),
                "Request review from",
                pid,
                busy,
                Arc::clone(cand),
                Some(props.author.to_string()),
                selected,
                filter.clone(),
                on_toggle,
                cx,
            ))
        } else {
            None
        };

        let mut body = h_flex()
            .w_full()
            .flex_wrap()
            .gap_x_2()
            .gap_y_1()
            .items_center();
        if reviewers.is_empty() {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child("No reviews"),
            );
        } else {
            body = body.children(reviewers.iter().enumerate().map(|(idx, r)| {
                h_flex()
                    .h(px(22.0))
                    .px_1p5()
                    .gap_1p5()
                    .items_center()
                    .rounded_full()
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.element)
                    .child(render_avatar(&r.login, 14.0, pid, cx))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text)
                            .child(r.login.clone()),
                    )
                    .child(render_review_state_icon_sized(
                        SharedString::from(format!("{id_prefix}-rev-icon-{idx}")),
                        r.state,
                        Some(12.0),
                        cx,
                    ))
            }));
        }
        if props.show_convert_to_draft
            && editable
            && let Some(on_draft) = props.on_convert_to_draft
        {
            body = body
                .child(div().text_xs().text_color(palette.text_disabled).child("·"))
                .child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-convert-draft")))
                        .text_xs()
                        .text_color(palette.text_accent)
                        .tooltip(|window, cx| {
                            Tooltip::new("Still in progress? Convert to draft").build(window, cx)
                        })
                        .when(busy, |el| el.opacity(0.55))
                        .when(!busy, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.underline())
                                .active(|s| s.opacity(0.7))
                                .on_click(move |_, _, cx| on_draft(cx))
                        })
                        .child(if busy {
                            "Converting…"
                        } else {
                            "Convert to draft"
                        }),
                );
        }

        sections.push(render_field_section(
            "Reviewers",
            picker_el,
            body.into_any_element(),
            false,
            cx,
        ));
    }

    // 2. Assignees
    let assignees_picker = if editable && let Some(cand) = props.candidates {
        let selected = props.assignees.to_vec();
        Some(render_user_picker_popover(
            format!("{id_prefix}-assignees"),
            "Assign up to 10 people",
            pid,
            busy,
            Arc::clone(cand),
            None,
            selected,
            props.assignee_filter.clone(),
            Rc::clone(&props.on_toggle_assignee),
            cx,
        ))
    } else {
        None
    };

    let assignees_body = if props.assignees.is_empty() {
        let viewer = props.viewer.to_string();
        let on_assign_self = Rc::clone(&props.on_toggle_assignee);
        h_flex()
            .flex_wrap()
            .gap_1()
            .items_center()
            .text_xs()
            .text_color(palette.text_muted)
            .child("No one")
            .when(editable && !viewer.is_empty(), |row| {
                let v = viewer.clone();
                row.child("–").child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-assign-self")))
                        .text_color(palette.text_accent)
                        .when(busy, |el| el.opacity(0.55))
                        .when(!busy, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.underline())
                                .active(|s| s.opacity(0.7))
                                .on_click(move |_, _, cx| on_assign_self(v.clone(), true, cx))
                        })
                        .child(if busy {
                            "Assigning…"
                        } else {
                            "assign yourself"
                        }),
                )
            })
            .into_any_element()
    } else {
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_x_2()
            .gap_y_1()
            .items_center()
            .children(props.assignees.iter().map(|login| {
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(render_avatar(login, 16.0, pid, cx))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text)
                            .child(login.clone()),
                    )
            }))
            .into_any_element()
    };

    sections.push(render_field_section(
        "Assignees",
        assignees_picker,
        assignees_body,
        !sections.is_empty(),
        cx,
    ));

    // 3. Labels
    let labels_picker = if editable && let Some(cand) = props.candidates {
        let selected: Vec<String> = props.labels.iter().map(|l| l.name.clone()).collect();
        Some(render_label_picker_popover(
            format!("{id_prefix}-labels"),
            busy,
            Arc::clone(cand),
            selected,
            props.label_filter.clone(),
            Rc::clone(&props.on_toggle_label),
            cx,
        ))
    } else {
        None
    };

    let labels_body = if props.labels.is_empty() {
        div()
            .text_xs()
            .text_color(palette.text_muted)
            .child("None yet")
            .into_any_element()
    } else {
        h_flex()
            .flex_wrap()
            .gap(px(5.0))
            .children(props.labels.iter().map(|l| render_label_badge(l, cx)))
            .into_any_element()
    };

    sections.push(render_field_section(
        "Labels",
        labels_picker,
        labels_body,
        true,
        cx,
    ));

    v_flex()
        .w_full()
        .rounded(radius_lg)
        .border_1()
        .border_color(palette.border)
        .bg(palette.surface)
        .children(sections)
        .into_any_element()
}

fn render_field_section(
    title: &'static str,
    picker: Option<AnyElement>,
    body: AnyElement,
    top_border: bool,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    h_flex()
        .w_full()
        .min_h(px(34.0))
        .px_3()
        .py_1p5()
        .gap_2p5()
        .items_start()
        .when(top_border, |el| {
            el.border_t_1().border_color(palette.border)
        })
        .child(
            div()
                .w(px(68.0))
                .h(px(22.0))
                .flex()
                .items_center()
                .flex_shrink_0()
                .text_xs()
                .font_semibold()
                .text_color(palette.text_muted)
                .child(title),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h(px(22.0))
                .flex()
                .items_center()
                .child(body),
        )
        .when_some(picker, |row, p| row.child(div().flex_shrink_0().child(p)))
        .into_any_element()
}

fn render_picker_header(title: &'static str, busy: bool, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    h_flex()
        .w_full()
        .justify_between()
        .items_center()
        .gap_2()
        .child(
            div()
                .text_xs()
                .font_semibold()
                .text_color(palette.text_bright)
                .child(title),
        )
        .when(busy, |row| row.child(render_compact_spinner(cx)))
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_user_picker_popover(
    id_prefix: String,
    title: &'static str,
    project_id: Option<u32>,
    busy: bool,
    candidates: Arc<PullRequestCandidates>,
    exclude_user: Option<String>,
    selected: Vec<String>,
    filter_input: Entity<InputState>,
    on_toggle: ToggleCandidateCallback,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let trigger = Button::new(SharedString::from(format!("{id_prefix}-edit")))
        .ghost()
        .xsmall()
        .icon(LucideIcon::Settings)
        .tooltip(format!("Edit {}", title.to_lowercase()));

    let filter_focus = filter_input.focus_handle(cx);
    Popover::new(SharedString::from(format!("{id_prefix}-popover")))
        .anchor(Anchor::TopRight)
        .track_focus(&filter_focus)
        .trigger(trigger)
        .content(move |_, window, cx| {
            let q = filter_input.read(cx).value().trim().to_ascii_lowercase();
            let users: Vec<String> = candidates
                .users
                .iter()
                .filter(|u| exclude_user.as_deref() != Some(u.as_str()))
                .cloned()
                .collect();
            let extra: Vec<String> = selected
                .iter()
                .filter(|s| !users.contains(s))
                .cloned()
                .collect();
            let filtered: Vec<String> = extra
                .into_iter()
                .chain(users)
                .filter(|u| q.is_empty() || u.to_ascii_lowercase().contains(&q))
                .collect();

            v_flex()
                .w(px(240.0))
                .max_h(px(280.0))
                .gap_2()
                .on_key_down(|ev, window, cx| match ev.keystroke.key.as_str() {
                    "down" => {
                        window.focus_next(cx);
                        cx.stop_propagation();
                    }
                    "up" => {
                        window.focus_prev(cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                })
                .child(render_picker_header(title, busy, cx))
                .child(Input::new(&filter_input).small().cleanable(true))
                .child(if filtered.is_empty() {
                    div()
                        .py_2()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("Nothing matches.")
                        .into_any_element()
                } else {
                    v_flex()
                        .id(SharedString::from(format!("{id_prefix}-list")))
                        .max_h(px(200.0))
                        .gap_0p5()
                        .overflow_y_scrollbar()
                        .when(busy, |el| el.opacity(0.45))
                        .children(filtered.into_iter().enumerate().map(|(idx, user)| {
                            let is_on = selected.iter().any(|s| s == &user);
                            let uname = user.clone();
                            let cb = Rc::clone(&on_toggle);
                            let opt_focus = window
                                .use_keyed_state(
                                    SharedString::from(format!("{id_prefix}-opt-focus-{idx}")),
                                    cx,
                                    |_, cx| cx.focus_handle().tab_stop(true),
                                )
                                .read(cx)
                                .clone();
                            let opt_focused = !busy && opt_focus.is_focused(window);
                            h_flex()
                                .id(SharedString::from(format!("{id_prefix}-opt-{idx}")))
                                .test_support()
                                .w_full()
                                .min_h(px(28.0))
                                .px_1p5()
                                .gap_2()
                                .items_center()
                                .rounded(px(5.0))
                                .when(!busy, |el| {
                                    el.track_focus(&opt_focus)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(palette.element_hover))
                                        .active(|s| s.bg(palette.element_active))
                                        .when(opt_focused, |el| {
                                            el.bg(palette.element_hover)
                                                .focus_ring_style(window, cx)
                                        })
                                        .on_click(move |_, _, cx| cb(uname.clone(), !is_on, cx))
                                })
                                .child(
                                    div()
                                        .w(px(14.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .flex_shrink_0()
                                        .when(is_on, |el| {
                                            el.child(
                                                Icon::new(IconName::Check)
                                                    .xsmall()
                                                    .text_color(palette.text_accent),
                                            )
                                        }),
                                )
                                .child(render_avatar(&user, 18.0, project_id, cx))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(palette.text)
                                        .child(user),
                                )
                        }))
                        .into_any_element()
                })
        })
        .into_any_element()
}

fn render_label_picker_popover(
    id_prefix: String,
    busy: bool,
    candidates: Arc<PullRequestCandidates>,
    selected: Vec<String>,
    filter_input: Entity<InputState>,
    on_toggle: ToggleCandidateCallback,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let trigger = Button::new(SharedString::from(format!("{id_prefix}-edit")))
        .ghost()
        .xsmall()
        .icon(LucideIcon::Settings)
        .tooltip("Edit labels");

    let filter_focus = filter_input.focus_handle(cx);
    Popover::new(SharedString::from(format!("{id_prefix}-popover")))
        .anchor(Anchor::TopRight)
        .track_focus(&filter_focus)
        .trigger(trigger)
        .content(move |_, window, cx| {
            let q = filter_input.read(cx).value().trim().to_ascii_lowercase();
            let filtered: Vec<PullRequestLabel> = candidates
                .labels
                .iter()
                .filter(|l| q.is_empty() || l.name.to_ascii_lowercase().contains(&q))
                .cloned()
                .collect();

            v_flex()
                .w(px(240.0))
                .max_h(px(280.0))
                .gap_2()
                .on_key_down(|ev, window, cx| match ev.keystroke.key.as_str() {
                    "down" => {
                        window.focus_next(cx);
                        cx.stop_propagation();
                    }
                    "up" => {
                        window.focus_prev(cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                })
                .child(render_picker_header("Apply labels", busy, cx))
                .child(Input::new(&filter_input).small().cleanable(true))
                .child(if filtered.is_empty() {
                    div()
                        .py_2()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("Nothing matches.")
                        .into_any_element()
                } else {
                    v_flex()
                        .id(SharedString::from(format!("{id_prefix}-list")))
                        .max_h(px(200.0))
                        .gap_0p5()
                        .overflow_y_scrollbar()
                        .when(busy, |el| el.opacity(0.45))
                        .children(filtered.into_iter().enumerate().map(|(idx, lbl)| {
                            let is_on = selected.iter().any(|s| s == &lbl.name);
                            let lname = lbl.name.clone();
                            let cb = Rc::clone(&on_toggle);
                            let swatch =
                                parse_hex_label_color(&lbl.color).unwrap_or(palette.text_disabled);
                            let opt_focus = window
                                .use_keyed_state(
                                    SharedString::from(format!("{id_prefix}-opt-focus-{idx}")),
                                    cx,
                                    |_, cx| cx.focus_handle().tab_stop(true),
                                )
                                .read(cx)
                                .clone();
                            let opt_focused = !busy && opt_focus.is_focused(window);
                            h_flex()
                                .id(SharedString::from(format!("{id_prefix}-opt-{idx}")))
                                .test_support()
                                .w_full()
                                .min_h(px(28.0))
                                .px_1p5()
                                .gap_2()
                                .items_center()
                                .rounded(px(5.0))
                                .when(!busy, |el| {
                                    el.track_focus(&opt_focus)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(palette.element_hover))
                                        .active(|s| s.bg(palette.element_active))
                                        .when(opt_focused, |el| {
                                            el.bg(palette.element_hover)
                                                .focus_ring_style(window, cx)
                                        })
                                        .on_click(move |_, _, cx| cb(lname.clone(), !is_on, cx))
                                })
                                .child(
                                    div()
                                        .w(px(14.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .flex_shrink_0()
                                        .when(is_on, |el| {
                                            el.child(
                                                Icon::new(IconName::Check)
                                                    .xsmall()
                                                    .text_color(palette.text_accent),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .size(px(12.0))
                                        .rounded_full()
                                        .flex_shrink_0()
                                        .bg(swatch),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(palette.text)
                                        .child(lbl.name),
                                )
                        }))
                        .into_any_element()
                })
        })
        .into_any_element()
}
