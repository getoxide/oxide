//! The frame of the new issue and new pull request forms: the detail page's navigation row, a
//! header that stays in place, the scrolling fields and a bottom bar with the create button.

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, Size, StyledExt as _,
    WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Entity, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Role, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, TestSupportExt as _, Window, div, phi, px,
};

use super::error_banner::render_error_banner;
use super::state_badge::{CARD_ROW_HEIGHT, render_state_badge};
use oxide_core::{GithubTarget, PullRequestCandidates};
use oxide_ui::assets::LucideIcon;
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::markdown::github_repo_slug_from_url;

/// The most lines a title shows at once: enough for GitHub's longest at the narrowest dock.
const TITLE_ROWS: usize = 10;

/// Height of the bottom bar's buttons, the same as the detail's.
pub(crate) const FOOTER_BUTTON_HEIGHT: f32 = 32.0;

/// Where focus goes on the next frame, once what held it is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SurfaceFocus {
    /// The user asked for it.
    Take,
    /// Something finished on its own: only when focus was already in the surface, so it never
    /// leaves a Terminal the user types in.
    KeepInside,
}

impl SurfaceFocus {
    pub(crate) fn applies(
        self,
        surface: &gpui_kit::FocusHandle,
        window: &Window,
        cx: &App,
    ) -> bool {
        self == Self::Take || surface.contains_focused(window, cx)
    }
}

/// The `owner/repo` a form creates in, from what is known of the repository; empty when nothing
/// says it yet. `item_url` is the address of any of its issues or pull requests.
pub(crate) fn known_repository(
    target: Option<&GithubTarget>,
    candidates: Option<&PullRequestCandidates>,
    item_url: Option<&str>,
) -> String {
    if let Some(GithubTarget::RemoteRepo(slug)) = target {
        return slug.clone();
    }
    candidates
        .map(|c| c.repository.as_str())
        .filter(|slug| !slug.is_empty())
        .or_else(|| item_url.and_then(github_repo_slug_from_url))
        .unwrap_or_default()
        .to_string()
}

/// The title of a form: as large as the detail's, wrapping so all of it can be read.
pub(crate) fn new_title_state<V>(
    window: &mut Window,
    cx: &mut Context<V>,
) -> Entity<TextareaState> {
    use gpui_kit::AppContext as _;
    cx.new(|cx| {
        TextareaState::new(window, cx)
            .auto_grow(1, TITLE_ROWS)
            .submit_on_enter(true)
            .placeholder("Title *")
    })
}

/// A title is one line on GitHub: pasted line breaks become spaces, and undo still works.
pub(crate) fn keep_on_one_line(title: &Entity<TextareaState>, window: &mut Window, cx: &mut App) {
    let value = title.read(cx).value();
    if !value.contains(['\n', '\r']) {
        return;
    }
    let flat = value
        .split(['\n', '\r'])
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    let flat = flat.join(" ");
    title.update(cx, |state, cx| {
        let end = flat.len();
        state.replace_all(flat, window, cx);
        state.set_selected_range(end..end, cx);
    });
}

/// Puts `text` in an input as its starting text, with the caret after it.
pub(crate) fn fill(
    input: &Entity<TextareaState>,
    text: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) {
    let text: SharedString = text.into();
    input.update(cx, |state, cx| {
        let end = text.len();
        state.set_value(text, window, cx);
        state.set_selected_range(end..end, cx);
    });
}

#[derive(Clone, Copy)]
pub(crate) struct CreateNavProps {
    pub back_id: &'static str,
    /// The list it goes back to.
    pub back_label: &'static str,
    /// Shown where the detail shows the number.
    pub title: &'static str,
    pub sending: bool,
}

pub(crate) fn render_create_nav(
    props: CreateNavProps,
    on_back: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    h_flex()
        .w_full()
        .flex_shrink_0()
        .min_h(px(40.0))
        .px_3()
        .py_1p5()
        .gap_2()
        .items_center()
        .border_b_1()
        .border_color(palette.border)
        .child(
            Button::new(props.back_id)
                .ghost()
                .small()
                // The button pads 8px; pull it back so the arrow sits on the 12px inset.
                .ml_neg_2()
                .icon(IconName::ArrowLeft)
                .label(props.back_label)
                .disabled(props.sending)
                .on_click(on_back),
        )
        .child(div().flex_1())
        .child(
            div()
                .id("create-nav-title")
                .test_support()
                .flex_shrink_0()
                .text_xs()
                .text_color(palette.text_disabled)
                .child(props.title),
        )
        .into_any_element()
}

/// Adds `name` to the chosen ones, or takes it off.
pub(crate) fn set_chosen(chosen: &mut Vec<String>, name: String, add: bool) {
    chosen.retain(|other| other != &name);
    if add {
        chosen.push(name);
    }
}

/// Where the form creates; a name too long for its row is read in full on hover.
pub(crate) fn render_repository(prefix: &str, repository: &str, cx: &App) -> AnyElement {
    let name = SharedString::from(repository.to_string());
    div()
        .id(SharedString::from(format!("{prefix}-repository")))
        .test_support()
        .min_w_0()
        .truncate()
        .text_xs()
        .text_color(OxideTheme::read(cx).palette.text_muted)
        .when(!name.is_empty(), |el| {
            let name = name.clone();
            el.tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
        })
        .child(name)
        .into_any_element()
}

pub(crate) struct CreateHeaderProps<'a> {
    pub id_prefix: &'static str,
    pub icon: LucideIcon,
    /// Says "Draft" instead of "New".
    pub draft: bool,
    /// `owner/repo`; empty while it is not known.
    pub repository: &'a str,
    pub title: &'a Entity<TextareaState>,
    pub title_missing: bool,
    /// What the detail shows under the title: the branches, or the chosen template.
    pub context: Option<AnyElement>,
}

/// The part of a form that stays in place while its fields scroll.
pub(crate) fn render_create_header(props: CreateHeaderProps<'_>, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let prefix = props.id_prefix;
    v_flex()
        .id(SharedString::from(format!("{prefix}-header")))
        .test_support()
        .w_full()
        .flex_shrink_0()
        .px_3()
        .pt_3()
        .pb_2()
        .gap_2()
        .border_b_1()
        .border_color(palette.border)
        .child(
            h_flex()
                .w_full()
                .h(px(CARD_ROW_HEIGHT))
                .gap_2()
                .items_center()
                .child(render_state_badge(
                    SharedString::from(format!("{prefix}-badge")),
                    Icon::new(props.icon),
                    if props.draft { "Draft" } else { "New" }.into(),
                    palette.element,
                    palette.text_muted,
                    false,
                ))
                .child(render_repository(prefix, props.repository, cx)),
        )
        .child(
            v_flex()
                .w_full()
                .gap_1()
                .child(
                    div()
                        .id(SharedString::from(format!("{prefix}-title")))
                        .test_support()
                        // The input insets its text; the title lines up with the badge above.
                        .mx(-Size::XSmall.input_px())
                        .child(
                            Textarea::new(props.title)
                                .xsmall()
                                .appearance(false)
                                .text_base()
                                .line_height(phi())
                                .font_semibold()
                                .text_color(palette.text_bright)
                                .accessibility_id(format!("{prefix}-title-input"))
                                .aria_label("Title, required"),
                        ),
                )
                .when(props.title_missing, |col| {
                    col.child(render_field_error(
                        format!("{prefix}-title-error"),
                        "Enter a title.",
                        cx,
                    ))
                }),
        )
        .children(props.context)
        .into_any_element()
}

/// What is wrong with a field, right under it.
pub(crate) fn render_field_error(
    id: impl Into<SharedString>,
    message: impl Into<SharedString>,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let message: SharedString = message.into();
    h_flex()
        .id(id.into())
        .test_support()
        .role(Role::Alert)
        .aria_label(message.clone())
        .w_full()
        .gap_1()
        .items_center()
        .text_xs()
        .text_color(palette.error)
        .child(Icon::new(LucideIcon::CircleAlert).size(px(12.0)))
        .child(div().flex_1().min_w_0().child(message))
        .into_any_element()
}

pub(crate) struct FieldProps<'a> {
    pub label: &'a str,
    pub required: bool,
    pub description: &'a str,
    /// The id and text of what is wrong with it.
    pub error: Option<(String, &'static str)>,
}

/// A labelled field of a form, with its help above and its error below the control.
pub(crate) fn render_field(props: FieldProps<'_>, control: AnyElement, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    v_flex()
        .w_full()
        .gap_1p5()
        .child(
            v_flex()
                .w_full()
                .gap(px(2.0))
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(palette.text_bright)
                        .child(field_name(props.label, props.required)),
                )
                .when(!props.description.is_empty(), |col| {
                    col.child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(props.description.to_string()),
                    )
                }),
        )
        .child(control)
        .when_some(props.error, |col, (id, message)| {
            col.child(render_field_error(id, message, cx))
        })
        .into_any_element()
}

/// A field's name with the mark of a required one.
pub(crate) fn field_name(label: &str, required: bool) -> String {
    if required {
        format!("{label} *")
    } else {
        label.to_string()
    }
}

/// The scrolling part of a form. Each field is a direct child, so `handle` can bring one into view
/// by its position.
pub(crate) fn render_create_fields(
    id: &'static str,
    handle: &ScrollHandle,
    fields: Vec<AnyElement>,
) -> AnyElement {
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(
            div()
                .id(id)
                .test_support()
                .size_full()
                .flex()
                .flex_col()
                .p_3()
                // The scroll bar is wider than the inset, and would cover the end of the fields.
                .when(handle.max_offset().y > px(0.0), |fields| fields.pr_4())
                .gap_3()
                .overflow_y_scroll()
                .track_scroll(handle)
                .children(
                    fields
                        .into_iter()
                        .map(|field| div().w_full().flex_shrink_0().child(field)),
                ),
        )
        .child(Scrollbar::vertical(handle))
        .into_any_element()
}

pub(crate) struct CreateFooterProps {
    pub id_prefix: &'static str,
    pub sending: bool,
    /// What GitHub said when the form could not be sent.
    pub error: Option<String>,
    /// Why the create button is off, for when the field that says it is scrolled away.
    pub blocked: Option<SharedString>,
    /// The create button.
    pub create: AnyElement,
}

/// The bar at the bottom of a form, like the detail's merge or close bar.
pub(crate) fn render_create_footer(
    props: CreateFooterProps,
    on_discard: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let prefix = props.id_prefix;
    v_flex()
        .id(SharedString::from(format!("{prefix}-footer")))
        .test_support()
        .w_full()
        .flex_shrink_0()
        .px_3()
        .py_2p5()
        .gap_2()
        .bg(palette.surface)
        .border_t_1()
        .border_color(palette.border)
        .when_some(props.error, |col, error| {
            col.child(
                div()
                    .id(SharedString::from(format!("{prefix}-error")))
                    .test_support()
                    .role(Role::Alert)
                    .aria_label(error.clone())
                    .w_full()
                    .child(render_error_banner(error, &palette)),
            )
        })
        .when_some(props.blocked, |col, blocked| {
            col.child(
                div()
                    .id(SharedString::from(format!("{prefix}-blocked")))
                    .test_support()
                    .w_full()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(blocked),
            )
        })
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .child(
                    Button::new(SharedString::from(format!("{prefix}-discard")))
                        .outline()
                        .h(px(FOOTER_BUTTON_HEIGHT))
                        .flex_shrink_0()
                        .label("Discard")
                        .disabled(props.sending)
                        .on_click(on_discard),
                )
                .child(div().flex_1().min_w_0().child(props.create)),
        )
        .into_any_element()
}

/// Asks before the text of a form is lost.
pub(crate) fn confirm_text_loss(
    title: impl Into<SharedString>,
    description: &'static str,
    action: &'static str,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let title: SharedString = title.into();
    let on_confirm = std::rc::Rc::new(on_confirm);
    window.open_alert_dialog(cx, move |alert, _, _| {
        let on_confirm = std::rc::Rc::clone(&on_confirm);
        alert
            .confirm()
            .title(title.clone())
            .description(description)
            .ok_text(action)
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                on_confirm(window, cx);
                true
            })
    });
}

/// One row of a card of choices.
pub(crate) struct ChoiceRowProps {
    pub id: SharedString,
    pub name: SharedString,
    pub description: SharedString,
    /// A short remark beside the name.
    pub note: Option<&'static str>,
    pub icon: LucideIcon,
    /// Drawn at the end of the row: where choosing it leads.
    pub leads_to: IconName,
    pub first: bool,
}

/// The key of the focus handle a [`render_choice_row`] uses.
pub(crate) fn choice_focus_key(id: &SharedString) -> SharedString {
    SharedString::from(format!("{id}-focus"))
}

pub(crate) fn render_choice_row(
    props: ChoiceRowProps,
    on_choose: oxide_ui::widgets::UiAction,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let radius = cx.theme().radius_lg;
    let name = if props.description.is_empty() {
        props.name.clone()
    } else {
        SharedString::from(format!("{}. {}", props.name, props.description))
    };
    let row = oxide_ui::widgets::wire_focusable_option_row(
        h_flex()
            .id(props.id.clone())
            .test_support()
            .role(Role::Button)
            .aria_label(name)
            .w_full()
            .min_h(px(34.0))
            .px_3()
            .py_1p5()
            .gap_2p5()
            .items_center()
            .rounded(radius),
        choice_focus_key(&props.id),
        true,
        palette.elevated,
        palette.element_active,
        on_choose,
        window,
        cx,
    )
    .child(
        Icon::new(props.icon)
            .size(px(14.0))
            .flex_shrink_0()
            .text_color(palette.text_muted),
    )
    .child(
        v_flex()
            .flex_1()
            .min_w_0()
            .gap(px(2.0))
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap_x_2()
                    .items_center()
                    .child(
                        div()
                            .min_w_0()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child(props.name),
                    )
                    .when_some(props.note, |row, note| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(palette.text_disabled)
                                .child(note),
                        )
                    }),
            )
            .when(!props.description.is_empty(), |col| {
                col.child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(props.description),
                )
            }),
    )
    .child(
        Icon::new(props.leads_to)
            .size(px(12.0))
            .flex_shrink_0()
            .text_color(palette.text_disabled),
    );
    div()
        .w_full()
        .when(!props.first, |el| {
            el.border_t_1().border_color(palette.border)
        })
        .child(row)
        .into_any_element()
}

/// A bordered card on the form, like the cards of the detail.
pub(crate) fn render_card(rows: Vec<AnyElement>, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    v_flex()
        .w_full()
        .rounded(cx.theme().radius_lg)
        .border_1()
        .border_color(palette.border)
        .bg(palette.surface)
        .overflow_hidden()
        .children(rows)
        .into_any_element()
}
