//! Drawing the list: the filters, the empty states and one row per issue.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, StyledExt as _, h_flex,
    scroll::{ScrollableElement as _, Scrollbar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div,
    list, px,
};

use super::IssuesSurface;
use super::look::{issue_phase, render_blocked_badge, render_issue_state_badge, render_labels_row};
use crate::widgets::avatar::render_avatar_for_target;
use crate::widgets::github_link_drag::GithubLinkDragExt as _;
use crate::widgets::search_field::render_search_field;
use crate::widgets::state_badge::CARD_ROW_HEIGHT;
use oxide_ui::assets::LucideIcon;
use oxide_ui::drag::DraggedGithubLink;
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::loading::{
    GithubListSkeletonKind, render_compact_spinner, render_github_list_skeleton,
};
use oxide_ui::widgets::markdown::format_relative_iso;

impl IssuesSurface {
    pub(super) fn render_list(
        &mut self,
        surfaces_font: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let surface_entity = cx.entity();
        let closed_filter = self.model.list.closed_filter;
        let mine_filter = self.model.list.mine_filter;
        let filtered = self
            .model
            .list
            .is_filtered(&self.search_input.read(cx).value());

        v_flex()
                    .id("issues-surface")
                    .test_support()
                    .track_focus(&self.focus_handle)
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
                                    .capture_action(cx.listener(
                                        |this,
                                         _: &gpui_kit::component::input::Escape,
                                         window,
                                         cx| {
                                            if !this.search_input.read(cx).value().is_empty() {
                                                this.search_input.update(cx, |s, cx| {
                                                    s.set_value("", window, cx)
                                                });
                                                this.load_list(cx);
                                            } else {
                                                this.focus_handle.focus(window, cx);
                                            }
                                            cx.stop_propagation();
                                        },
                                    ))
                                    .capture_action(cx.listener(
                                        |this,
                                         _: &gpui_kit::component::input::MoveDown,
                                         window,
                                         cx| {
                                            if !this.model.list.issues.is_empty() {
                                                this.highlight_issue_at(0, cx);
                                                this.focus_handle.focus(window, cx);
                                                cx.stop_propagation();
                                            }
                                        },
                                    ))
                                    .child(
                                        render_search_field(&self.search_input, window, cx),
                                    ),
                            )
                            .when(self.model.list.loading && !self.model.list.issues.is_empty(), |row| {
                                row.child(
                                    div()
                                        .id("issues-list-refresh-spinner")
                                        .test_support()
                                        .flex_shrink_0()
                                        .child(render_compact_spinner(cx)),
                                )
                            })
                            .child({
                                let filter_popover_focus = window
                                    .use_keyed_state("issues-filter-popover-focus", cx, |_, cx| {
                                        cx.focus_handle()
                                    })
                                    .read(cx)
                                    .clone();
                                let filter_popover_focus_content = filter_popover_focus.clone();
                                Popover::new("issues-filter-popover")
                                    .track_focus(&filter_popover_focus)
                                    .trigger(
                                        Button::new("issues-filter-trigger")
                                            .outline()
                                            .small().h_8().px_3()
                                            .selected(closed_filter || mine_filter)
                                            .dropdown_caret(true)
                                            .label(if closed_filter {
                                                "Closed"
                                            } else if mine_filter {
                                                "Mine"
                                            } else {
                                                "Open"
                                            }),
                                    )
                                    .content(move |_, _, _| {
                                        let se1 = surface_entity.clone();
                                        let se2 = surface_entity.clone();
                                        let se3 = surface_entity.clone();
                                        oxide_ui::widgets::wire_vertical_arrow_focus_nav(
                                            v_flex()
                                                .w(px(160.0))
                                                .gap_1()
                                                .track_focus(&filter_popover_focus_content),
                                        )
                                            .child({
                                                let se = se1.clone();
                                                Button::new("issues-filter-open-btn")
                                                    .ghost()
                                                    .xsmall()
                                                    .w_full()
                                                    .selected(!closed_filter)
                                                    .label("Open")
                                                    .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                                                        if matches!(
                                                            ev.keystroke.key.as_str(),
                                                            "enter" | "space"
                                                        ) {
                                                            se.update(cx, |this, cx| {
                                                                this.model.list.closed_filter = false;
                                                                this.load_list(cx);
                                                            });
                                                            cx.stop_propagation();
                                                        }
                                                    })
                                                    .on_click(move |_, _, cx| {
                                                        se1.update(cx, |this, cx| {
                                                            this.model.list.closed_filter = false;
                                                            this.load_list(cx);
                                                        });
                                                    })
                                            })
                                            .child({
                                                let se = se2.clone();
                                                Button::new("issues-filter-closed-btn")
                                                    .ghost()
                                                    .xsmall()
                                                    .w_full()
                                                    .selected(closed_filter)
                                                    .label("Closed")
                                                    .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                                                        if matches!(
                                                            ev.keystroke.key.as_str(),
                                                            "enter" | "space"
                                                        ) {
                                                            se.update(cx, |this, cx| {
                                                                this.model.list.closed_filter = true;
                                                                this.load_list(cx);
                                                            });
                                                            cx.stop_propagation();
                                                        }
                                                    })
                                                    .on_click(move |_, _, cx| {
                                                        se2.update(cx, |this, cx| {
                                                            this.model.list.closed_filter = true;
                                                            this.load_list(cx);
                                                        });
                                                    })
                                            })
                                            .child({
                                                let se = se3.clone();
                                                Button::new("issues-filter-mine")
                                                    .ghost()
                                                    .xsmall()
                                                    .w_full()
                                                    .selected(mine_filter)
                                                    .label("Mine")
                                                    .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                                                        if matches!(
                                                            ev.keystroke.key.as_str(),
                                                            "enter" | "space"
                                                        ) {
                                                            se.update(cx, |this, cx| {
                                                                this.model.list.mine_filter =
                                                                    !this.model.list.mine_filter;
                                                                this.load_list(cx);
                                                            });
                                                            cx.stop_propagation();
                                                        }
                                                    })
                                                    .on_click(move |_, _, cx| {
                                                        se3.update(cx, |this, cx| {
                                                            this.model.list.mine_filter = !this.model.list.mine_filter;
                                                            this.load_list(cx);
                                                        });
                                                    })
                                            })
                                    })
                            })
                            .child(
                                div().id("issues-new-btn").test_support().child(
                                    Button::new("issues-new-btn-inner")
                                        .primary()
                                        .small().h_8().px_3()
                                        .icon(LucideIcon::CircleDot)
                                        .label("New issue")
                                        .on_key_down(cx.listener(
                                            |this, ev: &KeyDownEvent, window, cx| {
                                                if matches!(
                                                    ev.keystroke.key.as_str(),
                                                    "enter" | "space"
                                                ) {
                                                    this.open_create(window, cx);
                                                    cx.stop_propagation();
                                                }
                                            },
                                        ))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_create(window, cx);
                                        })),
                                ),
                            ),
                    )
                    .when_some(self.model.error.clone(), |col, err| {
                        col.child(
                            div()
                                .px_3()
                                .py_1p5()
                                .text_xs()
                                .text_color(palette.error)
                                .child(err),
                        )
                    })
                    .child({
                        let show_skeleton = self.model.list.loading && self.model.list.issues.is_empty();
                        let show_empty = !self.model.list.loading && self.model.list.issues.is_empty();
                        if show_skeleton || show_empty {
                            v_flex()
                                .id("issues-list-scroll")
                                .flex_1()
                                .min_h_0()
                                .p_3()
                                .gap_2()
                                .overflow_y_scrollbar()
                                .when(show_skeleton, |col| {
                                    col.child(render_github_list_skeleton(
                                        "issues",
                                        GithubListSkeletonKind::Issues,
                                        cx,
                                    ))
                                })
                                .when(show_empty, |col| {
                                    col.child(
                                        v_flex()
                                            .w_full()
                                            .py_8()
                                            .px_4()
                                            .gap_2p5()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                Icon::new(LucideIcon::CircleDot)
                                                    .size(px(32.0))
                                                    .text_color(palette.text_muted),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_semibold()
                                                    .text_color(palette.text_bright)
                                                    .child(if filtered {
                                                        "No issues match."
                                                    } else {
                                                        "No open issues."
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .text_color(palette.text_muted)
                                                    .child(if filtered {
                                                        "Nothing in this Project’s repository matches these filters."
                                                    } else {
                                                        "Issues opened in this Project’s repository appear here."
                                                    }),
                                            )
                                            .child(
                                                Button::new("issues-empty-new")
                                                    .primary()
                                                    .small()
                                                    .icon(LucideIcon::CircleDot)
                                                    .label("New issue")
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.open_create(window, cx);
                                                    })),
                                            ),
                                    )
                                })
                                .into_any_element()
                        } else {
                            let total_rows = self.model.list.issues.len();
                            if self.issues_list_synced_generation != self.model.list.generation
                                || self.issues_list_state.item_count() != total_rows
                            {
                                self.issues_list_synced_generation = self.model.list.generation;
                                self.issues_list_state
                                    .reset_with_uniform_height(total_rows, px(120.0));
                            }
                            let list_state = self.issues_list_state.clone();
                            let surface = cx.entity();
                            let list_active = self.focus_handle.is_focused(window)
                                || self.list_focus_handle.is_focused(window);
                            div()
                                .id("issues-list-scroll")
                                .track_focus(&self.list_focus_handle)
                                .relative()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .overflow_hidden()
                                .child(
                                    list(list_state.clone(), move |ix, window, cx| {
                                        surface.update(cx, |this, cx| {
                                            this.render_issue_list_row(
                                                ix,
                                                total_rows,
                                                list_active,
                                                window,
                                                cx,
                                            )
                                        })
                                    })
                                    .size_full(),
                                )
                                .child(Scrollbar::vertical(&list_state))
                                .into_any_element()
                        }
                    })
                    .into_any_element()
    }

    pub(super) fn render_issue_list_row(
        &self,
        ix: usize,
        total_rows: usize,
        list_active: bool,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(issue) = self.model.list.issues.get(ix) else {
            return div().id(("issue-list-missing", ix)).into_any_element();
        };
        let palette = OxideTheme::read(cx).palette;
        let radius = cx.theme().radius;
        let mono_font = cx.theme().mono_font_family.clone();
        let target = self.model.target.as_ref();
        let number = issue.number;
        let is_highlighted = oxide_ui::widgets::is_keyboard_focus_visible(cx)
            && list_active
            && self.model.list.highlighted_number == Some(number);
        let phase = issue_phase(&issue.state, &issue.state_reason);
        let is_first = ix == 0;
        let is_last = ix + 1 >= total_rows;

        // State, number, author and age, then the title, then the labels.
        let row_body =
            v_flex()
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
                        .child(render_issue_state_badge(
                            format!("issue-row-{number}-state").into(),
                            phase,
                            issue.status.as_ref(),
                            false,
                            cx,
                        ))
                        .child(
                            div()
                                .id(SharedString::from(format!("issue-row-{number}-number")))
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
                                .child(render_avatar_for_target(&issue.author, 16.0, target, cx))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_semibold()
                                        .text_color(palette.text_bright)
                                        .child(issue.author.clone()),
                                )
                                .when(!issue.created_at.is_empty(), |row| {
                                    row.child(
                                        div()
                                            .flex_shrink_0()
                                            .child(format_relative_iso(&issue.created_at)),
                                    )
                                }),
                        )
                        .when(issue.comments_count > 0, |row| {
                            row.child(
                                h_flex()
                                    .flex_shrink_0()
                                    .gap(px(3.0))
                                    .items_center()
                                    .text_color(palette.text_disabled)
                                    .child(Icon::new(LucideIcon::MessageSquare).size(px(12.0)))
                                    .child(issue.comments_count.to_string()),
                            )
                        })
                        .when(!issue.assignees.is_empty(), |row| {
                            row.child(
                                h_flex().flex_shrink_0().children(
                                    issue.assignees.iter().take(3).map(|login| {
                                        render_avatar_for_target(login, 18.0, target, cx)
                                    }),
                                ),
                            )
                        }),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("issue-row-{number}-title")))
                        .test_support()
                        .w_full()
                        .text_base()
                        .font_semibold()
                        .text_color(palette.text_bright)
                        .child(issue.title.clone()),
                )
                // One line, which scrolls sideways when it does not fit. A vertical wheel over it
                // still scrolls the list.
                .child(
                    h_flex()
                        // Per Project, so one never inherits another's sideways scroll.
                        .id(SharedString::from(format!(
                            "issue-row-{number}-labels-{target:?}"
                        )))
                        .w_full()
                        .min_w_0()
                        .h(px(CARD_ROW_HEIGHT))
                        .gap_1()
                        .items_center()
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .when(issue.blocked_by_count > 0, |row| {
                            row.child(render_blocked_badge(issue.blocked_by_count, cx))
                        })
                        .when(issue.sub_issues_total > 0, |row| {
                            row.child(
                                h_flex()
                                    .flex_shrink_0()
                                    .h(px(20.0))
                                    .px(px(7.0))
                                    .gap(px(4.0))
                                    .items_center()
                                    .rounded_full()
                                    .border_1()
                                    .border_color(palette.element_border)
                                    .bg(palette.element)
                                    .text_size(px(11.0))
                                    .font_medium()
                                    .text_color(palette.text_muted)
                                    .child(Icon::new(LucideIcon::ListChecks).size(px(11.0)))
                                    .child(format!(
                                        "{}/{}",
                                        issue.sub_issues_completed, issue.sub_issues_total
                                    )),
                            )
                        })
                        .when_some(issue.parent.as_ref(), |row, p| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .h(px(20.0))
                                    .px(px(7.0))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(palette.border)
                                    .bg(palette.elevated)
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.0))
                                    .text_color(palette.text_muted)
                                    .child(format!("Parent #{}", p.number)),
                            )
                        })
                        .children(render_labels_row(&issue.labels, cx)),
                );

        div()
            .id(("issue-list-slot", number as usize))
            .w_full()
            .px_3()
            .when(is_first, |d| d.pt_3())
            .map(|d| if is_last { d.pb_3() } else { d.pb_2() })
            .child(
                v_flex()
                    .id(SharedString::from(format!("issue-row-{number}")))
                    .test_support()
                    .w_full()
                    .rounded(radius)
                    .border_1()
                    .border_color(if is_highlighted {
                        palette.focus_ring
                    } else {
                        palette.border
                    })
                    .bg(if is_highlighted {
                        palette.elevated
                    } else {
                        palette.surface
                    })
                    .overflow_hidden()
                    .cursor_pointer()
                    .when(!is_highlighted, |el| {
                        el.hover(|el| el.bg(palette.elevated).border_color(palette.element_border))
                    })
                    .active(|el| el.bg(palette.element_active))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model.list.highlighted_ix = Some(ix);
                        this.model.list.highlighted_number = Some(number);
                        this.model.issue_stack.clear();
                        this.open_detail(number, cx);
                    }))
                    .draggable_github_link(DraggedGithubLink::issue(
                        number,
                        &issue.title,
                        &issue.url,
                    ))
                    .child(row_body),
            )
            .into_any_element()
    }
}
