//! Drawing the new issue form and the template chooser.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::select::Select;
use gpui_kit::component::{
    Disableable as _, Icon, IconName, Sizable as _, Size, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, FocusHandle, InteractiveElement as _, IntoElement as _, KeyDownEvent,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, px,
};
use oxide_core::{FormAnswer, FormElement, GithubTarget, IssueTemplateSet, PullRequestLabel};

use super::IssuesSurface;
use super::compose::{AnswerInput, template_name};
use crate::issues::model::compose::IssueField;
use crate::widgets::create_form::{
    ChoiceRowProps, CreateFooterProps, CreateHeaderProps, CreateNavProps, FOOTER_BUTTON_HEIGHT,
    FieldProps, choice_focus_key, field_name, known_repository, render_card, render_choice_row,
    render_create_fields, render_create_footer, render_create_header, render_create_nav,
    render_field, render_repository, set_chosen,
};
use crate::widgets::markdown_editor::{MarkdownEditorProps, render_markdown_editor};
use crate::widgets::people::{PeopleCardProps, render_people_card};
use crate::widgets::state_badge::{CARD_ROW_HEIGHT, render_state_badge};
use crate::widgets::timeline::github_markdown_link_handler;
use oxide_ui::assets::LucideIcon;
use oxide_ui::links::open_external_link;
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::is_mod_key;
use oxide_ui::widgets::loading::{ButtonLoadingExt as _, render_templates_skeleton};
use oxide_ui::widgets::markdown::{MarkdownContext, render_markdown};

const REQUIRED_ANSWER: &str = "This answer is required.";

impl IssuesSurface {
    pub(super) fn render_create(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let chooser = self.model.compose.shows_chooser();
        let ready = !chooser || self.model.compose.templates.is_some();
        if ready
            && let Some(focus) = self.pending_create_focus.take()
            && focus.applies(&self.focus_handle, window, cx)
        {
            if chooser {
                self.focus_first_template(window, cx);
            } else {
                self.focus_create_title(window, cx);
            }
        }
        let nav = render_create_nav(
            CreateNavProps {
                back_id: "issue-create-back",
                back_label: "Issues",
                title: "New issue",
                sending: self.model.is_creating(),
            },
            cx.listener(|this, _, window, cx| this.leave_create(window, cx)),
            cx,
        );
        let repository = known_repository(
            self.model.target.as_ref(),
            self.model.candidates.as_deref(),
            self.model.list.issues.first().map(|i| i.url.as_str()),
        );
        let root = v_flex()
            .id("issues-surface")
            .test_support()
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let m = &ev.keystroke.modifiers;
                if ev.keystroke.key == "enter" && is_mod_key(m) && !m.alt {
                    this.submit_create(window, cx);
                    cx.stop_propagation();
                }
            }))
            // A closed select would open on this shortcut instead.
            .capture_action(cx.listener(
                |this, confirm: &gpui_kit::base::actions::Confirm, window, cx| {
                    if confirm.secondary {
                        this.submit_create(window, cx);
                        cx.stop_propagation();
                    }
                },
            ))
            // An open menu closes on its own Escape; only a field of the form leaves it here.
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Escape, window, cx| {
                    if this.is_create_text_focused(window, cx) {
                        this.escape_create(window, cx);
                    } else {
                        cx.propagate();
                    }
                }),
            )
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" && !ev.keystroke.modifiers.modified() {
                    this.escape_create(window, cx);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .bg(palette.background)
            .child(nav);

        if chooser {
            root.child(self.render_chooser_header(&repository, cx))
                .child(match self.model.compose.templates.clone() {
                    Some(templates) => self.render_chooser(templates, window, cx),
                    None => render_templates_skeleton("issues", cx),
                })
                .into_any_element()
        } else {
            root.children(self.render_create_form(&repository, window, cx))
                .into_any_element()
        }
    }

    fn focus_first_template(&self, window: &mut Window, cx: &mut Context<Self>) {
        let has_templates = self
            .model
            .compose
            .templates
            .as_ref()
            .is_some_and(|set| !set.templates.is_empty());
        let first: SharedString = if has_templates {
            "issue-tpl-0"
        } else {
            "issue-tpl-blank"
        }
        .into();
        // The handle the row draws itself with, made here when the row was not drawn yet.
        let handle: FocusHandle = window
            .use_keyed_state(choice_focus_key(&first), cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        handle.focus(window, cx);
    }

    fn render_chooser_header(&self, repository: &str, cx: &mut Context<Self>) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let started = self.model.compose.chosen_template.is_some();
        v_flex()
            .id("issue-create-header")
            .test_support()
            .w_full()
            .flex_shrink_0()
            .px_3()
            .pt_3()
            .pb_2()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .h(px(CARD_ROW_HEIGHT))
                    .gap_2()
                    .items_center()
                    .child(render_state_badge(
                        "issue-create-badge".into(),
                        Icon::new(LucideIcon::CircleDot),
                        "New".into(),
                        palette.element,
                        palette.text_muted,
                        false,
                    ))
                    .child(render_repository("issue-create", repository, cx)),
            )
            .child(
                div()
                    .w_full()
                    .text_base()
                    .font_semibold()
                    .text_color(palette.text_bright)
                    .child("Choose a template"),
            )
            .when(started, |col| {
                col.child(
                    h_flex().w_full().child(
                        Button::new("issue-tpl-keep")
                            .outline()
                            .xsmall()
                            .label("Keep current template")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.escape_create(window, cx);
                            })),
                    ),
                )
            })
            .into_any_element()
    }

    fn render_chooser(
        &self,
        set: IssueTemplateSet,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut rows = Vec::new();
        for (idx, template) in set.templates.into_iter().enumerate() {
            let surface = cx.entity();
            rows.push(render_choice_row(
                ChoiceRowProps {
                    id: format!("issue-tpl-{idx}").into(),
                    name: template.name.clone().into(),
                    description: template.description.clone().into(),
                    note: None,
                    icon: LucideIcon::CircleDot,
                    leads_to: IconName::ChevronRight,
                    first: idx == 0,
                },
                Rc::new(move |window, cx| {
                    let template = template.clone();
                    surface.update(cx, |this, cx| {
                        this.select_template(Some(template), window, cx);
                    });
                }),
                window,
                cx,
            ));
        }
        let surface = cx.entity();
        rows.push(render_choice_row(
            ChoiceRowProps {
                id: "issue-tpl-blank".into(),
                name: "Blank issue".into(),
                description: "Create a new issue from scratch".into(),
                note: (!set.blank_issues_enabled).then_some("Maintainers only"),
                icon: LucideIcon::Circle,
                leads_to: IconName::ChevronRight,
                first: rows.is_empty(),
            },
            Rc::new(move |window, cx| {
                surface.update(cx, |this, cx| this.select_template(None, window, cx));
            }),
            window,
            cx,
        ));
        for (idx, link) in set.contact_links.into_iter().enumerate() {
            let url = link.url;
            rows.push(render_choice_row(
                ChoiceRowProps {
                    id: format!("issue-contact-{idx}").into(),
                    name: link.name.into(),
                    description: link.about.into(),
                    note: None,
                    icon: LucideIcon::Link,
                    leads_to: IconName::ExternalLink,
                    first: false,
                },
                Rc::new(move |window, cx| open_external_link(&url, window, cx)),
                window,
                cx,
            ));
        }
        let card = render_card(rows, cx);
        oxide_ui::widgets::wire_vertical_arrow_focus_nav(
            div().flex().flex_col().flex_1().min_h_0().w_full(),
        )
        .child(render_create_fields(
            "issue-tpl-scroll",
            &self.create_scroll,
            vec![card],
        ))
        .into_any_element()
    }

    /// The header, the fields and the bottom bar.
    fn render_create_form(
        &self,
        repository: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(form) = &self.create else {
            return Vec::new();
        };
        let compose = &self.model.compose;
        let sending = self.model.is_creating();
        let title_value = form.title.read(cx).value().to_string();
        let template = compose.chosen_template.as_ref().and_then(|t| t.as_ref());

        let header = render_create_header(
            CreateHeaderProps {
                id_prefix: "issue-create",
                icon: LucideIcon::CircleDot,
                draft: false,
                repository,
                title: &form.title,
                title_missing: compose.is_flagged(&IssueField::Title, &title_value),
                context: compose
                    .has_choice()
                    .then(|| self.render_template_row(template_name(template), sending, cx)),
            },
            cx,
        );

        let target = self.model.target.as_ref();
        let slug = Some(repository).filter(|slug| !slug.is_empty());
        let on_open_reference = Arc::clone(&self.timeline_callbacks(cx).on_open_reference);
        let md = || MarkdownContext {
            project_id: target.and_then(|t| match t {
                GithubTarget::Project(id) => Some(*id),
                GithubTarget::RemoteRepo(_) => None,
            }),
            repo_slug: slug,
            signed_images: &[],
            text_views: Some(Rc::clone(&self.markdown_views)),
            on_link_click: Some(github_markdown_link_handler(
                slug,
                Arc::clone(&on_open_reference),
            )),
        };

        let mut fields = Vec::new();
        if let Some(reason) = &compose.templates_error {
            fields.push(self.render_templates_notice(reason, cx));
        }
        if let Some(questions) = template.and_then(|t| t.form.as_ref()) {
            for (idx, question) in questions.iter().enumerate() {
                fields.push(self.render_question(idx, question, &title_value, &md(), window, cx));
            }
        } else {
            let surface = cx.entity();
            let editor = render_markdown_editor(
                MarkdownEditorProps {
                    id_prefix: "issue-create-md",
                    label: "Description",
                    textarea: &form.body,
                    preview_active: form.preview,
                    disabled: sending,
                    md: md(),
                    on_toggle_preview: Arc::new(move |preview, _, cx| {
                        surface.update(cx, |this, cx| {
                            if let Some(form) = &mut this.create {
                                form.preview = preview;
                            }
                            cx.notify();
                        });
                    }),
                    on_submit: None,
                },
                cx,
            );
            fields.push(render_field(
                FieldProps {
                    label: "Description",
                    required: false,
                    description: "",
                    error: None,
                },
                editor,
                cx,
            ));
        }
        fields.push(self.render_create_people(sending, cx));

        let create = Button::new("issue-create-submit")
            .primary()
            .small()
            .w_full()
            .h(px(FOOTER_BUTTON_HEIGHT))
            .disabled(sending)
            .material_loading(
                "issue-create-submit-spinner",
                sending,
                None,
                if sending {
                    "Creating…"
                } else {
                    "Create issue"
                },
                Size::Small,
            )
            .on_click(cx.listener(|this, _, window, cx| this.submit_create(window, cx)))
            .into_any_element();
        let footer = render_create_footer(
            CreateFooterProps {
                id_prefix: "issue-create",
                sending,
                error: compose.send_error.clone(),
                blocked: None,
                create,
            },
            cx.listener(|this, _, window, cx| this.discard_create(window, cx)),
            cx,
        );
        vec![
            header,
            render_create_fields("issue-create-scroll", &self.create_scroll, fields),
            footer,
        ]
    }

    /// The template the form started from, where the detail shows the labels.
    fn render_template_row(&self, name: &str, sending: bool, cx: &mut Context<Self>) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        h_flex()
            .w_full()
            .min_h(px(CARD_ROW_HEIGHT))
            .gap_2()
            .items_center()
            .child(
                div()
                    .id("issue-create-template")
                    .test_support()
                    .min_w_0()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(name.to_string()),
            )
            .child(
                Button::new("issue-create-change-template")
                    .outline()
                    .xsmall()
                    .flex_shrink_0()
                    .label("Change template")
                    .disabled(sending)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.model.compose.change_template();
                        this.pending_create_focus =
                            Some(crate::widgets::create_form::SurfaceFocus::Take);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn render_templates_notice(&self, reason: &str, cx: &mut Context<Self>) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let loading = self.model.compose.templates_loading;
        let row = h_flex()
            .id("issue-create-templates-notice")
            .test_support()
            .w_full()
            .px_3()
            .py_2()
            .gap_2p5()
            .items_start()
            .child(
                Icon::new(LucideIcon::TriangleAlert)
                    .size(px(16.0))
                    .flex_shrink_0()
                    .text_color(palette.warning),
            )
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
                            .child("Couldn't read this repository's templates"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(reason.to_string()),
                    ),
            )
            .child(
                Button::new("issue-create-templates-retry")
                    .outline()
                    .xsmall()
                    .flex_shrink_0()
                    .material_loading(
                        "issue-create-templates-spinner",
                        loading,
                        None,
                        "Retry",
                        Size::XSmall,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.retry_templates(cx))),
            )
            .into_any_element();
        render_card(vec![row], cx)
    }

    fn render_create_people(&self, sending: bool, cx: &mut Context<Self>) -> AnyElement {
        let compose = &self.model.compose;
        let candidates = self.model.candidates.as_ref();
        let labels: Vec<PullRequestLabel> = compose
            .labels
            .iter()
            .map(|name| {
                candidates
                    .and_then(|c| c.labels.iter().find(|l| &l.name == name).cloned())
                    .unwrap_or_else(|| PullRequestLabel {
                        name: name.clone(),
                        color: String::new(),
                    })
            })
            .collect();
        let on_assignee = cx.entity();
        let on_label = cx.entity();
        render_people_card(
            PeopleCardProps {
                id_prefix: "issue-create",
                target: self.model.target.clone(),
                editable: !sending,
                busy: false,
                converting_to_draft: false,
                assigning_self: false,
                viewer: candidates.map_or("", |c| c.viewer.as_str()),
                author: "",
                assignees: &compose.assignees,
                labels: &labels,
                reviewers: None,
                show_convert_to_draft: false,
                candidates,
                reviewer_filter: None,
                assignee_filter: &self.assignee_filter_input,
                label_filter: &self.label_filter_input,
                on_toggle_reviewer: None,
                on_toggle_assignee: Rc::new(move |user, add, cx| {
                    on_assignee.update(cx, |this, cx| {
                        set_chosen(&mut this.model.compose.assignees, user, add);
                        cx.notify();
                    });
                }),
                on_toggle_label: Rc::new(move |label, add, cx| {
                    on_label.update(cx, |this, cx| {
                        set_chosen(&mut this.model.compose.labels, label, add);
                        cx.notify();
                    });
                }),
                on_convert_to_draft: None,
            },
            cx,
        )
    }

    /// One question of a form template, or its explanatory text.
    fn render_question(
        &self,
        idx: usize,
        question: &FormElement,
        title: &str,
        md: &MarkdownContext<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let compose = &self.model.compose;
        let input_of = |id: &str| self.create.as_ref().and_then(|f| f.answers.get(id));
        let error_of = |id: &str| {
            compose
                .is_flagged(&IssueField::Answer(id.to_string()), title)
                .then(|| (format!("issue-form-error-{idx}"), REQUIRED_ANSWER))
        };
        match question {
            FormElement::Markdown { value } => render_markdown(
                SharedString::from(format!("issue-form-md-{idx}")),
                value,
                md,
                cx,
            ),
            FormElement::Input {
                id,
                label,
                description,
                required,
                ..
            }
            | FormElement::Textarea {
                id,
                label,
                description,
                required,
                ..
            } => {
                let name = field_name(label, *required);
                let control = match input_of(id) {
                    Some(AnswerInput::Line(input)) => Input::new(input)
                        .id(SharedString::from(format!("issue-form-input-{idx}")))
                        .aria_label(name)
                        .small()
                        .into_any_element(),
                    Some(AnswerInput::Text(input)) => Textarea::new(input)
                        .accessibility_id(format!("issue-form-text-{idx}"))
                        .aria_label(name)
                        .small()
                        .into_any_element(),
                    _ => div().into_any_element(),
                };
                render_field(
                    FieldProps {
                        label,
                        required: *required,
                        description,
                        error: error_of(id),
                    },
                    control,
                    cx,
                )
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
                let control = match input_of(id) {
                    Some(AnswerInput::Choice(select)) if !multiple => Select::new(select)
                        .id(SharedString::from(format!("issue-form-dd-{idx}")))
                        .accessibility_label(field_name(label, *required))
                        .placeholder("Choose one")
                        .cleanable(!required)
                        .small()
                        .into_any_element(),
                    group => {
                        let chosen = match compose.answers.get(id) {
                            Some(FormAnswer::Multi(chosen)) => chosen.clone(),
                            _ => Vec::new(),
                        };
                        let boxes = options.iter().enumerate().map(|(opt_idx, option)| {
                            let question = id.clone();
                            let picked = option.clone();
                            let options = options.clone();
                            Checkbox::new(SharedString::from(format!(
                                "issue-form-dd-{idx}-{opt_idx}"
                            )))
                            .small()
                            .checked(chosen.contains(option))
                            .label(option.clone())
                            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                let mut chosen = match this.model.compose.answers.get(&question) {
                                    Some(FormAnswer::Multi(chosen)) => chosen.clone(),
                                    _ => Vec::new(),
                                };
                                set_chosen(&mut chosen, picked.clone(), *on);
                                // In the order of the template, however they were ticked.
                                chosen.sort_by_key(|c| options.iter().position(|o| o == c));
                                this.answer(&question, FormAnswer::Multi(chosen), cx);
                            }))
                            .into_any_element()
                        });
                        render_check_group(
                            group,
                            idx,
                            field_name(label, *required),
                            boxes.collect(),
                            window,
                            cx,
                        )
                    }
                };
                render_field(
                    FieldProps {
                        label,
                        required: *required,
                        description,
                        error: error_of(id),
                    },
                    control,
                    cx,
                )
            }
            FormElement::Checkboxes {
                id,
                label,
                description,
                options,
            } => {
                let checks = match compose.answers.get(id) {
                    Some(FormAnswer::Checks(checks)) => checks.clone(),
                    _ => Vec::new(),
                };
                let count = options.len();
                let boxes = options.iter().enumerate().map(|(opt_idx, option)| {
                    let question = id.clone();
                    Checkbox::new(SharedString::from(format!("issue-form-cb-{idx}-{opt_idx}")))
                        .small()
                        .checked(checks.get(opt_idx).copied().unwrap_or(false))
                        .label(field_name(&option.label, option.required))
                        .on_click(cx.listener(move |this, on: &bool, _, cx| {
                            let mut checks = match this.model.compose.answers.get(&question) {
                                Some(FormAnswer::Checks(checks)) => checks.clone(),
                                _ => Vec::new(),
                            };
                            checks.resize(count, false);
                            checks[opt_idx] = *on;
                            this.answer(&question, FormAnswer::Checks(checks), cx);
                        }))
                        .into_any_element()
                });
                let control = render_check_group(
                    input_of(id),
                    idx,
                    field_name(label, false),
                    boxes.collect(),
                    window,
                    cx,
                );
                render_field(
                    FieldProps {
                        label,
                        required: false,
                        description,
                        error: error_of(id).map(|(id, _)| (id, "Tick every required box.")),
                    },
                    control,
                    cx,
                )
            }
        }
    }
}

fn render_check_group(
    input: Option<&AnswerInput>,
    idx: usize,
    name: impl Into<SharedString>,
    boxes: Vec<AnyElement>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if let Some(AnswerInput::Group(handle)) = input
        && handle.is_focused(window)
    {
        // Tab only reaches what has been drawn, and the form may be scrolling to this group now.
        let handle = handle.clone();
        window.defer(cx, move |window, cx| {
            if handle.is_focused(window) {
                window.focus_next(cx);
            }
        });
    }
    v_flex()
        .id(SharedString::from(format!("issue-form-group-{idx}")))
        .role(gpui_kit::Role::Group)
        .aria_label(name)
        .w_full()
        .gap_1p5()
        .when_some(input, |group, input| match input {
            AnswerInput::Group(handle) => group.track_focus(handle),
            _ => group,
        })
        .children(boxes)
        .into_any_element()
}
