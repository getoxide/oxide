//! Drawing the open issue: header, status menu, tabs, timeline and composer.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::ElementExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::collapsible::Collapsible;
use gpui_kit::component::input::Input;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, Size,
    StyledExt as _, h_flex,
    scroll::{ScrollableElement as _, Scrollbar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div,
    list, px,
};
use oxide_core::{IssueCloseReason, IssueStatus, LinkedIssue};

use super::look::{
    IssuePhase, is_closing_status, issue_phase, issue_status_look, render_blocked_badge,
    render_issue_state_badge, render_issue_state_icon, render_labels_row,
};
use super::{IssueHeaderProps, IssuesSurface};
use crate::issues::model::detail::{IssueDetailCache, IssueDetailSlot, IssueDetailTab};
use crate::widgets::avatar::render_avatar_for_target;
use crate::widgets::detail_tabs::{DetailTab, DetailTabsProps, render_detail_tabs};
use crate::widgets::markdown_editor::{MarkdownEditorProps, render_markdown_editor};
use crate::widgets::people::{PeopleCardProps, render_people_card};
use crate::widgets::reactions::render_reaction_bar;
use crate::widgets::split_button::{SplitButtonProps, render_split_button, render_split_menu_item};
use crate::widgets::state_badge::CARD_ROW_HEIGHT;
use crate::widgets::timeline::{
    TimelineCallbacks, TimelineItemProps, github_markdown_link_handler, render_timeline_item,
    render_timeline_truncated_row,
};
use oxide_ui::assets::LucideIcon;
use oxide_ui::links::open_external_link;
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::loading::{ButtonLoadingExt as _, render_issue_detail_skeleton};
use oxide_ui::widgets::markdown::{
    MarkdownBlock, MarkdownContext, format_opened_ago, github_repo_slug_from_url,
    render_markdown_block,
};

impl IssueDetailTab {
    fn label(self) -> &'static str {
        match self {
            Self::Description => "Description",
            Self::Conversation => "Conversation",
            Self::Details => "Details",
        }
    }

    fn icon(self) -> LucideIcon {
        match self {
            Self::Description => LucideIcon::BookMarked,
            Self::Conversation => LucideIcon::MessageSquare,
            Self::Details => LucideIcon::ListChecks,
        }
    }

    fn icon_id(self) -> &'static str {
        match self {
            Self::Description => "issue-tab-description-icon",
            Self::Conversation => "issue-tab-conversation-icon",
            Self::Details => "issue-tab-details-icon",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Description => "issue-tab-description",
            Self::Conversation => "issue-tab-conversation",
            Self::Details => "issue-tab-details",
        }
    }
}

impl IssuesSurface {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_linked_section(
        &self,
        id_prefix: &str,
        title: &'static str,
        icon: LucideIcon,
        count_label: String,
        items: &[LinkedIssue],
        open: bool,
        progress: Option<(u32, u32)>,
        on_toggle_open: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mono_font = cx.theme().mono_font_family.clone();
        let radius_lg = cx.theme().radius_lg;
        let palette = OxideTheme::read(cx).palette;
        let pid = self.model.target.as_ref();

        Collapsible::new()
            .open(open && !items.is_empty())
            .w_full()
            .rounded(radius_lg)
            .border_1()
            .border_color(palette.border)
            .bg(palette.surface)
            .overflow_hidden()
            .child(
                h_flex()
                    .id(SharedString::from(format!("{id_prefix}-toggle")))
                    .w_full()
                    .min_h(px(36.0))
                    .px_3()
                    .gap_2()
                    .rounded_t(radius_lg)
                    .when(!open || items.is_empty(), |el| el.rounded_b(radius_lg))
                    .items_center()
                    .when(!items.is_empty(), |el| {
                        el.cursor_pointer()
                            .hover(|s| s.bg(palette.elevated))
                            .active(|s| s.bg(palette.element_active))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                on_toggle_open(this, cx);
                            }))
                    })
                    .when(open && !items.is_empty(), |el| {
                        el.border_b_1().border_color(palette.border)
                    })
                    .child(Icon::new(icon).xsmall().text_color(palette.text_disabled))
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child(title),
                    )
                    .child(
                        div()
                            .h(px(18.0))
                            .px(px(6.0))
                            .rounded_full()
                            .bg(palette.element)
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .font_medium()
                            .text_color(palette.text_muted)
                            .child(count_label),
                    )
                    .when_some(progress, |row, (done, total)| {
                        let pct = if total == 0 {
                            0.0
                        } else {
                            (done as f32 / total as f32).clamp(0.0, 1.0)
                        };
                        row.child(
                            div()
                                .ml_auto()
                                .w(px(56.0))
                                .h(px(5.0))
                                .rounded_full()
                                .bg(palette.element)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui_kit::relative(pct))
                                        .rounded_full()
                                        .bg(palette.success),
                                ),
                        )
                    })
                    .when(progress.is_none(), |row| row.child(div().flex_1()))
                    .when(!items.is_empty(), |row| {
                        row.child(
                            Icon::new(if open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .xsmall()
                            .text_color(palette.text_disabled),
                        )
                    }),
            )
            .content(
                v_flex()
                    .w_full()
                    .children(items.iter().enumerate().map(|(idx, item)| {
                        let linked = item.clone();
                        let phase = issue_phase(&item.state, &item.state_reason);
                        let closed = phase != IssuePhase::Open;
                        h_flex()
                            .id(SharedString::from(format!("{id_prefix}-item-{idx}")))
                            .w_full()
                            .min_h(px(34.0))
                            .px_3()
                            .py_1p5()
                            .gap_2()
                            .items_center()
                            .cursor_pointer()
                            .when(idx > 0, |r| r.border_t_1().border_color(palette.border))
                            .hover(|s| s.bg(palette.elevated))
                            .active(|s| s.bg(palette.element_active))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_linked_issue(&linked, window, cx);
                            }))
                            .child(render_issue_state_icon(phase, 14.0, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(if closed {
                                        palette.text_muted
                                    } else {
                                        palette.text
                                    })
                                    .child(item.title.clone()),
                            )
                            .when(!closed && item.blocked_by_count > 0, |row| {
                                row.child(
                                    h_flex()
                                        .h(px(18.0))
                                        .px(px(6.0))
                                        .gap(px(3.0))
                                        .items_center()
                                        .rounded_full()
                                        .bg(palette.tint(palette.error, 0.14))
                                        .text_size(px(11.0))
                                        .font_semibold()
                                        .text_color(palette.red_on_tint())
                                        .child(Icon::new(LucideIcon::OctagonMinus).size(px(10.0)))
                                        .child("Blocked"),
                                )
                            })
                            .when(!item.assignees.is_empty(), |row| {
                                row.child(
                                    h_flex().items_center().children(
                                        item.assignees
                                            .iter()
                                            .take(2)
                                            .map(|u| render_avatar_for_target(u, 16.0, pid, cx)),
                                    ),
                                )
                            })
                            .child(
                                div()
                                    .font_family(mono_font.clone())
                                    .text_size(px(11.5))
                                    .text_color(palette.text_disabled)
                                    .child(format!("#{}", item.number)),
                            )
                    })),
            )
            .into_any_element()
    }

    pub(super) fn render_issue_header(
        &self,
        props: IssueHeaderProps<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let IssueHeaderProps {
            pid,
            number,
            phase,
            title,
            author,
            created_at,
            blocked_by_count,
            parent,
            labels,
            editable,
            status,
            statuses,
        } = props;
        let state_badge = render_issue_state_badge(
            "issue-detail-state".into(),
            phase,
            status,
            !statuses.is_empty(),
            cx,
        );
        let state_control = if statuses.is_empty() {
            state_badge
        } else {
            self.render_status_menu(number, phase, state_badge, status, statuses, cx)
        };
        let mono_font = cx.theme().mono_font_family.clone();
        let palette = OxideTheme::read(cx).palette;

        let title_row = if self.model.open.editing_title {
            h_flex()
                .w_full()
                .gap_1p5()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&self.edit_title_input).small()),
                )
                .child(
                    Button::new("issue-title-save")
                        .primary()
                        .xsmall()
                        .disabled(self.model.submitting)
                        .material_loading(
                            "issue-title-save-spinner",
                            self.model.submitting,
                            None,
                            if self.model.submitting {
                                "Saving…"
                            } else {
                                "Save"
                            },
                            Size::XSmall,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.save_title_edit(number, cx);
                        })),
                )
                .child(
                    Button::new("issue-title-cancel")
                        .ghost()
                        .xsmall()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.model.open.editing_title = false;
                            cx.notify();
                        })),
                )
        } else {
            let title_owned = title.to_string();
            h_flex()
                .w_full()
                .gap_1()
                .items_start()
                .child(
                    div()
                        .id("issue-detail-title")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .text_base()
                        .font_semibold()
                        .text_color(palette.text_bright)
                        .child(title.to_string()),
                )
                .when(editable, |row| {
                    row.child(
                        Button::new("issue-title-edit-btn")
                            .ghost()
                            .xsmall()
                            .icon(LucideIcon::Pencil)
                            .tooltip("Edit title")
                            .disabled(self.model.submitting)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let title = title_owned.clone();
                                this.edit_title_input
                                    .update(cx, |s, cx| s.set_value(title, window, cx));
                                this.model.open.editing_title = true;
                                cx.notify();
                            })),
                    )
                })
        };

        let parent_chip = parent.map(|parent| {
            let p_phase = issue_phase(&parent.state, &parent.state_reason);
            let p_clone = parent.clone();
            h_flex()
                .id("issue-parent-pill")
                .test_support()
                .flex_shrink_0()
                .max_w(px(220.0))
                .h(px(20.0))
                .px(px(7.0))
                .gap_1()
                .items_center()
                .rounded_full()
                .border_1()
                .border_color(palette.border)
                .bg(palette.elevated)
                .text_size(px(11.0))
                .line_height(px(14.0))
                .cursor_pointer()
                .hover(|s| s.border_color(palette.element_border))
                .active(|s| s.bg(palette.element_active))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_linked_issue(&p_clone, window, cx);
                }))
                .child(render_issue_state_icon(p_phase, 11.0, cx))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(palette.text)
                        .child(parent.title),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(mono_font)
                        .text_color(palette.text_disabled)
                        .child(format!("#{}", parent.number)),
                )
        });

        v_flex()
            .id("issue-detail-header-meta")
            .test_support()
            .w_full()
            .flex_shrink_0()
            .px_3()
            .pt_3()
            .pb_2()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .h(px(CARD_ROW_HEIGHT))
                    .gap_2()
                    .items_center()
                    .child(state_control)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .gap_1p5()
                            .items_center()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(render_avatar_for_target(author, 16.0, pid, cx))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(author.to_string()),
                            )
                            .when(!created_at.is_empty(), |r| {
                                r.child(div().flex_shrink_0().child(format_opened_ago(created_at)))
                            }),
                    )
                    .when(blocked_by_count > 0, |row| {
                        row.child(render_blocked_badge(blocked_by_count, cx))
                    }),
            )
            .child(title_row)
            .child(
                h_flex()
                    // Per issue, so one never inherits another's sideways scroll.
                    .id(("issue-detail-labels", self.model.open.scroll_generation))
                    .w_full()
                    .min_w_0()
                    .h(px(CARD_ROW_HEIGHT))
                    .gap_1()
                    .items_center()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .children(parent_chip)
                    .children(render_labels_row(labels, cx)),
            )
            .into_any_element()
    }

    /// The state badge as the button that changes the status, as on GitHub.
    pub(super) fn render_status_menu(
        &self,
        number: u32,
        phase: IssuePhase,
        badge: AnyElement,
        status: Option<&IssueStatus>,
        statuses: &[IssueStatus],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let surface = cx.entity();
        let open_surface = cx.entity();
        // A closed issue without a status is checked by why it was closed.
        let current_name = match (status, phase) {
            (Some(status), _) => Some(status.name.clone()),
            (None, IssuePhase::Completed) => Some("Done".to_string()),
            (None, IssuePhase::NotPlanned) => Some("Not planned".to_string()),
            (None, IssuePhase::Open) => None,
        };
        let current = statuses
            .iter()
            .find(|s| Some(&s.name) == current_name.as_ref())
            .map(|s| s.id.clone());
        let duplicate_invalid = self.duplicate_invalid;
        let menu_focus = self.status_menu_focus.clone();
        let content_focus = menu_focus.clone();
        let statuses = statuses.to_vec();
        let duplicate_input = self.duplicate_input.clone();
        let duplicate_prompt_open = self.duplicate_prompt_open;

        Popover::new("issue-status-popover")
            .track_focus(&menu_focus)
            .open(self.status_menu_open)
            .on_open_change(move |open, _, cx| {
                open_surface.update(cx, |this, cx| {
                    this.status_menu_open = *open;
                    this.duplicate_prompt_open = false;
                    cx.notify();
                });
            })
            .trigger(
                Button::new("issue-status-trigger")
                    .ghost()
                    .xsmall()
                    .p_0()
                    .h(px(CARD_ROW_HEIGHT))
                    .disabled(self.model.submitting)
                    .child(badge),
            )
            .content(move |_, _, cx| {
                let palette = OxideTheme::read(cx).palette;
                let row = |status: &IssueStatus, cx: &gpui_kit::App| {
                    let selected = current.as_ref() == Some(&status.id);
                    let phase = if is_closing_status(&status.name) {
                        IssuePhase::Completed
                    } else {
                        IssuePhase::Open
                    };
                    let (icon, _, color) = issue_status_look(Some(&status.name), phase, cx);
                    let surface = surface.clone();
                    let id = status.id.clone();
                    let duplicate = status.name == "Duplicate";
                    Button::new(SharedString::from(format!("issue-status-{}", status.id)))
                        .ghost()
                        .small()
                        .w_full()
                        .selected(selected)
                        .child(
                            h_flex()
                                .w_full()
                                .gap_2()
                                .items_center()
                                .child(div().w(px(14.0)).when(selected, |mark| {
                                    mark.child(Icon::new(IconName::Check).size(px(14.0)))
                                }))
                                .child(icon.size(px(14.0)).text_color(color))
                                .child(status.name.clone()),
                        )
                        .on_click(move |_, window, cx| {
                            surface.update(cx, |this, cx| {
                                if duplicate {
                                    this.duplicate_prompt_open = true;
                                    this.duplicate_invalid = false;
                                    this.duplicate_input.update(cx, |input, cx| {
                                        input.set_value("", window, cx);
                                        input.focus(window, cx);
                                    });
                                    cx.notify();
                                } else {
                                    this.set_status(number, id.clone(), None, cx);
                                }
                            });
                        })
                };
                let (closing, open): (Vec<_>, Vec<_>) = statuses
                    .iter()
                    .partition(|status| is_closing_status(&status.name));
                let duplicate_id = closing
                    .iter()
                    .find(|status| status.name == "Duplicate")
                    .map(|status| status.id.clone());
                let surface_for_input = surface.clone();
                oxide_ui::widgets::wire_vertical_arrow_focus_nav(
                    v_flex()
                        .w(px(220.0))
                        .gap(px(2.0))
                        .track_focus(&content_focus),
                )
                .children(open.iter().map(|status| row(status, cx)))
                .when(!closing.is_empty(), |menu| {
                    menu.child(
                        div()
                            .mt_1()
                            .pt_2()
                            .px_2()
                            .border_t_1()
                            .border_color(palette.border)
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text_muted)
                            .child("Close issue as"),
                    )
                    .children(closing.iter().map(|status| row(status, cx)))
                })
                .when_some(
                    duplicate_id.filter(|_| duplicate_prompt_open),
                    |menu, status_id| {
                        menu.child(
                            div()
                                .px_2()
                                .pt_1()
                                .on_key_down(move |event: &KeyDownEvent, _, cx| {
                                    if event.keystroke.key != "enter" {
                                        return;
                                    }
                                    surface_for_input.update(cx, |this, cx| {
                                        let text = this.duplicate_input.read(cx).value();
                                        let other = text.trim().trim_start_matches('#').parse();
                                        match other {
                                            Ok(other) if other != number => this.set_status(
                                                number,
                                                status_id.clone(),
                                                Some(other),
                                                cx,
                                            ),
                                            _ => {
                                                this.duplicate_invalid = true;
                                                cx.notify();
                                            }
                                        }
                                    });
                                })
                                .child(Input::new(&duplicate_input).small())
                                .when(duplicate_invalid, |prompt| {
                                    prompt.child(
                                        div()
                                            .id("issue-duplicate-error")
                                            .test_support()
                                            .pt_1()
                                            .text_xs()
                                            .text_color(palette.error)
                                            .child("Enter another issue's number"),
                                    )
                                }),
                        )
                    },
                )
            })
            .into_any_element()
    }

    pub(super) fn render_issue_detail_tabs(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = self
            .model
            .open
            .cache
            .as_ref()
            .map_or(0, |c| c.conversation_count);
        let surface = cx.entity();
        let compact_surface = cx.entity();
        render_detail_tabs(
            DetailTabsProps {
                id: "issue-detail-tabs",
                tabs: IssueDetailTab::ALL
                    .map(|tab| DetailTab {
                        id: tab.id(),
                        icon_id: tab.icon_id(),
                        icon: tab.icon(),
                        label: tab.label(),
                        count: (tab == IssueDetailTab::Conversation)
                            .then_some(("issue-conversation-count", count)),
                    })
                    .into(),
                focus: self.detail_tabs_focus.clone(),
                surface_focus: self.focus_handle.clone(),
                selected: IssueDetailTab::ALL
                    .iter()
                    .position(|&tab| tab == self.model.open.tab)
                    .unwrap_or_default(),
                compact: self.detail_tabs_compact,
                on_select: Rc::new(move |ix, cx| {
                    if let Some(&tab) = IssueDetailTab::ALL.get(ix) {
                        surface.update(cx, |this, cx| this.set_detail_tab(tab, cx));
                    }
                }),
                on_compact_change: Rc::new(move |compact, cx| {
                    compact_surface.update(cx, |this, cx| {
                        if this.detail_tabs_compact != compact {
                            this.detail_tabs_compact = compact;
                            cx.notify();
                        }
                    });
                }),
            },
            window,
            cx,
        )
    }

    pub(super) fn render_detail(
        &mut self,
        number: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mono_font = cx.theme().mono_font_family.clone();
        let palette = OxideTheme::read(cx).palette;
        let pid = self.model.target.as_ref();
        // Strictly gate detail rendering so a previous issue's detail can never render here.
        let detail = self
            .model
            .open
            .detail
            .as_ref()
            .filter(|d| d.number == number)
            .map(Arc::clone);
        let summary = if detail.is_none() {
            self.model
                .list
                .issues
                .iter()
                .find(|i| i.number == number)
                .cloned()
        } else {
            None
        };
        let header_url = detail
            .as_ref()
            .map(|d| d.url.clone())
            .or_else(|| summary.as_ref().map(|s| s.url.clone()))
            .filter(|u| !u.is_empty());
        let back_label = if self.model.issue_stack.len() > 1 {
            format!(
                "#{}",
                self.model.issue_stack[self.model.issue_stack.len() - 2]
            )
        } else {
            "Issues".to_string()
        };

        let nav = h_flex()
            .w_full()
            .min_h(px(40.0))
            .px_3()
            .py_1p5()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(palette.border)
            .child(
                Button::new("issue-detail-back")
                    .ghost()
                    .small()
                    // The button pads 8px; pull it back so the arrow sits on the 12px inset.
                    .ml_neg_2()
                    .icon(IconName::ArrowLeft)
                    .label(back_label)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.navigate_back_from_detail(Some(window), cx);
                    }))
                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            this.navigate_back_from_detail(Some(window), cx);
                            cx.stop_propagation();
                        }
                    })),
            )
            .child(div().flex_1())
            .child(
                div()
                    .font_family(mono_font)
                    .text_xs()
                    .text_color(palette.text_disabled)
                    .flex_shrink_0()
                    .child(format!("#{number}")),
            )
            .when_some(header_url, |row, url| {
                let url_copy = url.clone();
                let url_open = url;
                row.child(
                    h_flex()
                        .gap(px(2.0))
                        .items_center()
                        .flex_shrink_0()
                        .child(
                            Button::new("issue-copy-link")
                                .ghost()
                                .xsmall()
                                .icon(if self.copied_link {
                                    Icon::new(IconName::Check)
                                } else {
                                    Icon::new(LucideIcon::Link)
                                })
                                .tooltip(if self.copied_link {
                                    "Copied link"
                                } else {
                                    "Copy link"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.copy_link(&url_copy, cx);
                                })),
                        )
                        .child(
                            Button::new("issue-open-github")
                                .ghost()
                                .xsmall()
                                .icon(LucideIcon::Github)
                                .tooltip("Open this issue on GitHub")
                                .on_click(move |_, window, cx| {
                                    open_external_link(&url_open, window, cx);
                                }),
                        ),
                )
            });

        let header = if let Some(d) = &detail {
            Some(self.render_issue_header(
                IssueHeaderProps {
                    pid,
                    number,
                    phase: issue_phase(&d.state, &d.state_reason),
                    title: &d.title,
                    author: &d.author,
                    created_at: &d.created_at,
                    blocked_by_count: d.blocked_by_count,
                    parent: d.parent.clone(),
                    labels: &d.labels,
                    editable: true,
                    status: d.status.as_ref(),
                    statuses: &d.statuses,
                },
                cx,
            ))
        } else {
            summary.as_ref().map(|s| {
                self.render_issue_header(
                    IssueHeaderProps {
                        pid,
                        number,
                        phase: issue_phase(&s.state, &s.state_reason),
                        title: &s.title,
                        author: &s.author,
                        created_at: &s.created_at,
                        blocked_by_count: s.blocked_by_count,
                        parent: s.parent.clone(),
                        labels: &s.labels,
                        editable: false,
                        status: s.status.as_ref(),
                        statuses: &[],
                    },
                    cx,
                )
            })
        };
        let has_header = header.is_some();
        if let Some(d) = &detail
            && self.model.open.cache.is_none()
        {
            self.model.open.cache = Some(IssueDetailCache::from_detail(d));
        }
        // Also while loading under a known header, so the content does not shift when it arrives.
        let tabs = (detail.is_some() || (self.model.open.loading && has_header))
            .then(|| self.render_issue_detail_tabs(window, cx));

        let body_and_footer = if let Some(d) = detail {
            self.sync_detail_slots();

            let phase = issue_phase(&d.state, &d.state_reason);
            let is_open = phase == IssuePhase::Open;
            let callbacks = self.timeline_callbacks(cx);
            let has_comment_draft = !self.comment_input.read(cx).value().trim().is_empty();

            let list_state = self.detail_list_state.clone();
            let surface = cx.entity();

            let scroll_area = div()
                .id(("issue-detail-scroll", self.model.open.scroll_generation))
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(
                    list(list_state.clone(), move |ix, _window, cx| {
                        let callbacks = callbacks.clone();
                        surface.update(cx, |this, cx| {
                            div()
                                .w_full()
                                .when(ix == 0, |row| row.pt_3())
                                .child(this.render_issue_detail_slot(number, ix, &callbacks, cx))
                                .into_any_element()
                        })
                    })
                    .size_full(),
                )
                .child(Scrollbar::vertical(&list_state));

            // Sticky footer
            let footer = if is_open {
                let entity_close = cx.entity();
                let entity_menu = cx.entity();
                let current_reason = self.close_reason;
                let main_label: SharedString = if has_comment_draft {
                    "Close with comment".into()
                } else if current_reason == IssueCloseReason::NotPlanned {
                    "Close as not planned".into()
                } else {
                    "Close as completed".into()
                };

                v_flex()
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .bg(palette.surface)
                    .border_t_1()
                    .border_color(palette.border)
                    .child(render_split_button(
                        SplitButtonProps {
                            id_prefix: "issue-close-split".into(),
                            label: if self.model.submitting {
                                "Closing…".into()
                            } else {
                                main_label
                            },
                            icon: None,
                            disabled: self.model.submitting,
                            loading: self.model.submitting,
                            menu_disabled: self.model.submitting,
                            risky: false,
                            tooltip: None,
                            menu_open: None,
                            on_menu_open_change: None,
                            on_click: Rc::new(move |window, cx| {
                                entity_close.update(cx, |this, cx| {
                                    this.close_or_reopen(number, false, current_reason, window, cx);
                                });
                            }),
                            menu_content: Rc::new(move |window, cx| {
                                let e1 = entity_menu.clone();
                                let e2 = entity_menu.clone();
                                v_flex()
                                    .w_full()
                                    .gap_1()
                                    .child(
                                        div()
                                            .px_2()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(palette.text_muted)
                                            .child("Close reason"),
                                    )
                                    .child(render_split_menu_item(
                                        "issue-close-completed",
                                        "Close as completed",
                                        "Done, closed, fixed, resolved",
                                        current_reason == IssueCloseReason::Completed,
                                        false,
                                        false,
                                        Rc::new(move |window, cx| {
                                            e1.update(cx, |this, cx| {
                                                this.close_reason = IssueCloseReason::Completed;
                                                this.close_or_reopen(
                                                    number,
                                                    false,
                                                    IssueCloseReason::Completed,
                                                    window,
                                                    cx,
                                                );
                                            });
                                        }),
                                        window,
                                        cx,
                                    ))
                                    .child(render_split_menu_item(
                                        "issue-close-not-planned",
                                        "Close as not planned",
                                        "Won't fix, can't repro, duplicate, stale",
                                        current_reason == IssueCloseReason::NotPlanned,
                                        false,
                                        false,
                                        Rc::new(move |window, cx| {
                                            e2.update(cx, |this, cx| {
                                                this.close_reason = IssueCloseReason::NotPlanned;
                                                this.close_or_reopen(
                                                    number,
                                                    false,
                                                    IssueCloseReason::NotPlanned,
                                                    window,
                                                    cx,
                                                );
                                            });
                                        }),
                                        window,
                                        cx,
                                    ))
                                    .into_any_element()
                            }),
                        },
                        window,
                        cx,
                    ))
                    .into_any_element()
            } else {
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
                            .gap_1p5()
                            .items_center()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text_muted)
                            .child(render_issue_state_icon(phase, 14.0, cx))
                            .child(if phase == IssuePhase::NotPlanned {
                                "Closed as not planned"
                            } else {
                                "Closed as completed"
                            }),
                    )
                    .child(
                        Button::new("issue-reopen-btn")
                            .outline()
                            .small()
                            .w_full()
                            .disabled(self.model.submitting)
                            .material_loading(
                                "issue-reopen-btn-spinner",
                                self.model.submitting,
                                None,
                                if self.model.submitting {
                                    "Reopening…"
                                } else {
                                    "Reopen issue"
                                },
                                Size::Small,
                            )
                            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                    this.close_or_reopen(
                                        number,
                                        true,
                                        IssueCloseReason::Completed,
                                        window,
                                        cx,
                                    );
                                    cx.stop_propagation();
                                }
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_or_reopen(
                                    number,
                                    true,
                                    IssueCloseReason::Completed,
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .into_any_element()
            };

            v_flex()
                .id("issue-detail-loaded")
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(scroll_area)
                .child(footer)
                .into_any_element()
        } else if self.model.open.loading {
            v_flex()
                .flex_1()
                .min_h_0()
                .p_3()
                .gap_3()
                .overflow_y_scrollbar()
                .id(("issue-detail-scroll", self.model.open.scroll_generation))
                .child(render_issue_detail_skeleton("issue", !has_header, cx))
                .into_any_element()
        } else {
            div().into_any_element()
        };

        v_flex()
            .id("issues-surface")
            .test_support()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_detail_key_down))
            .capture_action(cx.listener(
                |this, _: &gpui_kit::component::input::Escape, window, cx| {
                    if this.model.open.editing_title {
                        this.model.open.editing_title = false;
                        this.focus_handle.focus(window, cx);
                        cx.notify();
                        cx.stop_propagation();
                    } else if this.model.open.editing_body {
                        this.model.open.editing_body = false;
                        this.focus_handle.focus(window, cx);
                        cx.notify();
                        cx.stop_propagation();
                    } else if this.model.open.editing_comment.is_some() {
                        this.model.open.editing_comment = None;
                        this.focus_handle.focus(window, cx);
                        cx.notify();
                        cx.stop_propagation();
                    } else if this.is_comment_focused(window, cx) {
                        this.focus_handle.focus(window, cx);
                        cx.stop_propagation();
                    }
                },
            ))
            .size_full()
            .bg(palette.background)
            .child(nav)
            .when_some(self.model.error.clone(), |col, err| {
                col.child(div().px_3().pt_2().child(
                    crate::widgets::error_banner::render_error_banner(err, &palette),
                ))
            })
            .children(header)
            .children(tabs)
            .child(body_and_footer)
            .into_any_element()
    }

    pub(super) fn render_issue_detail_slot(
        &mut self,
        number: u32,
        ix: usize,
        callbacks: &TimelineCallbacks,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(&slot) = self.model.open.slots.get(ix) else {
            return div().id(("issue-slot-missing", ix)).into_any_element();
        };
        let (Some(d), Some(cache)) = (
            self.model.open.detail.as_ref(),
            self.model.open.cache.as_ref(),
        ) else {
            return div().id(("issue-slot-empty", ix)).into_any_element();
        };
        let pid = self.model.target.as_ref();

        match slot {
            IssueDetailSlot::DescriptionEditor => {
                let repo_slug = github_repo_slug_from_url(&d.url);
                let md_ctx = MarkdownContext {
                    project_id: pid.and_then(|t| match t {
                        oxide_core::GithubTarget::Project(id) => Some(*id),
                        oxide_core::GithubTarget::RemoteRepo(_) => None,
                    }),
                    repo_slug,
                    signed_images: &d.signed_images,
                    text_views: Some(Rc::clone(&self.markdown_views)),
                    on_link_click: Some(github_markdown_link_handler(
                        repo_slug,
                        Arc::clone(&callbacks.on_open_reference),
                    )),
                };
                let entity_body_preview = cx.entity();
                let entity_body_save = cx.entity();
                div()
                    .id(("issue-slot-desc-editor", number as usize))
                    .w_full()
                    .px_3()
                    .pb_3()
                    .child(
                        v_flex()
                            .w_full()
                            .gap_2()
                            .child(render_markdown_editor(
                                MarkdownEditorProps {
                                    id_prefix: "issue-body-edit-md",
                                    label: "Description",
                                    textarea: &self.edit_body_input,
                                    preview_active: self.edit_body_preview,
                                    disabled: self.model.submitting,
                                    md: md_ctx,
                                    on_toggle_preview: Arc::new(move |preview, _, cx| {
                                        entity_body_preview.update(cx, |this, cx| {
                                            this.edit_body_preview = preview;
                                            this.remeasure_slot(IssueDetailSlot::DescriptionEditor);
                                            cx.notify();
                                        });
                                    }),
                                    on_submit: Some(Arc::new(move |_, cx| {
                                        entity_body_save.update(cx, |this, cx| {
                                            this.save_body_edit(number, cx);
                                        });
                                    })),
                                },
                                cx,
                            ))
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .justify_end()
                                    .child(
                                        Button::new("issue-body-cancel")
                                            .ghost()
                                            .xsmall()
                                            .label("Cancel")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.model.open.editing_body = false;
                                                this.sync_detail_slots();
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("issue-body-save")
                                            .primary()
                                            .xsmall()
                                            .disabled(self.model.submitting)
                                            .material_loading(
                                                "issue-body-save-spinner",
                                                self.model.submitting,
                                                None,
                                                if self.model.submitting {
                                                    "Saving…"
                                                } else {
                                                    "Save"
                                                },
                                                Size::XSmall,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.save_body_edit(number, cx);
                                            })),
                                    ),
                            ),
                    )
                    .into_any_element()
            }

            IssueDetailSlot::DescriptionEmpty => div()
                .id("issue-detail-description")
                .test_support()
                .w_full()
                .px_3()
                .pb_2()
                .text_xs()
                .italic()
                .text_color(cx.theme().muted_foreground)
                .child("No description provided.")
                .into_any_element(),

            IssueDetailSlot::DescriptionBlock(block_idx) => {
                let Some(block) = cache.description_blocks.get(block_idx) else {
                    return div()
                        .id(("issue-slot-desc-blk", block_idx))
                        .into_any_element();
                };
                let compact_this = matches!(
                    block,
                    MarkdownBlock::Text {
                        compact_gap: true,
                        ..
                    }
                );
                let compact_next = matches!(
                    cache.description_blocks.get(block_idx + 1),
                    Some(MarkdownBlock::Text {
                        compact_gap: true,
                        ..
                    })
                );
                let pb = if compact_this && compact_next {
                    px(2.0)
                } else {
                    px(8.0)
                };
                let repo_slug = github_repo_slug_from_url(&d.url);
                let md_ctx = MarkdownContext {
                    project_id: pid.and_then(|t| match t {
                        oxide_core::GithubTarget::Project(id) => Some(*id),
                        oxide_core::GithubTarget::RemoteRepo(_) => None,
                    }),
                    repo_slug,
                    signed_images: &d.signed_images,
                    text_views: Some(Rc::clone(&self.markdown_views)),
                    on_link_click: Some(github_markdown_link_handler(
                        repo_slug,
                        Arc::clone(&callbacks.on_open_reference),
                    )),
                };
                let block_id = SharedString::from(format!("issue-desc-md-{number}-{block_idx}"));
                let sel_id = SharedString::from(format!("issue-desc-sel-{number}-{block_idx}"));
                let body = div()
                    .w_full()
                    .px_3()
                    .pb(pb)
                    .child(render_markdown_block(block_id, block, &md_ctx, cx));
                if block_idx == 0 {
                    body.id("issue-detail-description")
                        .test_support()
                        .contain_text_selection(sel_id)
                        .into_any_element()
                } else {
                    body.contain_text_selection(sel_id).into_any_element()
                }
            }

            IssueDetailSlot::DescriptionFooter => {
                let body = d.body.clone();
                h_flex()
                    .id("issue-desc-reactions")
                    .test_support()
                    .w_full()
                    .px_3()
                    .pb_3()
                    .gap_2()
                    .items_start()
                    .justify_between()
                    .child(div().flex_1().min_w_0().child(render_reaction_bar(
                        "issue-desc",
                        &d.node_id,
                        &d.reactions,
                        &callbacks.on_toggle_reaction,
                        cx,
                    )))
                    .child(
                        Button::new("issue-body-edit-btn")
                            .ghost()
                            .xsmall()
                            .icon(LucideIcon::Pencil)
                            .label("Edit description")
                            .disabled(self.model.submitting)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let body = body.clone();
                                this.edit_body_input
                                    .update(cx, |s, cx| s.set_value(body, window, cx));
                                this.model.open.editing_body = true;
                                this.edit_body_preview = false;
                                this.sync_detail_slots();
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }

            IssueDetailSlot::SubIssues => div()
                .id(("issue-slot-sub", number as usize))
                .w_full()
                .px_3()
                .pb_3()
                .child(
                    self.render_linked_section(
                        "issue-sub",
                        "Sub-issues",
                        LucideIcon::ListChecks,
                        format!("{}/{}", d.sub_issues_completed, d.sub_issues_total),
                        &d.sub_issues,
                        self.model.open.sub_issues_open,
                        (d.sub_issues_total > 0)
                            .then_some((d.sub_issues_completed, d.sub_issues_total)),
                        |this, cx| {
                            this.model.open.sub_issues_open = !this.model.open.sub_issues_open;
                            this.remeasure_slot(IssueDetailSlot::SubIssues);
                            cx.notify();
                        },
                        cx,
                    ),
                )
                .into_any_element(),

            IssueDetailSlot::BlockedBy => div()
                .id(("issue-slot-blk-by", number as usize))
                .w_full()
                .px_3()
                .pb_3()
                .child(self.render_linked_section(
                    "issue-blk-by",
                    "Blocked by",
                    LucideIcon::OctagonMinus,
                    d.blocked_by.len().to_string(),
                    &d.blocked_by,
                    self.model.open.blocked_by_open,
                    None,
                    |this, cx| {
                        this.model.open.blocked_by_open = !this.model.open.blocked_by_open;
                        this.remeasure_slot(IssueDetailSlot::BlockedBy);
                        cx.notify();
                    },
                    cx,
                ))
                .into_any_element(),

            IssueDetailSlot::Blocking => div()
                .id(("issue-slot-blocking", number as usize))
                .w_full()
                .px_3()
                .pb_3()
                .child(self.render_linked_section(
                    "issue-blocking",
                    "Blocking",
                    LucideIcon::CircleAlert,
                    d.blocking.len().to_string(),
                    &d.blocking,
                    self.model.open.blocking_open,
                    None,
                    |this, cx| {
                        this.model.open.blocking_open = !this.model.open.blocking_open;
                        this.remeasure_slot(IssueDetailSlot::Blocking);
                        cx.notify();
                    },
                    cx,
                ))
                .into_any_element(),

            IssueDetailSlot::People => {
                let entity_assignee = cx.entity();
                let entity_label = cx.entity();
                div()
                    .id(("issue-slot-people", number as usize))
                    .w_full()
                    .px_3()
                    .pb_3()
                    .child(render_people_card(
                        PeopleCardProps {
                            id_prefix: "issue-detail",
                            target: pid.cloned(),
                            editable: true,
                            busy: self.model.submitting,
                            converting_to_draft: false,
                            assigning_self: self.model.assigning_self,
                            viewer: &d.viewer,
                            author: &d.author,
                            assignees: &d.assignees,
                            labels: &d.labels,
                            reviewers: None,
                            show_convert_to_draft: false,
                            candidates: self.model.candidates.as_ref(),
                            reviewer_filter: None,
                            assignee_filter: &self.assignee_filter_input,
                            label_filter: &self.label_filter_input,
                            on_toggle_reviewer: None,
                            on_toggle_assignee: Rc::new(move |user, add, cx| {
                                entity_assignee.update(cx, |this, cx| {
                                    this.toggle_issue_assignee(number, user, add, cx);
                                });
                            }),
                            on_toggle_label: Rc::new(move |lbl, add, cx| {
                                entity_label.update(cx, |this, cx| {
                                    this.toggle_issue_label(number, lbl, add, cx);
                                });
                            }),
                            on_convert_to_draft: None,
                        },
                        cx,
                    ))
                    .into_any_element()
            }

            IssueDetailSlot::Timeline(tl_idx) => {
                let Some(item) = d.timeline.get(tl_idx) else {
                    return div().id(("issue-slot-tl", tl_idx)).into_any_element();
                };
                let has_truncated_row = d.timeline_truncated && !d.url.is_empty();
                let timeline_rows = d.timeline.len() + usize::from(has_truncated_row);
                let editing_ref = self.model.open.editing_comment.as_ref().map(|id| {
                    (
                        id.as_str(),
                        &self.edit_comment_input,
                        self.edit_comment_preview,
                    )
                });
                let repo_slug = github_repo_slug_from_url(&d.url);
                let item_props = TimelineItemProps {
                    id_prefix: "issue-tl",
                    target: pid.cloned(),
                    repo_slug,
                    root_author: &d.author,
                    viewer: &d.viewer,
                    signed_images: &d.signed_images,
                    text_views: Some(Rc::clone(&self.markdown_views)),
                    editing_comment: editing_ref,
                    collapsed_comments: &self.model.open.collapsed_comments,
                    submitting: self.model.submitting,
                    callbacks,
                };
                div()
                    .id(("issue-slot-tl", tl_idx))
                    .w_full()
                    .px_3()
                    .child(render_timeline_item(
                        tl_idx,
                        timeline_rows,
                        item,
                        &item_props,
                        cx,
                    ))
                    .into_any_element()
            }

            IssueDetailSlot::TimelineTruncated => {
                let timeline_rows = d.timeline.len() + 1;
                div()
                    .id(("issue-slot-tl-trunc", number as usize))
                    .w_full()
                    .px_3()
                    .child(render_timeline_truncated_row(
                        "issue-tl",
                        d.timeline.len(),
                        timeline_rows,
                        &d.url,
                        cx,
                    ))
                    .into_any_element()
            }

            IssueDetailSlot::Composer => self.render_issue_detail_composer_slot(number, cx),
        }
    }

    pub(super) fn render_issue_detail_composer_slot(
        &mut self,
        number: u32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(d) = self.model.open.detail.as_ref() else {
            return div().into_any_element();
        };
        let pid = self.model.target.as_ref();
        let repo_slug = github_repo_slug_from_url(&d.url);
        let callbacks = self.timeline_callbacks(cx);
        let md_ctx = MarkdownContext {
            project_id: pid.and_then(|t| match t {
                oxide_core::GithubTarget::Project(id) => Some(*id),
                oxide_core::GithubTarget::RemoteRepo(_) => None,
            }),
            repo_slug,
            signed_images: &d.signed_images,
            text_views: Some(Rc::clone(&self.markdown_views)),
            on_link_click: Some(github_markdown_link_handler(
                repo_slug,
                Arc::clone(&callbacks.on_open_reference),
            )),
        };
        let has_comment_draft = !self.comment_input.read(cx).value().trim().is_empty();
        let entity_comment_preview = cx.entity();
        let entity_comment_submit = cx.entity();

        h_flex()
            .id(("issue-slot-composer", number as usize))
            .w_full()
            .px_3()
            .pt_2()
            .pb_3()
            .gap_2()
            .items_start()
            .when(!d.viewer.is_empty(), |row| {
                row.child(
                    div()
                        .mt(px(4.0))
                        .flex_shrink_0()
                        .child(render_avatar_for_target(&d.viewer, 24.0, pid, cx)),
                )
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .items_end()
                    .child(render_markdown_editor(
                        MarkdownEditorProps {
                            id_prefix: "issue-comment-md",
                            label: "Comment",
                            textarea: &self.comment_input,
                            preview_active: self.comment_preview,
                            disabled: self.model.submitting,
                            md: md_ctx,
                            on_toggle_preview: Arc::new(move |preview, _, cx| {
                                entity_comment_preview.update(cx, |this, cx| {
                                    this.comment_preview = preview;
                                    cx.notify();
                                });
                            }),
                            on_submit: Some(Arc::new(move |window, cx| {
                                entity_comment_submit.update(cx, |this, cx| {
                                    this.submit_comment(number, window, cx);
                                });
                            })),
                        },
                        cx,
                    ))
                    .child(
                        Button::new("issue-comment-submit")
                            .outline()
                            .small()
                            .disabled(self.model.submitting || !has_comment_draft)
                            .material_loading(
                                "issue-comment-submit-spinner",
                                self.model.submitting,
                                None,
                                if self.model.submitting {
                                    "Commenting…"
                                } else {
                                    "Comment"
                                },
                                Size::Small,
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.submit_comment(number, window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}
