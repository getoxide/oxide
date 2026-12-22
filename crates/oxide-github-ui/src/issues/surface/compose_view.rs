//! Drawing the new issue form and the template chooser.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, Size, StyledExt as _, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div,
    px,
};
use oxide_core::{FormAnswer, FormElement, PullRequestLabel};

use super::IssuesSurface;
use super::look::{IssuePhase, render_issue_state_icon};
use crate::issues::model::IssuesMode;
use crate::widgets::markdown_editor::{MarkdownEditorProps, render_markdown_editor};
use crate::widgets::people::{PeopleCardProps, render_people_card};
use oxide_ui::assets::LucideIcon;
use oxide_ui::links::open_external_link;
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::loading::{ButtonLoadingExt as _, render_templates_skeleton};
use oxide_ui::widgets::markdown::{MarkdownContext, render_markdown};

impl IssuesSurface {
    pub(super) fn render_create(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let radius = cx.theme().radius;
        let palette = OxideTheme::read(cx).palette;
        let target = self.model.target.as_ref();
        let md_ctx = MarkdownContext {
            project_id: target.and_then(|t| match t {
                oxide_core::GithubTarget::Project(id) => Some(*id),
                oxide_core::GithubTarget::RemoteRepo(_) => None,
            }),
            repo_slug: None,
            signed_images: &[],
            text_views: None,
            on_link_click: None,
        };

        let Some(chosen_opt) = &self.model.compose.chosen_template else {
            // Template chooser step
            let templates = self.model.compose.templates.clone();
            let first_tpl_focus = window
                .use_keyed_state("issue-tpl-focus-0", cx, |_, cx| {
                    cx.focus_handle().tab_stop(true)
                })
                .read(cx)
                .clone();
            let blank_tpl_focus = window
                .use_keyed_state("issue-tpl-blank-focus", cx, |_, cx| {
                    cx.focus_handle().tab_stop(true)
                })
                .read(cx)
                .clone();
            if let Some(tset) = &templates
                && std::mem::take(&mut self.pending_create_focus)
            {
                if !tset.templates.is_empty() {
                    first_tpl_focus.focus(window, cx);
                } else {
                    blank_tpl_focus.focus(window, cx);
                }
            }
            return v_flex()
                .id("issues-surface")
                .test_support()
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    let m = &ev.keystroke.modifiers;
                    if ev.keystroke.key == "escape"
                        && !m.control
                        && !m.platform
                        && !m.alt
                        && !m.shift
                    {
                        this.model.mode = IssuesMode::List;
                        this.focus_handle.focus(window, cx);
                        cx.notify();
                        cx.stop_propagation();
                    }
                }))
                .size_full()
                .bg(palette.background)
                .child(
                    h_flex()
                        .w_full()
                        .h_9()
                        .px_3()
                        .gap_2()
                        .items_center()
                        .border_b_1()
                        .border_color(palette.border)
                        .child(
                            Button::new("issue-tpl-back")
                                .ghost()
                                .xsmall()
                                .icon(IconName::ArrowLeft)
                                .label("Issues")
                                .cursor_pointer()
                                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                    if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                        this.model.mode = IssuesMode::List;
                                        this.focus_handle.focus(window, cx);
                                        cx.notify();
                                        cx.stop_propagation();
                                    }
                                }))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.model.mode = IssuesMode::List;
                                    this.focus_handle.focus(window, cx);
                                    cx.notify();
                                })),
                        ),
                )
                .child(if let Some(tset) = templates {
                    oxide_ui::widgets::wire_vertical_arrow_focus_nav(
                        v_flex()
                            .id("issue-tpl-scroll")
                            .flex_1()
                            .min_h_0()
                            .p_3()
                            .gap_2()
                            .overflow_y_scrollbar(),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child("Create new issue"),
                    )
                    .children(tset.templates.into_iter().enumerate().map(|(idx, tpl)| {
                        let tpl_pick = tpl.clone();
                        let tpl_pick_key = tpl.clone();
                        let tpl_focus = if idx == 0 {
                            first_tpl_focus.clone()
                        } else {
                            window
                                .use_keyed_state(
                                    SharedString::from(format!("issue-tpl-focus-{idx}")),
                                    cx,
                                    |_, cx| cx.focus_handle().tab_stop(true),
                                )
                                .read(cx)
                                .clone()
                        };
                        let tpl_focused = oxide_ui::widgets::is_keyboard_focus_visible(cx)
                            && tpl_focus.is_focused(window);
                        h_flex()
                            .id(SharedString::from(format!("issue-tpl-{idx}")))
                            .test_support()
                            .track_focus(&tpl_focus)
                            .w_full()
                            .py_2p5()
                            .px_2()
                            .gap_3()
                            .items_center()
                            .justify_between()
                            .rounded(radius)
                            .border_1()
                            .border_color(if tpl_focused {
                                palette.focus_ring
                            } else {
                                palette.border
                            })
                            .when(tpl_focused, |el| el.bg(palette.elevated))
                            .cursor_pointer()
                            .when(!tpl_focused, |el| el.hover(|s| s.bg(palette.elevated)))
                            .active(|s| s.bg(palette.element_active))
                            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                    this.select_template(Some(tpl_pick_key.clone()), window, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_template(Some(tpl_pick.clone()), window, cx);
                            }))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(palette.text_bright)
                                            .child(tpl.name),
                                    )
                                    .when(!tpl.description.is_empty(), |col| {
                                        col.child(
                                            div()
                                                .text_xs()
                                                .text_color(palette.text_muted)
                                                .child(tpl.description),
                                        )
                                    }),
                            )
                            .child(
                                Icon::new(LucideIcon::ArrowRight)
                                    .xsmall()
                                    .text_color(palette.text_muted),
                            )
                    }))
                    .child({
                        let blank_focused = oxide_ui::widgets::is_keyboard_focus_visible(cx)
                            && blank_tpl_focus.is_focused(window);
                        h_flex()
                            .id("issue-tpl-blank")
                            .test_support()
                            .track_focus(&blank_tpl_focus)
                            .w_full()
                            .py_2p5()
                            .px_2()
                            .gap_3()
                            .items_center()
                            .justify_between()
                            .rounded(radius)
                            .border_1()
                            .border_color(if blank_focused {
                                palette.focus_ring
                            } else {
                                palette.border
                            })
                            .when(blank_focused, |el| el.bg(palette.elevated))
                            .cursor_pointer()
                            .when(!blank_focused, |el| el.hover(|s| s.bg(palette.elevated)))
                            .active(|s| s.bg(palette.element_active))
                            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                    this.select_template(None, window, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.select_template(None, window, cx);
                            }))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.0))
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(palette.text_bright)
                                                    .child("Blank issue"),
                                            )
                                            .when(!tset.blank_issues_enabled, |row| {
                                                row.child(
                                                    div()
                                                        .px_1p5()
                                                        .rounded_full()
                                                        .border_1()
                                                        .border_color(palette.element_border)
                                                        .text_size(px(10.5))
                                                        .text_color(palette.text_muted)
                                                        .child("Maintainers only"),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.text_muted)
                                            .child("Create a new issue from scratch"),
                                    ),
                            )
                            .child(
                                Icon::new(LucideIcon::ArrowRight)
                                    .xsmall()
                                    .text_color(palette.text_muted),
                            )
                    })
                    .children(
                        tset.contact_links
                            .into_iter()
                            .enumerate()
                            .map(|(idx, link)| {
                                let url = link.url.clone();
                                h_flex()
                                    .id(SharedString::from(format!("issue-contact-{idx}")))
                                    .w_full()
                                    .py_2p5()
                                    .px_2()
                                    .gap_3()
                                    .items_center()
                                    .justify_between()
                                    .rounded(radius)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(palette.elevated))
                                    .active(|s| s.bg(palette.element_active))
                                    .on_click(move |_, window, cx| {
                                        open_external_link(&url, window, cx);
                                    })
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(palette.text_bright)
                                                    .child(link.name),
                                            )
                                            .when(!link.about.is_empty(), |col| {
                                                col.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(palette.text_muted)
                                                        .child(link.about),
                                                )
                                            }),
                                    )
                                    .child(
                                        Icon::new(IconName::ExternalLink)
                                            .xsmall()
                                            .text_color(palette.text_muted),
                                    )
                            }),
                    )
                    .into_any_element()
                } else {
                    render_templates_skeleton("issues", cx)
                })
                .into_any_element();
        };

        // Issue form step
        if std::mem::take(&mut self.pending_create_focus) {
            self.create_title_input
                .update(cx, |s, cx| s.focus(window, cx));
        }
        let has_templates = self
            .model
            .compose
            .templates
            .as_ref()
            .is_some_and(|t| !t.templates.is_empty() || !t.contact_links.is_empty());
        let heading = chosen_opt
            .as_ref()
            .map(|t| format!("New issue: {}", t.name))
            .unwrap_or_else(|| "New issue".to_string());
        let form_elements = chosen_opt.as_ref().and_then(|t| t.form.as_ref()).cloned();

        let entity_preview = cx.entity();
        let entity_submit = cx.entity();
        let entity_assignee = cx.entity();
        let entity_label = cx.entity();
        let selected_labels_for_card: Vec<PullRequestLabel> = self
            .model
            .compose
            .labels
            .iter()
            .map(|name| {
                self.model
                    .candidates
                    .as_ref()
                    .and_then(|c| c.labels.iter().find(|l| &l.name == name).cloned())
                    .unwrap_or_else(|| PullRequestLabel {
                        name: name.clone(),
                        color: String::new(),
                    })
            })
            .collect();

        v_flex()
            .id("issues-surface")
            .test_support()
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let m = &ev.keystroke.modifiers;
                if ev.keystroke.key == "enter" && oxide_ui::widgets::is_mod_key(m) && !m.alt {
                    this.submit_create(cx);
                    cx.stop_propagation();
                } else if ev.keystroke.key == "escape"
                    && !m.control
                    && !m.platform
                    && !m.alt
                    && !m.shift
                {
                    this.model.mode = IssuesMode::List;
                    this.focus_handle.focus(window, cx);
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(
                |this, _: &gpui_kit::component::input::Escape, window, cx| {
                    this.model.mode = IssuesMode::List;
                    this.focus_handle.focus(window, cx);
                    cx.notify();
                    cx.stop_propagation();
                },
            ))
            .size_full()
            .bg(palette.background)
            .child(
                h_flex()
                    .w_full()
                    .h_9()
                    .px_3()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(palette.border)
                    .child(
                        Button::new("issue-create-back")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowLeft)
                            .label(if has_templates { "Templates" } else { "Issues" })
                            .disabled(self.model.submitting)
                            .when(!self.model.submitting, |b| b.cursor_pointer())
                            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                    if has_templates {
                                        this.model.compose.chosen_template = None;
                                        this.pending_create_focus = true;
                                    } else {
                                        this.model.mode = IssuesMode::List;
                                        this.focus_handle.focus(window, cx);
                                    }
                                    cx.notify();
                                    cx.stop_propagation();
                                }
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if has_templates {
                                    this.model.compose.chosen_template = None;
                                    this.pending_create_focus = true;
                                } else {
                                    this.model.mode = IssuesMode::List;
                                    this.focus_handle.focus(window, cx);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .id("issue-create-scroll")
                    .flex_1()
                    .min_h_0()
                    .p_3()
                    .gap_3()
                    .overflow_y_scrollbar()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(render_issue_state_icon(IssuePhase::Open, 16.0, cx))
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(heading),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child("Add a title *"),
                            )
                            .child(Input::new(&self.create_title_input).small()),
                    )
                    .child(if let Some(elements) = form_elements {
                        self.render_template_form_fields(&elements, &md_ctx, cx)
                    } else {
                        v_flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child("Description"),
                            )
                            .child(render_markdown_editor(
                                MarkdownEditorProps {
                                    id_prefix: "issue-create-md",
                                    textarea: &self.create_body_input,
                                    preview_active: self.create_body_preview,
                                    disabled: self.model.submitting,
                                    md: md_ctx,
                                    on_toggle_preview: Arc::new(move |preview, _, cx| {
                                        entity_preview.update(cx, |this, cx| {
                                            this.create_body_preview = preview;
                                            cx.notify();
                                        });
                                    }),
                                    on_submit: Some(Arc::new(move |_, cx| {
                                        entity_submit.update(cx, |this, cx| {
                                            this.submit_create(cx);
                                        });
                                    })),
                                },
                                cx,
                            ))
                            .into_any_element()
                    })
                    .child(render_people_card(
                        PeopleCardProps {
                            id_prefix: "issue-create",
                            target: target.cloned(),
                            editable: true,
                            busy: self.model.submitting,
                            converting_to_draft: false,
                            assigning_self: false,
                            viewer: "",
                            author: "",
                            assignees: &self.model.compose.assignees,
                            labels: &selected_labels_for_card,
                            reviewers: None,
                            show_convert_to_draft: false,
                            candidates: self.model.candidates.as_ref(),
                            reviewer_filter: None,
                            assignee_filter: &self.assignee_filter_input,
                            label_filter: &self.label_filter_input,
                            on_toggle_reviewer: None,
                            on_toggle_assignee: Rc::new(move |user, add, cx| {
                                entity_assignee.update(cx, |this, cx| {
                                    if add {
                                        if !this.model.compose.assignees.contains(&user) {
                                            this.model.compose.assignees.push(user);
                                        }
                                    } else {
                                        this.model.compose.assignees.retain(|u| u != &user);
                                    }
                                    cx.notify();
                                });
                            }),
                            on_toggle_label: Rc::new(move |lbl, add, cx| {
                                entity_label.update(cx, |this, cx| {
                                    if add {
                                        if !this.model.compose.labels.contains(&lbl) {
                                            this.model.compose.labels.push(lbl);
                                        }
                                    } else {
                                        this.model.compose.labels.retain(|l| l != &lbl);
                                    }
                                    cx.notify();
                                });
                            }),
                            on_convert_to_draft: None,
                        },
                        cx,
                    ))
                    .when_some(self.model.error.clone(), |col, err| {
                        col.child(crate::widgets::error_banner::render_error_banner(
                            err, &palette,
                        ))
                    })
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("issue-create-cancel")
                                    .outline()
                                    .small()
                                    .disabled(self.model.submitting)
                                    .label("Cancel")
                                    .on_key_down(cx.listener(
                                        |this, ev: &KeyDownEvent, window, cx| {
                                            if matches!(
                                                ev.keystroke.key.as_str(),
                                                "enter" | "space"
                                            ) {
                                                this.model.mode = IssuesMode::List;
                                                this.focus_handle.focus(window, cx);
                                                cx.notify();
                                                cx.stop_propagation();
                                            }
                                        },
                                    ))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.model.mode = IssuesMode::List;
                                        this.focus_handle.focus(window, cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("issue-create-submit")
                                    .primary()
                                    .small()
                                    .disabled(self.model.submitting)
                                    .material_loading(
                                        "issue-create-submit-spinner",
                                        self.model.submitting,
                                        None,
                                        if self.model.submitting {
                                            "Creating…"
                                        } else {
                                            "Create issue"
                                        },
                                        Size::Small,
                                    )
                                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                            this.submit_create(cx);
                                            cx.stop_propagation();
                                        }
                                    }))
                                    .on_click(cx.listener(|this, _, _, cx| this.submit_create(cx))),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_template_form_fields(
        &self,
        elements: &[FormElement],
        md_ctx: &MarkdownContext<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let children: Vec<AnyElement> =
            elements
                .iter()
                .enumerate()
                .map(|(idx, el)| match el {
                    FormElement::Markdown { value } => render_markdown(
                        SharedString::from(format!("issue-form-md-{idx}")),
                        value,
                        md_ctx,
                        cx,
                    ),
                    FormElement::Input {
                        id,
                        label,
                        description,
                        required,
                        ..
                    } => {
                        let input = self.form_inputs.get(id).cloned();
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(if *required {
                                        format!("{label} *")
                                    } else {
                                        label.clone()
                                    }),
                            )
                            .when(!description.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(description.clone()),
                                )
                            })
                            .when_some(input, |col, inp| col.child(Input::new(&inp).small()))
                            .into_any_element()
                    }
                    FormElement::Textarea {
                        id,
                        label,
                        description,
                        required,
                        ..
                    } => {
                        let ta = self.form_textareas.get(id).cloned();
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(if *required {
                                        format!("{label} *")
                                    } else {
                                        label.clone()
                                    }),
                            )
                            .when(!description.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(description.clone()),
                                )
                            })
                            .when_some(ta, |col, t| {
                                col.child(gpui_kit::component::input::Textarea::new(&t).small())
                            })
                            .into_any_element()
                    }
                    FormElement::Dropdown {
                        id,
                        label,
                        description,
                        options,
                        multiple,
                        required,
                        ..
                    } => {
                        let answer = self.model.compose.answers.get(id).cloned();
                        let fid = id.clone();
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(if *required {
                                        format!("{label} *")
                                    } else {
                                        label.clone()
                                    }),
                            )
                            .when(!description.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(description.clone()),
                                )
                            })
                            .child(v_flex().gap_1().children(options.iter().enumerate().map(
                                |(opt_idx, opt)| {
                                    let opt_val = opt.clone();
                                    let fid_opt = fid.clone();
                                    let is_multi = *multiple;
                                    let checked = match &answer {
                                        Some(FormAnswer::Multi(v)) => v.contains(&opt_val),
                                        Some(FormAnswer::Text(v)) => v == &opt_val,
                                        _ => false,
                                    };
                                    Checkbox::new(SharedString::from(format!(
                                        "issue-form-dd-{idx}-{opt_idx}"
                                    )))
                                    .checked(checked)
                                    .label(opt.clone())
                                    .on_click(cx.listener(move |this, next: &bool, _, cx| {
                                        if is_multi {
                                            let entry = this
                                                .model
                                                .compose
                                                .answers
                                                .entry(fid_opt.clone())
                                                .or_insert_with(|| FormAnswer::Multi(Vec::new()));
                                            if let FormAnswer::Multi(list) = entry {
                                                if *next {
                                                    if !list.contains(&opt_val) {
                                                        list.push(opt_val.clone());
                                                    }
                                                } else {
                                                    list.retain(|x| x != &opt_val);
                                                }
                                            }
                                        } else {
                                            this.model.compose.answers.insert(
                                                fid_opt.clone(),
                                                FormAnswer::Text(if *next {
                                                    opt_val.clone()
                                                } else {
                                                    String::new()
                                                }),
                                            );
                                        }
                                        cx.notify();
                                    }))
                                },
                            )))
                            .into_any_element()
                    }
                    FormElement::Checkboxes {
                        id,
                        label,
                        description,
                        options,
                    } => {
                        let checks = match self.model.compose.answers.get(id) {
                            Some(FormAnswer::Checks(c)) => c.clone(),
                            _ => vec![false; options.len()],
                        };
                        let fid = id.clone();
                        let len = options.len();
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(label.clone()),
                            )
                            .when(!description.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(description.clone()),
                                )
                            })
                            .child(v_flex().gap_1().children(options.iter().enumerate().map(
                                |(opt_idx, opt)| {
                                    let fid_opt = fid.clone();
                                    let checked = checks.get(opt_idx).copied().unwrap_or(false);
                                    let lbl = if opt.required {
                                        format!("{} *", opt.label)
                                    } else {
                                        opt.label.clone()
                                    };
                                    Checkbox::new(SharedString::from(format!(
                                        "issue-form-cb-{idx}-{opt_idx}"
                                    )))
                                    .checked(checked)
                                    .label(lbl)
                                    .on_click(cx.listener(move |this, next: &bool, _, cx| {
                                        let entry = this
                                            .model
                                            .compose
                                            .answers
                                            .entry(fid_opt.clone())
                                            .or_insert_with(|| {
                                                FormAnswer::Checks(vec![false; len])
                                            });
                                        if let FormAnswer::Checks(vec) = entry {
                                            if vec.len() < len {
                                                vec.resize(len, false);
                                            }
                                            vec[opt_idx] = *next;
                                        }
                                        cx.notify();
                                    }))
                                },
                            )))
                            .into_any_element()
                    }
                })
                .collect();

        v_flex()
            .w_full()
            .gap_3()
            .children(children)
            .into_any_element()
    }
}
