//! GitHub-style Write / Preview Markdown composer with formatting toolbar.

use std::sync::Arc;

use gpui_kit::component::button::{
    Button, ButtonVariants as _, Toggle, ToggleGroup, ToggleVariants as _,
};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, AnyElement, App, Div, Entity, EntityInputHandler as _, InteractiveElement as _,
    IntoElement as _, KeyDownEvent, ParentElement as _, SharedString, Styled as _,
    TestSupportExt as _, Window, div, px,
};

use oxide_ui::assets::LucideIcon;
use oxide_ui::shortcuts::{
    FormatBold, FormatBulletedList, FormatCode, FormatHeading, FormatItalic, FormatLink,
    FormatNumberedList, FormatQuote, FormatTaskList, MARKDOWN_EDITOR_CONTEXT, ShortcutActionId,
    ShortcutsGlobal,
};
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::markdown::{MarkdownContext, render_markdown};

use super::markdown_format::{MarkdownFormat, toggle_format};

/// One formatting command: its toolbar button and its shortcut.
struct FormatCommand {
    format: MarkdownFormat,
    label: &'static str,
    icon: LucideIcon,
    shortcut: ShortcutActionId,
    /// [`on_format`] for the action of `shortcut`.
    listen: fn(Div, &Entity<TextareaState>, MarkdownFormat) -> Div,
}

const FORMAT_COMMANDS: &[FormatCommand] = &[
    FormatCommand {
        format: MarkdownFormat::Heading,
        label: "Heading",
        icon: LucideIcon::Heading,
        shortcut: ShortcutActionId::FormatHeading,
        listen: on_format::<FormatHeading>,
    },
    FormatCommand {
        format: MarkdownFormat::Bold,
        label: "Bold",
        icon: LucideIcon::Bold,
        shortcut: ShortcutActionId::FormatBold,
        listen: on_format::<FormatBold>,
    },
    FormatCommand {
        format: MarkdownFormat::Italic,
        label: "Italic",
        icon: LucideIcon::Italic,
        shortcut: ShortcutActionId::FormatItalic,
        listen: on_format::<FormatItalic>,
    },
    FormatCommand {
        format: MarkdownFormat::Quote,
        label: "Quote",
        icon: LucideIcon::Quote,
        shortcut: ShortcutActionId::FormatQuote,
        listen: on_format::<FormatQuote>,
    },
    FormatCommand {
        format: MarkdownFormat::Code,
        label: "Code",
        icon: LucideIcon::Code,
        shortcut: ShortcutActionId::FormatCode,
        listen: on_format::<FormatCode>,
    },
    FormatCommand {
        format: MarkdownFormat::Link,
        label: "Link",
        icon: LucideIcon::Link,
        shortcut: ShortcutActionId::FormatLink,
        listen: on_format::<FormatLink>,
    },
    FormatCommand {
        format: MarkdownFormat::Bullets,
        label: "Bulleted list",
        icon: LucideIcon::List,
        shortcut: ShortcutActionId::FormatBulletedList,
        listen: on_format::<FormatBulletedList>,
    },
    FormatCommand {
        format: MarkdownFormat::Numbers,
        label: "Numbered list",
        icon: LucideIcon::ListOrdered,
        shortcut: ShortcutActionId::FormatNumberedList,
        listen: on_format::<FormatNumberedList>,
    },
    FormatCommand {
        format: MarkdownFormat::Tasks,
        label: "Task list",
        icon: LucideIcon::ListTodo,
        shortcut: ShortcutActionId::FormatTaskList,
        listen: on_format::<FormatTaskList>,
    },
];

/// Applies `format` at the selection as one undo step, and gives the field the focus.
fn format_selection(
    textarea: &Entity<TextareaState>,
    format: MarkdownFormat,
    window: &mut Window,
    cx: &mut App,
) {
    textarea.update(cx, |state, cx| {
        state.focus(window, cx);
        // An input method is still composing text here: its own edit comes first.
        if state.marked_text_range(window, cx).is_some() {
            return;
        }
        let edit = toggle_format(&state.value(), state.selected_range(), format);
        if !edit.range.is_empty() || !edit.text.is_empty() {
            state.begin_undo_group();
            state.set_selected_range(edit.range, cx);
            state.replace(edit.text, window, cx);
            state.set_selected_range(edit.selection, cx);
            state.end_undo_group();
        } else {
            state.set_selected_range(edit.selection, cx);
        }
    });
}

/// Runs `format` when the field in `el` gets the action `A`.
fn on_format<A: Action>(el: Div, textarea: &Entity<TextareaState>, format: MarkdownFormat) -> Div {
    let textarea = textarea.clone();
    el.on_action(move |_: &A, window, cx| format_selection(&textarea, format, window, cx))
}

fn with_format_actions(el: Div, textarea: &Entity<TextareaState>) -> Div {
    FORMAT_COMMANDS.iter().fold(el, |el, command| {
        (command.listen)(el, textarea, command.format)
    })
}

pub type PreviewToggleCallback = Arc<dyn Fn(bool, &mut Window, &mut App) + Send + Sync>;
pub type SubmitCallback = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

pub struct MarkdownEditorProps<'a> {
    pub id_prefix: &'a str,
    /// What is written in it, for a screen reader.
    pub label: &'static str,
    pub textarea: &'a Entity<TextareaState>,
    pub preview_active: bool,
    pub disabled: bool,
    pub md: MarkdownContext<'a>,
    pub on_toggle_preview: PreviewToggleCallback,
    pub on_submit: Option<SubmitCallback>,
}

/// Renders a GitHub-style Write / Preview Markdown editor box.
pub fn render_markdown_editor(props: MarkdownEditorProps<'_>, cx: &mut App) -> AnyElement {
    let theme = cx.theme();
    let palette = OxideTheme::read(cx).palette;
    let id_prefix = props.id_prefix;
    let preview = props.preview_active;
    let disabled = props.disabled;
    let textarea = props.textarea.clone();
    let value = textarea.read(cx).value().to_string();

    let on_toggle_preview = Arc::clone(&props.on_toggle_preview);
    let on_submit = props.on_submit;

    v_flex()
        .w_full()
        .min_w_0()
        .rounded(theme.radius)
        .border_1()
        .border_color(palette.element_border)
        .bg(palette.background)
        .overflow_hidden()
        .child(
            h_flex()
                .w_full()
                .px_2()
                .py_1()
                .gap_2()
                .justify_between()
                .items_center()
                .flex_wrap()
                .bg(palette.surface)
                .border_b_1()
                .border_color(palette.border)
                .child(
                    ToggleGroup::new(SharedString::from(format!("{id_prefix}-mode-toggle")))
                        .ghost()
                        .xsmall()
                        .single()
                        .accessibility_label("Markdown editor mode")
                        .accessibility_id(format!("{id_prefix}-mode-toggle"))
                        .child(
                            Toggle::new(SharedString::from(format!("{id_prefix}-tab-write")))
                                .label("Write")
                                .checked(!preview),
                        )
                        .child(
                            Toggle::new(SharedString::from(format!("{id_prefix}-tab-preview")))
                                .label("Preview")
                                .checked(preview),
                        )
                        .on_click(move |checks, window, cx| {
                            let next_preview = if checks.first().copied().unwrap_or(false) {
                                false
                            } else if checks.get(1).copied().unwrap_or(false) {
                                true
                            } else {
                                preview
                            };
                            if next_preview != preview {
                                on_toggle_preview(next_preview, window, cx);
                            }
                        }),
                )
                .when(!preview, |row| {
                    row.child(h_flex().gap(px(2.0)).items_center().flex_wrap().children(
                        FORMAT_COMMANDS.iter().enumerate().map(|(idx, command)| {
                            let ta = textarea.clone();
                            let tooltip = cx
                                .global::<ShortcutsGlobal>()
                                .title_with_shortcut(command.label, command.shortcut);
                            let format = command.format;
                            Button::new(SharedString::from(format!("{id_prefix}-fmt-{idx}")))
                                .ghost()
                                .xsmall()
                                .icon(command.icon)
                                .tooltip(tooltip)
                                .disabled(disabled)
                                .on_click(move |_, window, cx| {
                                    format_selection(&ta, format, window, cx);
                                })
                        }),
                    ))
                }),
        )
        .child(if preview {
            div()
                .id(SharedString::from(format!("{id_prefix}-preview-box")))
                .test_support()
                .w_full()
                .min_h(px(72.0))
                .p_2p5()
                .child(if value.trim().is_empty() {
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("Nothing to preview")
                        .into_any_element()
                } else {
                    render_markdown(
                        SharedString::from(format!("{id_prefix}-preview-md")),
                        &value,
                        &props.md,
                        cx,
                    )
                })
                .into_any_element()
        } else {
            div()
                .w_full()
                .min_w_0()
                .p_1p5()
                .key_context(MARKDOWN_EDITOR_CONTEXT)
                .when(!disabled, |el| with_format_actions(el, &textarea))
                .when_some(on_submit, |el, submit| {
                    el.capture_key_down(move |ev: &KeyDownEvent, window, cx| {
                        let m = &ev.keystroke.modifiers;
                        if ev.keystroke.key == "enter" && (m.platform || m.control) {
                            cx.stop_propagation();
                            if !disabled {
                                submit(window, cx);
                            }
                        }
                    })
                })
                .child(
                    Textarea::new(&textarea)
                        .small()
                        .disabled(disabled)
                        .aria_label(props.label),
                )
                .into_any_element()
        })
        .into_any_element()
}
