//! Drawing of the new pull request form.

use super::*;

/// Below this a branch picker goes on a line of its own.
const BRANCH_PICKER_WIDTH: f32 = 260.0;

/// How the card about the branches looks and what it says.
struct ReadinessLine {
    icon: LucideIcon,
    color: Hsla,
    headline: SharedString,
    detail: SharedString,
}

impl PullRequestsSurface {
    pub(super) fn render_create(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let sending = self.model.is_creating();
        let nav = render_create_nav(
            CreateNavProps {
                back_id: "pr-create-back",
                back_label: "Pull requests",
                title: "New pull request",
                sending,
            },
            cx.listener(|this, _, window, cx| this.leave_create(window, cx)),
            cx,
        );
        v_flex()
            .id("prs-surface")
            .test_support()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_input_escape))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let m = &ev.keystroke.modifiers;
                if ev.keystroke.key == "enter" && oxide_ui::widgets::is_mod_key(m) && !m.alt {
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
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" && !ev.keystroke.modifiers.modified() {
                    this.leave_create(window, cx);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .bg(palette.background)
            .child(nav)
            .children(self.render_create_form(sending, window, cx))
            .into_any_element()
    }

    /// The header, the fields and the bottom bar.
    fn render_create_form(
        &self,
        sending: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (Some(form), Some(inputs)) = (&self.model.create, &self.create) else {
            return Vec::new();
        };
        let target = self.model.target.as_ref();
        let repository = known_repository(
            target,
            self.model.candidates.as_deref(),
            self.model.prs.first().map(|pr| pr.url.as_str()),
        );
        let title = inputs.title.read(cx).value().to_string();
        let header = render_create_header(
            CreateHeaderProps {
                id_prefix: "pr-create",
                icon: if form.as_draft {
                    LucideIcon::GitPullRequestDraft
                } else {
                    LucideIcon::GitPullRequest
                },
                draft: form.as_draft,
                repository: &repository,
                title: &inputs.title,
                title_missing: form.title_missing(&title),
                context: self.render_create_branches(form, inputs, sending, cx),
            },
            cx,
        );

        let slug = Some(repository.as_str()).filter(|slug| !slug.is_empty());
        let on_open_reference = Arc::clone(&self.timeline_callbacks(cx).on_open_reference);
        let surface = cx.entity();
        let editor = render_markdown_editor(
            MarkdownEditorProps {
                id_prefix: "pr-create-md",
                label: "Description",
                textarea: &inputs.body,
                preview_active: inputs.preview,
                disabled: sending,
                md: MarkdownContext {
                    project_id: target.and_then(|t| match t {
                        oxide_core::GithubTarget::Project(id) => Some(*id),
                        oxide_core::GithubTarget::RemoteRepo(_) => None,
                    }),
                    repo_slug: slug,
                    signed_images: &[],
                    text_views: Some(Rc::clone(&self.markdown_views)),
                    on_link_click: Some(github_markdown_link_handler(slug, on_open_reference)),
                },
                on_toggle_preview: Arc::new(move |preview, _, cx| {
                    surface.update(cx, |this, cx| {
                        if let Some(inputs) = &mut this.create {
                            inputs.preview = preview;
                        }
                        cx.notify();
                    });
                }),
                on_submit: None,
            },
            cx,
        );
        let fields = vec![
            self.render_readiness(form, cx),
            render_field(
                FieldProps {
                    label: "Description",
                    required: false,
                    description: "",
                    error: None,
                },
                editor,
                cx,
            ),
            self.render_create_people(form, sending, cx),
        ];
        let create = self.render_create_button(form, sending, window, cx);
        let footer = render_create_footer(
            CreateFooterProps {
                id_prefix: "pr-create",
                sending,
                error: form.send_error.clone(),
                blocked: form
                    .blocked()
                    .filter(|blocked| !matches!(blocked, Blocked::Loading | Blocked::Checking))
                    .map(|_| self.describe_readiness(form, cx).headline),
                create,
            },
            cx.listener(|this, _, window, cx| this.discard_create(window, cx)),
            cx,
        );
        vec![
            header,
            render_create_fields("pr-create-scroll", &self.create_scroll, fields),
            footer,
        ]
    }

    /// The head and base branches, where the detail shows them. `None` when they are unknown.
    fn render_create_branches(
        &self,
        form: &CreateForm,
        inputs: &CreateInputs,
        sending: bool,
        cx: &App,
    ) -> Option<AnyElement> {
        let palette = OxideTheme::read(cx).palette;
        if form.draft.is_none() {
            return form
                .load_error
                .is_none()
                .then(|| render_bars_skeleton("pr-create-branches", &[1.0], 24.0, cx));
        }
        let picker = |id: &'static str, label: &'static str, select, name: &str| {
            let full_name = SharedString::from(name.to_string());
            div()
                .id(id)
                .test_support()
                .flex_1()
                .min_w_0()
                .tooltip(move |window, cx| Tooltip::new(full_name.clone()).build(window, cx))
                .child(
                    Select::new(select)
                        .small()
                        .placeholder("Choose a branch")
                        .accessibility_label(label)
                        .disabled(sending),
                )
        };
        Some(
            // One line in a wide dock. Else a line each, so a branch name and its menu, as wide as
            // the picker, have room.
            h_flex()
                .w_full()
                .flex_wrap()
                .gap_1p5()
                .items_center()
                .child(
                    picker("pr-create-head", "Head branch", &inputs.head, &form.head)
                        .min_w(px(BRANCH_PICKER_WIDTH)),
                )
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(BRANCH_PICKER_WIDTH))
                        .gap_1p5()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::ArrowRight)
                                .size(px(12.0))
                                .flex_shrink_0()
                                .text_color(palette.text_disabled),
                        )
                        .child(picker(
                            "pr-create-base",
                            "Base branch",
                            &inputs.base,
                            &form.base,
                        )),
                )
                .into_any_element(),
        )
    }

    fn describe_readiness(&self, form: &CreateForm, cx: &App) -> ReadinessLine {
        let palette = OxideTheme::read(cx).palette;
        let stopped = |headline: SharedString, detail: String| ReadinessLine {
            icon: LucideIcon::CircleX,
            color: palette.error,
            headline,
            detail: detail.into(),
        };
        match form.blocked() {
            None => ReadinessLine {
                icon: LucideIcon::CircleCheck,
                color: palette.success,
                headline: "Ready to create".into(),
                detail: format!("{} into {}", form.head, form.base).into(),
            },
            Some(Blocked::Loading | Blocked::Checking) => ReadinessLine {
                icon: LucideIcon::Clock,
                color: palette.text_muted,
                headline: "Checking the branches…".into(),
                detail: SharedString::default(),
            },
            Some(Blocked::Failed(reason)) => stopped(
                if matches!(
                    self.model.target,
                    Some(oxide_core::GithubTarget::RemoteRepo(_))
                ) {
                    "Can't create a pull request here"
                } else {
                    "Couldn't read the branches"
                }
                .into(),
                reason,
            ),
            Some(Blocked::NoHead) => stopped(
                "Choose the branches".into(),
                "A pull request needs a branch to merge and one to merge it into.".to_string(),
            ),
            Some(Blocked::SameBranch) => stopped(
                "Choose two different branches".into(),
                format!("{} can't be merged into itself.", form.head),
            ),
            Some(Blocked::MainBranch) => stopped(
                "Choose another branch to merge".into(),
                format!(
                    "{} is a main branch. Put your commits on a branch of their own.",
                    form.head
                ),
            ),
            Some(Blocked::NoCommits) => stopped(
                "No commits to merge".into(),
                format!("{} has no commits that {} lacks.", form.head, form.base),
            ),
            Some(Blocked::AlreadyOpen(open)) => stopped(
                format!("Already open as #{}", open.number).into(),
                open.title,
            ),
        }
    }

    /// What creating will do with the chosen branches, or what stops it, like the merge box.
    fn render_readiness(&self, form: &CreateForm, cx: &mut Context<Self>) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        if form.draft.is_none() && form.load_error.is_none() {
            return render_bars_skeleton("pr-create-readiness", &[1.0, 1.0], 34.0, cx);
        }
        let line = self.describe_readiness(form, cx);
        let blocked = form.blocked();
        let action = match &blocked {
            Some(Blocked::AlreadyOpen(open)) => {
                let number = open.number;
                Some(
                    Button::new("pr-create-open-existing")
                        .outline()
                        .xsmall()
                        .label(format!("Open #{number}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.model.is_creating() {
                                this.open_detail(number, cx);
                                this.pending_surface_focus = Some(SurfaceFocus::Take);
                            }
                        })),
                )
            }
            Some(Blocked::Failed(_))
                if !matches!(
                    self.model.target,
                    Some(oxide_core::GithubTarget::RemoteRepo(_))
                ) =>
            {
                Some(
                    Button::new("pr-create-retry")
                        .outline()
                        .xsmall()
                        .label("Retry")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.load_branches(window, cx)),
                        ),
                )
            }
            _ => None,
        };
        let head = h_flex()
            .id("pr-create-readiness")
            .test_support()
            .role(gpui_kit::Role::Status)
            .aria_label(line.headline.clone())
            .w_full()
            .px_3()
            .py_2()
            .gap_2p5()
            .items_center()
            .bg(palette.tint(line.color, 0.08))
            .child(
                Icon::new(line.icon)
                    .size(px(18.0))
                    .text_color(line.color)
                    .flex_shrink_0(),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(line.color)
                            .child(line.headline),
                    )
                    .when(!line.detail.is_empty(), |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child(line.detail),
                        )
                    }),
            )
            .children(action.map(|action| div().flex_shrink_0().child(action)))
            .into_any_element();

        let mut rows = vec![head];
        if blocked.is_none()
            && let Some(readiness) = &form.readiness
        {
            let commits = match readiness.commits_beyond {
                Some(1) => "1 commit will be included".to_string(),
                Some(count) => format!("{count} commits will be included"),
                None => "The number of commits is not known".to_string(),
            };
            rows.push(render_readiness_row(
                "pr-create-commits",
                LucideIcon::GitCommitHorizontal,
                commits,
                cx,
            ));
            if readiness.needs_push {
                rows.push(render_readiness_row(
                    "pr-create-push",
                    LucideIcon::Upload,
                    format!("{} will be pushed to GitHub first", form.head),
                    cx,
                ));
            }
        }
        render_card(rows, cx)
    }

    fn render_create_people(
        &self,
        form: &CreateForm,
        sending: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let candidates = self.model.candidates.as_ref();
        let viewer = candidates.map_or("", |c| c.viewer.as_str());
        let reviewers: Vec<PullRequestReviewer> = form
            .reviewers
            .iter()
            .map(|login| PullRequestReviewer {
                login: login.clone(),
                state: ReviewState::Requested,
            })
            .collect();
        let labels: Vec<PullRequestLabel> = form
            .labels
            .iter()
            .filter_map(|name| candidates?.labels.iter().find(|l| &l.name == name).cloned())
            .collect();
        type Chosen = fn(&mut CreateForm) -> &mut Vec<String>;
        type OnToggle = Rc<dyn Fn(String, bool, &mut App)>;
        let toggle = |chosen: Chosen| -> OnToggle {
            let surface = cx.entity();
            Rc::new(move |name, add, cx| {
                surface.update(cx, |this, cx| {
                    if let Some(form) = &mut this.model.create {
                        let chosen = chosen(form);
                        chosen.retain(|other| other != &name);
                        if add {
                            chosen.push(name);
                        }
                    }
                    cx.notify();
                });
            })
        };
        let (on_reviewer, on_assignee, on_label) = (
            toggle(|form| &mut form.reviewers),
            toggle(|form| &mut form.assignees),
            toggle(|form| &mut form.labels),
        );
        render_people_card(
            PeopleCardProps {
                id_prefix: "pr-create",
                target: self.model.target.clone(),
                editable: !sending,
                busy: false,
                viewer,
                author: viewer,
                assignees: &form.assignees,
                labels: &labels,
                reviewers: Some(&reviewers),
                show_convert_to_draft: false,
                candidates,
                reviewer_filter: Some(&self.reviewer_filter_input),
                assignee_filter: &self.assignee_filter_input,
                label_filter: &self.label_filter_input,
                on_toggle_reviewer: Some(on_reviewer),
                on_toggle_assignee: on_assignee,
                on_toggle_label: on_label,
                on_convert_to_draft: None,
            },
            cx,
        )
    }

    fn render_create_button(
        &self,
        form: &CreateForm,
        sending: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let blocked = form.blocked().is_some();
        let as_draft = form.as_draft;
        let label = match (sending, as_draft) {
            (true, _) => "Creating…",
            (false, true) => "Create draft pull request",
            (false, false) => "Create pull request",
        };
        let reason = blocked.then(|| self.describe_readiness(form, cx).headline);
        let on_menu = cx.entity();
        let on_create = cx.entity();
        let surface = cx.entity();
        render_split_button(
            SplitButtonProps {
                id_prefix: "pr-create-split".into(),
                label: label.into(),
                icon: None,
                disabled: blocked,
                loading: sending,
                menu_disabled: sending,
                risky: false,
                tooltip: reason,
                on_click: Rc::new(move |window, cx| {
                    on_create.update(cx, |this, cx| this.submit_create(window, cx));
                }),
                menu_open: Some(self.create_menu_open),
                on_menu_open_change: Some(Rc::new(move |open, _, cx| {
                    on_menu.update(cx, |this, cx| {
                        this.create_menu_open = open;
                        cx.notify();
                    });
                })),
                menu_content: Rc::new(move |window, cx| {
                    let choices = [
                        (
                            "pr-create-kind-ready",
                            "Create pull request",
                            "Ready for review as soon as it is created.",
                            false,
                        ),
                        (
                            "pr-create-kind-draft",
                            "Create draft pull request",
                            "Can't be merged until you mark it ready for review.",
                            true,
                        ),
                    ];
                    let items: Vec<AnyElement> = choices
                        .into_iter()
                        .map(|(id, title, help, draft)| {
                            let surface = surface.clone();
                            render_split_menu_item(
                                id,
                                title,
                                help,
                                draft == as_draft,
                                false,
                                false,
                                Rc::new(move |_, cx| {
                                    surface.update(cx, |this, cx| {
                                        if let Some(form) = &mut this.model.create {
                                            form.as_draft = draft;
                                        }
                                        this.create_menu_open = false;
                                        cx.notify();
                                    });
                                }),
                                window,
                                cx,
                            )
                        })
                        .collect();
                    v_flex().w_full().gap_1().children(items).into_any_element()
                }),
            },
            window,
            cx,
        )
    }
}

/// One fact about the branches, like a row of the merge box.
fn render_readiness_row(id: &'static str, icon: LucideIcon, text: String, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    h_flex()
        .id(id)
        .test_support()
        .w_full()
        .px_3()
        .py_2p5()
        .gap_2p5()
        .items_start()
        .border_t_1()
        .border_color(palette.border)
        .child(
            Icon::new(icon)
                .size(px(16.0))
                .flex_shrink_0()
                .text_color(palette.text_muted),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .font_semibold()
                .text_color(palette.text_bright)
                .child(text),
        )
        .into_any_element()
}
