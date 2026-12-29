//! Drawing of the merge box: state rows, checks and actions.

use super::*;

/// Segments of the continuous CI bar, in order: failed, timed out, running, passed, skipped.
pub(super) fn ci_bar_segments(
    checks: &[oxide_core::PullRequestCheck],
    palette: &oxide_ui::theme::OxidePalette,
) -> Vec<(usize, Hsla)> {
    let count = |f: fn(CheckState) -> bool| checks.iter().filter(|c| f(c.state)).count();
    let timed_out = checks.iter().filter(|c| c.timed_out).count();
    [
        (
            count(|s| s == CheckState::Failure) - timed_out,
            palette.error,
        ),
        (timed_out, palette.warning),
        (count(|s| s == CheckState::Pending), palette.warning),
        (count(|s| s == CheckState::Success), palette.success),
        (
            count(|s| matches!(s, CheckState::Skipped | CheckState::Neutral)),
            palette.text_disabled,
        ),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .collect()
}

/// Large state glyph at the right of a merge box row; in-progress is a spinning ring.
pub(super) fn render_row_glyph(kind: MergeRowKind, state: RowState, color: Hsla) -> AnyElement {
    let glyph = match state {
        RowState::Progress => {
            return div()
                .size(px(20.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    MaterialSpinner::new(SharedString::from(format!(
                        "pr-merge-row-spinner-{kind:?}"
                    )))
                    .small()
                    .color(color),
                )
                .into_any_element();
        }
        RowState::Done => LucideIcon::CircleCheck,
        RowState::Failed => LucideIcon::CircleX,
        RowState::Attention => LucideIcon::TriangleAlert,
        RowState::NotApplicable => LucideIcon::CircleSlash,
    };
    Icon::new(glyph)
        .size(px(20.0))
        .text_color(color)
        .flex_shrink_0()
        .into_any_element()
}

pub(super) fn check_state_word(chk: &oxide_core::PullRequestCheck) -> &'static str {
    match chk.state {
        CheckState::Failure if chk.timed_out => "Timed out",
        CheckState::Success => "Passed",
        CheckState::Failure => "Failed",
        // A check with no runner yet has not started, so it is not "Running".
        CheckState::Pending if chk.queued => "Waiting for runner",
        CheckState::Pending => "Running",
        CheckState::Neutral => "Neutral",
        CheckState::Skipped => "Skipped",
    }
}

pub(super) fn render_check_icon(
    id: &str,
    chk: &oxide_core::PullRequestCheck,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let state = chk.state;
    let (icon, color) = match state {
        CheckState::Failure if chk.timed_out => (LucideIcon::CircleX, palette.warning),
        CheckState::Success => (LucideIcon::CircleCheck, palette.success),
        CheckState::Failure => (LucideIcon::CircleX, palette.error),
        CheckState::Pending => (LucideIcon::Clock, palette.warning),
        CheckState::Neutral => (LucideIcon::Square, palette.text_muted),
        CheckState::Skipped => (LucideIcon::CircleSlash, palette.text_disabled),
    };
    let icon_el = Icon::new(icon)
        .size(px(14.0))
        .text_color(color)
        .flex_shrink_0();
    // Only a check with a runner pulsates: waiting for one is static.
    if state == CheckState::Pending && !chk.queued {
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(icon_el)
            .with_animation(
                SharedString::from(format!("{id}-pulse")),
                Animation::new(Duration::from_millis(1800))
                    .repeat_synced()
                    .with_steps(12)
                    .with_easing(bounce(ease_in_out)),
                |el, delta| el.opacity(0.35 + 0.65 * delta),
            )
            .into_any_element()
    } else {
        icon_el.into_any_element()
    }
}

impl PullRequestsSurface {
    pub(super) fn render_check_row(
        &self,
        id: &str,
        chk: &oxide_core::PullRequestCheck,
        optional: bool,
        cx: &App,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let state_color = match chk.state {
            CheckState::Failure if chk.timed_out => palette.warning,
            CheckState::Success => palette.success,
            CheckState::Failure => palette.error,
            CheckState::Pending => palette.warning,
            CheckState::Neutral => palette.text_muted,
            CheckState::Skipped => palette.text_disabled,
        };
        let url = chk.url.clone();

        h_flex()
            .id(SharedString::from(id.to_string()))
            .test_support()
            .w_full()
            .min_h(px(36.0))
            .px_3()
            .gap_2p5()
            .items_center()
            .border_t_1()
            .border_color(palette.border)
            .when(chk.state == CheckState::Failure, |r| {
                r.bg(palette.tint(state_color, 0.07))
            })
            .when_some(url, |r, u| {
                r.cursor_pointer()
                    .hover(|s| s.bg(palette.elevated))
                    .active(|s| s.bg(palette.element_active))
                    .on_click(move |_, window, cx| {
                        open_external_link(&u, window, cx);
                    })
            })
            .child(render_check_icon(id, chk, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .when(chk.state == CheckState::Failure, |d| {
                        d.font_semibold().text_color(palette.text_bright)
                    })
                    .when(chk.state != CheckState::Failure, |d| {
                        d.text_color(palette.text)
                    })
                    .child(chk.name.clone()),
            )
            .when(optional, |r| {
                r.child(
                    div()
                        .px_1p5()
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(palette.element)
                        .text_size(px(11.0))
                        .text_color(palette.text_muted)
                        .child("Not required"),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(state_color)
                    .child(check_state_word(chk)),
            )
            .when(chk.url.is_some(), |r| {
                r.child(
                    Icon::new(IconName::ExternalLink)
                        .size(px(12.0))
                        .text_color(palette.text_disabled),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_merge_box_card(
        &self,
        number: u32,
        mb: &MergeBox,
        cache: &PrDetailCache,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let radius_lg = cx.theme().radius_lg;
        let verdict_color = tone_color(mb.verdict.tone(), &palette);
        let verdict_icon = match mb.verdict {
            Verdict::Ready => LucideIcon::CircleCheck,
            Verdict::Waiting => LucideIcon::Clock,
            Verdict::Blocked => LucideIcon::CircleX,
            Verdict::Draft => LucideIcon::GitPullRequestDraft,
        };

        const JOB_ROW_HEIGHT: f32 = 36.0;
        let eased = {
            let t = self.checks_anim.clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let job_count = cache.deduped_checks.len();
        let list_height = JOB_ROW_HEIGHT * job_count as f32 * eased;

        let live = cache.live;
        let header = h_flex()
            .w_full()
            .px_3()
            .py_2()
            .gap_2p5()
            .items_center()
            .bg(palette.tint(verdict_color, 0.08))
            .child(
                Icon::new(verdict_icon)
                    .size(px(18.0))
                    .text_color(verdict_color)
                    .flex_shrink_0(),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .gap_x_2()
                    .gap_y_0p5()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(if mb.verdict == Verdict::Draft {
                                palette.text_bright
                            } else {
                                verdict_color
                            })
                            .child(mb.headline.clone()),
                    )
                    .when(!mb.summary.is_empty(), |c| {
                        c.child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child(mb.summary.clone()),
                        )
                    }),
            );

        let mut rows: Vec<AnyElement> = mb
            .rows
            .iter()
            .filter(|row| live || row.kind == MergeRowKind::Ci)
            .map(|row| {
                let color = tone_color(row.state.tone(), &palette);
                let category = match row.kind {
                    MergeRowKind::Ci => LucideIcon::ListChecks,
                    MergeRowKind::Conflicts => LucideIcon::GitMerge,
                    MergeRowKind::Review => LucideIcon::Eye,
                };
                let is_ci = row.kind == MergeRowKind::Ci;
                let expandable = is_ci && job_count > 0;
                let tinted = !matches!(row.state, RowState::NotApplicable);
                let row_id = match row.kind {
                    MergeRowKind::Ci => "pr-merge-row-ci",
                    MergeRowKind::Conflicts => "pr-merge-row-conflicts",
                    MergeRowKind::Review => "pr-merge-row-review",
                };
                let row_focus = expandable.then(|| {
                    window
                        .use_keyed_state(
                            SharedString::from(format!("{row_id}-focus")),
                            cx,
                            |_, cx| cx.focus_handle().tab_stop(true),
                        )
                        .read(cx)
                        .clone()
                });
                let row_focused = oxide_ui::widgets::is_keyboard_focus_visible(cx)
                    && row_focus.as_ref().is_some_and(|fh| fh.is_focused(window));
                let show_detail = row.state != RowState::Done;
                let counts = is_ci.then(|| ci_bar_segments(&cache.deduped_checks, &palette));
                h_flex()
                    .id(row_id)
                    .test_support()
                    .group("pr-merge-row")
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .gap_2p5()
                    .items_start()
                    .border_t_1()
                    .border_color(palette.border)
                    .when(tinted, |r| r.bg(palette.tint(color, 0.06)))
                    .when_some(row_focus, |r, fh| {
                        r.track_focus(&fh).when(row_focused, |r| {
                            r.border_1().border_color(palette.focus_ring)
                        })
                    })
                    .when(expandable, |r| {
                        r.cursor_pointer()
                            .hover(|s| s.bg(palette.tint(color, 0.12)))
                            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                let m = &ev.keystroke.modifiers;
                                let plain = !m.control && !m.platform && !m.alt && !m.shift;
                                if plain && matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                    this.toggle_checks(window, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .on_click(cx.listener(|this, ev: &gpui_kit::ClickEvent, window, cx| {
                                if matches!(ev, gpui_kit::ClickEvent::Mouse(_)) {
                                    this.toggle_checks(window, cx);
                                    this.focus_handle.focus(window, cx);
                                }
                            }))
                    })
                    .child(
                        div()
                            .pt(px(1.0))
                            .child(Icon::new(category).size(px(16.0)).text_color(color)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(row.title.clone()),
                            )
                            .when_some(row.detail.as_ref().filter(|_| show_detail), |c, detail| {
                                c.child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(detail.clone()),
                                )
                            })
                            .when_some(counts.filter(|segs| !segs.is_empty()), |c, segs| {
                                c.child(
                                    h_flex()
                                        .w_full()
                                        .h(px(6.0))
                                        .mt_1()
                                        .rounded_full()
                                        .overflow_hidden()
                                        .bg(palette.element)
                                        .children(segs.into_iter().map(|(n, seg_color)| {
                                            div().h_full().flex_grow(n as f32).bg(seg_color)
                                        })),
                                )
                            })
                            .when(row.behind, |c| {
                                c.child(div().pt_1().child({
                                    let updating = self.model.pending_action
                                        == Some(PendingPrAction::UpdateBranch);
                                    Button::new("pr-update-branch")
                                        .outline()
                                        .xsmall()
                                        .disabled(self.model.submitting)
                                        .material_loading(
                                            "pr-update-branch-spinner",
                                            updating,
                                            None,
                                            if updating {
                                                "Updating…"
                                            } else {
                                                "Update branch"
                                            },
                                            Size::XSmall,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.update_branch(number, cx);
                                        }))
                                }))
                            }),
                    )
                    .when(expandable, |r| {
                        r.child(
                            div()
                                .pt(px(2.0))
                                .opacity(0.0)
                                .group_hover("pr-merge-row", |s| s.opacity(1.0))
                                .child(
                                    Icon::new(if self.checks_open {
                                        IconName::ChevronUp
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .xsmall()
                                    .text_color(palette.text_muted),
                                ),
                        )
                    })
                    .child(render_row_glyph(row.kind, row.state, color))
                    .into_any_element()
            })
            .collect();

        let jobs = (list_height > 0.0).then(|| {
            v_flex()
                .w_full()
                .h(px(list_height))
                .overflow_hidden()
                .children(cache.deduped_checks.iter().enumerate().map(|(idx, chk)| {
                    div()
                        .h(px(JOB_ROW_HEIGHT))
                        .overflow_hidden()
                        .child(self.render_check_row(
                            &format!("pr-chk-{idx}"),
                            chk,
                            cache.has_required_checks && !chk.required,
                            cx,
                        ))
                }))
        });

        let mut card_rows: Vec<AnyElement> = Vec::with_capacity(4);
        // The job list opens right under the CI row (the first row).
        let rest = rows.split_off(1);
        card_rows.extend(rows);
        card_rows.extend(jobs.map(|j| j.into_any_element()));
        card_rows.extend(rest);

        div()
            .id(("pr-slot-merge", number as usize))
            .w_full()
            .px_3()
            .pb_3()
            .child(
                v_flex()
                    .w_full()
                    .rounded(radius_lg)
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.surface)
                    .overflow_hidden()
                    .when(live, |c| c.child(header))
                    .children(card_rows),
            )
            .into_any_element()
    }

    pub(super) fn render_merge_footer(
        &self,
        number: u32,
        d: &PullRequestDetail,
        verdict: Verdict,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;

        if d.phase == PullRequestPhase::Merged || d.phase == PullRequestPhase::Closed {
            return v_flex()
                .w_full()
                .px_3()
                .py_2p5()
                .bg(palette.surface)
                .border_t_1()
                .border_color(palette.border)
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(palette.text_muted)
                        .child(if d.phase == PullRequestPhase::Merged {
                            "This pull request was merged."
                        } else {
                            "This pull request is closed."
                        }),
                )
                .into_any_element();
        }

        let can_close =
            d.viewer_can_merge || (!d.viewer.is_empty() && d.viewer == d.pull_request.author);

        let close_btn = Button::new("pr-close-btn")
            .outline()
            .h(px(32.0))
            .disabled(self.model.submitting)
            .icon(Icon::new(LucideIcon::GitPullRequestClosed).text_color(palette.error))
            .label("Close")
            .tooltip("Close without merging")
            .on_click(cx.listener(move |this, _, _, cx| {
                this.close_pr(number, cx);
            }));

        if !d.viewer_can_merge {
            return v_flex()
                .w_full()
                .px_3()
                .py_2p5()
                .gap_2()
                .bg(palette.surface)
                .border_t_1()
                .border_color(palette.border)
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("You don't have write access to merge this pull request."),
                )
                .when(can_close, |col| col.child(close_btn))
                .into_any_element();
        }

        if d.phase == PullRequestPhase::Draft {
            return v_flex()
                .w_full()
                .px_3()
                .py_2p5()
                .gap_2()
                .bg(palette.surface)
                .border_t_1()
                .border_color(palette.border)
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(close_btn)
                        .child({
                            let marking_ready =
                                self.model.pending_action == Some(PendingPrAction::MarkReady);
                            Button::new("pr-ready-btn")
                                .primary()
                                .small()
                                .flex_1()
                                .h(px(32.0))
                                .disabled(self.model.submitting)
                                .material_loading(
                                    "pr-ready-btn-spinner",
                                    marking_ready,
                                    None,
                                    if marking_ready {
                                        "Marking ready…"
                                    } else {
                                        "Ready for review"
                                    },
                                    Size::Small,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_draft_flag(number, false, cx);
                                }))
                        }),
                )
                .into_any_element();
        }

        let rerun_runs = self
            .model
            .detail_cache
            .as_ref()
            .map(|c| c.rerun_runs.clone())
            .unwrap_or_default();
        let rerunning = self.model.merge_in_flight == Some(MergeActionInFlight::RerunningJobs);
        // A timeout holds the merge up, and running the jobs again is the way forward, so the
        // rerun takes the merge button's place. An action already on its way keeps its own.
        if !rerun_runs.is_empty() && (rerunning || self.model.merge_in_flight.is_none()) {
            return v_flex()
                .w_full()
                .px_3()
                .py_2p5()
                .gap_2()
                .bg(palette.surface)
                .border_t_1()
                .border_color(palette.border)
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(close_btn)
                        .child(
                            Button::new("pr-rerun-failed")
                                .primary()
                                .small()
                                .flex_1()
                                .h(px(32.0))
                                .disabled(self.model.submitting)
                                .tooltip("Some jobs ran out of time. Jobs that passed are kept.")
                                .material_loading(
                                    "pr-rerun-failed-spinner",
                                    rerunning,
                                    Some(LucideIcon::RotateCcw),
                                    if rerunning {
                                        "Rerunning…"
                                    } else {
                                        "Rerun failed jobs"
                                    },
                                    Size::Small,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.rerun_failed_jobs(number, rerun_runs.clone(), cx);
                                })),
                        ),
                )
                // Auto-merge stays on through a rerun, so the way to turn it off stays too.
                .when(self.model.auto_merge, |col| {
                    col.child(
                        Button::new("pr-rerun-disable-auto-merge")
                            .outline()
                            .small()
                            .w_full()
                            .h(px(32.0))
                            .disabled(self.model.submitting)
                            .icon(LucideIcon::GitMerge)
                            .label("Disable auto-merge")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.disable_auto_merge(number, cx);
                            })),
                    )
                })
                .into_any_element();
        }

        let Some(method) = self.model.selected_merge_method else {
            return v_flex()
                .w_full()
                .px_3()
                .py_2p5()
                .gap_2()
                .bg(palette.surface)
                .border_t_1()
                .border_color(palette.border)
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("This repository allows no merge method."),
                )
                .child(close_btn)
                .into_any_element();
        };

        let merge_blocked = matches!(
            d.merge_state,
            MergeState::Conflicting | MergeState::Blocked | MergeState::Behind
        );
        let can_merge = !self.model.submitting && !merge_blocked;
        let can_auto_merge = d.merge_state == MergeState::Blocked;
        let auto = self.model.auto_merge || (can_auto_merge && !self.model.manual_merge_chosen);
        let checks_running = count_deciding_checks(&d.checks).pending > 0;
        let waiting_for_checks = !auto && checks_running;
        let risky = verdict == Verdict::Blocked && !auto && !waiting_for_checks;

        let (main_label, main_icon): (SharedString, LucideIcon) =
            if let Some(in_flight) = self.model.merge_in_flight {
                let text = match in_flight {
                    MergeActionInFlight::Merging => "Merging…",
                    MergeActionInFlight::EnablingAutoMerge => "Enabling auto-merge…",
                    MergeActionInFlight::DisablingAutoMerge => "Disabling auto-merge…",
                    MergeActionInFlight::RerunningJobs => "Rerunning…",
                };
                (text.into(), LucideIcon::GitMerge)
            } else if self.model.auto_merge {
                ("Disable auto-merge".into(), LucideIcon::GitMerge)
            } else if auto {
                ("Merge when ready".into(), LucideIcon::GitMerge)
            } else {
                (
                    merge_action_label(verdict, method).into(),
                    if verdict == Verdict::Waiting {
                        LucideIcon::Clock
                    } else {
                        LucideIcon::GitMerge
                    },
                )
            };

        let entity_merge = cx.entity();
        let entity_menu = cx.entity();
        let entity_menu_open = cx.entity();
        let methods = d.merge_methods.clone();
        let delete_branch = self.model.delete_branch_on_merge;
        let head_for_menu = d.pull_request.head.clone();
        let submitting = self.model.submitting;
        let auto_merge_on = self.model.auto_merge;
        let manual_merge_chosen = self.model.manual_merge_chosen;

        v_flex()
            .w_full()
            .px_3()
            .py_2p5()
            .gap_2()
            .bg(palette.surface)
            .border_t_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_stretch()
                    .child(close_btn)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(render_split_button(
                                SplitButtonProps {
                                    id_prefix: "pr-merge-split".into(),
                                    label: main_label,
                                    icon: Some(main_icon),
                                    disabled: submitting || (!auto && (checks_running || !can_merge)),
                                    loading: self.model.merge_in_flight.is_some(),
                                    menu_disabled: submitting,
                                    risky,
                                    menu_open: Some(self.merge_menu_open),
                                    on_menu_open_change: Some(Rc::new(move |open, _, cx| {
                                        entity_menu_open.update(cx, |this, cx| {
                                            this.merge_menu_open = open;
                                            cx.notify();
                                        });
                                    })),
                                    tooltip: if auto_merge_on {
                                        Some("Disable auto-merge for this pull request".into())
                                    } else if waiting_for_checks {
                                        Some("Waiting for checks to finish".into())
                                    } else {
                                        auto.then(|| {
                                            "Merge by itself once the required checks pass".into()
                                        })
                                    },
                                    on_click: Rc::new(move |_, cx| {
                                        entity_merge.update(cx, |this, cx| {
                                            if auto_merge_on {
                                                this.disable_auto_merge(number, cx);
                                            } else {
                                                this.merge_pr(number, method, auto, cx);
                                            }
                                        });
                                    }),
                                    menu_content: Rc::new(move |window, cx| {
                                        let mut col = v_flex().w_full().gap_1().child(
                                            div()
                                                .px_2()
                                                .text_xs()
                                                .font_semibold()
                                                .text_color(palette.text_muted)
                                                .child("Merge method"),
                                        );

                                        for (idx, &m) in methods.iter().enumerate() {
                                            let em = entity_menu.clone();
                                            col = col.child(render_split_menu_item(
                                                SharedString::from(format!("pr-method-opt-{idx}")),
                                                merge_method_label(m),
                                                merge_method_help(m),
                                                m == method && (manual_merge_chosen || !can_auto_merge),
                                                auto_merge_on,
                                                risky,
                                                Rc::new(move |_, cx| {
                                                    em.update(cx, |this, cx| {
                                                        this.model.selected_merge_method = Some(m);
                                                        this.model.manual_merge_chosen = true;
                                                        this.merge_menu_open = false;
                                                        cx.notify();
                                                    });
                                                }),
                                                window,
                                                cx,
                                            ));
                                        }

                                        if can_auto_merge && !auto_merge_on {
                                            let ea = entity_menu.clone();
                                            col = col.child(render_split_menu_item(
                                                "pr-method-auto",
                                                "Merge when ready",
                                                "GitHub merges it by itself once the required checks pass.",
                                                !manual_merge_chosen,
                                                false,
                                                false,
                                                Rc::new(move |_, cx| {
                                                    ea.update(cx, |this, cx| {
                                                        this.model.manual_merge_chosen = false;
                                                        this.merge_menu_open = false;
                                                        cx.notify();
                                                    });
                                                }),
                                                window,
                                                cx,
                                            ));
                                        }

                                        let esw = entity_menu.clone();
                                        col = col.child(
                                            h_flex()
                                                .w_full()
                                                .mt_1()
                                                .pt_2()
                                                .px_2()
                                                .gap_3()
                                                .items_center()
                                                .justify_between()
                                                .border_t_1()
                                                .border_color(palette.border)
                                                .child(
                                                    v_flex()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .gap(px(2.0))
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .font_semibold()
                                                                .text_color(palette.text_bright)
                                                                .child("Delete branch"),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(palette.text_muted)
                                                                .child(format!(
                                                                    "Removes {head_for_menu} from GitHub after merging."
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    Switch::new("pr-delete-branch-switch")
                                                        .checked(delete_branch)
                                                        .on_change(move |next: &bool, _, cx| {
                                                            let val = *next;
                                                            esw.update(cx, |this, cx| {
                                                                this.model.delete_branch_on_merge = val;
                                                                cx.notify();
                                                            });
                                                        }),
                                                ),
                                        );

                                        col.into_any_element()
                                    }),
                                },
                                window,
                                cx,
                            )),
                    ),
            )
            .into_any_element()
    }
}
