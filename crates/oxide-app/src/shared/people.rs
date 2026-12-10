//! Upstream-style Details card (`Reviewers`, `Assignees`, `Labels`) and gear Popover pickers.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, ElementId, Entity, Hsla, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, div, px, rems,
};
use oxide_core::{PullRequestCandidates, PullRequestLabel, PullRequestReviewer, ReviewState};

use super::avatar::render_avatar;
use super::loading::render_compact_spinner;
use super::markdown::{parse_hex_label_color, render_label_badge};
use crate::assets::LucideIcon;
use crate::theme::OxideTheme;
use crate::theme::scale::{ButtonRole, space};

/// Renders the upstream review-state icon (`Approved`, `ChangesRequested`, `Commented`, `Dismissed`, `Requested`).
pub fn render_review_state_icon(
    id: impl Into<ElementId>,
    state: ReviewState,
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
    div()
        .id(id)
        .flex_shrink_0()
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .child(Icon::new(icon).xsmall().text_color(color))
        .into_any_element()
}

pub type ToggleCandidateCallback = Rc<dyn Fn(String, bool, &mut App)>;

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
    pub candidates: Option<&'a Arc<PullRequestCandidates>>,
    pub reviewer_filter: Option<&'a Entity<InputState>>,
    pub assignee_filter: &'a Entity<InputState>,
    pub label_filter: &'a Entity<InputState>,
    pub on_toggle_reviewer: Option<ToggleCandidateCallback>,
    pub on_toggle_assignee: ToggleCandidateCallback,
    pub on_toggle_label: ToggleCandidateCallback,
}

/// Reviewers (pull requests only), Assignees and Labels as compact property rows of about 28 px:
/// a label column, the values, and the picker that edits them on the trailing side.
pub fn render_people_card(props: PeopleCardProps<'_>, cx: &mut App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let id_prefix = props.id_prefix;
    let pid = props.project_id;
    let editable = props.editable;
    let busy = props.busy;
    let none = |text: &'static str| {
        div()
            .text_color(palette.text_muted)
            .child(text)
            .into_any_element()
    };

    let mut rows: Vec<AnyElement> = Vec::new();

    if let Some(reviewers) = props.reviewers {
        let picker = if editable
            && let (Some(cand), Some(filter), Some(on_toggle)) = (
                props.candidates,
                props.reviewer_filter,
                props.on_toggle_reviewer.clone(),
            ) {
            let selected: Vec<String> = reviewers.iter().map(|r| r.login.clone()).collect();
            Some(render_user_picker_popover(
                format!("{id_prefix}-reviewers"),
                "Request review from",
                "Edit reviewers",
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
        let values = if reviewers.is_empty() {
            vec![none("No reviews")]
        } else {
            reviewers
                .iter()
                .enumerate()
                .map(|(idx, r)| {
                    render_person(&r.login, pid, cx)
                        .child(render_review_state_icon(
                            SharedString::from(format!("{id_prefix}-rev-icon-{idx}")),
                            r.state,
                            cx,
                        ))
                        .into_any_element()
                })
                .collect()
        };
        rows.push(render_property_row(
            SharedString::from(format!("{id_prefix}-prop-reviewers")),
            "Reviewers",
            palette.text_muted,
            values,
            picker,
        ));
    }

    let assignees_picker = if editable && let Some(cand) = props.candidates {
        Some(render_user_picker_popover(
            format!("{id_prefix}-assignees"),
            "Assign up to 10 people",
            "Edit assignees",
            pid,
            busy,
            Arc::clone(cand),
            None,
            props.assignees.to_vec(),
            props.assignee_filter.clone(),
            Rc::clone(&props.on_toggle_assignee),
            cx,
        ))
    } else {
        None
    };
    let assignees = if props.assignees.is_empty() {
        let mut values = vec![none("No one")];
        if editable && !props.viewer.is_empty() {
            let viewer = props.viewer.to_string();
            let on_assign_self = Rc::clone(&props.on_toggle_assignee);
            values.push(
                Button::new(SharedString::from(format!("{id_prefix}-assign-self")))
                    .ghost()
                    .with_size(ButtonRole::Toolbar.size())
                    .label(if busy {
                        "Assigning…"
                    } else {
                        "Assign yourself"
                    })
                    .disabled(busy)
                    .on_click(move |_, _, cx| on_assign_self(viewer.clone(), true, cx))
                    .into_any_element(),
            );
        }
        values
    } else {
        props
            .assignees
            .iter()
            .map(|login| render_person(login, pid, cx).into_any_element())
            .collect()
    };
    rows.push(render_property_row(
        SharedString::from(format!("{id_prefix}-prop-assignees")),
        "Assignees",
        palette.text_muted,
        assignees,
        assignees_picker,
    ));

    let labels_picker = if editable && let Some(cand) = props.candidates {
        let selected: Vec<String> = props.labels.iter().map(|l| l.name.clone()).collect();
        Some(render_label_picker_popover(
            format!("{id_prefix}-labels"),
            busy,
            Arc::clone(cand),
            selected,
            props.label_filter.clone(),
            props.on_toggle_label,
            cx,
        ))
    } else {
        None
    };
    let labels = if props.labels.is_empty() {
        vec![none("None yet")]
    } else {
        props
            .labels
            .iter()
            .map(|l| render_label_badge(l, cx))
            .collect()
    };
    rows.push(render_property_row(
        SharedString::from(format!("{id_prefix}-prop-labels")),
        "Labels",
        palette.text_muted,
        labels,
        labels_picker,
    ));

    v_flex().w_full().children(rows).into_any_element()
}

fn render_person(login: &str, project_id: Option<u32>, cx: &mut App) -> gpui_kit::Div {
    let color = OxideTheme::read(cx).palette.text;
    h_flex()
        .gap(space::XS)
        .items_center()
        .min_w_0()
        .child(render_avatar(login, 16.0, project_id, cx))
        .child(div().truncate().text_color(color).child(login.to_string()))
}

/// One property: its name in a fixed column, the values wrapping beside it, the picker last.
fn render_property_row(
    id: SharedString,
    title: &'static str,
    title_color: Hsla,
    values: Vec<AnyElement>,
    picker: Option<AnyElement>,
) -> AnyElement {
    h_flex()
        .id(id)
        .test_support()
        .w_full()
        .min_h(rems(1.75))
        .gap(space::SM)
        .items_center()
        .text_xs()
        .child(
            div()
                .w(rems(5.5))
                .flex_shrink_0()
                .text_color(title_color)
                .child(title),
        )
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .flex_wrap()
                .gap_x(space::SM)
                .gap_y(space::XS)
                .items_center()
                .children(values),
        )
        .when_some(picker, |row, p| row.child(p))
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
    trigger_name: &'static str,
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
        .with_size(ButtonRole::Toolbar.size())
        .icon(LucideIcon::Settings)
        .accessibility_label(trigger_name)
        .tooltip(trigger_name);

    Popover::new(SharedString::from(format!("{id_prefix}-popover")))
        .anchor(Anchor::TopRight)
        .trigger(trigger)
        .content(move |_, _, cx| {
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
                            h_flex()
                                .id(SharedString::from(format!("{id_prefix}-opt-{idx}")))
                                .w_full()
                                .min_h(px(28.0))
                                .px_2()
                                .gap_2()
                                .items_center()
                                .rounded_md()
                                .when(!busy, |el| {
                                    el.hover(|s| s.bg(palette.element_hover))
                                        .active(|s| s.bg(palette.element_active))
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
        .with_size(ButtonRole::Toolbar.size())
        .icon(LucideIcon::Settings)
        .accessibility_label("Edit labels")
        .tooltip("Edit labels");

    Popover::new(SharedString::from(format!("{id_prefix}-popover")))
        .anchor(Anchor::TopRight)
        .trigger(trigger)
        .content(move |_, _, cx| {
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
                            h_flex()
                                .id(SharedString::from(format!("{id_prefix}-opt-{idx}")))
                                .w_full()
                                .min_h(px(28.0))
                                .px_2()
                                .gap_2()
                                .items_center()
                                .rounded_md()
                                .when(!busy, |el| {
                                    el.hover(|s| s.bg(palette.element_hover))
                                        .active(|s| s.bg(palette.element_active))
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
