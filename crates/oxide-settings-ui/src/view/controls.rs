//! The control of each option: a switch, choices side by side, a menu, theme cards, a font or a
//! number, and the button that puts the option back to its default.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::select::Select;
use gpui_kit::component::{Icon, IconName, Sizable as _, ThemeStyled as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, FocusHandle, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, TestSupportExt as _, Window, div, relative, rems,
};
use oxide_ui::assets::LucideIcon;
use oxide_ui::theme::{DEFAULT_MONO_FONT, OxidePalette, OxideTheme};

use super::{SettingsView, text_field};
use crate::catalogue::{Control, MAX_SIDE_BY_SIDE, OptionId, OptionSpec, Query};
use crate::components::{
    ClickHandler, OnPick, choice_group, focus_shows, highlighted, note_text, switch, wire_choice,
};

/// The width of a menu's trigger, in rems.
const MENU_WIDTH: f32 = 15.0;

impl SettingsView {
    pub(super) fn click(
        cx: &mut Context<Self>,
        handler: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> ClickHandler {
        Box::new(cx.listener(move |this, _: &ClickEvent, window, cx| handler(this, window, cx)))
    }

    fn on_choice(id: OptionId, cx: &Context<Self>) -> OnPick {
        let view = cx.entity();
        Rc::new(move |index, window: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| this.set_choice(id, index, window, cx));
        })
    }

    /// The handles of a group of choices, by the group's element id.
    pub(super) fn choice_focus(&mut self, id: &str, count: usize, cx: &App) -> Vec<FocusHandle> {
        (0..count)
            .map(|index| self.control_handle(format!("{id}-{index}"), cx))
            .collect()
    }

    pub(super) fn draw_control(
        &mut self,
        option: &'static OptionSpec,
        query: &Query,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = OxideTheme::read(cx).palette;
        let id = option.id;
        let element_id = SharedString::from(format!("settings-{id:?}"));
        match option.control {
            Control::Switch => {
                let view = cx.entity();
                switch(
                    p,
                    element_id,
                    option.label,
                    self.switch_value(id, cx),
                    move |on, window, cx| {
                        view.update(cx, |this, cx| this.set_switch(id, on, window, cx));
                    },
                )
            }
            Control::Choice(choices) if choices.len() <= MAX_SIDE_BY_SIDE => {
                let focus = self.choice_focus(&element_id, choices.len(), cx);
                let selected = self.choice_value(id, cx);
                let on_pick = Self::on_choice(id, cx);
                if id == OptionId::Theme {
                    draw_themes(p, choices, selected, &focus, query, &on_pick, window, cx)
                } else {
                    choice_group(
                        p,
                        element_id,
                        option.label,
                        choices,
                        selected,
                        &focus,
                        query,
                        &on_pick,
                        window,
                        cx,
                    )
                }
            }
            Control::Choice(_) | Control::Shell => {
                let menu = &self.menus[&id];
                div()
                    .w(rems(MENU_WIDTH))
                    .max_w_full()
                    .child(
                        Select::new(menu)
                            .id(element_id)
                            .small()
                            .accessibility_label(option.label)
                            .placeholder(if option.control == Control::Shell {
                                "System default"
                            } else {
                                "Custom"
                            }),
                    )
                    .into_any_element()
            }
            Control::DescribedChoice {
                labels,
                explanations,
            } => {
                let focus = self.choice_focus(&element_id, labels.len(), cx);
                let selected = self.choice_value(id, cx);
                let on_pick = Self::on_choice(id, cx);
                draw_described(
                    p,
                    option,
                    labels.iter().zip(explanations),
                    selected,
                    &focus,
                    query,
                    &on_pick,
                    window,
                    cx,
                )
            }
            Control::Font(role) => self.draw_font_control(option, role, window, cx),
            Control::Number => h_flex()
                .gap(rems(0.5))
                .child(text_field(
                    "settings-SshUpload",
                    option.label,
                    self.terminal.upload_limit(),
                    Some(6.0),
                ))
                .child(note_text(p, "MiB"))
                .into_any_element(),
            Control::Block => div().into_any_element(),
        }
    }

    /// The button that puts one option back to its default. It goes away with the change, so the
    /// focus moves on to the option's control.
    pub(super) fn draw_reset(
        &mut self,
        option: &'static OptionSpec,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = option.id;
        let default = self.default_text(id);
        self.reset_button(
            format!("settings-reset-{id:?}"),
            format!("Reset {} to {default}", option.label),
            format!("Reset to {default}"),
            move |this, window, cx| {
                this.reset(id, window, cx);
                let visible = match option.control {
                    Control::Choice(choices) => choices.len() <= MAX_SIDE_BY_SIDE,
                    Control::DescribedChoice { .. } => true,
                    _ => false,
                };
                if visible && let Some(index) = this.choice_value(id, cx) {
                    this.control_handle(format!("settings-{id:?}-{index}"), cx)
                        .focus(window, cx);
                }
            },
            cx,
        )
    }

    /// An icon button that undoes a change. `name` is for screen readers, `tooltip` for the pointer.
    /// If it holds the focus, the control after it takes it before `reset` runs.
    pub(super) fn reset_button(
        &mut self,
        id: String,
        name: String,
        tooltip: String,
        reset: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(id);
        let focus = self.control_handle(id.clone(), cx).tab_stop(true);
        let held = focus.clone();
        Button::new(id)
            .ghost()
            .small()
            .icon(Icon::new(LucideIcon::RotateCcw))
            .track_focus(&focus)
            .accessibility_label(name)
            .tooltip(tooltip)
            .on_click(cx.listener(move |this, _, window, cx| {
                if held.is_focused(window) {
                    window.focus_next(cx);
                }
                reset(this, window, cx);
            }))
            .into_any_element()
    }
}

/// The preview of a theme: its editor colors, or half dark and half light for System.
fn swatch(index: usize) -> AnyElement {
    let sample = |color| {
        div()
            .flex_1()
            .text_size(rems(0.9375))
            .font_weight(FontWeight::SEMIBOLD)
            .font_family(SharedString::from(DEFAULT_MONO_FONT))
            .text_color(color)
            .child("Aa")
    };
    let dots = |palette: &OxidePalette| {
        h_flex().gap(rems(0.25)).children([4, 2].map(|ansi| {
            div()
                .size(rems(0.625))
                .rounded_full()
                .bg(palette.terminal_ansi[ansi])
        }))
    };
    let frame = h_flex()
        .h(rems(3.625))
        .overflow_hidden()
        .rounded(rems(0.375))
        .border_1()
        .border_color(gpui_kit::hsla(0.0, 0.0, 0.5, 0.3));
    let (dark, light) = (OxidePalette::dark(), OxidePalette::light());
    let half = |palette: &OxidePalette| {
        h_flex()
            .flex_1()
            .h_full()
            .p(rems(0.5))
            .items_end()
            .bg(palette.editor_bg)
    };
    match index {
        0 | 1 => {
            let palette = if index == 0 { dark } else { light };
            frame.child(
                half(&palette)
                    .child(sample(palette.editor_fg))
                    .child(dots(&palette)),
            )
        }
        _ => frame
            .child(half(&dark).child(sample(dark.editor_fg)))
            .child(half(&light).justify_end().child(dots(&light))),
    }
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn draw_themes(
    p: OxidePalette,
    names: &'static [&'static str],
    selected: Option<usize>,
    focus: &[FocusHandle],
    query: &Query,
    on_pick: &OnPick,
    window: &Window,
    cx: &App,
) -> AnyElement {
    h_flex()
        .id("settings-Theme")
        .test_support()
        .role(Role::RadioGroup)
        .aria_label("Theme")
        .w_full()
        .gap(rems(0.75))
        .children(names.iter().enumerate().map(|(index, name)| {
            let picked = selected == Some(index);
            let card = v_flex()
                .id(SharedString::from(format!("settings-Theme-{index}")))
                .test_support()
                .flex_1()
                .min_w_0()
                .gap(rems(0.375))
                .p(rems(0.375))
                .rounded(rems(0.625))
                .border_2()
                .border_color(if picked { p.text_accent } else { p.border })
                .when(!picked, |card| {
                    card.hover(move |style| {
                        style.bg(p.element_hover).border_color(p.element_border)
                    })
                })
                .active(move |style| style.bg(p.element_active))
                .child(swatch(index))
                .child(
                    h_flex()
                        .px(rems(0.125))
                        .min_h(rems(1.25))
                        .justify_between()
                        .text_size(rems(0.75))
                        .line_height(relative(1.4))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child(highlighted(p, *name, query))
                        .when(picked, |line| {
                            line.child(
                                Icon::new(IconName::Check)
                                    .size(rems(0.75))
                                    .text_color(p.text_accent),
                            )
                        }),
                );
            wire_choice(
                card,
                index,
                focus,
                selected,
                SharedString::from(*name),
                on_pick,
            )
            .when(focus_shows(&focus[index], window), |card| {
                card.focus_ring_style(window, cx)
            })
        }))
        .into_any_element()
}

/// Choices one under the other, each with what it does. The picked one is marked by its border
/// and a check.
#[allow(clippy::too_many_arguments)]
fn draw_described<'a>(
    p: OxidePalette,
    option: &OptionSpec,
    choices: impl Iterator<Item = (&'a &'static str, &'a &'static str)>,
    selected: Option<usize>,
    focus: &[FocusHandle],
    query: &Query,
    on_pick: &OnPick,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let id = option.id;
    let group = SharedString::from(format!("settings-{id:?}"));
    v_flex()
        .id(group.clone())
        .test_support()
        .role(Role::RadioGroup)
        .aria_label(option.label)
        .w_full()
        .gap(rems(0.375))
        .children(choices.enumerate().map(|(index, (name, explanation))| {
            let picked = selected == Some(index);
            let explanation_id = SharedString::from(format!("settings-explanation-{id:?}-{index}"));
            let card = h_flex()
                .id(SharedString::from(format!("{group}-{index}")))
                .test_support()
                .w_full()
                .gap(rems(0.75))
                .px(rems(0.625))
                .py(rems(0.375))
                .items_center()
                .rounded(rems(0.5))
                .border_2()
                .border_color(if picked { p.text_accent } else { p.border })
                .when(!picked, |card| {
                    card.hover(move |style| {
                        style.bg(p.element_hover).border_color(p.element_border)
                    })
                })
                .active(move |style| style.bg(p.element_active))
                .aria_description(*explanation)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(rems(0.75))
                                .line_height(relative(1.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text)
                                .child(highlighted(p, *name, query)),
                        )
                        .child(
                            div()
                                .id(explanation_id)
                                .test_support()
                                .role(Role::Label)
                                .aria_label(*explanation)
                                .child(note_text(p, highlighted(p, *explanation, query))),
                        ),
                )
                // Kept in place when not picked, so no text moves.
                .child(div().flex_none().size(rems(0.75)).when(picked, |mark| {
                    mark.child(
                        Icon::new(IconName::Check)
                            .size(rems(0.75))
                            .text_color(p.text_accent),
                    )
                }));
            wire_choice(
                card,
                index,
                focus,
                selected,
                SharedString::from(*name),
                on_pick,
            )
            .when(focus_shows(&focus[index], window), |card| {
                card.focus_ring_style(window, cx)
            })
        }))
        .into_any_element()
}
