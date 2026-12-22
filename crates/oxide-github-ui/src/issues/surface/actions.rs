//! What the timeline and the header change on GitHub: comments, state, fields and reactions.

use std::sync::Arc;

use gpui_kit::{Context, Window};
use oxide_core::{IssueCloseReason, IssueEdit, ReactionContent};

use super::IssuesSurface;
use crate::github_cache::GithubProjectCache;
use crate::issues::model::IssuesMode;
use crate::issues::model::detail::IssueDetailSlot;
use oxide_ui::bridge::run_core;

use crate::widgets::timeline::TimelineCallbacks;

impl IssuesSurface {
    pub(super) fn submit_comment(
        &mut self,
        number: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.submitting {
            return;
        }
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        let body = self.comment_input.read(cx).value().trim().to_string();
        if body.is_empty() {
            return;
        }
        self.model.submitting = true;
        self.model.error = None;
        self.comment_preview = false;
        let window_handle = window.window_handle();
        cx.notify();

        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| core.comment_issue_for_target(&pid_bg, number, &body),
            move |this, result, cx| {
                this.model.submitting = false;
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    cx.notify();
                } else {
                    crate::clear_textarea_in_window(window_handle, &this.comment_input, cx);
                    this.refetch_if_open(&pid, number, cx);
                }
            },
        )
        .detach();
    }

    pub(super) fn close_or_reopen(
        &mut self,
        number: u32,
        reopen: bool,
        reason: IssueCloseReason,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        let comment = self.comment_input.read(cx).value().trim().to_string();
        if !reopen && !comment.is_empty() {
            self.comment_input
                .update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.model.submitting = true;
        self.model.error = None;
        cx.notify();

        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| {
                if reopen {
                    core.reopen_issue_for_target(&pid_bg, number)
                } else {
                    core.close_issue_for_target(&pid_bg, number, reason, &comment)
                }
            },
            move |this, result, cx| {
                this.model.submitting = false;
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    cx.notify();
                } else {
                    if let Some(cache) = GithubProjectCache::try_entity(cx) {
                        cache.update(cx, |c, _| c.invalidate_issues_lists_for_target(&pid));
                    }
                    this.refetch_if_open(&pid, number, cx);
                    this.load_list(cx);
                }
            },
        )
        .detach();
    }

    pub(super) fn set_status(
        &mut self,
        number: u32,
        status_id: String,
        duplicate_of: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        self.status_menu_open = false;
        self.duplicate_prompt_open = false;
        self.model.submitting = true;
        self.model.error = None;
        cx.notify();
        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| core.set_issue_status_for_target(&pid_bg, number, &status_id, duplicate_of),
            move |this, result, cx| {
                this.model.submitting = false;
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    cx.notify();
                } else {
                    if let Some(cache) = GithubProjectCache::try_entity(cx) {
                        cache.update(cx, |c, _| c.invalidate_issues_lists_for_target(&pid));
                    }
                    this.refetch_if_open(&pid, number, cx);
                    this.load_list(cx);
                }
            },
        )
        .detach();
    }

    pub(super) fn save_title_edit(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        let next = self.edit_title_input.read(cx).value().trim().to_string();
        if next.is_empty() {
            return;
        }
        if self
            .model
            .open
            .detail
            .as_ref()
            .is_some_and(|d| d.title == next)
        {
            self.model.open.editing_title = false;
            cx.notify();
            return;
        }
        let edit = IssueEdit {
            title: Some(next),
            ..Default::default()
        };
        self.model.submitting = true;
        cx.notify();
        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| core.edit_issue_for_target(&pid_bg, number, &edit),
            move |this, result, cx| {
                this.model.submitting = false;
                this.model.open.editing_title = false;
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    cx.notify();
                } else {
                    if let Some(cache) = GithubProjectCache::try_entity(cx) {
                        cache.update(cx, |c, _| c.invalidate_issues_lists_for_target(&pid));
                    }
                    this.refetch_if_open(&pid, number, cx);
                    this.load_list(cx);
                }
            },
        )
        .detach();
    }

    pub(super) fn save_body_edit(&mut self, number: u32, cx: &mut Context<Self>) {
        if self.model.submitting {
            return;
        }
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        let next = self.edit_body_input.read(cx).value().to_string();
        let edit = IssueEdit {
            body: Some(next),
            ..Default::default()
        };
        self.model.submitting = true;
        cx.notify();
        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| core.edit_issue_for_target(&pid_bg, number, &edit),
            move |this, result, cx| {
                this.model.submitting = false;
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.model.open.editing_body = false;
                    this.refetch_if_open(&pid, number, cx);
                }
            },
        )
        .detach();
    }

    pub(super) fn toggle_issue_label(
        &mut self,
        number: u32,
        label: String,
        add: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        let mut edit = IssueEdit::default();
        if add {
            edit.add_labels.push(label);
        } else {
            edit.remove_labels.push(label);
        }
        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| core.edit_issue_for_target(&pid_bg, number, &edit),
            move |this, result, cx| {
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.refetch_if_open(&pid, number, cx);
                }
            },
        )
        .detach();
    }

    pub(super) fn toggle_issue_assignee(
        &mut self,
        number: u32,
        user: String,
        add: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        let is_assign_self = add
            && self
                .model
                .open
                .detail
                .as_ref()
                .is_some_and(|d| !d.viewer.is_empty() && d.viewer == user);
        if is_assign_self {
            self.model.assigning_self = true;
            cx.notify();
        }
        let mut edit = IssueEdit::default();
        if add {
            edit.add_assignees.push(user);
        } else {
            edit.remove_assignees.push(user);
        }
        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| core.edit_issue_for_target(&pid_bg, number, &edit),
            move |this, result, cx| {
                if is_assign_self {
                    this.model.assigning_self = false;
                }
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.refetch_if_open(&pid, number, cx);
                }
            },
        )
        .detach();
    }

    pub(super) fn toggle_reaction(
        &mut self,
        subject_id: String,
        content: ReactionContent,
        add: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        let IssuesMode::Detail(number) = self.model.mode else {
            return;
        };
        if self.model.open.toggle_reaction(&subject_id, content, add) {
            self.sync_detail_slots();
            cx.notify();
        }
        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| core.toggle_reaction_for_target(&pid_bg, &subject_id, content, add),
            move |this, result, cx| {
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    this.refetch_if_open(&pid, number, cx);
                }
            },
        )
        .detach();
    }

    pub(super) fn timeline_callbacks(&self, cx: &mut Context<Self>) -> TimelineCallbacks {
        let weak_edit = cx.entity().downgrade();
        let weak_save = cx.entity().downgrade();
        let weak_cancel = cx.entity().downgrade();
        let weak_preview = cx.entity().downgrade();
        let weak_del = cx.entity().downgrade();
        let weak_collapse = cx.entity().downgrade();
        let weak_react = cx.entity().downgrade();
        let weak_ref = cx.entity().downgrade();

        TimelineCallbacks {
            on_start_edit_comment: Arc::new(move |id, body, window, cx| {
                let _updated = weak_edit.update(cx, |this, cx| {
                    this.edit_comment_preview = false;
                    this.edit_comment_input
                        .update(cx, |s, cx| s.set_value(body, window, cx));
                    this.model.open.collapsed_comments.remove(&id);
                    this.remeasure_editing_comment_slot(&id);
                    this.model.open.editing_comment = Some(id);
                    cx.notify();
                });
            }),
            on_save_edit_comment: Arc::new(move |id, body, cx| {
                let _updated = weak_save.update(cx, |this, cx| {
                    if this.model.submitting {
                        return;
                    }
                    let Some(pid) = this.model.target.clone() else {
                        return;
                    };
                    let IssuesMode::Detail(number) = this.model.mode else {
                        return;
                    };
                    this.model.submitting = true;
                    cx.notify();
                    let pid_bg = pid.clone();
                    run_core(
                        cx,
                        move |core| core.edit_comment_for_target(&pid_bg, &id, &body),
                        move |this, res, cx| {
                            this.model.submitting = false;
                            if let Err(e) = res {
                                this.model.error = Some(e.to_string());
                                cx.notify();
                            } else {
                                if let Some(cid) = this.model.open.editing_comment.take() {
                                    this.remeasure_editing_comment_slot(&cid);
                                }
                                this.refetch_if_open(&pid, number, cx);
                            }
                        },
                    )
                    .detach();
                });
            }),
            on_cancel_edit_comment: Arc::new(move |cx| {
                let _updated = weak_cancel.update(cx, |this, cx| {
                    if let Some(id) = this.model.open.editing_comment.take() {
                        this.remeasure_editing_comment_slot(&id);
                    }
                    cx.notify();
                });
            }),
            on_toggle_edit_preview: Arc::new(move |preview, _, cx| {
                let _updated = weak_preview.update(cx, |this, cx| {
                    this.edit_comment_preview = preview;
                    if let Some(id) = this.model.open.editing_comment.clone() {
                        this.remeasure_editing_comment_slot(&id);
                    }
                    cx.notify();
                });
            }),
            on_delete_comment: Arc::new(move |id, cx| {
                let _updated = weak_del.update(cx, |this, cx| {
                    let Some(pid) = this.model.target.clone() else {
                        return;
                    };
                    let IssuesMode::Detail(number) = this.model.mode else {
                        return;
                    };
                    let pid_bg = pid.clone();
                    run_core(
                        cx,
                        move |core| core.delete_comment_for_target(&pid_bg, &id),
                        move |this, res, cx| {
                            if let Err(e) = res {
                                this.model.error = Some(e.to_string());
                                cx.notify();
                            } else {
                                this.refetch_if_open(&pid, number, cx);
                            }
                        },
                    )
                    .detach();
                });
            }),
            on_toggle_comment_collapse: Arc::new(move |key, idx, cx| {
                let _updated = weak_collapse.update(cx, |this, cx| {
                    this.model.open.toggle_collapsed(&key);
                    this.remeasure_slot(IssueDetailSlot::Timeline(idx));
                    cx.notify();
                });
            }),
            on_toggle_reaction: Arc::new(move |sid, content, add, cx| {
                let _updated = weak_react.update(cx, |this, cx| {
                    this.toggle_reaction(sid, content, add, cx);
                });
            }),
            on_open_reference: Arc::new(move |num, is_pr, cx| {
                let _updated = weak_ref.update(cx, |this, cx| {
                    // A form being sent stays open until GitHub answers.
                    if this.model.mode == IssuesMode::Create && this.model.is_creating() {
                        return;
                    }
                    if is_pr {
                        if let Some(cb) = &this.on_open_pr {
                            cb(num, cx);
                        }
                    } else {
                        this.open_detail(num, cx);
                    }
                });
            }),
        }
    }
}
