//! GitHub-style Write / Preview Markdown composer with formatting toolbar.

use std::sync::Arc;

use gpui_kit::component::button::{
    Button, ButtonVariants as _, Toggle, ToggleGroup, ToggleVariants as _,
};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement as _, KeyDownEvent,
    ParentElement as _, SharedString, Styled as _, TestSupportExt as _, Window, div, px,
};

use oxide_ui::assets::LucideIcon;
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::markdown::{MarkdownContext, render_markdown};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkdownFormat {
    Heading,
    Bold,
    Italic,
    Quote,
    Code,
    Link,
    Bullets,
    Numbers,
    Tasks,
}

const TOOLBAR_ITEMS: &[(MarkdownFormat, &str, LucideIcon)] = &[
    (MarkdownFormat::Heading, "Heading", LucideIcon::Heading),
    (MarkdownFormat::Bold, "Bold", LucideIcon::Bold),
    (MarkdownFormat::Italic, "Italic", LucideIcon::Italic),
    (MarkdownFormat::Quote, "Quote", LucideIcon::Quote),
    (MarkdownFormat::Code, "Code", LucideIcon::Code),
    (MarkdownFormat::Link, "Link", LucideIcon::Link),
    (MarkdownFormat::Bullets, "Bulleted list", LucideIcon::List),
    (
        MarkdownFormat::Numbers,
        "Numbered list",
        LucideIcon::ListOrdered,
    ),
    (MarkdownFormat::Tasks, "Task list", LucideIcon::ListTodo),
];

/// Appends or wraps `value` with the requested Markdown formatting snippet.
pub fn apply_markdown_format(value: &str, format: MarkdownFormat) -> String {
    let prefix = if value.is_empty() || value.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let inline_sep = if value.is_empty() || value.ends_with([' ', '\n', '\t']) {
        ""
    } else {
        " "
    };
    match format {
        MarkdownFormat::Heading => format!("{value}{prefix}### Heading"),
        MarkdownFormat::Bold => format!("{value}{inline_sep}**bold**"),
        MarkdownFormat::Italic => format!("{value}{inline_sep}*italic*"),
        MarkdownFormat::Quote => format!("{value}{prefix}> quote"),
        MarkdownFormat::Code => format!("{value}{inline_sep}`code`"),
        MarkdownFormat::Link => format!("{value}{inline_sep}[text](url)"),
        MarkdownFormat::Bullets => format!("{value}{prefix}- item"),
        MarkdownFormat::Numbers => format!("{value}{prefix}1. item"),
        MarkdownFormat::Tasks => format!("{value}{prefix}- [ ] task"),
    }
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
                    row.child(
                        h_flex().gap(px(2.0)).items_center().flex_wrap().children(
                            TOOLBAR_ITEMS
                                .iter()
                                .enumerate()
                                .map(|(idx, &(fmt, label, icon))| {
                                    let ta = textarea.clone();
                                    Button::new(SharedString::from(format!(
                                        "{id_prefix}-fmt-{idx}"
                                    )))
                                    .ghost()
                                    .xsmall()
                                    .icon(icon)
                                    .tooltip(label)
                                    .disabled(disabled)
                                    .on_click(
                                        move |_, window, cx| {
                                            ta.update(cx, |state, cx| {
                                                let cur = state.value().to_string();
                                                let next = apply_markdown_format(&cur, fmt);
                                                state.set_value(next, window, cx);
                                                state.focus(window, cx);
                                            });
                                        },
                                    )
                                }),
                        ),
                    )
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
                // Do not toggle `Textarea::disabled(disabled)`: in GPUI Kit 1.0,
                // disabling an input clears its undo/redo history, which would wipe
                // recoverable edits if a submission fails.
                .child(Textarea::new(&textarea).small().aria_label(props.label))
                .into_any_element()
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_markdown_snippets() {
        assert_eq!(
            apply_markdown_format("hello", MarkdownFormat::Bold),
            "hello **bold**"
        );
        assert_eq!(
            apply_markdown_format("hello", MarkdownFormat::Bullets),
            "hello\n- item"
        );
        assert_eq!(
            apply_markdown_format("", MarkdownFormat::Tasks),
            "- [ ] task"
        );
    }
}
