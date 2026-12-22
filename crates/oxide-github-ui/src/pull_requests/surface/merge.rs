//! Actions that change a pull request: merge, auto-merge, close, draft, update the branch.

use super::*;

impl PullRequestsSurface {
    pub(super) fn show_outcome(&mut self, kind: &'static str, number: u32, cx: &mut Context<Self>) {
        self.model.outcome = Some((kind, number));
        self._outcome_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _updated = weak.update(cx, |this, cx| {
                this.model.outcome = None;
                cx.notify();
            });
        }));
    }

    pub(super) fn finish_pr_merge(&mut self, number: u32, cx: &mut Context<Self>) {
        let merged = self
            .model
            .take_merged(number, cx.background_executor().now());

        let linger_duration = preferences::merged_pr_linger_duration(&CoreGlobal::read(cx).storage);
        if let Some(pid) = self.model.target.as_ref()
            && let Some(cache) = GithubProjectCache::try_entity(cx)
        {
            cache.update(cx, |c, _| c.invalidate_prs_lists_for_target(pid));
        }
        if !linger_duration.is_zero()
            && let Some((pr, index)) = merged
        {
            let merged_at = cx.background_executor().now();
            let dismiss_task = cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(linger_duration).await;
                let _updated = weak.update(cx, |this, cx| {
                    this.dismiss_recently_merged(number, cx);
                });
            });
            self.model
                .linger_merged(pr, index, merged_at, linger_duration, dismiss_task);
        }

        self.model.outcome = None;
        self._outcome_task = None;
        self.leave_done_pr(number, cx);
    }

    /// Goes back to the list after `number` was merged or closed, unless the dock moved on.
    pub(super) fn leave_done_pr(&mut self, number: u32, cx: &mut Context<Self>) {
        if self.model.leave_done(number) {
            self.load_list(cx);
        }
        cx.notify();
    }

    pub(super) fn dismiss_recently_merged(&mut self, number: u32, cx: &mut Context<Self>) {
        if self.model.dismiss_recently_merged(number) {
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
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        let delete_branch = self.model.delete_branch_on_merge;
        self.merge_menu_open = false;
        self.model.begin_merge(method, auto);
        cx.notify();

        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| {
                core.merge_pull_request_for_target(&pid_bg, number, method, delete_branch, auto)
            },
            move |this, result, cx| {
                this.model.end_merge_action();
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    cx.notify();
                } else if auto {
                    this.model.auto_merge = true;
                    this.refetch_if_open(&pid, number, cx);
                } else if this.model.target.as_ref() == Some(&pid) {
                    this.finish_pr_merge(number, cx);
                } else if let Some(cache) = GithubProjectCache::try_entity(cx) {
                    cache.update(cx, |c, _| c.invalidate_prs_lists_for_target(&pid));
                }
            },
        )
        .detach();
    }

    pub(super) fn disable_auto_merge(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        self.merge_menu_open = false;
        self.model.begin_disable_auto_merge();
        cx.notify();

        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| core.disable_pull_request_auto_merge_for_target(&pid_bg, number),
            move |this, result, cx| {
                this.model.end_merge_action();
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    cx.notify();
                } else {
                    this.model.auto_merge = false;
                    this.refetch_if_open(&pid, number, cx);
                }
            },
        )
        .detach();
    }

    /// Runs the failed jobs of `runs` again.
    pub(super) fn rerun_failed_jobs(
        &mut self,
        number: u32,
        runs: Vec<u64>,
        cx: &mut Context<Self>,
    ) {
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        self.merge_menu_open = false;
        self.model.begin_rerun();
        cx.notify();

        let pid_bg = pid.clone();
        let runs_bg = runs.clone();
        run_core(
            cx,
            move |core| core.rerun_failed_jobs_for_target(&pid_bg, &runs_bg),
            move |this, result, cx| this.finish_rerun(&pid, number, &runs, result, cx),
        )
        .detach();
    }

    /// On success the jobs show as running at once and the fast poll takes over: right after the
    /// request GitHub can still report the old failures. On a refusal the detail is read again, as
    /// some of the runs may have started.
    pub(super) fn finish_rerun(
        &mut self,
        target: &oxide_core::GithubTarget,
        number: u32,
        runs: &[u64],
        result: oxide_core::Result<()>,
        cx: &mut Context<Self>,
    ) {
        self.model.end_merge_action();
        if let Err(err) = result {
            // The fetch clears the error, so it is set after.
            self.refetch_if_open(target, number, cx);
            self.model.error = Some(err.to_string());
        } else if self.model.target.as_ref() == Some(target)
            && let Some(detail) = self.model.mark_rerun(number, runs)
            && let Some(cache) = GithubProjectCache::try_entity(cx)
        {
            cache.update(cx, |c, _| {
                c.put_pr_detail_for_target(target.clone(), number, detail);
            });
        }
        cx.notify();
    }

    pub(super) fn close_pr(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        self.model.begin_action_kind(PendingPrAction::Close);
        cx.notify();
        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| core.close_pull_request_for_target(&pid_bg, number),
            move |this, result, cx| {
                this.model.end_action();
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    cx.notify();
                } else {
                    if let Some(cache) = GithubProjectCache::try_entity(cx) {
                        cache.update(cx, |c, _| c.invalidate_prs_lists_for_target(&pid));
                    }
                    if this.model.target.as_ref() == Some(&pid) {
                        this.show_outcome("closed", number, cx);
                        this.leave_done_pr(number, cx);
                    }
                }
            },
        )
        .detach();
    }

    pub(super) fn set_draft_flag(&mut self, number: u32, draft: bool, cx: &mut Context<Self>) {
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        self.model.begin_action_kind(if draft {
            PendingPrAction::ConvertToDraft
        } else {
            PendingPrAction::MarkReady
        });
        cx.notify();
        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| core.set_pull_request_draft_for_target(&pid_bg, number, draft),
            move |this, result, cx| {
                this.model.end_action();
                if let Err(err) = result {
                    this.model.error = Some(err.to_string());
                    cx.notify();
                } else {
                    if let Some(cache) = GithubProjectCache::try_entity(cx) {
                        cache.update(cx, |c, _| c.invalidate_prs_lists_for_target(&pid));
                    }
                    this.refetch_if_open(&pid, number, cx);
                    this.load_list(cx);
                }
            },
        )
        .detach();
    }

    pub(super) fn update_branch(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(pid) = self.model.target.clone() else {
            return;
        };
        self.model.begin_action_kind(PendingPrAction::UpdateBranch);
        cx.notify();
        let pid_bg = pid.clone();
        run_core(
            cx,
            move |core| core.update_pull_request_branch_for_target(&pid_bg, number),
            move |this, result, cx| {
                this.model.end_action();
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
}
