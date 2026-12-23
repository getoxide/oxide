//! Drawing of the list and its cards.

use super::*;
use oxide_ui::widgets::mascot::{MascotMood, render_mascot_message};

pub(super) fn merged_countdown_remaining(elapsed: Duration, duration: Duration) -> f32 {
    if duration.is_zero() {
        return 0.0;
    }
    (1.0 - elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0)
}

pub(super) fn render_merged_countdown_bar(
    number: u32,
    merged_at: std::time::Instant,
    duration: Duration,
    track_color: Hsla,
    fill_color: Hsla,
) -> AnyElement {
    div()
        .id(SharedString::from(format!(
            "pr-row-merged-progress-{number}"
        )))
        .test_support()
        .w_full()
        .h(px(3.0))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| {
                    window.paint_quad(fill(bounds, track_color));
                    let elapsed = cx
                        .background_executor()
                        .now()
                        .saturating_duration_since(merged_at);
                    let remaining = if cx.reduce_motion() {
                        1.0
                    } else {
                        merged_countdown_remaining(elapsed, duration)
                    };
                    let fill_width = bounds.size.width * remaining;
                    if fill_width > px(0.0) {
                        window.paint_quad(fill(
                            Bounds::new(bounds.origin, size(fill_width, bounds.size.height)),
                            fill_color,
                        ));
                    }
                    if !cx.reduce_motion() && elapsed < duration {
                        window.request_animation_frame();
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

impl PullRequestsSurface {
    pub(super) fn render_list(
        &mut self,
        surfaces_font: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let filtered = !self.search_input.read(cx).value().trim().is_empty()
            || self.model.filter != PullRequestFilter::All;
        let (empty_mood, empty_title, empty_body) = if filtered {
            (
                MascotMood::Awake,
                "No pull requests match.",
                "Nothing in this Project’s repository matches these filters.",
            )
        } else {
            (
                MascotMood::Asleep,
                "Nothing to review.",
                "No open pull requests. Get to work and open one, or let me sleep.",
            )
        };
        v_flex()
            .id("prs-surface")
            .test_support()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_input_escape))
            .on_key_down(cx.listener(Self::handle_list_key_down))
            .size_full()
            .font_family(surfaces_font)
            .bg(palette.background)
            .child(
                h_flex()
                    .w_full()
                    .min_h(px(48.0))
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .bg(palette.surface)
                    .border_b_1()
                    .border_color(palette.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                let mods = &ev.keystroke.modifiers;
                                let plain =
                                    !mods.control && !mods.platform && !mods.alt && !mods.shift;
                                if ev.keystroke.key == "escape" && plain {
                                    if !this.search_input.read(cx).value().is_empty() {
                                        this.search_input
                                            .update(cx, |s, cx| s.set_value("", window, cx));
                                        this.load_list(cx);
                                    } else {
                                        this.focus_handle.focus(window, cx);
                                    }
                                    cx.stop_propagation();
                                    cx.notify();
                                } else if ev.keystroke.key == "down" && plain {
                                    this.model.ensure_highlighted_pr();
                                    this.scroll_highlighted_into_view();
                                    this.focus_handle.focus(window, cx);
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            }))
                            .child(render_search_field_with_id(
                                "prs-search",
                                &self.search_input,
                                window,
                                cx,
                            )),
                    )
                    .when(
                        self.model.loading && self.model.visible_pr_count() > 0,
                        |row| {
                            row.child(
                                div()
                                    .id("prs-list-refresh-spinner")
                                    .test_support()
                                    .flex_shrink_0()
                                    .child(render_compact_spinner(cx)),
                            )
                        },
                    )
                    .child(self.render_filter_menu(window, cx))
                    .child(
                        div().id("prs-new-btn").test_support().child(
                            Button::new("prs-new-btn-inner")
                                .primary()
                                .small()
                                .h_8()
                                .px_3()
                                .icon(LucideIcon::GitPullRequest)
                                .label("New pull request")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_create(window, cx);
                                })),
                        ),
                    ),
            )
            .when_some(self.model.error.clone(), |col, err| {
                col.child(div().px_3().pt_2().child(
                    crate::widgets::error_banner::render_error_banner(err, &palette),
                ))
            })
            .child({
                let outcome = self.model.outcome;
                let visible_count = self.model.visible_pr_count();
                let has_visible_prs = visible_count > 0;
                let show_skeleton = self.model.loading && !has_visible_prs;
                // An error can mean the list is unknown rather than empty, so its banner speaks alone.
                let show_empty =
                    self.model.error.is_none() && !self.model.loading && !has_visible_prs;
                if show_skeleton || show_empty {
                    v_flex()
                        .id("prs-list-scroll")
                        .flex_1()
                        .min_h_0()
                        .p_3()
                        .gap_2()
                        .overflow_y_scrollbar()
                        .when(show_skeleton, |col| {
                            col.child(render_github_list_skeleton(
                                "prs",
                                GithubListSkeletonKind::PullRequests,
                                cx,
                            ))
                        })
                        .when(show_empty, |col| {
                            col.child(render_mascot_message(
                                "prs-empty",
                                empty_mood,
                                empty_title,
                                empty_body,
                                cx,
                            ))
                        })
                        .into_any_element()
                } else {
                    let total_rows = usize::from(outcome.is_some()) + visible_count;
                    if self.pr_list_synced_generation != self.model.pr_list_generation
                        || self.pr_list_state.item_count() != total_rows
                    {
                        self.pr_list_synced_generation = self.model.pr_list_generation;
                        self.pr_list_state
                            .reset_with_uniform_height(total_rows, px(120.0));
                    }
                    let list_state = self.pr_list_state.clone();
                    let surface = cx.entity();
                    let surface_focused = self.focus_handle.is_focused(window);
                    let list_el = div()
                        .id("prs-list-scroll")
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .child(
                            list(list_state.clone(), move |ix, window, cx| {
                                surface.update(cx, |this, cx| {
                                    this.render_pr_list_row(
                                        ix,
                                        total_rows,
                                        surface_focused,
                                        window,
                                        cx,
                                    )
                                })
                            })
                            .size_full(),
                        )
                        .child(Scrollbar::vertical(&list_state));
                    apply_refresh_opacity(
                        list_el,
                        self.model.loading,
                        ("prs-list-refresh-pulse", self.model.list_refresh_pulse_gen),
                        self.model.list_refresh_pulse_gen,
                    )
                }
            })
            .into_any_element()
    }

    /// The funnel button and its menu. While a filter is on, the button also names it.
    fn render_filter_menu(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.model.filter;
        let surface = cx.entity();
        let menu_focus = window
            .use_keyed_state("prs-filter-menu-focus", cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let trigger = Button::new("prs-filter-trigger")
            .outline()
            .small()
            .h_8()
            .icon(LucideIcon::Funnel)
            .map(|button| match current {
                PullRequestFilter::All => button
                    .w_8()
                    .accessibility_label("Filter pull requests")
                    .tooltip("Filter pull requests"),
                filter => button
                    .px_3()
                    .selected(true)
                    .label(filter_label(filter))
                    .accessibility_label(format!("Filter: {}", filter_label(filter))),
            });

        Popover::new("prs-filter-popover")
            .anchor(Anchor::TopRight)
            .p_1()
            .track_focus(&menu_focus)
            .trigger(trigger)
            .content(move |_, window, cx| {
                let menu = cx.entity();
                let mut options = oxide_ui::widgets::wire_vertical_arrow_focus_nav(
                    v_flex().w(px(220.0)).gap_1().track_focus(&menu_focus),
                )
                // The list's own keys would move the focus out of the open menu.
                .on_key_down(|_, _, cx| cx.stop_propagation());
                for filter in FILTERS {
                    let id = match filter {
                        PullRequestFilter::All => "prs-filter-all",
                        PullRequestFilter::Mine => "prs-filter-mine",
                        PullRequestFilter::ReviewRequested => "prs-filter-review-requested",
                    };
                    let surface = surface.clone();
                    let menu = menu.clone();
                    options = options.child(render_split_menu_item(
                        id,
                        filter_label(filter),
                        filter_help(filter),
                        filter == current,
                        false,
                        false,
                        Rc::new(move |window, cx| {
                            surface.update(cx, |this, cx| this.set_filter(filter, cx));
                            menu.update(cx, |menu, cx| menu.dismiss(window, cx));
                        }),
                        window,
                        cx,
                    ));
                }
                options
            })
    }

    pub(super) fn render_pr_list_row(
        &self,
        ix: usize,
        total_rows: usize,
        surface_focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let radius = cx.theme().radius;
        let mono_font = cx.theme().mono_font_family.clone();
        let target = self.model.target.as_ref();
        let has_outcome = self.model.outcome.is_some();
        let is_first = ix == 0;
        let is_last = ix + 1 >= total_rows;

        if has_outcome && ix == 0 {
            let Some((kind, num)) = self.model.outcome else {
                return div().id("pr-list-outcome-empty").into_any_element();
            };
            return div()
                .id("pr-list-outcome")
                .w_full()
                .px_3()
                .pt_3()
                .pb_2()
                .child(
                    div()
                        .px_2()
                        .pb_1()
                        .text_xs()
                        .text_color(palette.text_disabled)
                        .child(format!("#{num} {kind}")),
                )
                .into_any_element();
        }

        let pr_ix = ix - usize::from(has_outcome);
        let entries = self.model.visible_pr_entries();
        let Some(entry) = entries.get(pr_ix) else {
            return div().id(("pr-list-missing", ix)).into_any_element();
        };
        let (pr, merged_info) = match entry {
            PrListEntry::Open(pr) => (*pr, None),
            PrListEntry::Merged(merged) => (&merged.pr, Some((merged.merged_at, merged.duration))),
        };
        let is_merged = merged_info.is_some();
        let number = pr.number;
        let phase = if is_merged {
            PullRequestPhase::Merged
        } else if pr.draft {
            PullRequestPhase::Draft
        } else {
            PullRequestPhase::Open
        };
        let status = card_status::status_box(pr).filter(|_| !is_merged);
        let is_highlighted = oxide_ui::widgets::is_keyboard_focus_visible(cx)
            && surface_focused
            && self.model.highlighted_pr == Some(number);
        let card_border = if is_highlighted {
            palette.focus_ring
        } else if is_merged {
            palette.tint(palette.hint, 0.35)
        } else {
            palette.border
        };
        let card_bg = if is_highlighted {
            palette.elevated
        } else {
            palette.surface
        };
        let badge_id = if is_merged {
            format!("pr-row-merged-badge-{number}")
        } else {
            format!("pr-row-{number}-state")
        };
        let badge = render_state_badge(badge_id.into(), phase, cx);

        // State, number, author and age, then the title, then the branches.
        let row_body = v_flex()
            .w_full()
            .p_3()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .h(px(CARD_ROW_HEIGHT))
                    .gap_2()
                    .items_center()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(badge)
                    .child(
                        div()
                            .id(SharedString::from(format!("pr-row-{number}-number")))
                            .test_support()
                            .flex_shrink_0()
                            .font_family(mono_font)
                            .text_color(palette.text_disabled)
                            .child(format!("#{number}")),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .gap_1p5()
                            .items_center()
                            .child(render_avatar_for_target(&pr.author, 16.0, target, cx))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(pr.author.clone()),
                            )
                            .when(!pr.created_at.is_empty(), |row| {
                                row.child(
                                    div()
                                        .flex_shrink_0()
                                        .child(format_relative_iso(&pr.created_at)),
                                )
                            }),
                    )
                    .when_some(status.as_ref(), |row, mb| {
                        row.child(card_status::glyph_strip(number, mb, &palette))
                    }),
            )
            .child(
                div()
                    .id(SharedString::from(format!("pr-row-{number}-title")))
                    .test_support()
                    .w_full()
                    .text_base()
                    .font_semibold()
                    .text_color(palette.text_bright)
                    .child(pr.title.clone()),
            )
            // Full names on one line, which scrolls sideways when it does not fit. A vertical
            // wheel over it still scrolls the list.
            .child(
                h_flex()
                    // Per Project, so one never inherits another's sideways scroll.
                    .id(SharedString::from(format!(
                        "pr-row-{number}-branches-{target:?}"
                    )))
                    .w_full()
                    .min_w_0()
                    .h(px(CARD_ROW_HEIGHT))
                    .items_center()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .child(self.render_branch_pair(
                        &format!("pr-row-{number}"),
                        &pr.head,
                        &pr.base,
                        false,
                        window,
                        cx,
                    )),
            );

        div()
            .id(("pr-list-slot", number as usize))
            .w_full()
            .px_3()
            .when(is_first, |d| d.pt_3())
            .map(|d| if is_last { d.pb_3() } else { d.pb_2() })
            .child(
                v_flex()
                    .id(SharedString::from(format!("pr-row-{number}")))
                    .test_support()
                    .w_full()
                    .rounded(radius)
                    .border_1()
                    .border_color(card_border)
                    .bg(card_bg)
                    .overflow_hidden()
                    .cursor_pointer()
                    .when(!is_highlighted, |el| {
                        el.hover(|el| el.bg(palette.elevated).border_color(palette.element_border))
                    })
                    .active(|el| el.bg(palette.element_active))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_detail(number, cx);
                    }))
                    .draggable_github_link(DraggedGithubLink::pull_request(
                        number, &pr.title, &pr.url,
                    ))
                    .child(row_body)
                    .when_some(merged_info, |card, (merged_at, duration)| {
                        card.child(render_merged_countdown_bar(
                            number,
                            merged_at,
                            duration,
                            palette.tint(palette.hint, 0.16),
                            palette.hint,
                        ))
                    }),
            )
            .into_any_element()
    }
}
