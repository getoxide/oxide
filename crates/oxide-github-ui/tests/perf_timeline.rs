#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "performance regression tests: unwrap/expect/panic are test failures"
)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Entity, PlatformInput, ScrollDelta, ScrollEvent, TestAppContext,
    WindowBounds, WindowOptions, point, px, size,
};
use oxide_core::{
    CheckState, Core, GithubAvailability, IssueDetail, IssueSummary, IssuesState, MergeMethod,
    MergeState, PullRequest, PullRequestCheck, PullRequestDetail, PullRequestPhase,
    TimelineComment, TimelineItem,
};
use oxide_github_ui::github_cache::GithubProjectCache;
use oxide_github_ui::issues::surface::IssuesSurface;
use oxide_github_ui::pull_requests::surface::PullRequestsSurface;
use oxide_ui::storage::UiStorage;
use oxide_ui::widgets::images::GithubImageCache;

fn init_app(core: &Arc<Core>, storage: UiStorage, cx: &mut gpui_kit::App) {
    oxide_ui::init(core, storage, |_| false, cx);
    oxide_github_ui::init(cx);
}

fn ready_task<T: 'static>(task: gpui_kit::Task<T>) -> T {
    use std::future::Future as _;
    let mut task = std::pin::pin!(task);
    match task
        .as_mut()
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
    {
        std::task::Poll::Ready(output) => output,
        std::task::Poll::Pending => panic!("the task has not finished; run the executor first"),
    }
}

fn heavy_markdown_timeline(count: usize) -> Vec<TimelineItem> {
    (0..count)
        .map(|idx| {
            TimelineItem::Comment(TimelineComment {
                id: format!("IC_kwDOperf_{idx}"),
                author: format!("reviewer-{}", idx % 12),
                body: format!(
                    "### Review note #{idx}\n\n\
                     See @alice and @bob regarding `module_{idx}`:\n\n\
                     - Item one with **bold** and [link](https://github.com/getoxide/oxide/issues/{idx})\n\
                     - Item two with `inline_code_{idx}`\n\n\
                     ```rust\n\
                     pub fn check_{idx}(val: usize) -> usize {{\n\
                         val.saturating_add({idx})\n\
                     }}\n\
                     ```\n"
                ),
                created_at: "2026-01-01T00:00:00Z".to_string(),
                reactions: None,
            })
        })
        .collect()
}

#[gpui_kit::test]
fn issues_and_pr_450_item_timelines_render_in_viewport_time(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    let prs_slot: Rc<RefCell<Option<Entity<PullRequestsSurface>>>> = Rc::new(RefCell::new(None));
    let prs_slot_build = Rc::clone(&prs_slot);
    let task = cx.update(|cx| {
        init_app(&core, storage, cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(480.), px(720.)),
                ))),
                ..Default::default()
            },
            cx,
            move |window, cx| {
                let issues = cx.new(|cx| IssuesSurface::new(window, cx));
                let prs = cx.new(|cx| PullRequestsSurface::new(window, cx));
                *prs_slot_build.borrow_mut() = Some(prs);
                issues
            },
        )
    });
    cx.run_until_parked();
    let (handle, issues) = ready_task(task).expect("open window");
    let prs = prs_slot.borrow_mut().take().expect("prs surface");

    let item_count = if cfg!(debug_assertions) { 60 } else { 450 };
    let timeline = heavy_markdown_timeline(item_count);

    let issue_detail = IssueDetail {
        number: 1,
        title: "Heavy timeline issue".to_string(),
        body: "Root issue description".to_string(),
        state: "OPEN".to_string(),
        state_reason: String::new(),
        author: "author-1".to_string(),
        url: "https://github.com/org/repo/issues/1".to_string(),
        created_at: "2026-01-01T00:00:00Z".to_string(),
        labels: vec![],
        assignees: vec![],
        viewer: "me".to_string(),
        node_id: "I_node_1".to_string(),
        timeline: timeline.clone(),
        timeline_truncated: false,
        reactions: vec![],
        signed_images: vec![],
        parent: None,
        sub_issues_total: 0,
        sub_issues_completed: 0,
        sub_issues: vec![],
        blocked_by_count: 0,
        blocked_by: vec![],
        blocking: vec![],
        status: None,
        statuses: vec![],
    };

    let pr_detail = PullRequestDetail {
        pull_request: PullRequest {
            number: 1,
            title: "Heavy timeline PR".to_string(),
            url: "https://github.com/org/repo/pull/1".to_string(),
            draft: false,
            base: "main".to_string(),
            head: "feat/perf".to_string(),
            cross_repository: false,
            author: "author-1".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            status: None,
        },
        phase: PullRequestPhase::Open,
        body: "Root PR description".to_string(),
        checks: vec![],
        merge_state: MergeState::Clean,
        review_decision: None,
        reviewers: vec![],
        assignees: vec![],
        labels: vec![],
        additions: 10,
        deletions: 2,
        viewer: "me".to_string(),
        merge_methods: vec![MergeMethod::Squash],
        default_merge_method: Some(MergeMethod::Squash),
        delete_branch_on_merge: false,
        viewer_can_merge: true,
        viewer_is_admin: false,
        changed_files: 1,
        node_id: "PR_node_1".to_string(),
        timeline,
        timeline_truncated: false,
        reactions: vec![],
        signed_images: vec![],
    };

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    oxide_core::GithubTarget::Project(1),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_issues_list_for_target(
                    oxide_core::GithubTarget::Project(1),
                    (false, false, String::new()),
                    vec![IssueSummary {
                        number: 1,
                        title: "Heavy timeline issue".to_string(),
                        state: "OPEN".to_string(),
                        state_reason: String::new(),
                        author: "author-1".to_string(),
                        url: "https://github.com/org/repo/issues/1".to_string(),
                        created_at: "2026-01-01T00:00:00Z".to_string(),
                        labels: vec![],
                        assignees: vec![],
                        comments_count: item_count as u32,
                        parent: None,
                        sub_issues_total: 0,
                        sub_issues_completed: 0,
                        blocked_by_count: 0,
                        status: None,
                    }],
                );
                cache.put_issue_detail_for_target(oxide_core::GithubTarget::Project(1), 1, issue_detail);
                cache.put_prs_list_for_target(oxide_core::GithubTarget::Project(1), (oxide_core::PullRequestFilter::All, String::new()), vec![pr_detail.pull_request.clone()]);
                cache.put_pr_detail_for_target(oxide_core::GithubTarget::Project(1), 1, pr_detail);
            });

        issues.update(cx, |s, cx| {
            s.set_github_context(None, &oxide_github_ui::GithubContext::Project(1), cx);
            s.open_detail(1, cx);
        });
        window.render_frame(cx);
        window.click("issue-tab-conversation", cx);
        window.render_frame(cx);

        let mut issue_steady = Vec::new();
        for _ in 0..9 {
            let t0 = Instant::now();
            window.render_frame(cx);
            issue_steady.push(t0.elapsed());
        }
        let issue_avg_ms = issue_steady
            .iter()
            .map(|d| d.as_secs_f64() * 1000.0)
            .sum::<f64>()
            / issue_steady.len() as f64;
        eprintln!(
            "PERF-01 IssuesSurface ({item_count} items) steady-state avg: {issue_avg_ms:.2} ms/frame"
        );
        #[cfg(not(debug_assertions))]
        assert!(
            issue_avg_ms < 16.0,
            "IssuesSurface steady-state render_frame took {issue_avg_ms:.2} ms/frame, expected < 16.0 ms"
        );

        // Now benchmark PullRequestsSurface in a second window.
        prs.update(cx, |s, cx| {
            s.set_github_context(None, &oxide_github_ui::GithubContext::Project(1), cx);
            s.open_detail(1, cx);
        });
    })
    .unwrap();

    let pr_task = cx.update(|cx| {
        let prs_view = prs.clone();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(480.), px(720.)),
                ))),
                ..Default::default()
            },
            move |_, _| prs_view,
        )
    });
    cx.run_until_parked();
    let pr_handle = ready_task(pr_task).expect("open pr window");
    cx.update_window(pr_handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let mut pr_steady = Vec::new();
        for _ in 0..9 {
            let t0 = Instant::now();
            window.render_frame(cx);
            pr_steady.push(t0.elapsed());
        }
        let pr_avg_ms = pr_steady
            .iter()
            .map(|d| d.as_secs_f64() * 1000.0)
            .sum::<f64>()
            / pr_steady.len() as f64;
        eprintln!(
            "PERF-01 PullRequestsSurface ({item_count} items) steady-state avg: {pr_avg_ms:.2} ms/frame"
        );
        #[cfg(not(debug_assertions))]
        assert!(
            pr_avg_ms < 16.0,
            "PullRequestsSurface steady-state render_frame took {pr_avg_ms:.2} ms/frame, expected < 16.0 ms"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn github_image_cache_coalesces_burst_notifications(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    let notify_count = Rc::new(Cell::new(0usize));
    let notify_count_obs = Rc::clone(&notify_count);
    let cache = cx.update(|cx| {
        init_app(&core, storage, cx);
        let cache = GithubImageCache::try_entity(cx).expect("image cache");
        cx.observe(&cache, move |_, _| {
            notify_count_obs.set(notify_count_obs.get() + 1);
        })
        .detach();
        cache
    });

    cx.update(|cx| {
        cache.update(cx, |c, cx| {
            for idx in 0..20 {
                c.record_fetched_entry(format!("avatar:user:u{idx}:24"), None, cx);
            }
        });
    });

    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();

    let count = notify_count.get();
    eprintln!("PERF-01 GithubImageCache 20 completions coalesced into {count} notifications");
    assert!(
        (1..=3).contains(&count),
        "expected 1..=3 coalesced notifications, got {count}"
    );
}

fn heavy_pr_description_markdown() -> String {
    let mut body = String::from("## Summary\n\n");
    for section in 1..=4 {
        body.push_str(&format!(
            "- **Section {section} (`surface_{section}.rs`)**:\n  \
             - Rebuilt `component_{section}` at `296px` with `StyleRefinement`, `OxideTheme::read(cx).palette`, `palette.element`, `palette.text_bright`, and `palette.text_accent`.\n  \
             - Synchronized `Condvar` + `LspManager` generation + `ResponseSlot` draining on `$/oxide/serverExited` so `initialize` cannot overwrite `NotInstalled`.\n  \
             - [x] Verified `node tools/check.mjs fast` (`rust-fmt`, `process-builders`, `platform-layer`, `adr-numbers`, `maintainer-scripts`).\n\n"
        ));
    }
    body.push_str(
        "```rust\npub fn check_scroll_budget(ms: f64) -> bool {\n    ms < 8.33\n}\n```\n\n\
         | Check | Status | Notes |\n\
         | --- | --- | --- |\n\
         | `rust-fmt` | Passed | Formatting |\n\
         | `clippy` | Passed | Zero warnings |\n\n\
         ## Details\n\n\
         1. Virtualized `PrDetailSlot` and `IssueDetailSlot`.\n\
         1. Retained `MarkdownViewCache` across scroll eviction.\n\
         1. Added `Entity::cached` on `WorkspaceShell` panes.\n",
    );
    body
}

#[gpui_kit::test]
fn expanded_heavy_pr_and_issue_description_scroll_within_120hz_budget(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    let prs_slot: Rc<RefCell<Option<Entity<PullRequestsSurface>>>> = Rc::new(RefCell::new(None));
    let prs_slot_build = Rc::clone(&prs_slot);
    let task = cx.update(|cx| {
        init_app(&core, storage, cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(480.), px(720.)),
                ))),
                ..Default::default()
            },
            cx,
            move |window, cx| {
                let issues = cx.new(|cx| IssuesSurface::new(window, cx));
                let prs = cx.new(|cx| PullRequestsSurface::new(window, cx));
                *prs_slot_build.borrow_mut() = Some(prs);
                issues
            },
        )
    });
    cx.run_until_parked();
    let (handle, issues) = ready_task(task).expect("open window");
    let prs = prs_slot.borrow_mut().take().expect("prs surface");

    let heavy_body = heavy_pr_description_markdown();
    let timeline = heavy_markdown_timeline(60);
    let checks: Vec<PullRequestCheck> = (0..25)
        .map(|i| PullRequestCheck {
            name: format!("ci-job-{i}"),
            state: match i % 5 {
                0 => CheckState::Pending,
                1 => CheckState::Failure,
                _ => CheckState::Success,
            },
            required: i < 10,
            url: Some(format!("https://github.com/org/repo/runs/{i}")),
            timed_out: false,
            queued: false,
            run_id: None,
        })
        .collect();

    let issue_detail = IssueDetail {
        number: 724,
        title: "Heavy expanded issue description".to_string(),
        state: "OPEN".to_string(),
        state_reason: String::new(),
        author: "author-1".to_string(),
        url: "https://github.com/org/repo/issues/724".to_string(),
        created_at: "2026-01-01T00:00:00Z".to_string(),
        body: heavy_body.clone(),
        labels: vec![],
        assignees: vec![],
        node_id: "I_kwDO724".to_string(),
        viewer: "viewer".to_string(),
        reactions: vec![],
        signed_images: vec![],
        parent: None,
        sub_issues: vec![],
        sub_issues_total: 0,
        sub_issues_completed: 0,
        blocked_by: vec![],
        blocking: vec![],
        status: None,
        statuses: vec![],
        blocked_by_count: 0,
        timeline: timeline.clone(),
        timeline_truncated: false,
    };
    let pr_detail = PullRequestDetail {
        pull_request: PullRequest {
            number: 724,
            title: "Heavy expanded PR description".to_string(),
            draft: false,
            author: "author-1".to_string(),
            head: "fix/perf".to_string(),
            base: "main".to_string(),
            cross_repository: false,
            url: "https://github.com/org/repo/pull/724".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            status: None,
        },
        phase: PullRequestPhase::Open,
        body: heavy_body,
        labels: vec![],
        assignees: vec![],
        reviewers: vec![],
        node_id: "PR_kwDO724".to_string(),
        viewer: "viewer".to_string(),
        reactions: vec![],
        timeline,
        timeline_truncated: false,
        additions: 120,
        deletions: 45,
        changed_files: 6,
        checks,
        merge_state: MergeState::Clean,
        review_decision: None,
        viewer_can_merge: true,
        viewer_is_admin: false,
        merge_methods: vec![MergeMethod::Squash],
        default_merge_method: Some(MergeMethod::Squash),
        delete_branch_on_merge: true,
        signed_images: vec![],
    };

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("github cache")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    oxide_core::GithubTarget::Project(1),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_issues_list_for_target(
                    oxide_core::GithubTarget::Project(1),
                    (false, false, String::new()),
                    vec![IssueSummary {
                        number: 724,
                        title: issue_detail.title.clone(),
                        state: issue_detail.state.clone(),
                        state_reason: issue_detail.state_reason.clone(),
                        author: issue_detail.author.clone(),
                        url: issue_detail.url.clone(),
                        created_at: issue_detail.created_at.clone(),
                        labels: vec![],
                        assignees: vec![],
                        comments_count: issue_detail.timeline.len() as u32,
                        parent: None,
                        sub_issues_total: 0,
                        sub_issues_completed: 0,
                        blocked_by_count: 0,
                        status: None,
                    }],
                );
                cache.put_issue_detail_for_target(oxide_core::GithubTarget::Project(1), 724, issue_detail);
                cache.put_prs_list_for_target(oxide_core::GithubTarget::Project(1), (oxide_core::PullRequestFilter::All, String::new()), vec![pr_detail.pull_request.clone()]);
                cache.put_pr_detail_for_target(oxide_core::GithubTarget::Project(1), 724, pr_detail);
            });

        issues.update(cx, |s, cx| {
            s.set_github_context(None, &oxide_github_ui::GithubContext::Project(1), cx);
            s.open_detail(724, cx);
        });
        window.render_frame(cx);
        window.click("issue-tab-description", cx);
        window.render_frame(cx);
        let scroll_pos = window
            .try_find("issue-detail-loaded")
            .expect("issue detail loaded")
            .bounds()
            .center();
        let mut issue_scroll_times = Vec::new();
        for step in 0..24 {
            let delta_y = if step < 16 { px(-75.0) } else { px(75.0) };
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: scroll_pos,
                    delta: ScrollDelta::Pixels(point(px(0.), delta_y)),
                    ..Default::default()
                }),
                cx,
            );
            let t0 = Instant::now();
            window.render_frame(cx);
            issue_scroll_times.push(t0.elapsed());
        }
        let issue_avg_ms = issue_scroll_times
            .iter()
            .map(|d| d.as_secs_f64() * 1000.0)
            .sum::<f64>()
            / issue_scroll_times.len() as f64;
        eprintln!(
            "PERF-02 IssuesSurface expanded description scroll avg: {issue_avg_ms:.2} ms/frame"
        );
        #[cfg(not(debug_assertions))]
        assert!(
            issue_avg_ms < 4.0,
            "IssuesSurface expanded description scroll took {issue_avg_ms:.2} ms/frame, expected < 4.0 ms"
        );

        prs.update(cx, |s, cx| {
            s.set_github_context(None, &oxide_github_ui::GithubContext::Project(1), cx);
            s.open_detail(724, cx);
        });
    })
    .unwrap();

    let pr_task = cx.update(|cx| {
        let prs_view = prs.clone();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(480.), px(720.)),
                ))),
                ..Default::default()
            },
            move |_, _| prs_view,
        )
    });
    cx.run_until_parked();
    let pr_handle = ready_task(pr_task).expect("open pr window");
    cx.update_window(pr_handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("pr-tab-description", cx);
        window.render_frame(cx);

        let scroll_pos = window
            .try_find("pr-detail-loaded")
            .expect("pr detail loaded")
            .bounds()
            .center();
        let mut pr_scroll_times = Vec::new();
        for step in 0..24 {
            let delta_y = if step < 16 { px(-75.0) } else { px(75.0) };
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: scroll_pos,
                    delta: ScrollDelta::Pixels(point(px(0.), delta_y)),
                    ..Default::default()
                }),
                cx,
            );
            let t0 = Instant::now();
            window.render_frame(cx);
            pr_scroll_times.push(t0.elapsed());
        }
        let pr_avg_ms = pr_scroll_times
            .iter()
            .map(|d| d.as_secs_f64() * 1000.0)
            .sum::<f64>()
            / pr_scroll_times.len() as f64;
        eprintln!(
            "PERF-02 PullRequestsSurface expanded description scroll avg: {pr_avg_ms:.2} ms/frame"
        );
        #[cfg(not(debug_assertions))]
        assert!(
            pr_avg_ms < 4.0,
            "PullRequestsSurface expanded description scroll took {pr_avg_ms:.2} ms/frame, expected < 4.0 ms"
        );
    })
    .unwrap();
}
