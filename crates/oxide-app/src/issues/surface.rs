//! Retained [`IssuesSurface`] entity for browsing, creating, and updating GitHub issues.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _, DropdownButton};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
    StyledExt as _, h_flex, scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _,
    Window, div, px,
};
use oxide_core::{
    GithubAvailability, IssueCloseReason, IssueDetail, IssueEdit, IssueSummary, IssuesState,
    PullRequestCandidates, ReactionContent,
};

use super::templates::{IssueTemplateSet, parse_issue_templates};
use crate::assets::LucideIcon;
use crate::bridge::run_core;
use crate::shared::markdown::{format_relative_iso, render_label_badge, render_markdown};
use crate::shared::reactions::render_reaction_bar;
use crate::shared::timeline::{TimelineCallbacks, render_timeline};
use crate::theme::OxideTheme;
use crate::workspace::model::WorkspaceModel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IssuesMode {
    List,
    Detail(u32),
    Create,
}

/// Right-dock GitHub Issues surface.
pub struct IssuesSurface {
    project_id: Option<u32>,
    workspace_model: Entity<WorkspaceModel>,
    mode: IssuesMode,
    state: Option<IssuesState>,
    issues: Vec<IssueSummary>,
    closed_filter: bool,
    mine_filter: bool,
    search_input: Entity<InputState>,
    loading: bool,
    error: Option<String>,

    detail: Option<IssueDetail>,
    detail_loading: bool,
    candidates: Option<PullRequestCandidates>,
    editing_issue: bool,
    edit_title_input: Entity<InputState>,
    edit_body_input: Entity<TextareaState>,
    comment_input: Entity<TextareaState>,
    edit_comment_input: Entity<TextareaState>,
    editing_comment: Option<(String, Entity<TextareaState>)>,
    label_filter_input: Entity<InputState>,
    assignee_filter_input: Entity<InputState>,
    search_debounce: Option<Task<()>>,
    submitting: bool,

    templates: Option<IssueTemplateSet>,
    create_title_input: Entity<InputState>,
    create_body_input: Entity<TextareaState>,
    create_labels: Vec<String>,
    create_assignees: Vec<String>,
    _subscriptions: Vec<Subscription>,
}

impl IssuesSurface {
    pub fn new(
        workspace_model: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Search issues…"));
        let edit_title_input = cx.new(|cx| InputState::new(window, cx).placeholder("Issue title"));
        let edit_body_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 12)
                .placeholder("Issue description…")
        });
        let comment_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("Leave a comment…")
        });
        let edit_comment_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 10)
                .placeholder("Edit comment…")
        });
        let create_title_input = cx.new(|cx| InputState::new(window, cx).placeholder("Title"));
        let create_body_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 14)
                .placeholder("Describe the issue…")
        });
        let label_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter labels…"));
        let assignee_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter assignees…"));

        let sub = cx.subscribe(&search_input, |this, _, ev: &InputEvent, cx| match ev {
            InputEvent::PressEnter { .. } => {
                this.search_debounce = None;
                this.load_list(cx);
            }
            InputEvent::Change => {
                this.search_debounce = Some(cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    let _updated = weak.update(cx, |this, cx| {
                        this.search_debounce = None;
                        this.load_list(cx);
                    });
                }));
            }
            _ => {}
        });

        Self {
            project_id: None,
            workspace_model,
            mode: IssuesMode::List,
            state: None,
            issues: Vec::new(),
            closed_filter: false,
            mine_filter: false,
            search_input,
            loading: false,
            error: None,
            detail: None,
            detail_loading: false,
            candidates: None,
            editing_issue: false,
            edit_title_input,
            edit_body_input,
            comment_input,
            edit_comment_input,
            editing_comment: None,
            label_filter_input,
            assignee_filter_input,
            search_debounce: None,
            submitting: false,
            templates: None,
            create_title_input,
            create_body_input,
            create_labels: Vec::new(),
            create_assignees: Vec::new(),
            _subscriptions: vec![sub],
        }
    }

    pub fn reset_to_list(&mut self, cx: &mut Context<Self>) {
        if self.mode != IssuesMode::List {
            self.mode = IssuesMode::List;
            self.editing_issue = false;
            self.editing_comment = None;
            cx.notify();
        }
    }

    pub fn set_project(&mut self, project_id: Option<u32>, cx: &mut Context<Self>) {
        if self.project_id == project_id {
            return;
        }
        self.project_id = project_id;
        self.mode = IssuesMode::List;
        self.state = None;
        self.issues.clear();
        self.detail = None;
        self.candidates = None;
        self.templates = None;
        self.error = None;
        if project_id.is_some() {
            self.refresh(cx);
        } else {
            cx.notify();
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.loading = true;
        self.error = None;
        cx.notify();

        run_core(
            cx,
            move |core| core.issues_state(pid),
            move |this, result, cx| {
                if this.project_id != Some(pid) {
                    return;
                }
                match result {
                    Ok(st) => {
                        let ready = st.availability == GithubAvailability::Ready;
                        this.state = Some(st);
                        if ready {
                            this.load_list(cx);
                        } else {
                            this.loading = false;
                        }
                    }
                    Err(err) => {
                        this.loading = false;
                        this.error = Some(err.to_string());
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }

    pub fn load_list(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let closed = self.closed_filter;
        let mine = self.mine_filter;
        let search = self.search_input.read(cx).value().trim().to_string();
        self.loading = true;
        self.error = None;
        cx.notify();

        run_core(
            cx,
            move |core| core.list_issues(pid, closed, mine, &search),
            move |this, result, cx| {
                if this.project_id != Some(pid) {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(list) => this.issues = list,
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
    }

    pub fn open_detail(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.mode = IssuesMode::Detail(number);
        self.detail_loading = true;
        self.editing_issue = false;
        self.editing_comment = None;
        self.error = None;
        cx.notify();

        run_core(
            cx,
            move |core| {
                let detail = core.issue_detail(pid, number)?;
                let candidates = core.pull_request_candidates(pid).ok();
                Ok::<_, oxide_core::Error>((detail, candidates))
            },
            move |this, result, cx| {
                if this.project_id != Some(pid) || this.mode != IssuesMode::Detail(number) {
                    return;
                }
                this.detail_loading = false;
                match result {
                    Ok((detail, candidates)) => {
                        this.detail = Some(detail);
                        if candidates.is_some() {
                            this.candidates = candidates;
                        }
                    }
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.mode = IssuesMode::Create;
        self.error = None;
        self.create_labels.clear();
        self.create_assignees.clear();
        self.create_title_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.create_body_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();

        run_core(
            cx,
            move |core| core.issue_templates(pid),
            move |this, result, cx| {
                if this.project_id != Some(pid) {
                    return;
                }
                if let Ok(files) = result {
                    this.templates = Some(parse_issue_templates(&files));
                    cx.notify();
                }
            },
        )
        .detach();
    }

    fn submit_create(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let title = self.create_title_input.read(cx).value().trim().to_string();
        if title.is_empty() {
            self.error = Some("Enter an issue title.".to_string());
            cx.notify();
            return;
        }
        let body = self.create_body_input.read(cx).value().to_string();
        let labels = self.create_labels.clone();
        let assignees = self.create_assignees.clone();
        self.submitting = true;
        self.error = None;
        cx.notify();

        run_core(
            cx,
            move |core| core.create_issue(pid, &title, &body, &assignees, &labels),
            move |this, result, cx| {
                this.submitting = false;
                match result {
                    Ok(summary) => {
                        this.open_detail(summary.number, cx);
                        this.load_list(cx);
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                        cx.notify();
                    }
                }
            },
        )
        .detach();
    }

    fn submit_comment(&mut self, number: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let body = self.comment_input.read(cx).value().trim().to_string();
        if body.is_empty() {
            return;
        }
        self.submitting = true;
        self.error = None;
        self.comment_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();

        run_core(
            cx,
            move |core| core.comment_issue(pid, number, &body),
            move |this, result, cx| {
                this.submitting = false;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.open_detail(number, cx);
                }
            },
        )
        .detach();
    }

    fn close_or_reopen(
        &mut self,
        number: u32,
        reopen: bool,
        reason: IssueCloseReason,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.project_id else {
            return;
        };
        let comment = self.comment_input.read(cx).value().trim().to_string();
        if !reopen && !comment.is_empty() {
            self.comment_input
                .update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.submitting = true;
        self.error = None;
        cx.notify();

        run_core(
            cx,
            move |core| {
                if reopen {
                    core.reopen_issue(pid, number)
                } else {
                    core.close_issue(pid, number, reason, &comment)
                }
            },
            move |this, result, cx| {
                this.submitting = false;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.open_detail(number, cx);
                    this.load_list(cx);
                }
            },
        )
        .detach();
    }

    fn save_issue_edit(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let edit = IssueEdit {
            title: Some(self.edit_title_input.read(cx).value().trim().to_string()),
            body: Some(self.edit_body_input.read(cx).value().to_string()),
            ..Default::default()
        };
        self.submitting = true;
        cx.notify();

        run_core(
            cx,
            move |core| core.edit_issue(pid, number, &edit),
            move |this, result, cx| {
                this.submitting = false;
                this.editing_issue = false;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.open_detail(number, cx);
                }
            },
        )
        .detach();
    }

    fn toggle_issue_label(
        &mut self,
        number: u32,
        label: String,
        has: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.project_id else {
            return;
        };
        let mut edit = IssueEdit::default();
        if has {
            edit.remove_labels.push(label);
        } else {
            edit.add_labels.push(label);
        }
        run_core(
            cx,
            move |core| core.edit_issue(pid, number, &edit),
            move |this, result, cx| {
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.open_detail(number, cx);
                }
            },
        )
        .detach();
    }

    fn toggle_issue_assignee(
        &mut self,
        number: u32,
        user: String,
        has: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.project_id else {
            return;
        };
        let mut edit = IssueEdit::default();
        if has {
            edit.remove_assignees.push(user);
        } else {
            edit.add_assignees.push(user);
        }
        run_core(
            cx,
            move |core| core.edit_issue(pid, number, &edit),
            move |this, result, cx| {
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.open_detail(number, cx);
                }
            },
        )
        .detach();
    }

    fn toggle_reaction(
        &mut self,
        subject_id: String,
        content: ReactionContent,
        add: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.project_id else {
            return;
        };
        let number = match self.mode {
            IssuesMode::Detail(n) => n,
            _ => return,
        };
        run_core(
            cx,
            move |core| core.toggle_reaction(pid, &subject_id, content, add),
            move |this, result, cx| {
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.open_detail(number, cx);
                }
            },
        )
        .detach();
    }

    fn timeline_callbacks(&self, cx: &mut Context<Self>) -> TimelineCallbacks {
        let weak_edit = cx.entity().downgrade();
        let weak_save = cx.entity().downgrade();
        let weak_cancel = cx.entity().downgrade();
        let weak_del = cx.entity().downgrade();
        let weak_react = cx.entity().downgrade();
        let weak_ref = cx.entity().downgrade();

        TimelineCallbacks {
            on_start_edit_comment: Arc::new(move |id, body, window, cx| {
                let _updated = weak_edit.update(cx, |this, cx| {
                    this.edit_comment_input
                        .update(cx, |s, cx| s.set_value(body, window, cx));
                    this.editing_comment = Some((id, this.edit_comment_input.clone()));
                    cx.notify();
                });
            }),
            on_save_edit_comment: Arc::new(move |id, body, cx| {
                let _updated = weak_save.update(cx, |this, cx| {
                    let Some(pid) = this.project_id else {
                        return;
                    };
                    let IssuesMode::Detail(number) = this.mode else {
                        return;
                    };
                    this.editing_comment = None;
                    run_core(
                        cx,
                        move |core| core.edit_comment(pid, &id, &body),
                        move |this, res, cx| {
                            if let Err(e) = res {
                                this.error = Some(e.to_string());
                                cx.notify();
                            } else {
                                this.open_detail(number, cx);
                            }
                        },
                    )
                    .detach();
                });
            }),
            on_cancel_edit_comment: Arc::new(move |cx| {
                let _updated = weak_cancel.update(cx, |this, cx| {
                    this.editing_comment = None;
                    cx.notify();
                });
            }),
            on_delete_comment: Arc::new(move |id, cx| {
                let _updated = weak_del.update(cx, |this, cx| {
                    let Some(pid) = this.project_id else {
                        return;
                    };
                    let IssuesMode::Detail(number) = this.mode else {
                        return;
                    };
                    run_core(
                        cx,
                        move |core| core.delete_comment(pid, &id),
                        move |this, res, cx| {
                            if let Err(e) = res {
                                this.error = Some(e.to_string());
                                cx.notify();
                            } else {
                                this.open_detail(number, cx);
                            }
                        },
                    )
                    .detach();
                });
            }),
            on_toggle_reaction: Arc::new(move |sid, content, add, cx| {
                let _updated = weak_react.update(cx, |this, cx| {
                    this.toggle_reaction(sid, content, add, cx);
                });
            }),
            on_open_reference: Arc::new(move |num, is_pr, cx| {
                if !is_pr {
                    let _updated = weak_ref.update(cx, |this, cx| {
                        this.open_detail(num, cx);
                    });
                }
            }),
        }
    }
}

impl Render for IssuesSurface {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();

        if self.project_id.is_none() {
            return v_flex()
                .id("issues-surface")
                .test_support()
                .size_full()
                .p_4()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_medium()
                        .text_color(theme.foreground)
                        .child("No Project selected"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Select a Project terminal to view and manage GitHub issues."),
                )
                .into_any_element();
        }

        if let Some(st) = &self.state
            && st.availability != GithubAvailability::Ready
        {
            let guidance = st.guidance.clone().unwrap_or_else(|| {
                "Sign in with `gh auth login` to use GitHub Issues.".to_string()
            });
            return v_flex()
                .id("issues-surface")
                .test_support()
                .size_full()
                .p_4()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child("GitHub CLI required"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(guidance),
                )
                .child(
                    Button::new("issues-retry-auth")
                        .outline()
                        .xsmall()
                        .label("Refresh")
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
                .into_any_element();
        }

        let palette = OxideTheme::read(cx).palette;
        match self.mode {
            IssuesMode::List => {
                let surface_entity = cx.entity();
                let closed_filter = self.closed_filter;
                let mine_filter = self.mine_filter;
                v_flex()
                    .id("issues-surface")
                    .test_support()
                    .size_full()
                    .bg(theme.background)
                    .child(
                        h_flex()
                            .w_full()
                            .h_9()
                            .px_3()
                            .gap_1p5()
                            .items_center()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .on_key_down(cx.listener(
                                        |this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                                            if ev.keystroke.key == "escape"
                                                && !this.search_input.read(cx).value().is_empty()
                                            {
                                                this.search_input.update(cx, |s, cx| {
                                                    s.set_value("", window, cx)
                                                });
                                                this.load_list(cx);
                                            }
                                        },
                                    ))
                                    .child(
                                        Input::new(&self.search_input)
                                            .small()
                                            .cleanable(true)
                                            .prefix(
                                                Icon::new(IconName::Search)
                                                    .xsmall()
                                                    .text_color(theme.muted_foreground),
                                            ),
                                    ),
                            )
                            .child(
                                Popover::new("issues-filter-popover")
                                    .trigger(
                                        Button::new("issues-filter-trigger")
                                            .ghost()
                                            .xsmall()
                                            .selected(closed_filter || mine_filter)
                                            .icon(IconName::ChevronDown)
                                            .label(if closed_filter {
                                                "Closed"
                                            } else if mine_filter {
                                                "Mine"
                                            } else {
                                                "Open"
                                            }),
                                    )
                                    .content(move |_, _, cx| {
                                        let se1 = surface_entity.clone();
                                        let se2 = surface_entity.clone();
                                        let se3 = surface_entity.clone();
                                        v_flex()
                                            .w(px(160.))
                                            .gap_1()
                                            .child(
                                                div()
                                                    .id("issues-filter-open")
                                                    .test_support()
                                                    .child(
                                                        Button::new("issues-filter-open-btn")
                                                            .ghost()
                                                            .xsmall()
                                                            .w_full()
                                                            .selected(!closed_filter)
                                                            .label("Open")
                                                            .on_click(move |_, _, cx| {
                                                                se1.update(cx, |this, cx| {
                                                                    this.closed_filter = false;
                                                                    this.load_list(cx);
                                                                });
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .id("issues-filter-closed")
                                                    .test_support()
                                                    .child(
                                                        Button::new("issues-filter-closed-btn")
                                                            .ghost()
                                                            .xsmall()
                                                            .w_full()
                                                            .selected(closed_filter)
                                                            .label("Closed")
                                                            .on_click(move |_, _, cx| {
                                                                se2.update(cx, |this, cx| {
                                                                    this.closed_filter = true;
                                                                    this.load_list(cx);
                                                                });
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                Button::new("issues-filter-mine")
                                                    .ghost()
                                                    .xsmall()
                                                    .w_full()
                                                    .selected(mine_filter)
                                                    .label("Assigned to me")
                                                    .on_click(move |_, _, cx| {
                                                        se3.update(cx, |this, cx| {
                                                            this.mine_filter = !this.mine_filter;
                                                            this.load_list(cx);
                                                        });
                                                    }),
                                            )
                                            .text_color(cx.theme().foreground)
                                    }),
                            )
                            .child(
                                Button::new("issues-refresh")
                                    .ghost()
                                    .xsmall()
                                    .icon(LucideIcon::RefreshCw)
                                    .on_click(cx.listener(|this, _, _, cx| this.load_list(cx))),
                            )
                            .child(
                                div().id("issues-new-btn").test_support().child(
                                    Button::new("issues-new-btn-inner")
                                        .primary()
                                        .xsmall()
                                        .icon(IconName::Plus)
                                        .label("New issue")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_create(window, cx);
                                        })),
                                ),
                            ),
                    )
                    .when_some(self.error.clone(), |col, err| {
                        col.child(
                            div()
                                .px_3()
                                .py_1()
                                .text_xs()
                                .text_color(theme.danger)
                                .child(err),
                        )
                    })
                    .child(
                        v_flex()
                            .id("issues-list-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .when(self.loading && self.issues.is_empty(), |col| {
                                col.child(
                                    div()
                                        .p_3()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("Loading issues…"),
                                )
                            })
                            .when(!self.loading && self.issues.is_empty(), |col| {
                                col.child(
                                    div()
                                        .p_3()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("No matching issues."),
                                )
                            })
                            .children(self.issues.iter().enumerate().map(|(idx, issue)| {
                                let number = issue.number;
                                let state_icon = if issue.state == "OPEN" {
                                    LucideIcon::CircleDot
                                } else {
                                    LucideIcon::CircleSlash
                                };
                                let state_color = if issue.state == "OPEN" {
                                    palette.success
                                } else if issue.state_reason == "NOT_PLANNED" {
                                    theme.muted_foreground
                                } else {
                                    palette.purple_on_tint()
                                };
                                v_flex()
                                    .id(("issue-row", idx))
                                    .w_full()
                                    .px_3()
                                    .py_2()
                                    .gap(px(4.0))
                                    .cursor_pointer()
                                    .border_b_1()
                                    .border_color(theme.border)
                                    .hover(|el| el.bg(theme.list_hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_detail(number, cx);
                                    }))
                                    .child(
                                        h_flex()
                                            .gap(px(6.0))
                                            .items_center()
                                            .child(
                                                Icon::new(state_icon)
                                                    .xsmall()
                                                    .text_color(state_color)
                                                    .flex_shrink_0(),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(theme.foreground)
                                                    .child(issue.title.clone()),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .flex_wrap()
                                            .pl(px(20.0))
                                            .gap(px(6.0))
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(format!(
                                                        "#{} · {} · {}",
                                                        issue.number,
                                                        issue.author,
                                                        format_relative_iso(&issue.created_at)
                                                    )),
                                            )
                                            .when(issue.sub_issues_total > 0, |row| {
                                                row.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(format!(
                                                            "{}/{} tasks",
                                                            issue.sub_issues_completed,
                                                            issue.sub_issues_total
                                                        )),
                                                )
                                            })
                                            .when(issue.blocked_by_count > 0, |row| {
                                                row.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.warning)
                                                        .child("Blocked"),
                                                )
                                            })
                                            .children(
                                                issue
                                                    .labels
                                                    .iter()
                                                    .take(3)
                                                    .map(|l| render_label_badge(l, cx)),
                                            ),
                                    )
                            })),
                    )
                    .into_any_element()
            }

            IssuesMode::Create => {
                let templates = self.templates.clone();
                v_flex()
                    .id("issues-surface")
                    .test_support()
                    .size_full()
                    .p_2()
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                Button::new("issue-create-back")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ArrowLeft)
                                    .label("Back")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.mode = IssuesMode::List;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child("New issue"),
                            ),
                    )
                    .when_some(templates, |col, tset| {
                        col.when(!tset.templates.is_empty(), |c| {
                            c.child(h_flex().flex_wrap().gap_1().children(
                                tset.templates.into_iter().enumerate().map(|(idx, tpl)| {
                                    Button::new(("issue-tpl", idx))
                                        .outline()
                                        .xsmall()
                                        .label(tpl.name.clone())
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let t = tpl.title.clone();
                                            let b = tpl.body.clone();
                                            this.create_title_input.update(cx, |s, cx| {
                                                s.set_value(t, window, cx);
                                            });
                                            this.create_body_input.update(cx, |s, cx| {
                                                s.set_value(b, window, cx);
                                            });
                                            this.create_labels = tpl.labels.clone();
                                            this.create_assignees = tpl.assignees.clone();
                                            cx.notify();
                                        }))
                                }),
                            ))
                        })
                    })
                    .child(Input::new(&self.create_title_input).small())
                    .child(Textarea::new(&self.create_body_input).small())
                    .when_some(self.error.clone(), |col, err| {
                        col.child(div().text_xs().text_color(theme.danger).child(err))
                    })
                    .child(
                        h_flex().justify_end().child(
                            Button::new("issue-create-submit")
                                .primary()
                                .small()
                                .disabled(self.submitting)
                                .label(if self.submitting {
                                    "Creating…"
                                } else {
                                    "Create issue"
                                })
                                .on_click(cx.listener(|this, _, _, cx| this.submit_create(cx))),
                        ),
                    )
                    .into_any_element()
            }

            IssuesMode::Detail(number) => {
                let callbacks = self.timeline_callbacks(cx);
                let theme = cx.theme();
                let detail = self.detail.clone();
                let candidates = self.candidates.clone();
                let editing_comment_ref = self
                    .editing_comment
                    .as_ref()
                    .map(|(id, input)| (id.as_str(), input));

                v_flex()
                    .id("issues-surface")
                    .test_support()
                    .size_full()
                    .p_2()
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                Button::new("issue-detail-back")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ArrowLeft)
                                    .label("Issues")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.mode = IssuesMode::List;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .when_some(detail.as_ref(), |row, d| {
                                        let url = d.url.clone();
                                        let wm = self.workspace_model.clone();
                                        row.child(
                                            Button::new("issue-open-github")
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::ExternalLink)
                                                .tooltip("Open on GitHub")
                                                .on_click(move |_, window, cx| {
                                                    wm.update(cx, |m, cx| {
                                                        m.open_external_link(&url, window, cx)
                                                    });
                                                }),
                                        )
                                    })
                                    .child(
                                        Button::new("issue-detail-refresh")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Redo)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.open_detail(number, cx);
                                            })),
                                    ),
                            ),
                    )
                    .when_some(self.error.clone(), |col, err| {
                        col.child(div().text_xs().text_color(theme.danger).child(err))
                    })
                    .child(if let Some(d) = detail {
                        let is_open = d.state == "OPEN";
                        let timeline_els = render_timeline(
                            "issue-tl",
                            &d.timeline,
                            &d.viewer,
                            &self.workspace_model,
                            editing_comment_ref,
                            &callbacks,
                            cx,
                        );
                        let react_cb = &callbacks.on_toggle_reaction;
                        let d_title = d.title.clone();
                        let d_body = d.body.clone();

                        v_flex()
                            .id("issue-detail-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .gap_3()
                            .child(
                                v_flex()
                                    .gap(px(4.0))
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(format!(
                                                        "#{} · {} · @{}",
                                                        d.number, d.state, d.author
                                                    )),
                                            )
                                            .child(
                                                Button::new("issue-edit-toggle")
                                                    .ghost()
                                                    .xsmall()
                                                    .label(if self.editing_issue {
                                                        "Cancel"
                                                    } else {
                                                        "Edit"
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.editing_issue =
                                                                !this.editing_issue;
                                                            if this.editing_issue {
                                                                let t = d_title.clone();
                                                                let b = d_body.clone();
                                                                this.edit_title_input.update(
                                                                    cx,
                                                                    |s, cx| {
                                                                        s.set_value(t, window, cx)
                                                                    },
                                                                );
                                                                this.edit_body_input.update(
                                                                    cx,
                                                                    |s, cx| {
                                                                        s.set_value(b, window, cx)
                                                                    },
                                                                );
                                                            }
                                                            cx.notify();
                                                        },
                                                    )),
                                            ),
                                    )
                                    .child(if self.editing_issue {
                                        v_flex()
                                            .gap(px(6.0))
                                            .child(Input::new(&self.edit_title_input).small())
                                            .child(Textarea::new(&self.edit_body_input).small())
                                            .child(
                                                Button::new("issue-edit-save")
                                                    .primary()
                                                    .xsmall()
                                                    .label("Save")
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.save_issue_edit(number, cx);
                                                        },
                                                    )),
                                            )
                                            .into_any_element()
                                    } else {
                                        v_flex()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_semibold()
                                                    .text_color(theme.foreground)
                                                    .child(d.title.clone()),
                                            )
                                            .child(render_markdown(
                                                "issue-desc-md",
                                                &d.body,
                                                self.workspace_model.clone(),
                                                cx,
                                            ))
                                            .child(render_reaction_bar(
                                                "issue-desc",
                                                &d.node_id,
                                                &d.reactions,
                                                react_cb,
                                                cx,
                                            ))
                                            .into_any_element()
                                    }),
                            )
                            // Labels & assignees (compact Popover pickers)
                            .when_some(candidates, |col, cand| {
                                let se_lbl = cx.entity();
                                let se_usr = cx.entity();
                                let lbl_filter = self.label_filter_input.clone();
                                let usr_filter = self.assignee_filter_input.clone();
                                let current_labels = d.labels.clone();
                                let current_assignees = d.assignees.clone();
                                let cand_labels = cand.labels.clone();
                                let cand_users = cand.users;
                                col.child(
                                    v_flex()
                                        .gap(px(6.0))
                                        .py_1()
                                        .border_t_1()
                                        .border_b_1()
                                        .border_color(theme.border)
                                        .child(
                                            h_flex()
                                                .flex_wrap()
                                                .gap(px(4.0))
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child("Labels"),
                                                )
                                                .children(
                                                    d.labels
                                                        .iter()
                                                        .map(|l| render_label_badge(l, cx)),
                                                )
                                                .when(!cand_labels.is_empty(), |row| {
                                                    row.child(
                                                        Popover::new("issue-labels-popover")
                                                            .trigger(
                                                                Button::new("issue-labels-edit")
                                                                    .ghost()
                                                                    .xsmall()
                                                                    .icon(IconName::Plus),
                                                            )
                                                            .content(move |_, _, cx| {
                                                                let q = lbl_filter
                                                                    .read(cx)
                                                                    .value()
                                                                    .to_ascii_lowercase();
                                                                let filtered = cand_labels
                                                                    .iter()
                                                                    .filter(|l| {
                                                                        q.is_empty()
                                                                            || l.name
                                                                                .to_ascii_lowercase()
                                                                                .contains(&q)
                                                                    })
                                                                    .cloned()
                                                                    .collect::<Vec<_>>();
                                                                v_flex()
                                                                    .w(px(220.))
                                                                    .max_h(px(240.))
                                                                    .gap_1p5()
                                                                    .child(
                                                                        Input::new(&lbl_filter)
                                                                            .small(),
                                                                    )
                                                                    .child(
                                                                        v_flex()
                                                                            .gap_0p5()
                                                                            .overflow_y_scrollbar()
                                                                            .children(filtered.into_iter().enumerate().map(|(idx, lbl)| {
                                                                                let has = current_labels.iter().any(|l| l.name == lbl.name);
                                                                                let lname = lbl.name.clone();
                                                                                let se = se_lbl.clone();
                                                                                Button::new(("issue-lbl-toggle", idx))
                                                                                    .ghost()
                                                                                    .xsmall()
                                                                                    .w_full()
                                                                                    .selected(has)
                                                                                    .label(lbl.name)
                                                                                    .on_click(move |_, _, cx| {
                                                                                        se.update(cx, |this, cx| {
                                                                                            this.toggle_issue_label(number, lname.clone(), has, cx);
                                                                                        });
                                                                                    })
                                                                            })),
                                                                    )
                                                            }),
                                                    )
                                                }),
                                        )
                                        .child(
                                            h_flex()
                                                .flex_wrap()
                                                .gap(px(4.0))
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child("Assignees"),
                                                )
                                                .children(d.assignees.iter().map(|u| {
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(px(10.0))
                                                        .bg(theme.secondary)
                                                        .text_xs()
                                                        .text_color(theme.foreground)
                                                        .child(format!("@{u}"))
                                                }))
                                                .when(!cand_users.is_empty(), |row| {
                                                    row.child(
                                                        Popover::new("issue-assignees-popover")
                                                            .trigger(
                                                                Button::new("issue-assignees-edit")
                                                                    .ghost()
                                                                    .xsmall()
                                                                    .icon(IconName::Plus),
                                                            )
                                                            .content(move |_, _, cx| {
                                                                let q = usr_filter
                                                                    .read(cx)
                                                                    .value()
                                                                    .to_ascii_lowercase();
                                                                let filtered = cand_users
                                                                    .iter()
                                                                    .filter(|u| {
                                                                        q.is_empty()
                                                                            || u.to_ascii_lowercase()
                                                                                .contains(&q)
                                                                    })
                                                                    .cloned()
                                                                    .collect::<Vec<_>>();
                                                                v_flex()
                                                                    .w(px(220.))
                                                                    .max_h(px(240.))
                                                                    .gap_1p5()
                                                                    .child(
                                                                        Input::new(&usr_filter)
                                                                            .small(),
                                                                    )
                                                                    .child(
                                                                        v_flex()
                                                                            .gap_0p5()
                                                                            .overflow_y_scrollbar()
                                                                            .children(filtered.into_iter().enumerate().map(|(idx, user)| {
                                                                                let has = current_assignees.iter().any(|u| u == &user);
                                                                                let uname = user.clone();
                                                                                let se = se_usr.clone();
                                                                                Button::new(("issue-usr-toggle", idx))
                                                                                    .ghost()
                                                                                    .xsmall()
                                                                                    .w_full()
                                                                                    .selected(has)
                                                                                    .label(format!("@{user}"))
                                                                                    .on_click(move |_, _, cx| {
                                                                                        se.update(cx, |this, cx| {
                                                                                            this.toggle_issue_assignee(number, uname.clone(), has, cx);
                                                                                        });
                                                                                    })
                                                                            })),
                                                                    )
                                                            }),
                                                    )
                                                }),
                                        ),
                                )
                            })
                            // Linked issues
                            .when(
                                d.parent.is_some()
                                    || !d.sub_issues.is_empty()
                                    || !d.blocked_by.is_empty()
                                    || !d.blocking.is_empty(),
                                |col| {
                                    col.child(
                                        v_flex()
                                            .p_2()
                                            .gap(px(4.0))
                                            .rounded(px(6.0))
                                            .border_1()
                                            .border_color(theme.border)
                                            .when_some(d.parent.as_ref(), |box_col, p| {
                                                let num = p.number;
                                                box_col.child(
                                                    Button::new("issue-parent-link")
                                                        .ghost()
                                                        .xsmall()
                                                        .label(format!(
                                                            "Parent: #{} {}",
                                                            p.number, p.title
                                                        ))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.open_detail(num, cx);
                                                            },
                                                        )),
                                                )
                                            })
                                            .children(d.sub_issues.iter().enumerate().map(
                                                |(idx, sub)| {
                                                    let num = sub.number;
                                                    Button::new(("issue-sub-link", idx))
                                                        .ghost()
                                                        .xsmall()
                                                        .label(format!(
                                                            "Sub-issue: #{} {} ({})",
                                                            sub.number, sub.title, sub.state
                                                        ))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.open_detail(num, cx);
                                                            },
                                                        ))
                                                },
                                            ))
                                            .children(d.blocked_by.iter().enumerate().map(
                                                |(idx, blk)| {
                                                    let num = blk.number;
                                                    Button::new(("issue-blk-by", idx))
                                                        .ghost()
                                                        .xsmall()
                                                        .label(format!(
                                                            "Blocked by: #{} {}",
                                                            blk.number, blk.title
                                                        ))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.open_detail(num, cx);
                                                            },
                                                        ))
                                                },
                                            ))
                                            .children(d.blocking.iter().enumerate().map(
                                                |(idx, blk)| {
                                                    let num = blk.number;
                                                    Button::new(("issue-blking", idx))
                                                        .ghost()
                                                        .xsmall()
                                                        .label(format!(
                                                            "Blocking: #{} {}",
                                                            blk.number, blk.title
                                                        ))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.open_detail(num, cx);
                                                            },
                                                        ))
                                                },
                                            )),
                                    )
                                },
                            )
                            // Timeline
                            .children(timeline_els)
                            // Comment & state actions
                            .child(
                                v_flex()
                                    .gap(px(6.0))
                                    .pt_2()
                                    .border_t_1()
                                    .border_color(theme.border)
                                    .child(Textarea::new(&self.comment_input).small())
                                    .child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap(px(4.0))
                                            .justify_end()
                                            .when(is_open, |row| {
                                                let se_menu = cx.entity();
                                                row.child(
                                                    DropdownButton::new("issue-close-dropdown")
                                                        .outline()
                                                        .button(
                                                            Button::new("issue-close-completed")
                                                                .outline()
                                                                .xsmall()
                                                                .label("Close issue")
                                                                .on_click(cx.listener(
                                                                    move |this, _, window, cx| {
                                                                        this.close_or_reopen(
                                                                            number,
                                                                            false,
                                                                            IssueCloseReason::Completed,
                                                                            window,
                                                                            cx,
                                                                        );
                                                                    },
                                                                )),
                                                        )
                                                        .dropdown_menu(move |menu, _, _| {
                                                            let se1 = se_menu.clone();
                                                            let se2 = se_menu.clone();
                                                            menu.item(
                                                                PopupMenuItem::new("Close as completed")
                                                                    .on_click(move |_, window, cx| {
                                                                        se1.update(cx, |this, cx| {
                                                                            this.close_or_reopen(
                                                                                number,
                                                                                false,
                                                                                IssueCloseReason::Completed,
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        });
                                                                    }),
                                                            )
                                                            .item(
                                                                PopupMenuItem::new("Close as not planned")
                                                                    .on_click(move |_, window, cx| {
                                                                        se2.update(cx, |this, cx| {
                                                                            this.close_or_reopen(
                                                                                number,
                                                                                false,
                                                                                IssueCloseReason::NotPlanned,
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        });
                                                                    }),
                                                            )
                                                        }),
                                                )
                                            })
                                            .when(!is_open, |row| {
                                                row.child(
                                                    Button::new("issue-reopen")
                                                        .outline()
                                                        .xsmall()
                                                        .label("Reopen")
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                this.close_or_reopen(
                                                                    number,
                                                                    true,
                                                                    IssueCloseReason::Completed,
                                                                    window,
                                                                    cx,
                                                                );
                                                            },
                                                        )),
                                                )
                                            })
                                            .child(
                                                Button::new("issue-comment-submit")
                                                    .primary()
                                                    .xsmall()
                                                    .disabled(self.submitting)
                                                    .label("Comment")
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.submit_comment(number, window, cx);
                                                        },
                                                    )),
                                            ),
                                    ),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .p_3()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(if self.detail_loading {
                                "Loading issue…"
                            } else {
                                "Issue not loaded."
                            })
                            .into_any_element()
                    })
                    .into_any_element()
            }
        }
    }
}
