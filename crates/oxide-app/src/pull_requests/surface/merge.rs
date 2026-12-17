//! Actions that change a pull request: merge, auto-merge, close, draft, update the branch.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MergeActionInFlight {
    Merging,
    EnablingAutoMerge,
    DisablingAutoMerge,
}

pub(super) struct RecentlyMergedPr {
    pub(super) pr: PullRequest,
    pub(super) merged_at: std::time::Instant,
    pub(super) duration: Duration,
    pub(super) preferred_index: usize,
    pub(super) _dismiss_task: Task<()>,
}

impl PullRequestsSurface {
    pub(super) fn show_outcome(&mut self, kind: &'static str, number: u32, cx: &mut Context<Self>) {
        self.outcome = Some((kind, number));
        self._outcome_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _updated = weak.update(cx, |this, cx| {
                this.outcome = None;
                cx.notify();
            });
        }));
    }

    pub(super) fn finish_pr_merge(&mut self, number: u32, cx: &mut Context<Self>) {
        let existing_index = self.prs.iter().position(|pr| pr.number == number);
        let snapshot = self
            .detail
            .as_ref()
            .filter(|d| d.pull_request.number == number)
            .map(|d| d.pull_request.clone())
            .or_else(|| existing_index.and_then(|idx| self.prs.get(idx).cloned()));

        self.prs.retain(|pr| pr.number != number);
        self.track_conflicts(true, cx);
        self.recently_merged.retain(|m| m.pr.number != number);

        let linger_duration = preferences::merged_pr_linger_duration(&CoreGlobal::read(cx).storage);
        if let Some(pid) = self.project_id
            && let Some(cache) = GithubProjectCache::try_entity(cx)
        {
            cache.update(cx, |c, _| c.invalidate_prs_lists(pid));
        }
        if !linger_duration.is_zero()
            && let Some(mut pr) = snapshot
        {
            pr.draft = false;
            let merged_at = cx.background_executor().now();
            let dismiss_task = cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(linger_duration).await;
                let _updated = weak.update(cx, |this, cx| {
                    this.dismiss_recently_merged(number, cx);
                });
            });
            self.recently_merged.push(RecentlyMergedPr {
                pr,
                merged_at,
                duration: linger_duration,
                preferred_index: existing_index.unwrap_or(0),
                _dismiss_task: dismiss_task,
            });
        }
        self.pr_list_generation = self.pr_list_generation.wrapping_add(1);

        self.outcome = None;
        self._outcome_task = None;
        self.leave_done_pr(number, cx);
    }

    /// Goes back to the list after `number` was merged or closed, unless the dock moved on.
    pub(super) fn leave_done_pr(&mut self, number: u32, cx: &mut Context<Self>) {
        if self.mode == PrMode::List || self.mode == PrMode::Detail(number) {
            self.mode = PrMode::List;
            self.load_list(cx);
        }
        cx.notify();
    }

    pub(super) fn dismiss_recently_merged(&mut self, number: u32, cx: &mut Context<Self>) {
        let before = self.recently_merged.len();
        self.recently_merged.retain(|m| m.pr.number != number);
        self.prs.retain(|pr| pr.number != number);
        if self.recently_merged.len() != before {
            self.pr_list_generation = self.pr_list_generation.wrapping_add(1);
            cx.notify();
        }
    }

    pub(super) fn merge_pr(
        &mut self,
        number: u32,
        method: MergeMethod,
        auto: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.selected_merge_method = Some(method);
        let delete_branch = self.delete_branch_on_merge;
        self.merge_menu_open = false;
        self.merge_in_flight = Some(if auto {
            MergeActionInFlight::EnablingAutoMerge
        } else {
            MergeActionInFlight::Merging
        });
        self.submitting = true;
        self.error = None;
        cx.notify();

        run_core(
            cx,
            move |core| core.merge_pull_request(pid, number, method, delete_branch, auto),
            move |this, result, cx| {
                this.submitting = false;
                this.merge_in_flight = None;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else if auto {
                    this.auto_merge = true;
                    this.refetch_if_open(pid, number, cx);
                } else if this.project_id == Some(pid) {
                    this.finish_pr_merge(number, cx);
                } else if let Some(cache) = GithubProjectCache::try_entity(cx) {
                    cache.update(cx, |c, _| c.invalidate_prs_lists(pid));
                }
            },
        )
        .detach();
    }

    pub(super) fn disable_auto_merge(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.merge_menu_open = false;
        self.merge_in_flight = Some(MergeActionInFlight::DisablingAutoMerge);
        self.submitting = true;
        self.error = None;
        cx.notify();

        run_core(
            cx,
            move |core| core.disable_pull_request_auto_merge(pid, number),
            move |this, result, cx| {
                this.submitting = false;
                this.merge_in_flight = None;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.auto_merge = false;
                    this.refetch_if_open(pid, number, cx);
                }
            },
        )
        .detach();
    }

    pub(super) fn close_pr(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.submitting = true;
        self.error = None;
        cx.notify();
        run_core(
            cx,
            move |core| core.close_pull_request(pid, number),
            move |this, result, cx| {
                this.submitting = false;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    if let Some(cache) = GithubProjectCache::try_entity(cx) {
                        cache.update(cx, |c, _| c.invalidate_prs_lists(pid));
                    }
                    if this.project_id == Some(pid) {
                        this.show_outcome("closed", number, cx);
                        this.leave_done_pr(number, cx);
                    }
                }
            },
        )
        .detach();
    }

    pub(super) fn set_draft_flag(&mut self, number: u32, draft: bool, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.submitting = true;
        self.error = None;
        cx.notify();
        run_core(
            cx,
            move |core| core.set_pull_request_draft(pid, number, draft),
            move |this, result, cx| {
                this.submitting = false;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    if let Some(cache) = GithubProjectCache::try_entity(cx) {
                        cache.update(cx, |c, _| c.invalidate_prs_lists(pid));
                    }
                    this.refetch_if_open(pid, number, cx);
                    this.load_list(cx);
                }
            },
        )
        .detach();
    }

    pub(super) fn update_branch(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        self.submitting = true;
        self.error = None;
        cx.notify();
        run_core(
            cx,
            move |core| core.update_pull_request_branch(pid, number),
            move |this, result, cx| {
                this.submitting = false;
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.refetch_if_open(pid, number, cx);
                }
            },
        )
        .detach();
    }
}
