use super::*;
use crate::GithubContext;
use crate::issues::model::detail::IssueDetailTab;
use crate::pull_requests::surface::PullRequestsSurface;
use crate::widgets::github_link_drag::test_support::drag_onto_probe;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};
use oxide_core::{Core, GithubTarget, IssueDetail, IssueSummary, IssuesState};
use oxide_ui::drag::DraggedGithubLink;

fn sample_summary(number: u32, title: &str) -> IssueSummary {
    IssueSummary {
        number,
        title: title.to_string(),
        state: "OPEN".to_string(),
        state_reason: String::new(),
        author: format!("author-{number}"),
        url: format!("https://github.com/org/repo/issues/{number}"),
        comments_count: 2,
        created_at: "2026-01-01T00:00:00Z".to_string(),
        labels: vec![PullRequestLabel {
            name: "bug".to_string(),
            color: "d73a4a".to_string(),
        }],
        assignees: vec![],
        parent: None,
        sub_issues_total: 0,
        sub_issues_completed: 0,
        blocked_by_count: 0,
        status: None,
    }
}

fn sample_detail(number: u32, title: &str, body: &str) -> IssueDetail {
    IssueDetail {
        number,
        title: title.to_string(),
        body: body.to_string(),
        state: "OPEN".to_string(),
        state_reason: String::new(),
        author: format!("author-{number}"),
        url: format!("https://github.com/org/repo/issues/{number}"),
        created_at: "2026-01-01T00:00:00Z".to_string(),
        labels: vec![PullRequestLabel {
            name: "bug".to_string(),
            color: "d73a4a".to_string(),
        }],
        assignees: vec![],
        viewer: "me".to_string(),
        node_id: format!("I_node_{number}"),
        timeline: vec![],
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
    }
}

fn setup_surface(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    tempfile::TempDir,
    gpui_kit::AnyWindowHandle,
    Entity<IssuesSurface>,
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
            |window, cx| cx.new(|cx| IssuesSurface::new(window, cx)),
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
fn dragging_an_issue_row_carries_its_url_without_opening_it(cx: &mut gpui_kit::TestAppContext) {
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
                cache.put_issues_list_for_target(
                    GithubTarget::Project(1),
                    (false, false, String::new()),
                    vec![sample_summary(7, "Issue Seven")],
                );
            });
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx)
        });

        let dropped = drag_onto_probe(surface.clone(), "issue-row-7", window, cx);

        assert_eq!(
            dropped,
            Some(DraggedGithubLink::issue(
                7,
                "Issue Seven",
                "https://github.com/org/repo/issues/7"
            ))
        );
        assert!(window.try_find("issue-row-7").is_some());
    })
    .expect("update window");
}

#[gpui_kit::test]
fn switching_from_loaded_issue_to_uncached_clears_stale_detail_and_renders_summary_skeleton(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let d1 = sample_detail(1, "Issue One", "Body for issue one");
    let s1 = sample_summary(1, "Issue One");
    let s2 = sample_summary(2, "Issue Two");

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
                cache.put_issues_list_for_target(
                    GithubTarget::Project(1),
                    (false, false, String::new()),
                    vec![s1, s2],
                );
                cache.put_issue_detail_for_target(GithubTarget::Project(1), 1, d1);
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(1, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("issue-detail-loaded").is_some());
        surface.update(cx, |s, cx| {
            s.set_detail_tab(IssueDetailTab::Description, cx)
        });
        window.render_frame(cx);
        assert!(window.try_find("issue-detail-description").is_some());
        assert!(window.try_find("issue-detail-skeleton").is_none());

        let prev_scroll_gen = surface.read(cx).model.open.scroll_generation;
        surface.update(cx, |s, cx| {
            s.open_detail(2, cx);
        });
        window.render_frame(cx);

        let state = surface.read(cx);
        assert_eq!(state.model.mode, IssuesMode::Detail(2));
        assert!(state.model.open.detail.is_none());
        assert!(state.model.open.loading);
        assert_eq!(state.model.open.scroll_generation, prev_scroll_gen + 1);

        // Issue 1's loaded view must disappear immediately and Issue 2's header + skeleton show.
        assert!(window.try_find("issue-detail-loaded").is_none());
        assert!(window.try_find("issue-detail-description").is_none());
        assert!(window.try_find("issue-detail-title").is_some());
        assert!(window.try_find("issue-detail-header-meta").is_some());
        assert!(window.try_find("issue-detail-skeleton").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn late_out_of_order_response_for_previous_issue_does_not_overwrite_current_issue(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let d1 = sample_detail(1, "Issue One", "Stale body 1");
    let d2 = sample_detail(2, "Issue Two", "Fresh body 2");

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
                cache.put_issues_list_for_target(
                    GithubTarget::Project(1),
                    (false, false, String::new()),
                    vec![
                        sample_summary(1, "Issue One"),
                        sample_summary(2, "Issue Two"),
                    ],
                );
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(1, cx);
        });
        let req_1 = surface.read(cx).model.open.request_id;

        surface.update(cx, |s, cx| {
            s.open_detail(2, cx);
        });
        let req_2 = surface.read(cx).model.open.request_id;
        assert_ne!(req_1, req_2);

        // Simulate a late response for Issue 1 arriving while Issue 2 is selected.
        let p1 = GithubTarget::Project(1);
        surface.update(cx, |s, cx| {
            s.apply_detail_result(req_1, &p1, 1, Ok((d1, None)), cx);
        });
        window.render_frame(cx);

        let state = surface.read(cx);
        assert_eq!(state.model.mode, IssuesMode::Detail(2));
        assert!(state.model.open.detail.is_none());
        assert!(state.model.open.loading);
        assert!(window.try_find("issue-detail-loaded").is_none());
        assert!(window.try_find("issue-detail-skeleton").is_some());

        // Now deliver Issue 2's response.
        surface.update(cx, |s, cx| {
            s.apply_detail_result(req_2, &p1, 2, Ok((d2, None)), cx);
        });
        window.render_frame(cx);

        let state = surface.read(cx);
        assert_eq!(state.model.open.detail.as_ref().map(|d| d.number), Some(2));
        assert!(!state.model.open.loading);
        assert!(window.try_find("issue-detail-loaded").is_some());
        assert!(window.try_find("issue-detail-skeleton").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn switching_to_cached_issue_renders_immediately_without_skeleton(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let d1 = sample_detail(1, "Issue One", "Body 1");
    let d3 = sample_detail(3, "Issue Three", "Body 3");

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
                cache.put_issues_list_for_target(
                    GithubTarget::Project(1),
                    (false, false, String::new()),
                    vec![
                        sample_summary(1, "Issue One"),
                        sample_summary(3, "Issue Three"),
                    ],
                );
                cache.put_issue_detail_for_target(GithubTarget::Project(1), 1, d1);
                cache.put_issue_detail_for_target(GithubTarget::Project(1), 3, d3);
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(1, cx);
        });
        window.render_frame(cx);
        assert_eq!(
            surface
                .read(cx)
                .model
                .open
                .detail
                .as_ref()
                .map(|d| d.number),
            Some(1)
        );

        surface.update(cx, |s, cx| {
            s.open_detail(3, cx);
        });
        window.render_frame(cx);

        let state = surface.read(cx);
        assert_eq!(state.model.mode, IssuesMode::Detail(3));
        assert_eq!(state.model.open.detail.as_ref().map(|d| d.number), Some(3));
        assert!(!state.model.open.loading);
        assert!(window.try_find("issue-detail-skeleton").is_none());
        assert!(window.try_find("issue-detail-loaded").is_some());
        surface.update(cx, |s, cx| {
            s.set_detail_tab(IssueDetailTab::Description, cx)
        });
        window.render_frame(cx);
        assert!(window.try_find("issue-detail-description").is_some());
    })
    .unwrap();
}

fn open_cached_detail(
    surface: &Entity<IssuesSurface>,
    detail: IssueDetail,
    cx: &mut gpui_kit::App,
) {
    let number = detail.number;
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
            cache.put_issue_detail_for_target(GithubTarget::Project(1), number, detail);
        });
    surface.update(cx, |s, cx| {
        s.set_github_context(None, &GithubContext::Project(1), cx);
        s.open_detail(number, cx);
    });
}

#[gpui_kit::test]
fn issue_detail_opens_on_details_and_tabs_split_the_content(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    cx.update_window(handle, |_, window, cx| {
        open_cached_detail(&surface, sample_detail(1, "Issue One", "Body"), cx);
        window.render_frame(cx);
        assert!(window.try_find("issue-detail-header-meta").is_some());
        surface.update(cx, |s, cx| {
            s.set_detail_tab(IssueDetailTab::Description, cx)
        });
        window.render_frame(cx);
        assert!(window.try_find("issue-detail-description").is_some());
        assert!(window.try_find("issue-comment-submit").is_none());

        window.click("issue-tab-conversation", cx);
        window.render_frame(cx);
        assert!(window.try_find("issue-detail-header-meta").is_some());
        assert!(window.try_find("issue-detail-description").is_none());
        assert!(window.try_find("issue-comment-submit").is_some());

        window.click("issue-tab-details", cx);
        window.render_frame(cx);
        assert!(window.try_find("issue-comment-submit").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_duplicate_prompt_keeps_typed_keys_and_rejects_a_bad_number(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    cx.update_window(handle, |_, _, cx| {
        open_cached_detail(&surface, sample_detail(1, "Issue One", "Body"), cx);
    })
    .unwrap();
    // Let the background fetch finish before giving the detail statuses: what it finds
    // depends on the machine's `gh`, signed in or not.
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        let mut detail = sample_detail(1, "Issue One", "Body");
        detail.statuses = vec![IssueStatus {
            id: "dup".into(),
            name: "Duplicate".into(),
        }];
        surface.update(cx, |s, cx| {
            s.model.list.state = Some(IssuesState {
                availability: GithubAvailability::Ready,
                guidance: None,
            });
            s.set_detail(detail);
            cx.notify();
        });
        window.render_frame(cx);
        window.click("issue-status-trigger", cx);
        window.render_frame(cx);
        window.click("issue-status-dup", cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "c enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let state = surface.read(cx);
        assert_eq!(state.duplicate_input.read(cx).value(), "c");
        assert_eq!(state.model.open.tab, IssueDetailTab::Details);
        assert!(window.try_find("issue-duplicate-error").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn refreshing_an_issue_keeps_its_tab_while_switching_issues_resets_it(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    cx.update_window(handle, |_, window, cx| {
        open_cached_detail(&surface, sample_detail(2, "Issue Two", "Two"), cx);
        open_cached_detail(&surface, sample_detail(1, "Issue One", "One"), cx);
        window.render_frame(cx);
        window.click("issue-tab-conversation", cx);

        surface.update(cx, |s, cx| s.fetch_detail(1, cx));
        assert_eq!(
            surface.read(cx).model.open.tab,
            IssueDetailTab::Conversation
        );

        surface.update(cx, |s, cx| s.open_detail(2, cx));
        assert_eq!(surface.read(cx).model.open.tab, IssueDetailTab::Details);
    })
    .unwrap();
}

fn sample_pr(number: u32, title: &str) -> oxide_core::PullRequest {
    oxide_core::PullRequest {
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

#[gpui_kit::test]
fn issue_and_pull_request_cards_are_the_same_height(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, issues_window, issues) = setup_surface(cx);
    let task = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| PullRequestsSurface::new(window, cx))
        })
    });
    cx.run_until_parked();
    let mut task = std::pin::pin!(task);
    let std::task::Poll::Ready(Ok((prs_window, prs))) = Future::poll(
        task.as_mut(),
        &mut std::task::Context::from_waker(std::task::Waker::noop()),
    ) else {
        panic!("open_window task did not finish");
    };

    let issue_height = cx
        .update_window(issues_window, |_, window, cx| {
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
                    cache.put_issues_list_for_target(
                        GithubTarget::Project(1),
                        (false, false, String::new()),
                        vec![sample_summary(1, "Title")],
                    );
                    cache.put_prs_list_for_target(
                        GithubTarget::Project(1),
                        (oxide_core::PullRequestFilter::All, String::new()),
                        vec![sample_pr(1, "Title")],
                    );
                });
            issues.update(cx, |s, cx| {
                s.set_github_context(None, &GithubContext::Project(1), cx)
            });
            window.render_frame(cx);
            window.find("issue-row-1").bounds().size.height
        })
        .unwrap();
    let pr_height = cx
        .update_window(prs_window, |_, window, cx| {
            prs.update(cx, |s, cx| {
                s.set_github_context(None, &GithubContext::Project(1), cx)
            });
            window.render_frame(cx);
            window.find("pr-row-1").bounds().size.height
        })
        .unwrap();
    assert_eq!(issue_height, pr_height);
}

#[gpui_kit::test]
fn list_card_keeps_three_rows_with_and_without_labels(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    let mut bare = sample_summary(2, "Issue Two");
    bare.labels.clear();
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
                cache.put_issues_list_for_target(
                    GithubTarget::Project(1),
                    (false, false, String::new()),
                    vec![sample_summary(1, "Issue One"), bare],
                );
            });
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx)
        });
        window.render_frame(cx);

        let labelled = window.find("issue-row-1").bounds();
        let unlabelled = window.find("issue-row-2").bounds();
        assert_eq!(labelled.size.height, unlabelled.size.height);
        let number = window.find("issue-row-1-number").bounds();
        let title = window.find("issue-row-1-title").bounds();
        assert!(number.bottom() <= title.origin.y);
    })
    .unwrap();
}

#[gpui_kit::test]
fn collapsing_comment_hides_body_and_persists_across_refresh_but_resets_on_switch(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let comment = oxide_core::TimelineComment {
        id: "IC_comment_1".to_string(),
        author: "alice".to_string(),
        body: "Comment body to collapse".to_string(),
        created_at: "2026-01-01T00:00:00Z".to_string(),
        reactions: None,
    };
    let mut d1 = sample_detail(1, "Issue One", "Body for issue one");
    d1.timeline = vec![oxide_core::TimelineItem::Comment(comment.clone())];
    let mut d1_refreshed = sample_detail(1, "Issue One", "Body for issue one");
    d1_refreshed.timeline = vec![oxide_core::TimelineItem::Comment(comment)];
    let d2 = sample_detail(2, "Issue Two", "Body for issue two");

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
                cache.put_issues_list_for_target(
                    GithubTarget::Project(1),
                    (false, false, String::new()),
                    vec![
                        sample_summary(1, "Issue One"),
                        sample_summary(2, "Issue Two"),
                    ],
                );
                cache.put_issue_detail_for_target(GithubTarget::Project(1), 1, d1);
                cache.put_issue_detail_for_target(GithubTarget::Project(1), 2, d2);
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(1, cx);
            s.set_detail_tab(IssueDetailTab::Conversation, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("issue-tl-body-0").is_some());
        assert!(window.try_find("issue-tl-collapse-0").is_some());

        // Click collapse button on the comment.
        window.click("issue-tl-collapse-0", cx);
        window.render_frame(cx);
        assert!(
            surface
                .read(cx)
                .model
                .open
                .collapsed_comments
                .contains("IC_comment_1")
        );
        assert!(window.try_find("issue-tl-body-0").is_none());

        // Refreshing the same issue preserves the collapsed comment.
        surface.update(cx, |s, cx| {
            s.fetch_detail(1, cx);
        });
        let req_id = surface.read(cx).model.open.request_id;
        let p1 = GithubTarget::Project(1);
        surface.update(cx, |s, cx| {
            s.apply_detail_result(req_id, &p1, 1, Ok((d1_refreshed, None)), cx);
        });
        window.render_frame(cx);
        assert!(
            surface
                .read(cx)
                .model
                .open
                .collapsed_comments
                .contains("IC_comment_1")
        );
        assert!(window.try_find("issue-tl-body-0").is_none());

        // Clicking expand restores the comment body.
        window.click("issue-tl-collapse-0", cx);
        window.render_frame(cx);
        assert!(surface.read(cx).model.open.collapsed_comments.is_empty());
        assert!(window.try_find("issue-tl-body-0").is_some());

        // Collapse again, then switch to another issue: collapsed state resets.
        window.click("issue-tl-collapse-0", cx);
        window.render_frame(cx);
        assert!(
            surface
                .read(cx)
                .model
                .open
                .collapsed_comments
                .contains("IC_comment_1")
        );

        surface.update(cx, |s, cx| {
            s.open_detail(2, cx);
        });
        window.render_frame(cx);
        assert!(surface.read(cx).model.open.collapsed_comments.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn switching_projects_preserves_open_issue_and_stack_per_project(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_temp, handle, surface) = setup_surface(cx);
    let d1 = sample_detail(1, "Project 1 Issue 1", "Body 1");
    let d2 = sample_detail(2, "Project 1 Issue 2", "Body 2");
    let d20 = sample_detail(20, "Project 2 Issue 20", "Body 20");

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
                cache.put_issues_list_for_target(
                    GithubTarget::Project(1),
                    (false, false, String::new()),
                    vec![
                        sample_summary(1, "Project 1 Issue 1"),
                        sample_summary(2, "Project 1 Issue 2"),
                    ],
                );
                cache.put_issues_list_for_target(
                    GithubTarget::Project(2),
                    (false, false, String::new()),
                    vec![sample_summary(20, "Project 2 Issue 20")],
                );
                cache.put_issue_detail_for_target(GithubTarget::Project(1), 1, d1);
                cache.put_issue_detail_for_target(GithubTarget::Project(1), 2, d2);
                cache.put_issue_detail_for_target(GithubTarget::Project(2), 20, d20);
            });

        // Open issue #1 then #2 in project 1 (stack = [1, 2]).
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(1, cx);
            s.open_detail(2, cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, IssuesMode::Detail(2));
        assert_eq!(surface.read(cx).model.issue_stack, vec![1, 2]);

        // Switch to project 2 (starts on list) and open issue #20.
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(2), cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, IssuesMode::List);

        surface.update(cx, |s, cx| {
            s.open_detail(20, cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, IssuesMode::Detail(20));

        // Switch back to project 1: issue #2 and its stack [1, 2] are restored.
        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, IssuesMode::Detail(2));
        assert_eq!(surface.read(cx).model.issue_stack, vec![1, 2]);
        assert_eq!(
            surface
                .read(cx)
                .model
                .open
                .detail
                .as_ref()
                .map(|d| d.number),
            Some(2)
        );

        // Navigating back from #2 returns to #1.
        surface.update(cx, |s, cx| {
            s.navigate_back_from_detail(None, cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, IssuesMode::Detail(1));

        // Reset to list on project 1, switch to project 2 and back: project 1 stays on list,
        // and project 2 still has #20 open.
        surface.update(cx, |s, cx| {
            s.reset_to_list(cx);
            s.set_github_context(None, &GithubContext::Project(2), cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, IssuesMode::Detail(20));

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, IssuesMode::List);
    })
    .unwrap();
}

#[gpui_kit::test]
fn trackpad_back_swipe_navigates_back_from_detail(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    let d1 = sample_detail(1, "Issue One", "Body one");

    cx.update_window(handle, |_, window, cx| {
        GithubProjectCache::try_entity(cx)
            .expect("cache global")
            .update(cx, |cache, _| {
                cache.put_issues_list_for_target(
                    GithubTarget::Project(1),
                    (false, false, String::new()),
                    vec![sample_summary(1, "Issue One")],
                );
                cache.put_issue_detail_for_target(GithubTarget::Project(1), 1, d1);
            });

        surface.update(cx, |s, cx| {
            s.set_github_context(None, &GithubContext::Project(1), cx);
            s.open_detail(1, cx);
        });
        window.render_frame(cx);
        assert_eq!(surface.read(cx).model.mode, IssuesMode::Detail(1));

        let pos = window.find("issues-surface").bounds().center();

        // Vertical scroll must not show the back-swipe indicator or leave detail.
        for (phase, dx, dy) in [
            (gpui_kit::TouchPhase::Started, 2.0, -14.0),
            (gpui_kit::TouchPhase::Moved, 40.0, -4.0),
            (gpui_kit::TouchPhase::Ended, 0.0, 0.0),
        ] {
            window.dispatch_event(
                gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                    position: pos,
                    delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(dx), px(dy))),
                    touch_phase: phase,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
        }
        assert!(window.try_find("back-swipe-indicator").is_none());
        assert_eq!(surface.read(cx).model.mode, IssuesMode::Detail(1));

        // Rightward trackpad swipe shows the indicator and navigates back on release.
        for (phase, dx, dy) in [
            (gpui_kit::TouchPhase::Started, 24.0, 0.0),
            (gpui_kit::TouchPhase::Moved, 90.0, 0.0),
        ] {
            window.dispatch_event(
                gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                    position: pos,
                    delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(dx), px(dy))),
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
        assert_eq!(surface.read(cx).model.mode, IssuesMode::List);
        assert!(window.try_find("back-swipe-indicator").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn remote_repo_context_loads_cached_issues_and_unlinked_shows_empty_state(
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
                cache.put_issues_list_for_target(
                    remote_target.clone(),
                    (false, false, String::new()),
                    vec![sample_summary(42, "Remote issue")],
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

        assert!(window.try_find("issue-row-42").is_some());
        assert!(!surface.read(cx).model.remote_unlinked);

        surface.update(cx, |s, cx| {
            s.set_github_context(Some(7), &GithubContext::RemoteUnlinked, cx);
        });
        window.render_frame(cx);

        assert!(window.try_find("issue-row-42").is_none());
        assert!(surface.read(cx).model.remote_unlinked);
        assert!(surface.read(cx).model.target.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_mascot_sleeps_over_an_empty_list_whatever_the_filter(cx: &mut gpui_kit::TestAppContext) {
    let (_temp, handle, surface) = setup_surface(cx);
    cx.update_window(handle, |_, window, cx| {
        surface.update(cx, |s, cx| {
            s.model.target = Some(GithubTarget::Project(1));
            s.model.list.state = Some(IssuesState {
                availability: GithubAvailability::Ready,
                guidance: None,
            });
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("issues-empty").is_some());
        assert!(window.try_find("mascot-asleep").is_some());

        for (closed, mine) in [(false, true), (true, false), (true, true)] {
            surface.update(cx, |s, cx| {
                s.model.list.closed_filter = closed;
                s.model.list.mine_filter = mine;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(
                window.try_find("mascot-asleep").is_some(),
                "closed: {closed}, mine: {mine}"
            );
        }

        // A failed load says nothing about how many there are.
        surface.update(cx, |s, cx| {
            s.model.error = Some("offline".to_string());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("issues-empty").is_none());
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
            assert!(s.model.list.awaiting_prefetch);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let model = &surface.read(cx).model;
        assert!(model.error.is_some());
        assert!(!model.list.loading);
        assert!(window.try_find("issues-empty").is_none());
    })
    .unwrap();
}
