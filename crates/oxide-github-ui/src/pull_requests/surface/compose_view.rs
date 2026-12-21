//! Drawing of the new pull request form.

use super::*;

impl PullRequestsSurface {
    pub(super) fn render_create(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let draft = self.model.draft.clone();
        let heads = draft.as_ref().map(|d| d.heads.clone()).unwrap_or_default();
        let protected = draft.as_ref().is_some_and(|d| d.protected);
        let bases = self.model.base_branches.clone();
        let md_ctx = MarkdownContext {
            project_id: self.model.target.as_ref().and_then(|t| match t {
                oxide_core::GithubTarget::Project(id) => Some(*id),
                oxide_core::GithubTarget::RemoteRepo(_) => None,
            }),
            repo_slug: None,
            signed_images: &[],
            text_views: None,
            on_link_click: None,
        };
        let same_branch =
            !self.model.create_head.is_empty() && self.model.create_head == self.model.create_base;
        let no_diff = self.model.commits_beyond == Some(0);
        let can_create = !self.model.submitting
            && !self.create_title_input.read(cx).value().trim().is_empty()
            && !self.model.create_base.is_empty()
            && !self.model.create_head.is_empty()
            && !protected
            && !same_branch
            && !no_diff;

        let entity_preview = cx.entity();
        let entity_submit = cx.entity();

        v_flex()
            .id("prs-surface")
            .test_support()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_input_escape))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                let mods = &ev.keystroke.modifiers;
                let is_mod = oxide_ui::widgets::is_mod_key(mods);
                if ev.keystroke.key == "enter" && is_mod && !mods.alt {
                    this.submit_create(cx);
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(Self::handle_create_key_down))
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
                        Button::new("pr-create-back")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowLeft)
                            .label("Pull requests")
                            .disabled(self.model.submitting)
                            .when(!self.model.submitting, |b| b.cursor_pointer())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.model.mode = PrMode::List;
                                this.focus_handle.focus(window, cx);
                                this.scroll_highlighted_into_view();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .id("pr-create-scroll")
                    .flex_1()
                    .min_h_0()
                    .p_3()
                    .gap_3()
                    .overflow_y_scrollbar()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child("New pull request"),
                    )
                    .when(!heads.is_empty() || !bases.is_empty(), |col| {
                        col.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .when(!heads.is_empty(), |row| {
                                    row.child(
                                        div().flex_1().min_w_0().child(
                                            Select::new(&self.head_select)
                                                .small()
                                                .placeholder("Head branch"),
                                        ),
                                    )
                                })
                                .child(
                                    Icon::new(LucideIcon::ArrowRight)
                                        .xsmall()
                                        .text_color(palette.text_disabled),
                                )
                                .when(!bases.is_empty(), |row| {
                                    row.child(
                                        div().flex_1().min_w_0().child(
                                            Select::new(&self.base_select)
                                                .small()
                                                .placeholder("Base branch"),
                                        ),
                                    )
                                }),
                        )
                    })
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child("Title"),
                            )
                            .child(Input::new(&self.create_title_input).id("pr-create-title").small()),
                    )
                    .child(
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
                                    id_prefix: "pr-create-md",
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
                            )),
                    )
                    .child(
                        Checkbox::new("pr-create-draft-toggle")
                            .checked(self.model.create_draft_flag)
                            .label("Create as draft")
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.model.create_draft_flag = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(if protected || same_branch || no_diff {
                                palette.warning
                            } else {
                                palette.text_muted
                            })
                            .child(if protected {
                                format!(
                                    "Create a feature branch to open a pull request: {} can’t be the head.",
                                    self.model.create_head
                                )
                            } else if same_branch {
                                "The head and the base are the same branch. Choose a different head or base."
                                    .to_string()
                            } else if no_diff {
                                format!(
                                    "No commits on {} beyond {}. Commit changes before creating a pull request.",
                                    self.model.create_head, self.model.create_base
                                )
                            } else {
                                format!(
                                    "{} will be pushed before the pull request is created.",
                                    self.model.create_head
                                )
                            }),
                    )
                    .when_some(self.model.error.clone(), |col, err| {
                        col.child(crate::widgets::error_banner::render_error_banner(
                            err, &palette,
                        ))
                    })
                    .child(
                        Button::new("pr-create-submit")
                            .primary()
                            .small()
                            .w_full()
                            .disabled(!can_create)
                            .material_loading(
                                "pr-create-submit-spinner",
                                self.model.submitting,
                                Some(LucideIcon::GitPullRequest),
                                if self.model.submitting {
                                    "Creating…"
                                } else if self.model.create_draft_flag {
                                    "Create draft pull request"
                                } else {
                                    "Create pull request"
                                },
                                Size::Small,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.submit_create(cx))),
                    ),
            )
            .into_any_element()
    }
}
