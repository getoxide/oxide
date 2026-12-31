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

/// The toolbar: each button's format, icon and shortcut.
const TOOLBAR_ITEMS: &[(MarkdownFormat, &str, LucideIcon, ShortcutActionId)] = &[
    (
        MarkdownFormat::Heading,
        "Heading",
        LucideIcon::Heading,
        ShortcutActionId::FormatHeading,
    ),
    (
        MarkdownFormat::Bold,
        "Bold",
        LucideIcon::Bold,
        ShortcutActionId::FormatBold,
    ),
    (
        MarkdownFormat::Italic,
        "Italic",
        LucideIcon::Italic,
        ShortcutActionId::FormatItalic,
    ),
    (
        MarkdownFormat::Quote,
        "Quote",
        LucideIcon::Quote,
        ShortcutActionId::FormatQuote,
    ),
    (
        MarkdownFormat::Code,
        "Code",
        LucideIcon::Code,
        ShortcutActionId::FormatCode,
    ),
    (
        MarkdownFormat::Link,
        "Link",
        LucideIcon::Link,
        ShortcutActionId::FormatLink,
    ),
    (
        MarkdownFormat::Bullets,
        "Bulleted list",
        LucideIcon::List,
        ShortcutActionId::FormatBulletedList,
    ),
    (
        MarkdownFormat::Numbers,
        "Numbered list",
        LucideIcon::ListOrdered,
        ShortcutActionId::FormatNumberedList,
    ),
    (
        MarkdownFormat::Tasks,
        "Task list",
        LucideIcon::ListTodo,
        ShortcutActionId::FormatTaskList,
    ),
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
    let el = on_format::<FormatHeading>(el, textarea, MarkdownFormat::Heading);
    let el = on_format::<FormatBold>(el, textarea, MarkdownFormat::Bold);
    let el = on_format::<FormatItalic>(el, textarea, MarkdownFormat::Italic);
    let el = on_format::<FormatQuote>(el, textarea, MarkdownFormat::Quote);
    let el = on_format::<FormatCode>(el, textarea, MarkdownFormat::Code);
    let el = on_format::<FormatLink>(el, textarea, MarkdownFormat::Link);
    let el = on_format::<FormatBulletedList>(el, textarea, MarkdownFormat::Bullets);
    let el = on_format::<FormatNumberedList>(el, textarea, MarkdownFormat::Numbers);
    on_format::<FormatTaskList>(el, textarea, MarkdownFormat::Tasks)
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
                        TOOLBAR_ITEMS.iter().enumerate().map(
                            |(idx, &(fmt, label, icon, shortcut))| {
                                let ta = textarea.clone();
                                let tooltip = cx
                                    .global::<ShortcutsGlobal>()
                                    .title_with_shortcut(label, shortcut);
                                Button::new(SharedString::from(format!("{id_prefix}-fmt-{idx}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(icon)
                                    .tooltip(tooltip)
                                    .disabled(disabled)
                                    .on_click(move |_, window, cx| {
                                        format_selection(&ta, fmt, window, cx);
                                    })
                            },
                        ),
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
