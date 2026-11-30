//! Retained [`PullRequestsSurface`] entity for browsing, creating, reviewing, and merging PRs.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _, DropdownButton};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, IndexPath, Selectable as _, Sizable as _,
    StyledExt as _, h_flex, scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _,
    Window, div, px,
};
use oxide_core::{
    CheckState, GithubAvailability, IssuesState, MergeMethod, MergeState, PullRequest,
    PullRequestCandidates, PullRequestDetail, PullRequestDraft, PullRequestEdit, PullRequestInput,
    PullRequestPhase, ReactionContent, ReviewState,
};

use super::logic::{checks_summary, format_create_pr_error, merge_state_message, review_summary};
use crate::assets::LucideIcon;
use crate::bridge::run_core;
use crate::shared::markdown::{format_relative_iso, render_label_badge, render_markdown};
use crate::shared::reactions::render_reaction_bar;
use crate::shared::timeline::{TimelineCallbacks, render_timeline};
use crate::theme::OxideTheme;
use crate::workspace::model::WorkspaceModel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrMode {
    List,
    Detail(u32),
    Create,
}

fn phase_label(phase: PullRequestPhase) -> &'static str {
    match phase {
        PullRequestPhase::Draft => "Draft",
        PullRequestPhase::Open => "Open",
        PullRequestPhase::Merged => "Merged",
        PullRequestPhase::Closed => "Closed",
    }
}

fn merge_method_label(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "Create a merge commit",
        MergeMethod::Squash => "Squash and merge",
        MergeMethod::Rebase => "Rebase and merge",
    }
}

/// Right-dock GitHub Pull Requests surface.
pub struct PullRequestsSurface {
    project_id: Option<u32>,
    workspace_model: Entity<WorkspaceModel>,
    mode: PrMode,
    state: Option<IssuesState>,
    prs: Vec<PullRequest>,
    mine_filter: bool,
    search_input: Entity<InputState>,
    loading: bool,
    error: Option<String>,

    detail: Option<PullRequestDetail>,
    detail_loading: bool,
    candidates: Option<PullRequestCandidates>,
    selected_merge_method: Option<MergeMethod>,
    delete_branch_on_merge: bool,
    auto_merge: bool,
    comment_input: Entity<TextareaState>,
    editing_comment: Option<(String, Entity<TextareaState>)>,
    edit_comment_input: Entity<TextareaState>,
    label_filter_input: Entity<InputState>,
    reviewer_filter_input: Entity<InputState>,
    search_debounce: Option<Task<()>>,
    submitting: bool,

    draft: Option<PullRequestDraft>,
    base_branches: Vec<String>,
    create_head: String,
    create_base: String,
    head_select: Entity<SelectState<SearchableVec<String>>>,
    base_select: Entity<SelectState<SearchableVec<String>>>,
    create_draft_flag: bool,
    commits_beyond: Option<u32>,
    create_title_input: Entity<InputState>,
    create_body_input: Entity<TextareaState>,
    _subscriptions: Vec<Subscription>,
}

impl PullRequestsSurface {
    pub fn new(
        workspace_model: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search pull requests…"));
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
        let create_title_input = cx.new(|cx| InputState::new(window, cx).placeholder("PR title"));
        let create_body_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 14)
                .placeholder("Describe your changes…")
        });
        let label_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter labels…"));
        let reviewer_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter reviewers…"));
        let head_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::<String>::new()), None, window, cx)
                .searchable(true)
        });
        let base_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::<String>::new()), None, window, cx)
                .searchable(true)
        });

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

        let sub_head = cx.subscribe_in(
            &head_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(head)) = ev {
                    this.select_head_branch(head.to_string(), window, cx);
                }
            },
        );
        let sub_base = cx.subscribe(
            &base_select,
            |this, _, ev: &SelectEvent<SearchableVec<String>>, cx| {
                if let SelectEvent::Confirm(Some(base)) = ev {
                    this.select_base_branch(base.to_string(), cx);
                }
            },
        );

        Self {
            project_id: None,
            workspace_model,
            mode: PrMode::List,
            state: None,
            prs: Vec::new(),
            mine_filter: false,
            search_input,
            loading: false,
            error: None,
            detail: None,
            detail_loading: false,
            candidates: None,
            selected_merge_method: None,
            delete_branch_on_merge: false,
            auto_merge: false,
            comment_input,
            editing_comment: None,
            edit_comment_input,
            label_filter_input,
            reviewer_filter_input,
            search_debounce: None,
            submitting: false,
            draft: None,
            base_branches: Vec::new(),
            create_head: String::new(),
            create_base: String::new(),
            head_select,
            base_select,
            create_draft_flag: false,
            commits_beyond: None,
            create_title_input,
            create_body_input,
            _subscriptions: vec![sub, sub_head, sub_base],
        }
    }

    pub fn reset_to_list(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.mode, PrMode::List) {
            self.mode = PrMode::List;
            self.editing_comment = None;
            cx.notify();
        }
    }

    pub fn set_project(&mut self, project_id: Option<u32>, cx: &mut Context<Self>) {
        if self.project_id == project_id {
            return;
        }
        self.project_id = project_id;
        self.mode = PrMode::List;
        self.state = None;
        self.prs.clear();
        self.detail = None;
        self.candidates = None;
        self.draft = None;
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
        let mine = self.mine_filter;
        let search = self.search_input.read(cx).value().trim().to_string();
        self.loading = true;
        self.error = None;
        cx.notify();

        run_core(
            cx,
            move |core| core.list_pull_requests(pid, mine, &search),
            move |this, result, cx| {
                if this.project_id != Some(pid) {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(list) => this.prs = list,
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
        self.mode = PrMode::Detail(number);
        self.detail_loading = true;
        self.editing_comment = None;
        self.error = None;
        cx.notify();

        run_core(
            cx,
            move |core| {
                let detail = core.pull_request_detail(pid, number)?;
                let candidates = core.pull_request_candidates(pid).ok();
                Ok::<_, oxide_core::Error>((detail, candidates))
            },
            move |this, result, cx| {
                if this.project_id != Some(pid) || this.mode != PrMode::Detail(number) {
                    return;
                }
                this.detail_loading = false;
                match result {
                    Ok((detail, candidates)) => {
                        this.selected_merge_method = detail
                            .default_merge_method
                            .or_else(|| detail.merge_methods.first().copied());
                        this.delete_branch_on_merge = detail.delete_branch_on_merge;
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
        self.mode = PrMode::Create;
        self.error = None;
        self.draft = None;
        self.create_draft_flag = false;
        self.create_title_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.create_body_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();

        let window_handle = window.window_handle();
        run_core(
            cx,
            move |core| {
                let draft = core.pull_request_draft(pid, None)?;
                let bases = core.pull_request_base_branches(pid).unwrap_or_default();
                Ok::<_, oxide_core::Error>((draft, bases))
            },
            move |this, result, cx| {
                if this.project_id != Some(pid) || this.mode != PrMode::Create {
                    return;
                }
                match result {
                    Ok((draft, bases)) => {
                        this.create_head = draft.head.clone();
                        this.create_base = draft.base.clone();
                        this.commits_beyond = draft.commits_beyond;
                        let title = draft.title.clone();
                        let body = draft.body.clone();
                        this.base_branches = if bases.is_empty() {
                            vec![draft.base.clone()]
                        } else {
                            bases
                        };
                        let heads = draft.heads.clone();
                        let head_idx = heads.iter().position(|h| h == &draft.head);
                        let base_list = this.base_branches.clone();
                        let base_idx = base_list.iter().position(|b| b == &draft.base);
                        this.draft = Some(draft);
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            this.head_select.update(cx, |s, cx| {
                                s.set_items(SearchableVec::new(heads), window, cx);
                                s.set_selected_index(
                                    head_idx.map(|i| IndexPath::default().row(i)),
                                    window,
                                    cx,
                                );
                            });
                            this.base_select.update(cx, |s, cx| {
                                s.set_items(SearchableVec::new(base_list), window, cx);
                                s.set_selected_index(
                                    base_idx.map(|i| IndexPath::default().row(i)),
                                    window,
                                    cx,
                                );
                            });
                            this.create_title_input.update(cx, |s, cx| {
                                s.set_value(title, window, cx);
                            });
                            this.create_body_input.update(cx, |s, cx| {
                                s.set_value(body, window, cx);
                            });
                        });
                    }
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn select_head_branch(&mut self, head: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.create_head = head.clone();
        let window_handle = window.window_handle();
        run_core(
            cx,
            move |core| core.pull_request_draft(pid, Some(&head)),
            move |this, result, cx| {
                if let Ok(draft) = result {
                    this.commits_beyond = draft.commits_beyond;
                    let title = draft.title.clone();
                    let body = draft.body.clone();
                    this.draft = Some(draft);
                    let _updated = window_handle.update(cx, |_, window, cx| {
                        this.create_title_input
                            .update(cx, |s, cx| s.set_value(title, window, cx));
                        this.create_body_input
                            .update(cx, |s, cx| s.set_value(body, window, cx));
                    });
                    cx.notify();
                }
            },
        )
        .detach();
    }

    fn select_base_branch(&mut self, base: String, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.create_base = base.clone();
        let head = self.create_head.clone();
        run_core(
            cx,
            move |core| core.pull_request_commits_beyond(pid, &head, &base),
            |this, result, cx| {
                if let Ok(beyond) = result {
                    this.commits_beyond = beyond;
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
            self.error = Some("Enter a pull request title.".to_string());
            cx.notify();
            return;
        }
        let input = PullRequestInput {
            title,
            body: self.create_body_input.read(cx).value().to_string(),
            base: self.create_base.clone(),
            head: self.create_head.clone(),
            draft: self.create_draft_flag,
        };
        self.submitting = true;
        self.error = None;
        cx.notify();

        run_core(
            cx,
            move |core| core.create_pull_request(pid, &input),
            move |this, result, cx| {
                this.submitting = false;
                match result {
                    Ok(pr) => {
                        this.open_detail(pr.number, cx);
                        this.load_list(cx);
                    }
                    Err(err) => {
                        this.error = Some(format_create_pr_error(&err.to_string()));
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
        self.comment_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();

        run_core(
            cx,
            move |core| core.comment_pull_request(pid, number, &body),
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

    fn merge_pr(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let method = self.selected_merge_method.unwrap_or(MergeMethod::Merge);
        let delete_branch = self.delete_branch_on_merge;
        let auto = self.auto_merge;
        self.submitting = true;
        self.error = None;
        cx.notify();

        run_core(
            cx,
            move |core| core.merge_pull_request(pid, number, method, delete_branch, auto),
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

    fn edit_pr(&mut self, number: u32, edit: PullRequestEdit, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        run_core(
            cx,
            move |core| core.edit_pull_request(pid, number, &edit),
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
        let PrMode::Detail(number) = self.mode else {
            return;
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
                    let PrMode::Detail(number) = this.mode else {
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
                    let PrMode::Detail(number) = this.mode else {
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
                if is_pr {
                    let _updated = weak_ref.update(cx, |this, cx| {
                        this.open_detail(num, cx);
                    });
                }
            }),
        }
    }
}

impl Render for PullRequestsSurface {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();

        if self.project_id.is_none() {
            return v_flex()
                .id("prs-surface")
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
                        .child("Select a Project terminal to view and manage pull requests."),
                )
                .into_any_element();
        }

        if let Some(st) = &self.state
            && st.availability != GithubAvailability::Ready
        {
            let guidance = st.guidance.clone().unwrap_or_else(|| {
                "Sign in with `gh auth login` to use Pull Requests.".to_string()
            });
            return v_flex()
                .id("prs-surface")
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
                    Button::new("prs-retry-auth")
                        .outline()
                        .xsmall()
                        .label("Refresh")
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
                .into_any_element();
        }

        let palette = OxideTheme::read(cx).palette;
        match self.mode {
            PrMode::List => v_flex()
                .id("prs-surface")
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
                                            this.search_input
                                                .update(cx, |s, cx| s.set_value("", window, cx));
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
                            Button::new("prs-filter-mine")
                                .ghost()
                                .xsmall()
                                .selected(self.mine_filter)
                                .label("Mine")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.mine_filter = !this.mine_filter;
                                    this.load_list(cx);
                                })),
                        )
                        .child(
                            Button::new("prs-refresh")
                                .ghost()
                                .xsmall()
                                .icon(LucideIcon::RefreshCw)
                                .on_click(cx.listener(|this, _, _, cx| this.load_list(cx))),
                        )
                        .child(
                            div().id("prs-new-btn").test_support().child(
                                Button::new("prs-new-btn-inner")
                                    .primary()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .label("New PR")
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
                        .id("prs-list-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .when(self.loading && self.prs.is_empty(), |col| {
                            col.child(
                                div()
                                    .p_3()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Loading pull requests…"),
                            )
                        })
                        .when(!self.loading && self.prs.is_empty(), |col| {
                            col.child(
                                div()
                                    .p_3()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("No open pull requests."),
                            )
                        })
                        .children(self.prs.iter().enumerate().map(|(idx, pr)| {
                            let number = pr.number;
                            let (pr_icon, pr_color) = if pr.draft {
                                (LucideIcon::GitPullRequestDraft, theme.muted_foreground)
                            } else {
                                (LucideIcon::GitPullRequest, palette.success)
                            };
                            v_flex()
                                .id(("pr-row", idx))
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
                                            Icon::new(pr_icon)
                                                .xsmall()
                                                .text_color(pr_color)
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
                                                .child(pr.title.clone()),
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
                                                    pr.number,
                                                    pr.author,
                                                    format_relative_iso(&pr.created_at)
                                                )),
                                        )
                                        .child(
                                            div()
                                                .px(px(5.0))
                                                .py(px(1.0))
                                                .rounded(px(4.0))
                                                .bg(theme.secondary)
                                                .font_family(theme.mono_font_family.clone())
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(format!("{} → {}", pr.head, pr.base)),
                                        ),
                                )
                        })),
                )
                .into_any_element(),

            PrMode::Create => {
                let draft = self.draft.clone();
                let heads = draft.as_ref().map(|d| d.heads.clone()).unwrap_or_default();
                let protected = draft.as_ref().is_some_and(|d| d.protected);
                let bases = self.base_branches.clone();

                v_flex()
                    .id("prs-surface")
                    .test_support()
                    .size_full()
                    .bg(theme.background)
                    .p_3()
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                Button::new("pr-create-back")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ArrowLeft)
                                    .label("Back")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.mode = PrMode::List;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child("New pull request"),
                            ),
                    )
                    .when(protected, |col| {
                        col.child(
                            div()
                                .p_2()
                                .rounded(px(6.0))
                                .bg(theme.warning)
                                .text_xs()
                                .text_color(theme.warning_foreground)
                                .child("Current branch is protected; switch to a feature branch."),
                        )
                    })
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
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("→"),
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
                    .when_some(self.commits_beyond, |col, count| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("{count} commit(s) beyond {}", self.create_base)),
                        )
                    })
                    .child(Input::new(&self.create_title_input).small())
                    .child(Textarea::new(&self.create_body_input).small())
                    .when_some(self.error.clone(), |col, err| {
                        col.child(div().text_xs().text_color(theme.danger).child(err))
                    })
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                Checkbox::new("pr-create-draft-toggle")
                                    .checked(self.create_draft_flag)
                                    .label("Create as draft")
                                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                        this.create_draft_flag = *checked;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("pr-create-submit")
                                    .primary()
                                    .small()
                                    .disabled(self.submitting || protected)
                                    .label(if self.submitting {
                                        "Creating…"
                                    } else {
                                        "Create pull request"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| this.submit_create(cx))),
                            ),
                    )
                    .into_any_element()
            }

            PrMode::Detail(number) => {
                let callbacks = self.timeline_callbacks(cx);
                let theme = cx.theme();
                let detail = self.detail.clone();
                let candidates = self.candidates.clone();
                let editing_comment_ref = self
                    .editing_comment
                    .as_ref()
                    .map(|(id, input)| (id.as_str(), input));

                v_flex()
                    .id("prs-surface")
                    .test_support()
                    .size_full()
                    .p_2()
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                Button::new("pr-detail-back")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ArrowLeft)
                                    .label("Pull requests")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.mode = PrMode::List;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .when_some(detail.as_ref(), |row, d| {
                                        let url = d.pull_request.url.clone();
                                        let wm = self.workspace_model.clone();
                                        row.child(
                                            Button::new("pr-open-github")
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
                                        Button::new("pr-detail-refresh")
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
                        let (passed, failed, pending) = checks_summary(&d.checks);
                        let rev_summary = review_summary(d.review_decision, &d.reviewers);
                        let merge_msg = merge_state_message(d.merge_state, d.phase);
                        let is_open_or_draft =
                            matches!(d.phase, PullRequestPhase::Open | PullRequestPhase::Draft);
                        let is_draft = d.phase == PullRequestPhase::Draft;
                        let timeline_els = render_timeline(
                            "pr-tl",
                            &d.timeline,
                            &d.viewer,
                            &self.workspace_model,
                            editing_comment_ref,
                            &callbacks,
                            cx,
                        );
                        let react_cb = &callbacks.on_toggle_reaction;

                        v_flex()
                            .id("pr-detail-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .gap_3()
                            .child(
                                v_flex()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(format!(
                                                "#{} · {} · {} → {} · +{} -{} ({} files)",
                                                d.pull_request.number,
                                                phase_label(d.phase),
                                                d.pull_request.head,
                                                d.pull_request.base,
                                                d.additions,
                                                d.deletions,
                                                d.changed_files
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_semibold()
                                            .text_color(theme.foreground)
                                            .child(d.pull_request.title.clone()),
                                    )
                                    .child(render_markdown(
                                        "pr-desc-md",
                                        &d.body,
                                        self.workspace_model.clone(),
                                        cx,
                                    ))
                                    .child(render_reaction_bar(
                                        "pr-desc",
                                        &d.node_id,
                                        &d.reactions,
                                        react_cb,
                                        cx,
                                    )),
                            )
                            // Reviewers & Labels (compact Popover pickers)
                            .when_some(candidates, |col, cand| {
                                let se_lbl = cx.entity();
                                let se_rev = cx.entity();
                                let lbl_filter = self.label_filter_input.clone();
                                let rev_filter = self.reviewer_filter_input.clone();
                                let current_labels = d.labels.clone();
                                let current_reviewers = d.reviewers.clone();
                                let cand_labels = cand.labels.clone();
                                let cand_users = cand.users;
                                col.child(
                                    v_flex()
                                        .py_1()
                                        .gap(px(6.0))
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
                                                        .font_medium()
                                                        .text_color(theme.muted_foreground)
                                                        .child(format!("Reviews ({rev_summary})")),
                                                )
                                                .children(d.reviewers.iter().map(|r| {
                                                    let badge = match r.state {
                                                        ReviewState::Approved => "✓",
                                                        ReviewState::ChangesRequested => "!",
                                                        ReviewState::Requested => "○",
                                                        _ => "·",
                                                    };
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(px(10.0))
                                                        .bg(theme.secondary)
                                                        .text_xs()
                                                        .text_color(theme.foreground)
                                                        .child(format!("{badge} @{}", r.login))
                                                }))
                                                .when(!cand_users.is_empty(), |row| {
                                                    row.child(
                                                        Popover::new("pr-reviewers-popover")
                                                            .trigger(
                                                                Button::new("pr-reviewers-edit")
                                                                    .ghost()
                                                                    .xsmall()
                                                                    .icon(IconName::Plus),
                                                            )
                                                            .content(move |_, _, cx| {
                                                                let q = rev_filter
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
                                                                        Input::new(&rev_filter)
                                                                            .small(),
                                                                    )
                                                                    .child(
                                                                        v_flex()
                                                                            .gap_0p5()
                                                                            .overflow_y_scrollbar()
                                                                            .children(filtered.into_iter().enumerate().map(|(idx, user)| {
                                                                                let has = current_reviewers.iter().any(|r| r.login == user);
                                                                                let uname = user.clone();
                                                                                let se = se_rev.clone();
                                                                                Button::new(("pr-rev-toggle", idx))
                                                                                    .ghost()
                                                                                    .xsmall()
                                                                                    .w_full()
                                                                                    .selected(has)
                                                                                    .label(format!("@{user}"))
                                                                                    .on_click(move |_, _, cx| {
                                                                                        se.update(cx, |this, cx| {
                                                                                            let mut edit = PullRequestEdit::default();
                                                                                            if has {
                                                                                                edit.remove_reviewers.push(uname.clone());
                                                                                            } else {
                                                                                                edit.add_reviewers.push(uname.clone());
                                                                                            }
                                                                                            this.edit_pr(number, edit, cx);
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
                                                        .font_medium()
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
                                                        Popover::new("pr-labels-popover")
                                                            .trigger(
                                                                Button::new("pr-labels-edit")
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
                                                                                Button::new(("pr-lbl-toggle", idx))
                                                                                    .ghost()
                                                                                    .xsmall()
                                                                                    .w_full()
                                                                                    .selected(has)
                                                                                    .label(lbl.name)
                                                                                    .on_click(move |_, _, cx| {
                                                                                        se.update(cx, |this, cx| {
                                                                                            let mut edit = PullRequestEdit::default();
                                                                                            if has {
                                                                                                edit.remove_labels.push(lname.clone());
                                                                                            } else {
                                                                                                edit.add_labels.push(lname.clone());
                                                                                            }
                                                                                            this.edit_pr(number, edit, cx);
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
                            // Checks card
                            .when(!d.checks.is_empty(), |col| {
                                col.child(
                                    v_flex()
                                        .p_2()
                                        .gap(px(4.0))
                                        .rounded(px(6.0))
                                        .border_1()
                                        .border_color(theme.border)
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_medium()
                                                .text_color(theme.foreground)
                                                .child(format!(
                                                    "Checks: {passed} passed, {failed} failed, {pending} pending"
                                                )),
                                        )
                                        .children(d.checks.iter().enumerate().map(|(idx, chk)| {
                                            let dot = match chk.state {
                                                CheckState::Success => "✓",
                                                CheckState::Failure => "✕",
                                                CheckState::Pending => "●",
                                                _ => "○",
                                            };
                                            let color = match chk.state {
                                                CheckState::Success => theme.success,
                                                CheckState::Failure => theme.danger,
                                                _ => theme.muted_foreground,
                                            };
                                            let url = chk.url.clone();
                                            let wm = self.workspace_model.clone();
                                            h_flex()
                                                .id(("pr-check", idx))
                                                .gap(px(6.0))
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    h_flex()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .gap(px(4.0))
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(color)
                                                                .child(dot),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .truncate()
                                                                .text_xs()
                                                                .text_color(theme.foreground)
                                                                .child(chk.name.clone()),
                                                        ),
                                                )
                                                .when_some(url, |row, u| {
                                                    row.child(
                                                        Button::new(("pr-check-link", idx))
                                                            .ghost()
                                                            .xsmall()
                                                            .icon(IconName::ExternalLink)
                                                            .on_click(move |_, window, cx| {
                                                                wm.update(cx, |m, cx| {
                                                                    m.open_external_link(
                                                                        &u, window, cx,
                                                                    )
                                                                });
                                                            }),
                                                    )
                                                })
                                        })),
                                )
                            })
                            // Merge & lifecycle actions
                            .when(is_open_or_draft, |col| {
                                col.child(
                                    v_flex()
                                        .p_2()
                                        .gap(px(6.0))
                                        .rounded(px(6.0))
                                        .border_1()
                                        .border_color(theme.border)
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(merge_msg),
                                        )
                                        .when(d.merge_state == MergeState::Behind, |box_col| {
                                            box_col.child(
                                                Button::new("pr-update-branch")
                                                    .outline()
                                                    .xsmall()
                                                    .label("Update branch")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        let Some(pid) = this.project_id else {
                                                            return;
                                                        };
                                                        run_core(
                                                            cx,
                                                            move |core| {
                                                                core.update_pull_request_branch(
                                                                    pid, number,
                                                                )
                                                            },
                                                            move |this, res, cx| {
                                                                if let Err(e) = res {
                                                                    this.error =
                                                                        Some(e.to_string());
                                                                    cx.notify();
                                                                } else {
                                                                    this.open_detail(number, cx);
                                                                }
                                                            },
                                                        )
                                                        .detach();
                                                    })),
                                            )
                                        })
                                        .when(!is_draft && !d.merge_methods.is_empty(), |box_col| {
                                            box_col.child(
                                                h_flex()
                                                    .flex_wrap()
                                                    .gap_3()
                                                    .items_center()
                                                    .child(
                                                        Switch::new("pr-delete-branch-toggle")
                                                            .small()
                                                            .checked(self.delete_branch_on_merge)
                                                            .label("Delete branch")
                                                            .on_change(cx.listener(
                                                                |this, checked: &bool, _, cx| {
                                                                    this.delete_branch_on_merge =
                                                                        *checked;
                                                                    cx.notify();
                                                                },
                                                            )),
                                                    )
                                                    .when(
                                                        d.merge_state == MergeState::Blocked,
                                                        |row| {
                                                            row.child(
                                                                Switch::new("pr-auto-merge")
                                                                    .small()
                                                                    .checked(self.auto_merge)
                                                                    .label("Auto-merge")
                                                                    .on_change(cx.listener(
                                                                        |this,
                                                                         checked: &bool,
                                                                         _,
                                                                         cx| {
                                                                            this.auto_merge =
                                                                                *checked;
                                                                            cx.notify();
                                                                        },
                                                                    )),
                                                            )
                                                        },
                                                    ),
                                            )
                                        })
                                        .child(
                                            h_flex()
                                                .flex_wrap()
                                                .gap(px(4.0))
                                                .justify_between()
                                                .child(
                                                    h_flex()
                                                        .gap(px(4.0))
                                                        .child(
                                                            Button::new("pr-toggle-draft")
                                                                .outline()
                                                                .xsmall()
                                                                .label(if is_draft {
                                                                    "Ready for review"
                                                                } else {
                                                                    "Convert to draft"
                                                                })
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        let Some(pid) =
                                                                            this.project_id
                                                                        else {
                                                                            return;
                                                                        };
                                                                        let next_draft = !is_draft;
                                                                        run_core(
                                                                            cx,
                                                                            move |core| {
                                                                                core.set_pull_request_draft(
                                                                                    pid,
                                                                                    number,
                                                                                    next_draft,
                                                                                )
                                                                            },
                                                                            move |this, res, cx| {
                                                                                if let Err(e) = res
                                                                                {
                                                                                    this.error = Some(e.to_string());
                                                                                    cx.notify();
                                                                                } else {
                                                                                    this.open_detail(number, cx);
                                                                                }
                                                                            },
                                                                        )
                                                                        .detach();
                                                                    },
                                                                )),
                                                        )
                                                        .child(
                                                            Button::new("pr-close-btn")
                                                                .ghost()
                                                                .xsmall()
                                                                .label("Close PR")
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        let Some(pid) =
                                                                            this.project_id
                                                                        else {
                                                                            return;
                                                                        };
                                                                        run_core(
                                                                            cx,
                                                                            move |core| {
                                                                                core.close_pull_request(
                                                                                    pid, number,
                                                                                )
                                                                            },
                                                                            move |this, res, cx| {
                                                                                if let Err(e) = res
                                                                                {
                                                                                    this.error = Some(e.to_string());
                                                                                    cx.notify();
                                                                                } else {
                                                                                    this.open_detail(number, cx);
                                                                                    this.load_list(cx);
                                                                                }
                                                                            },
                                                                        )
                                                                        .detach();
                                                                    },
                                                                )),
                                                        ),
                                                )
                                                .when(!is_draft, |row| {
                                                    let methods = d.merge_methods.clone();
                                                    let se_merge = cx.entity();
                                                    let current_method = self
                                                        .selected_merge_method
                                                        .unwrap_or(MergeMethod::Merge);
                                                    let btn_label = if self.auto_merge {
                                                        format!(
                                                            "Auto-merge ({})",
                                                            merge_method_label(current_method)
                                                        )
                                                    } else {
                                                        merge_method_label(current_method)
                                                            .to_string()
                                                    };
                                                    row.child(
                                                        DropdownButton::new("pr-merge-dropdown")
                                                            .button(
                                                                Button::new("pr-merge-btn")
                                                                    .primary()
                                                                    .xsmall()
                                                                    .disabled(self.submitting)
                                                                    .label(btn_label)
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            this.merge_pr(
                                                                                number, cx,
                                                                            );
                                                                        },
                                                                    )),
                                                            )
                                                            .dropdown_menu(move |mut menu, _, _| {
                                                                for method in &methods {
                                                                    let m = *method;
                                                                    let se = se_merge.clone();
                                                                    menu = menu.item(
                                                                        PopupMenuItem::new(
                                                                            merge_method_label(m),
                                                                        )
                                                                        .on_click(move |_, _, cx| {
                                                                            se.update(cx, |this, cx| {
                                                                                this.selected_merge_method = Some(m);
                                                                                cx.notify();
                                                                            });
                                                                        }),
                                                                    );
                                                                }
                                                                menu
                                                            }),
                                                    )
                                                }),
                                        ),
                                )
                            })
                            // Timeline
                            .children(timeline_els)
                            // Comment composer
                            .child(
                                v_flex()
                                    .gap(px(6.0))
                                    .pt_2()
                                    .border_t_1()
                                    .border_color(theme.border)
                                    .child(Textarea::new(&self.comment_input).small())
                                    .child(
                                        h_flex().justify_end().child(
                                            Button::new("pr-comment-submit")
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
                                "Loading pull request…"
                            } else {
                                "Pull request not loaded."
                            })
                            .into_any_element()
                    })
                    .into_any_element()
            }
        }
    }
}
