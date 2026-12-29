use super::list_view::merged_countdown_remaining;
use super::*;
use crate::GithubContext;
use crate::widgets::github_link_drag::test_support::drag_onto_probe;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};
use oxide_core::IssuesState;
use oxide_core::{Core, GithubTarget};
use oxide_ui::drag::DraggedGithubLink;

fn sample_pr(number: u32, title: &str) -> PullRequest {
    PullRequest {
        number,
        title: title.to_string(),
        url: format!("https://github.com/org/repo/pull/{number}"),
        draft: false,
        base: "main".to_string(),
        head: format!("feat/{number}"),
        cross_repository: false,
        author: format!("author-{number}"),
        created_at: "2026-01-01T00:00:00Z".to_string(),
        status: None,
    }
}

fn sample_pr_detail(number: u32, title: &str, body: &str) -> PullRequestDetail {
    PullRequestDetail {
        pull_request: sample_pr(number, title),
        phase: PullRequestPhase::Open,
        body: body.to_string(),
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
        node_id: format!("PR_node_{number}"),
        timeline: vec![],
        timeline_truncated: false,
        reactions: vec![],
        signed_images: vec![],
    }
}

fn setup_surface(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    tempfile::TempDir,
    gpui_kit::AnyWindowHandle,
    Entity<PullRequestsSurface>,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = oxide_ui::storage::UiStorage::in_memory();
    let task = cx.update(|cx| {
        crate::test_support::init_app(&core, storage, cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(480.), px(720.)),
                ))),
                ..Default::default()
            },
            cx,
            |window, cx| cx.new(|cx| PullRequestsSurface::new(window, cx)),
        )
    });
    cx.run_until_parked();
    let mut task = std::pin::pin!(task);
    let (handle, surface) = match Future::poll(
        task.as_mut(),
        &mut std::task::Context::from_waker(std::task::Waker::noop()),
    ) {
        std::task::Poll::Ready(res) => res.expect("open window"),
        std::task::Poll::Pending => panic!("open_window task did not finish"),
    };
    (temp, handle, surface)
}

#[gpui_kit::test]
fn dragging_a_pull_request_row_carries_its_url_without_opening_it(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);

    cx.update_window(handle, |_, window, cx| {
        let mut pr = sample_pr(10, "PR Ten");
        pr.url = "https://github.com/org/repo/pull/10".to_string();
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    GithubTarget::Project(1),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_prs_list_for_target(
                    GithubTarget::Project(1),
                    (PullRequestFilter::All, String::new()),
                    vec![pr],
                );
            });
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx)
        });

        let dropped = drag_onto_probe(surface.clone(), "pr-row-10", window, cx);

        assert_eq!(
            dropped,
            Some(DraggedGithubLink::pull_request(
                10,
                "PR Ten",
                "https://github.com/org/repo/pull/10"
            ))
        );
        assert!(window.try_find("pr-row-10").is_some());
    })
    .expect("update window");
}

#[gpui_kit::test]
fn a_late_merge_or_change_leaves_the_pull_request_opened_since(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    cx.update_window(handle, |_, _, cx| {
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(10, cx);
            s.open_detail(12, cx);
            s.finish_pr_merge(10, cx);
            assert_eq!(s.open_number(), Some(12));
            s.refetch_if_open(&GithubTarget::Project(1), 10, cx);
            assert_eq!(s.open_number(), Some(12));
            s.finish_pr_merge(12, cx);
            assert_eq!(s.open_number(), None);
        });
    })
    .expect("update window");
}

#[gpui_kit::test]
fn switching_from_loaded_pr_to_uncached_clears_stale_detail_and_renders_summary_skeleton(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let d1 = sample_pr_detail(10, "PR Ten", "Body ten");
    let p1 = sample_pr(10, "PR Ten");
    let p2 = sample_pr(11, "PR Eleven");

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    GithubTarget::Project(1),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_prs_list_for_target(
                    GithubTarget::Project(1),
                    (PullRequestFilter::All, String::new()),
                    vec![p1, p2],
                );
                cache.put_pr_detail_for_target(GithubTarget::Project(1), 10, d1);
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(10, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("pr-detail-loaded").is_some());
        assert!(window.try_find("pr-detail-skeleton").is_none());

        let prev_scroll_gen = surface.read(cx).model.detail_scroll_generation;
        surface.update(cx, |s, cx| {
            s.open_detail(11, cx);
        });
        window.render_frame(cx);

        let state = surface.read(cx);
        assert_eq!(state.model.mode, PrMode::Detail(11));
        assert!(state.model.detail.is_none());
        assert!(state.model.detail_loading);
        assert!(state.detail_slots.is_empty());
        assert_eq!(state.detail_list_state.item_count(), 0);
        assert_eq!(state.model.detail_scroll_generation, prev_scroll_gen + 1);
        assert!(window.try_find("pr-detail-loaded").is_none());
        assert!(window.try_find("pr-detail-title").is_some());
        assert!(window.try_find("pr-detail-header-meta").is_some());
        assert!(window.try_find("pr-tab-overview").is_some());
        assert!(window.try_find("pr-detail-skeleton").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn late_out_of_order_response_for_previous_pr_does_not_overwrite_current_pr(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let d1 = sample_pr_detail(10, "PR Ten", "Stale ten");
    let d2 = sample_pr_detail(11, "PR Eleven", "Fresh eleven");

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    GithubTarget::Project(1),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_prs_list_for_target(
                    GithubTarget::Project(1),
                    (PullRequestFilter::All, String::new()),
                    vec![sample_pr(10, "PR Ten"), sample_pr(11, "PR Eleven")],
                );
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(10, cx);
        });
        let req_1 = surface.read(cx).model.detail_request_id;

        surface.update(cx, |s, cx| {
            s.open_detail(11, cx);
        });
        let req_2 = surface.read(cx).model.detail_request_id;

        let p1 = GithubTarget::Project(1);
        surface.update(cx, |s, cx| {
            s.apply_detail_result(req_1, &p1, 10, Ok((d1, None)), cx);
        });
        window.render_frame(cx);

        let state = surface.read(cx);
        assert_eq!(state.model.mode, PrMode::Detail(11));
        assert!(state.model.detail.is_none());
        assert!(state.model.detail_loading);
        assert!(window.try_find("pr-detail-loaded").is_none());

        surface.update(cx, |s, cx| {
            s.apply_detail_result(req_2, &p1, 11, Ok((d2, None)), cx);
        });
        window.render_frame(cx);

        let state = surface.read(cx);
        assert_eq!(
            state.model.detail.as_ref().map(|d| d.pull_request.number),
            Some(11)
        );
        assert!(!state.model.detail_loading);
        assert!(window.try_find("pr-detail-loaded").is_some());
        assert!(window.try_find("pr-detail-skeleton").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn switching_to_cached_pr_renders_immediately_without_skeleton(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    let d1 = sample_pr_detail(10, "PR Ten", "Body ten");
    let d3 = sample_pr_detail(12, "PR Twelve", "Body twelve");

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    GithubTarget::Project(1),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_prs_list_for_target(
                    GithubTarget::Project(1),
                    (PullRequestFilter::All, String::new()),
                    vec![sample_pr(10, "PR Ten"), sample_pr(12, "PR Twelve")],
                );
                cache.put_pr_detail_for_target(GithubTarget::Project(1), 10, d1);
                cache.put_pr_detail_for_target(GithubTarget::Project(1), 12, d3);
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(10, cx);
        });
        window.render_frame(cx);

        surface.update(cx, |s, cx| {
            s.open_detail(12, cx);
        });
        window.render_frame(cx);

        let state = surface.read(cx);
        assert_eq!(state.model.mode, PrMode::Detail(12));
        assert_eq!(
            state.model.detail.as_ref().map(|d| d.pull_request.number),
            Some(12)
        );
        assert!(!state.model.detail_loading);
        assert!(window.try_find("pr-detail-skeleton").is_none());
        assert!(window.try_find("pr-detail-loaded").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn merge_split_button_shows_material_spinner_while_merging(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    let d1 = sample_pr_detail(10, "PR Ten", "Body ten");
    let pid = 999_999;

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    GithubTarget::Project(pid),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_prs_list_for_target(
                    GithubTarget::Project(pid),
                    (PullRequestFilter::All, String::new()),
                    vec![sample_pr(10, "PR Ten")],
                );
                cache.put_pr_detail_for_target(GithubTarget::Project(pid), 10, d1);
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(pid), cx);
            s.open_detail(10, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("pr-merge-split-loading").is_none());

        surface.update(cx, |s, cx| {
            s.model.submitting = true;
            s.model.merge_in_flight = Some(MergeActionInFlight::Merging);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("pr-merge-split-loading").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn merged_pr_lingers_as_purple_card_with_progress_bar_then_disappears(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let d1 = sample_pr_detail(10, "PR Ten", "Body ten");
    let pid = 999_999;

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    GithubTarget::Project(pid),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_prs_list_for_target(
                    GithubTarget::Project(pid),
                    (PullRequestFilter::All, String::new()),
                    vec![sample_pr(10, "PR Ten")],
                );
                cache.put_pr_detail_for_target(GithubTarget::Project(pid), 10, d1);
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(pid), cx);
            s.open_detail(10, cx);
        });
        window.render_frame(cx);

        surface.update(cx, |s, cx| {
            s.finish_pr_merge(10, cx);
        });
        window.render_frame(cx);

        let state = surface.read(cx);
        assert_eq!(state.model.mode, PrMode::List);
        assert!(state.model.outcome.is_none());
        assert_eq!(state.model.visible_pr_count(), 1);
        assert!(window.try_find("pr-list-outcome").is_none());
        assert!(window.try_find("pr-row-10").is_some());
        assert!(window.try_find("pr-row-merged-badge-10").is_some());
        assert!(window.try_find("pr-row-merged-progress-10").is_some());

        // Stale GitHub list responses should not duplicate or resurrect the merged PR.
        surface.update(cx, |s, cx| {
            s.model.prs.push(sample_pr(10, "PR Ten"));
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.visible_pr_count(), 1);
    })
    .unwrap();

    // Advance past the default 5-second linger duration and verify the card disappears.
    cx.run_until_parked();
    cx.background_executor.advance_clock(
        Duration::from_secs(preferences::DEFAULT_MERGED_PR_LINGER_SECS) + Duration::from_millis(50),
    );
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let state = surface.read(cx);
        assert_eq!(state.model.visible_pr_count(), 0);
        assert!(window.try_find("pr-row-10").is_none());
        assert!(window.try_find("pr-row-merged-badge-10").is_none());
    })
    .unwrap();
}

#[test]
fn merged_countdown_remaining_drains_from_right_to_left() {
    let dur = Duration::from_secs(5);
    assert!((merged_countdown_remaining(Duration::ZERO, dur) - 1.0).abs() < 1e-6);
    assert!((merged_countdown_remaining(Duration::from_millis(2500), dur) - 0.5).abs() < 1e-6);
    assert!(merged_countdown_remaining(dur, dur).abs() < 1e-6);
    assert!(merged_countdown_remaining(Duration::from_secs(9), dur).abs() < 1e-6);
    assert!(merged_countdown_remaining(Duration::from_secs(1), Duration::ZERO).abs() < 1e-6);
}

#[gpui_kit::test]
fn merged_pr_lingers_for_configured_duration_and_respects_immediate_mode(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let d1 = sample_pr_detail(10, "PR Ten", "Body ten");
    let d2 = sample_pr_detail(11, "PR Eleven", "Body eleven");

    cx.update_window(handle, |_, window, cx| {
        let storage = CoreGlobal::read(cx).storage.clone();
        preferences::set_merged_pr_linger_secs(&storage, 10);

        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    GithubTarget::Project(1),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_prs_list_for_target(
                    GithubTarget::Project(1),
                    (PullRequestFilter::All, String::new()),
                    vec![sample_pr(10, "PR Ten"), sample_pr(11, "PR Eleven")],
                );
                cache.put_pr_detail_for_target(GithubTarget::Project(1), 10, d1);
                cache.put_pr_detail_for_target(GithubTarget::Project(1), 11, d2);
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(10, cx);
            s.finish_pr_merge(10, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("pr-row-merged-badge-10").is_some());
    })
    .unwrap();

    // Still visible after 5 seconds when configured to 10 seconds.
    cx.background_executor.advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-row-merged-badge-10").is_some());
    })
    .unwrap();

    // Disappears after the remaining 5+ seconds.
    cx.background_executor
        .advance_clock(Duration::from_secs(5) + Duration::from_millis(50));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-row-10").is_none());

        // Immediate mode (0s) removes the merged PR right away.
        let storage = CoreGlobal::read(cx).storage.clone();
        preferences::set_merged_pr_linger_secs(&storage, 0);
        surface.update(cx, |s, cx| {
            s.open_detail(11, cx);
            s.finish_pr_merge(11, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("pr-row-11").is_none());
        assert!(window.try_find("pr-row-merged-badge-11").is_none());
    })
    .unwrap();
}

fn put_cached_list(prs: Vec<PullRequest>, cx: &mut App) {
    GithubProjectCache::try_entity(cx)
        .expect("cache global")
        .update(cx, |cache, _| {
            cache.put_state_for_target(
                GithubTarget::Project(1),
                IssuesState {
                    availability: GithubAvailability::Ready,
                    guidance: None,
                },
            );
            cache.put_prs_list_for_target(
                GithubTarget::Project(1),
                (PullRequestFilter::All, String::new()),
                prs,
            );
        });
}

#[gpui_kit::test]
fn list_card_puts_state_and_number_above_the_title(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    let mut pr = sample_pr(1, &"A very long pull request title ".repeat(4));
    pr.head = "dependabot/cargo/a-very-long-head-branch-name-".repeat(3);

    cx.update_window(handle, |_, window, cx| {
        put_cached_list(vec![pr], cx);
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx)
        });
        window.render_frame(cx);

        let card = window.find("pr-row-1").bounds();
        let state = window.find("pr-row-1-state").bounds();
        let title = window.find("pr-row-1-title").bounds();
        assert!(state.bottom() <= title.top(), "state sits above the title");
        let number = window.find("pr-row-1-number").bounds();
        assert!(number.left() >= state.right(), "number follows the state");
        assert!(
            number.top() < state.bottom() && number.bottom() > state.top(),
            "number shares the state row"
        );
        assert!(
            title.size.width > card.size.width - px(40.),
            "title uses the full card width"
        );
        let head = window.find("pr-row-1-head").bounds();
        let base = window.find("pr-row-1-base").bounds();
        assert_eq!(head.top(), base.top(), "branches stay on one line");
        assert!(head.size.width > card.size.width, "branch name is not cut");
        assert!(
            head.size.height <= px(CARD_ROW_HEIGHT),
            "list branch pill height {:?} must fit inside CARD_ROW_HEIGHT",
            head.size.height
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn list_skeleton_shares_the_cards_inset(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);

    cx.update_window(handle, |_, window, cx| {
        put_cached_list(vec![sample_pr(1, "PR One")], cx);
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx)
        });
        window.render_frame(cx);
        let card_left = window.find("pr-row-1").bounds().left();

        surface.update(cx, |s, cx| {
            s.model.prs.clear();
            s.model.loading = true;
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(window.find("prs-list-skeleton").bounds().left(), card_left);
    })
    .unwrap();
}

#[gpui_kit::test]
fn scrolling_over_list_branches_scrolls_the_list(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    let prs = (1..=20)
        .map(|number| {
            let mut pr = sample_pr(number, "PR");
            pr.head = "a-very-long-head-branch-name-".repeat(4);
            pr
        })
        .collect();

    cx.update_window(handle, |_, window, cx| {
        put_cached_list(prs, cx);
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx)
        });
        window.render_frame(cx);

        let top = window.find("pr-row-1").bounds().top();
        let position =
            window.find("pr-row-1-head").bounds().origin + gpui_kit::point(px(10.), px(5.));
        window.dispatch_event(
            gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                position,
                delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-40.))),
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(window.find("pr-row-1").bounds().top(), top - px(40.));
    })
    .unwrap();
}

#[gpui_kit::test]
fn clicking_list_branch_pill_does_not_copy_and_opens_detail(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    let detail = sample_pr_detail(1, "PR One", "Body one");

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    GithubTarget::Project(1),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_prs_list_for_target(
                    GithubTarget::Project(1),
                    (PullRequestFilter::All, String::new()),
                    vec![sample_pr(1, "PR One")],
                );
                cache.put_pr_detail_for_target(GithubTarget::Project(1), 1, detail);
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("pr-row-1-head").is_some());
        assert!(window.try_find("pr-row-1-base").is_some());

        window.click("pr-row-1-head", cx);
        window.render_frame(cx);

        assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()), None);
        surface.read_with(cx, |s, _| {
            assert_eq!(s.copied_branch, None);
            assert_eq!(s.model.mode, PrMode::Detail(1));
            assert!(s.model.detail.is_some());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn clicking_detail_branch_pill_copies_branch(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    let detail = sample_pr_detail(1, "PR One", "Body one");

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    GithubTarget::Project(1),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_prs_list_for_target(
                    GithubTarget::Project(1),
                    (PullRequestFilter::All, String::new()),
                    vec![sample_pr(1, "PR One")],
                );
                cache.put_pr_detail_for_target(GithubTarget::Project(1), 1, detail);
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(1, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("pr-detail-head").is_some());
        assert!(window.try_find("pr-detail-base").is_some());

        window.click("pr-detail-head", cx);
        window.render_frame(cx);

        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("feat/1".to_string())
        );
        surface.read_with(cx, |s, _| {
            assert_eq!(s.copied_branch, Some(SharedString::from("pr-detail-head")));
        });
    })
    .unwrap();

    cx.background_executor
        .advance_clock(Duration::from_millis(1500));
    cx.run_until_parked();
    cx.update_window(handle, |_, _, cx| {
        surface.read_with(cx, |s, _| {
            assert_eq!(s.copied_branch, None);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn insert_created_pr_updates_list_and_cache_immediately(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    GithubTarget::Project(1),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_prs_list_for_target(
                    GithubTarget::Project(1),
                    (PullRequestFilter::All, String::new()),
                    vec![sample_pr(1, "PR One")],
                );
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.insert_created_pr(&GithubTarget::Project(1), &sample_pr(2, "PR Two"), cx);
        });
        window.render_frame(cx);

        assert!(window.try_find("pr-row-2").is_some());
        assert!(window.try_find("pr-row-1").is_some());

        let cache = GithubProjectCache::try_entity(cx).expect("cache global");
        let cached = cache
            .read(cx)
            .get_prs_list_for_target(
                &GithubTarget::Project(1),
                &(PullRequestFilter::All, String::new()),
            )
            .expect("cached list")
            .0
            .clone();
        assert_eq!(
            cached.iter().map(|p| p.number).collect::<Vec<_>>(),
            vec![2, 1]
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn entering_cached_pr_dims_until_refresh_finishes_and_detail_updates_pulse(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let d1 = sample_pr_detail(10, "PR Ten", "Body ten");
    let mut d1_updated = sample_pr_detail(10, "PR Ten", "Body ten");
    d1_updated.checks.push(oxide_core::PullRequestCheck {
        name: "ci/build".to_string(),
        state: CheckState::Success,
        url: None,
        required: true,
        timed_out: false,
        queued: false,
        run_id: None,
    });

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    GithubTarget::Project(1),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_prs_list_for_target(
                    GithubTarget::Project(1),
                    (PullRequestFilter::All, String::new()),
                    vec![sample_pr(10, "PR Ten")],
                );
                cache.put_pr_detail_for_target(GithubTarget::Project(1), 10, d1.clone());
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(10, cx);
        });
        window.render_frame(cx);

        let req_id = {
            let state = surface.read(cx);
            assert!(state.model.detail_refreshing);
            assert_eq!(state.model.detail_refresh_pulse_gen, 0);
            assert!(window.try_find("pr-detail-loaded").is_some());
            state.model.detail_request_id
        };

        // Identical refresh finishes: clears `detail_refreshing` without pulsing.
        surface.update(cx, |s, cx| {
            s.apply_detail_result(
                req_id,
                &GithubTarget::Project(1),
                10,
                Ok((d1.clone(), None)),
                cx,
            );
        });
        window.render_frame(cx);
        {
            let state = surface.read(cx);
            assert!(!state.model.detail_refreshing);
            assert_eq!(state.model.detail_refresh_pulse_gen, 0);
        }

        // Background poll delivers identical data: no pulse.
        surface.update(cx, |s, cx| {
            s.set_detail(d1.clone());
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.detail_refresh_pulse_gen, 0);

        // Background poll delivers updated checks: triggers a brief opacity pulse.
        surface.update(cx, |s, cx| {
            s.set_detail(d1_updated);
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.detail_refresh_pulse_gen, 1);
        assert!(window.try_find("pr-detail-loaded").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn updating_pr_list_pulses_only_when_entries_change(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    let p1 = sample_pr(1, "PR One");
    let mut p1_updated = sample_pr(1, "PR One");
    p1_updated.title = "PR One (updated)".to_string();

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    GithubTarget::Project(1),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_prs_list_for_target(
                    GithubTarget::Project(1),
                    (PullRequestFilter::All, String::new()),
                    vec![p1.clone()],
                );
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.list_refresh_pulse_gen, 0);

        let key = (
            Some(GithubTarget::Project(1)),
            PullRequestFilter::All,
            String::new(),
        );
        surface.update(cx, |s, cx| {
            let now = cx.background_executor().now();
            s.model.replace_list(vec![p1.clone()], key.clone(), now);
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.list_refresh_pulse_gen, 0);

        surface.update(cx, |s, cx| {
            let now = cx.background_executor().now();
            s.model.replace_list(vec![p1_updated], key, now);
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.list_refresh_pulse_gen, 1);
    })
    .unwrap();
}

#[gpui_kit::test]
fn collapsing_pr_comment_and_review_hides_body_and_resets_on_switch(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let mut d1 = sample_pr_detail(1, "PR One", "PR body one");
    d1.timeline = vec![
        oxide_core::TimelineItem::Comment(oxide_core::TimelineComment {
            id: "IC_pr_comment_1".to_string(),
            author: "alice".to_string(),
            body: "PR comment body".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            reactions: None,
        }),
        oxide_core::TimelineItem::Review(oxide_core::TimelineReview {
            id: "PRR_pr_review_1".to_string(),
            author: "bob".to_string(),
            body: "Review body".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            state: ReviewState::Approved,
            reactions: None,
        }),
    ];
    let d2 = sample_pr_detail(2, "PR Two", "PR body two");

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    GithubTarget::Project(1),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_prs_list_for_target(
                    GithubTarget::Project(1),
                    (PullRequestFilter::All, String::new()),
                    vec![sample_pr(1, "PR One"), sample_pr(2, "PR Two")],
                );
                cache.put_pr_detail_for_target(GithubTarget::Project(1), 1, d1);
                cache.put_pr_detail_for_target(GithubTarget::Project(1), 2, d2);
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(1, cx);
        });
        window.render_frame(cx);
        window.click("pr-tab-conversation", cx);
        window.render_frame(cx);
        assert!(window.try_find("pr-tl-body-0").is_some());
        assert!(window.try_find("pr-tl-rev-body-1").is_some());

        // Collapse both comment and review.
        window.click("pr-tl-collapse-0", cx);
        window.click("pr-tl-rev-collapse-1", cx);
        window.render_frame(cx);
        assert!(
            surface
                .read(cx)
                .model
                .collapsed_comments
                .contains("IC_pr_comment_1")
        );
        assert!(
            surface
                .read(cx)
                .model
                .collapsed_comments
                .contains("PRR_pr_review_1")
        );
        assert!(window.try_find("pr-tl-body-0").is_none());
        assert!(window.try_find("pr-tl-rev-body-1").is_none());

        // Switch to PR 2 resets collapsed state.
        surface.update(cx, |s, cx| {
            s.open_detail(2, cx);
        });
        window.render_frame(cx);
        assert!(surface.read(cx).model.collapsed_comments.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn pr_detail_opens_on_overview_and_tabs_split_the_content(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    let mut detail = sample_pr_detail(1, "PR One", "Body one");
    detail.timeline = vec![oxide_core::TimelineItem::Comment(
        oxide_core::TimelineComment {
            id: "IC_1".to_string(),
            author: "alice".to_string(),
            body: "A comment".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            reactions: None,
        },
    )];

    cx.update_window(handle, |_, window, cx| {
        open_cached_detail(&surface, detail, cx);
        window.render_frame(cx);
        assert!(window.try_find("pr-overview-people").is_some());
        assert!(window.try_find("pr-desc-body").is_none());
        assert!(window.try_find("pr-tl-body-0").is_none());
        assert!(window.try_find("pr-comment-submit").is_none());

        window.click("pr-tab-description", cx);
        window.render_frame(cx);
        assert!(window.try_find("pr-desc-body").is_some());
        assert!(window.try_find("pr-desc-empty").is_none());
        assert!(window.try_find("pr-overview-people").is_none());
        assert!(window.try_find("pr-tl-body-0").is_none());

        window.click("pr-tab-conversation", cx);
        window.render_frame(cx);
        assert!(window.try_find("pr-tl-body-0").is_some());
        assert!(window.try_find("pr-comment-submit").is_some());
        assert!(window.try_find("pr-conversation-count").is_some());
        assert!(window.try_find("pr-desc-body").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn pr_detail_tabs_drop_their_icons_when_the_panel_is_narrow(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    cx.update_window(handle, |_, window, cx| {
        open_cached_detail(&surface, sample_pr_detail(1, "PR One", "Body"), cx);
        window.render_frame(cx);
    })
    .unwrap();
    for (width, shown) in [(320., false), (480., true)] {
        cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(720.)));
        // No forced frame: the surface has to ask for the redraw itself.
        cx.run_until_parked();
        cx.update_window(handle, |_, window, _| {
            for id in [
                "pr-tab-overview-icon",
                "pr-tab-description-icon",
                "pr-tab-conversation-icon",
            ] {
                assert_eq!(window.try_find(id).is_some(), shown, "{id} at {width}px");
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn reopening_a_pr_starts_on_overview_and_empty_description_says_so(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let detail = sample_pr_detail(1, "PR One", "");

    cx.update_window(handle, |_, window, cx| {
        open_cached_detail(&surface, detail, cx);
        window.render_frame(cx);
        assert!(window.try_find("pr-conversation-count").is_none());

        window.click("pr-tab-description", cx);
        window.render_frame(cx);
        assert!(window.try_find("pr-desc-empty").is_some());
        assert!(window.try_find("pr-desc-reactions").is_some());

        surface.update(cx, |s, cx| {
            s.reset_to_list(cx);
            s.open_detail(1, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("pr-overview-people").is_some());
        assert!(window.try_find("pr-desc-empty").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn pr_header_stays_in_place_and_shows_the_whole_title_and_branches(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let long_body = "Paragraph of description.\n\n".repeat(60);
    let short = sample_pr_detail(2, "Short", "Body");
    let mut long = sample_pr_detail(
        1,
        &"A very long pull request title that cannot fit on one line ".repeat(3),
        &long_body,
    );
    long.pull_request.head = "feat/a-very-long-head-branch-name-".repeat(3);

    cx.update_window(handle, |_, window, cx| {
        open_cached_detail(&surface, short, cx);
        window.render_frame(cx);
        let one_line = window.find("pr-detail-title").bounds().size.height;
        let pill_height = window.find("pr-detail-head").bounds().size.height;

        open_cached_detail(&surface, long, cx);
        window.render_frame(cx);
        assert!(window.find("pr-detail-title").bounds().size.height > one_line);
        let head = window.find("pr-detail-head").bounds();
        assert_eq!(head.size.height, pill_height, "branch name must not wrap");
        assert!(head.size.width > px(480.), "branch name must not be cut");
        assert!(
            head.size.height <= px(CARD_ROW_HEIGHT),
            "detail branch pill height {:?} must fit inside CARD_ROW_HEIGHT",
            head.size.height
        );

        window.click("pr-tab-description", cx);
        window.render_frame(cx);
        let header_top = window.find("pr-detail-header-meta").bounds().top();
        let scroll_pos = window.find("pr-detail-loaded").bounds().center();
        window.dispatch_event(
            gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                position: scroll_pos,
                delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-600.))),
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(
            window.find("pr-detail-header-meta").bounds().top(),
            header_top
        );
        assert!(window.try_find("pr-tab-overview").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn rerun_takes_the_place_of_merge_while_a_timeout_holds_the_pull_request(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let job = |name: &str, state, timed_out| oxide_core::PullRequestCheck {
        name: name.to_string(),
        state,
        url: None,
        required: name == "gate",
        timed_out,
        queued: false,
        run_id: Some(7),
    };
    let mut detail = sample_pr_detail(10, "PR Ten", "Body");
    detail.merge_state = MergeState::Blocked;
    detail.checks = vec![
        job("mac", CheckState::Failure, true),
        job("gate", CheckState::Failure, false),
    ];
    let mut code_failure = detail.clone();
    code_failure.checks[0].timed_out = false;
    let mut mergeable = detail.clone();
    mergeable.merge_state = MergeState::Unstable;

    cx.update_window(handle, |_, window, cx| {
        open_cached_detail(&surface, code_failure, cx);
        window.render_frame(cx);
        assert!(window.try_find("pr-merge-split-main").is_some());
        assert!(window.try_find("pr-rerun-failed").is_none());

        surface.update(cx, |s, cx| {
            s.set_detail(mergeable);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            window.try_find("pr-merge-split-main").is_some(),
            "GitHub still allows the merge"
        );
        assert!(window.try_find("pr-rerun-failed").is_none());

        surface.update(cx, |s, cx| {
            s.set_detail(detail);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("pr-rerun-failed").is_some());
        assert!(window.try_find("pr-merge-split-main").is_none());
        assert!(window.try_find("pr-close-btn").is_some());
        assert!(window.try_find("pr-rerun-disable-auto-merge").is_none());

        surface.update(cx, |s, cx| {
            s.model.auto_merge = true;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("pr-rerun-failed").is_some());
        assert!(window.try_find("pr-rerun-disable-auto-merge").is_some());

        window.click("pr-rerun-failed", cx);
        window.render_frame(cx);
        let model = &surface.read(cx).model;
        assert_eq!(
            model.merge_in_flight,
            Some(MergeActionInFlight::RerunningJobs)
        );
        assert!(
            window.try_find("pr-rerun-failed").is_some(),
            "still loading"
        );

        // GitHub took it: the jobs run again, so the merge button is back.
        surface.update(cx, |s, cx| {
            s.finish_rerun(&GithubTarget::Project(1), 10, &[7], Ok(()), cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("pr-rerun-failed").is_none());
        assert!(window.try_find("pr-merge-split-main").is_some());
        assert!(!surface.read(cx).model.submitting);
    })
    .unwrap();
}

#[gpui_kit::test]
fn add_reaction_button_is_a_26px_square(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    let detail = sample_pr_detail(1, "PR One", "Body");

    cx.update_window(handle, |_, window, cx| {
        open_cached_detail(&surface, detail, cx);
        window.render_frame(cx);
        window.click("pr-tab-description", cx);
        window.render_frame(cx);
        let add = window.find("pr-desc-react-add").bounds().size;
        assert_eq!((add.width, add.height), (px(26.0), px(26.0)));
    })
    .unwrap();
}

fn open_cached_detail(
    surface: &Entity<PullRequestsSurface>,
    detail: PullRequestDetail,
    cx: &mut App,
) {
    let number = detail.pull_request.number;
    GithubProjectCache::try_entity(cx)
        .expect("cache global")
        .update(cx, |cache, _| {
            cache.put_state_for_target(
                GithubTarget::Project(1),
                IssuesState {
                    availability: GithubAvailability::Ready,
                    guidance: None,
                },
            );
            cache.put_prs_list_for_target(
                GithubTarget::Project(1),
                (PullRequestFilter::All, String::new()),
                vec![detail.pull_request.clone()],
            );
            cache.put_pr_detail_for_target(GithubTarget::Project(1), number, detail);
        });
    surface.update(cx, |s, cx| {
        s.set_github_context(None, &GithubContext::Project(1), cx);
        s.open_detail(number, cx);
    });
}

#[gpui_kit::test]
fn switching_projects_preserves_open_pr_per_project(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    let d1 = sample_pr_detail(10, "Project 1 PR", "Body 1");
    let d2 = sample_pr_detail(20, "Project 2 PR", "Body 2");

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                for pid in [1, 2] {
                    cache.put_state_for_target(
                        GithubTarget::Project(pid),
                        IssuesState {
                            availability: GithubAvailability::Ready,
                            guidance: None,
                        },
                    );
                }
                cache.put_prs_list_for_target(
                    GithubTarget::Project(1),
                    (PullRequestFilter::All, String::new()),
                    vec![sample_pr(10, "Project 1 PR")],
                );
                cache.put_prs_list_for_target(
                    GithubTarget::Project(2),
                    (PullRequestFilter::All, String::new()),
                    vec![sample_pr(20, "Project 2 PR")],
                );
                cache.put_pr_detail_for_target(GithubTarget::Project(1), 10, d1);
                cache.put_pr_detail_for_target(GithubTarget::Project(2), 20, d2);
            });

        // Open PR #10 in project 1.
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(10, cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, PrMode::Detail(10));

        // Switch to project 2 (starts on list) and open PR #20.
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(2), cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, PrMode::List);

        surface.update(cx, |s, cx| {
            s.open_detail(20, cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, PrMode::Detail(20));

        // Switch back to project 1: PR #10 is still open.
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, PrMode::Detail(10));
        assert_eq!(
            surface
                .read(cx)
                .model
                .detail
                .as_ref()
                .map(|d| d.pull_request.number),
            Some(10)
        );

        // Switch back to project 2: PR #20 is still open.
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(2), cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, PrMode::Detail(20));

        // Go back to list on project 2, switch to project 1 and back: project 2 stays on list.
        surface.update(cx, |s, cx| {
            s.reset_to_list(cx);
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.set_github_context(None, &GithubContext::Project(2), cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, PrMode::List);
    })
    .unwrap();
}

#[gpui_kit::test]
fn trackpad_back_swipe_navigates_back_from_detail(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    let detail = sample_pr_detail(10, "PR Ten", "Body ten");

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_pr_detail_for_target(GithubTarget::Project(1), 10, detail);
            });
        put_cached_list(vec![sample_pr(10, "PR Ten")], cx);

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(10, cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, PrMode::Detail(10));

        let pos = window.find("prs-surface").bounds().center();

        // Short swipe released before threshold stays in detail.
        for (phase, dx) in [
            (gpui_kit::TouchPhase::Started, 24.0),
            (gpui_kit::TouchPhase::Moved, 12.0),
        ] {
            window.dispatch_event(
                gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                    position: pos,
                    delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(dx), px(0.0))),
                    touch_phase: phase,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
        }
        assert!(window.try_find("back-swipe-indicator").is_some());

        window.dispatch_event(
            gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                position: pos,
                delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.0), px(0.0))),
                touch_phase: gpui_kit::TouchPhase::Ended,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, PrMode::Detail(10));

        // Full rightward swipe past threshold navigates back to list.
        for (phase, dx) in [
            (gpui_kit::TouchPhase::Started, 24.0),
            (gpui_kit::TouchPhase::Moved, 90.0),
        ] {
            window.dispatch_event(
                gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                    position: pos,
                    delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(dx), px(0.0))),
                    touch_phase: phase,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
        }
        assert!(window.try_find("back-swipe-indicator").is_some());

        window.dispatch_event(
            gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                position: pos,
                delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.0), px(0.0))),
                touch_phase: gpui_kit::TouchPhase::Ended,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, PrMode::List);
        assert!(window.try_find("back-swipe-indicator").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn remote_repo_context_loads_cached_prs_and_unlinked_shows_empty_state(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let remote_target = GithubTarget::RemoteRepo("octo/remote-app".to_string());

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_state_for_target(
                    remote_target.clone(),
                    IssuesState {
                        availability: GithubAvailability::Ready,
                        guidance: None,
                    },
                );
                cache.put_prs_list_for_target(
                    remote_target.clone(),
                    (PullRequestFilter::All, String::new()),
                    vec![sample_pr(7, "Remote PR")],
                );
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(
                Some(7),
                &GithubContext::RemoteRepo("octo/remote-app".to_string()),
                cx,
            );
        });
        window.render_frame(cx);

        assert!(window.try_find("pr-row-7").is_some());
        assert!(!surface.read(cx).model.remote_unlinked);

        surface.update(cx, |s, cx| {
            s.set_github_context(Some(7), &GithubContext::RemoteUnlinked, cx);
        });
        window.render_frame(cx);

        assert!(window.try_find("pr-row-7").is_none());
        assert!(surface.read(cx).model.remote_unlinked);
        assert!(surface.read(cx).model.target.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn pr_description_edit_button_opens_editor_and_cancel_restores_description(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let d = sample_pr_detail(10, "PR Ten", "Original PR description");
    cx.update_window(handle, |_, window, cx| {
        surface.update(cx, |s, cx| {
            s.model.target = Some(GithubTarget::Project(1));
            s.model.mode = PrMode::Detail(10);
            s.model.set_detail(d);
            s.model.detail_tab = PrDetailTab::Description;
            s.sync_detail_slots();
            cx.notify();
        });
        window.render_frame(cx);

        window.click("pr-body-edit-btn", cx);
        window.render_frame(cx);
        assert!(surface.read(cx).model.editing_body);
        assert_eq!(
            surface.read(cx).edit_body_input.read(cx).value(),
            "Original PR description"
        );

        window.click("pr-body-cancel", cx);
        window.render_frame(cx);
        assert!(!surface.read(cx).model.editing_body);
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_mascot_sleeps_over_an_empty_list_whatever_the_filter(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    cx.update_window(handle, |_, window, cx| {
        surface.update(cx, |s, cx| {
            s.model.target = Some(GithubTarget::Project(1));
            s.model.state = Some(IssuesState {
                availability: GithubAvailability::Ready,
                guidance: None,
            });
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("prs-empty").is_some());
        assert!(window.try_find("mascot-asleep").is_some());

        for filter in [PullRequestFilter::Mine, PullRequestFilter::ReviewRequested] {
            surface.update(cx, |s, cx| {
                s.model.filter = filter;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("mascot-asleep").is_some(), "{filter:?}");
        }

        // A failed load says nothing about how many there are.
        surface.update(cx, |s, cx| {
            s.model.error = Some("offline".to_string());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("prs-empty").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_failed_prefetch_shows_its_error_instead_of_an_empty_list(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    cx.update_window(handle, |_, _, cx| {
        // Core knows no Project 1, so everything it is asked about it fails.
        GithubProjectCache::prefetch_for_target(GithubTarget::Project(1), cx);
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            assert!(s.model.awaiting_prefetch);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let model = &surface.read(cx).model;
        assert!(model.error.is_some());
        assert!(!model.loading);
        assert!(window.try_find("prs-empty").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn merge_in_flight_keeps_convert_to_draft_and_assign_yourself_labels_unchanged(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let mut detail = sample_pr_detail(7, "PR Seven", "Body");
    detail.viewer = "alice".to_string();
    detail.assignees.clear();

    cx.update_window(handle, |_, window, cx| {
        open_cached_detail(&surface, detail, cx);
        surface.update(cx, |s, cx| {
            s.model.begin_merge(MergeMethod::Squash, false);
            cx.notify();
        });
        window.render_frame(cx);

        assert_eq!(
            window.find("pr-detail-convert-draft").label(),
            Some("Convert to draft")
        );
        assert_eq!(
            window.find("pr-detail-assign-self").label(),
            Some("assign yourself")
        );

        // When ConvertToDraft itself is in flight, only its label switches to "Converting…".
        surface.update(cx, |s, cx| {
            s.model.end_merge_action();
            s.model.begin_action_kind(PendingPrAction::ConvertToDraft);
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(
            window.find("pr-detail-convert-draft").label(),
            Some("Converting…")
        );
        assert_eq!(
            window.find("pr-detail-assign-self").label(),
            Some("assign yourself")
        );
    })
    .unwrap();
}

/// Fresh cached lists for Project 1, one per filter, so nothing is asked of GitHub.
fn cache_filtered_lists(cx: &mut App) {
    GithubProjectCache::try_entity(cx)
        .expect("cache global")
        .update(cx, |cache, _| {
            cache.put_state_for_target(
                GithubTarget::Project(1),
                IssuesState {
                    availability: GithubAvailability::Ready,
                    guidance: None,
                },
            );
            for (filter, prs) in [
                (
                    PullRequestFilter::All,
                    vec![
                        sample_pr(1, "PR One"),
                        sample_pr(2, "PR Two"),
                        sample_pr(3, "PR Three"),
                    ],
                ),
                (PullRequestFilter::Mine, vec![sample_pr(1, "PR One")]),
                (
                    PullRequestFilter::ReviewRequested,
                    vec![sample_pr(2, "PR Two")],
                ),
            ] {
                cache.put_prs_list_for_target(
                    GithubTarget::Project(1),
                    (filter, String::new()),
                    prs,
                );
            }
        });
}

#[gpui_kit::test]
fn the_filter_menu_narrows_the_list_to_mine_or_to_review(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    cx.update_window(handle, |_, window, cx| {
        cache_filtered_lists(cx);
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx)
        });
        window.render_frame(cx);
        assert_eq!(
            window.find("prs-filter-trigger").label(),
            Some("Filter pull requests")
        );

        for (option, label, shown) in [
            ("prs-filter-mine", "Filter: Mine", vec![1]),
            ("prs-filter-review-requested", "Filter: To review", vec![2]),
            ("prs-filter-all", "Filter pull requests", vec![1, 2, 3]),
        ] {
            window.click("prs-filter-trigger", cx);
            window.render_frame(cx);
            window.click(option, cx);
            window.render_frame(cx);
            for number in 1..=3 {
                assert_eq!(
                    window.try_find(format!("pr-row-{number}")).is_some(),
                    shown.contains(&number),
                    "{option}: #{number}"
                );
            }
            assert!(
                window.try_find(option).is_none(),
                "{option} closes the menu"
            );
            assert_eq!(window.find("prs-filter-trigger").label(), Some(label));
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_created_pr_stays_out_of_the_ones_to_review(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    cx.update_window(handle, |_, window, cx| {
        cache_filtered_lists(cx);
        surface.update(cx, |s, cx| {
            s.model.filter = PullRequestFilter::ReviewRequested;
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.insert_created_pr(&GithubTarget::Project(1), &sample_pr(9, "PR Nine"), cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("pr-row-2").is_some());
        assert!(window.try_find("pr-row-9").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_poll_started_before_the_filter_changed_leaves_the_list_alone(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    cx.update_window(handle, |_, window, cx| {
        cache_filtered_lists(cx);
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.set_filter(PullRequestFilter::ReviewRequested, cx);
            s.show_polled_list(
                vec![sample_pr(1, "PR One"), sample_pr(2, "PR Two")],
                (
                    Some(GithubTarget::Project(1)),
                    PullRequestFilter::All,
                    String::new(),
                ),
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("pr-row-2").is_some());
        assert!(window.try_find("pr-row-1").is_none());
    })
    .unwrap();
}
