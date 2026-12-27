//! Drawing of the pull request detail: header, tabs and rows.

use gpui_kit::base::ElementExt as _;

use super::*;

impl PrDetailTab {
    pub(super) const ALL: [Self; 3] = [Self::Overview, Self::Description, Self::Conversation];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Description => "Description",
            Self::Conversation => "Conversation",
        }
    }

    pub(super) fn icon(self) -> LucideIcon {
        match self {
            Self::Overview => LucideIcon::ListChecks,
            Self::Description => LucideIcon::BookMarked,
            Self::Conversation => LucideIcon::MessageSquare,
        }
    }

    pub(super) fn icon_id(self) -> &'static str {
        match self {
            Self::Overview => "pr-tab-overview-icon",
            Self::Description => "pr-tab-description-icon",
            Self::Conversation => "pr-tab-conversation-icon",
        }
    }

    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Overview => "pr-tab-overview",
            Self::Description => "pr-tab-description",
            Self::Conversation => "pr-tab-conversation",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct PrHeaderProps<'a> {
    pub(super) pid: Option<&'a oxide_core::GithubTarget>,
    pub(super) phase: PullRequestPhase,
    pub(super) title: &'a str,
    pub(super) author: &'a str,
    pub(super) created_at: &'a str,
    pub(super) head: &'a str,
    pub(super) base: &'a str,
    pub(super) diff_stats: Option<(u32, u32, u32)>,
}

impl PullRequestsSurface {
    /// State, author, title and branches: what stays in place while the tabs scroll.
    pub(super) fn render_pr_header(
        &self,
        props: PrHeaderProps<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let PrHeaderProps {
            pid,
            phase,
            title,
            author,
            created_at,
            head,
            base,
            diff_stats,
        } = props;
        let mono_font = cx.theme().mono_font_family.clone();
        let palette = OxideTheme::read(cx).palette;
        v_flex()
            .id("pr-detail-header-meta")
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
                    .child(render_state_badge("pr-detail-state".into(), phase, cx))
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
                    .when_some(diff_stats, |row, (additions, deletions, changed_files)| {
                        row.child(
                            h_flex()
                                .flex_shrink_0()
                                .gap_1()
                                .items_center()
                                .text_xs()
                                .child(
                                    div()
                                        .font_family(mono_font.clone())
                                        .text_color(palette.success)
                                        .child(format!("+{additions}")),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font.clone())
                                        .text_color(palette.error)
                                        .child(format!("−{deletions}")),
                                )
                                .child(div().text_color(palette.text_disabled).child(format!(
                                    "in {changed_files} {}",
                                    if changed_files == 1 { "file" } else { "files" }
                                ))),
                        )
                    }),
            )
            .child(
                div()
                    .id("pr-detail-title")
                    .test_support()
                    .w_full()
                    .text_base()
                    .font_semibold()
                    .text_color(palette.text_bright)
                    .child(title.to_string()),
            )
            // Full names on one line, which scrolls sideways when it does not fit.
            .child(
                h_flex()
                    // Per pull request, so one never inherits another's sideways scroll.
                    .id(("pr-detail-branches", self.model.detail_scroll_generation))
                    .w_full()
                    .min_w_0()
                    .h(px(CARD_ROW_HEIGHT))
                    .items_center()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .child(self.render_branch_pair("pr-detail", head, base, true, window, cx)),
            )
            .into_any_element()
    }

    pub(super) fn render_pr_detail_tabs(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = self
            .model
            .detail_cache
            .as_ref()
            .map_or(0, |c| c.conversation_count);
        let surface = cx.entity();
        let compact_surface = cx.entity();
        render_detail_tabs(
            DetailTabsProps {
                id: "pr-detail-tabs",
                tabs: PrDetailTab::ALL
                    .map(|tab| DetailTab {
                        id: tab.id(),
                        icon_id: tab.icon_id(),
                        icon: tab.icon(),
                        label: tab.label(),
                        count: (tab == PrDetailTab::Conversation)
                            .then_some(("pr-conversation-count", count)),
                    })
                    .into(),
                focus: self.detail_tabs_focus.clone(),
                surface_focus: self.focus_handle.clone(),
                selected: PrDetailTab::ALL
                    .iter()
                    .position(|&tab| tab == self.model.detail_tab)
                    .unwrap_or_default(),
                compact: self.detail_tabs_compact,
                on_select: Rc::new(move |ix, cx| {
                    if let Some(&tab) = PrDetailTab::ALL.get(ix) {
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
        // Strictly gate detail rendering so a previous PR's detail can never render here.
        let detail = self
            .model
            .detail
            .as_ref()
            .filter(|d| d.pull_request.number == number)
            .map(Arc::clone);
        let summary = if detail.is_none() {
            self.model.prs.iter().find(|p| p.number == number).cloned()
        } else {
            None
        };
        let header_url = detail
            .as_ref()
            .map(|d| d.pull_request.url.clone())
            .or_else(|| summary.as_ref().map(|p| p.url.clone()))
            .filter(|u| !u.is_empty());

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
                Button::new("pr-detail-back")
                    .ghost()
                    .small()
                    // The button pads 8px; pull it back so the arrow sits on the 12px inset.
                    .ml_neg_2()
                    .icon(IconName::ArrowLeft)
                    .label("Pull requests")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.reset_to_list(cx);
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
                            Button::new("pr-copy-link")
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
                            Button::new("pr-open-github")
                                .ghost()
                                .xsmall()
                                .icon(LucideIcon::Github)
                                .tooltip("Open this pull request on GitHub")
                                .on_click(move |_, window, cx| {
                                    open_external_link(&url_open, window, cx);
                                }),
                        ),
                )
            });

        let header = if let Some(d) = &detail {
            Some(self.render_pr_header(
                PrHeaderProps {
                    pid,
                    phase: d.phase,
                    title: &d.pull_request.title,
                    author: &d.pull_request.author,
                    created_at: &d.pull_request.created_at,
                    head: &d.pull_request.head,
                    base: &d.pull_request.base,
                    diff_stats: Some((d.additions, d.deletions, d.changed_files)),
                },
                window,
                cx,
            ))
        } else {
            summary.as_ref().map(|pr| {
                let phase = if pr.draft {
                    PullRequestPhase::Draft
                } else {
                    PullRequestPhase::Open
                };
                self.render_pr_header(
                    PrHeaderProps {
                        pid,
                        phase,
                        title: &pr.title,
                        author: &pr.author,
                        created_at: &pr.created_at,
                        head: &pr.head,
                        base: &pr.base,
                        diff_stats: None,
                    },
                    window,
                    cx,
                )
            })
        };
        let has_header = header.is_some();
        if detail.is_some() {
            self.model.ensure_detail_cache();
        }
        // Also while loading under a known header, so the content does not shift when it arrives.
        let tabs = (detail.is_some() || (self.model.detail_loading && has_header))
            .then(|| self.render_pr_detail_tabs(window, cx));

        let body_and_footer = if let Some(d) = detail {
            self.sync_detail_slots();

            let verdict = self
                .model
                .detail_cache
                .as_ref()
                .and_then(|c| c.merge_box.as_ref().map(|m| m.verdict))
                .unwrap_or(Verdict::Ready);

            let callbacks = self.timeline_callbacks(cx);
            let list_state = self.detail_list_state.clone();
            let surface = cx.entity();

            let scroll_area = div()
                .id(("pr-detail-scroll", self.model.detail_scroll_generation))
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(
                    list(list_state.clone(), move |ix, window, cx| {
                        let callbacks = callbacks.clone();
                        surface.update(cx, |this, cx| {
                            div()
                                .w_full()
                                .when(ix == 0, |row| row.pt_3())
                                .child(
                                    this.render_pr_detail_slot(number, ix, &callbacks, window, cx),
                                )
                                .into_any_element()
                        })
                    })
                    .size_full(),
                )
                .child(Scrollbar::vertical(&list_state));

            // Sticky footer (.pr-merge)
            let footer = self.render_merge_footer(number, &d, verdict, window, cx);

            let detail_el = v_flex()
                .id("pr-detail-loaded")
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(scroll_area)
                .child(footer);
            apply_refresh_opacity(
                detail_el,
                self.model.detail_refreshing,
                (
                    "pr-detail-refresh-pulse",
                    self.model.detail_refresh_pulse_gen,
                ),
                self.model.detail_refresh_pulse_gen,
            )
        } else if self.model.detail_loading {
            v_flex()
                .flex_1()
                .min_h_0()
                .p_3()
                .gap_3()
                .overflow_y_scrollbar()
                .id(("pr-detail-scroll", self.model.detail_scroll_generation))
                .child(render_pr_detail_skeleton("pr", !has_header, cx))
                .into_any_element()
        } else {
            div().into_any_element()
        };

        v_flex()
            .id("prs-surface")
            .test_support()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_input_escape))
            .on_key_down(cx.listener(Self::handle_detail_key_down))
            .size_full()
            .bg(palette.background)
            .child(nav)
            .when_some(self.model.error.clone(), |col, err| {
                col.child(
                    div()
                        .id("pr-detail-error")
                        .test_support()
                        .role(gpui_kit::Role::Alert)
                        .aria_label(err.clone())
                        .px_3()
                        .pt_2()
                        .child(crate::widgets::error_banner::render_error_banner(
                            err, &palette,
                        )),
                )
            })
            .children(header)
            .children(tabs)
            .child(body_and_footer)
            .into_any_element()
    }

    pub(super) fn render_pr_detail_slot(
        &mut self,
        number: u32,
        ix: usize,
        callbacks: &TimelineCallbacks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(&slot) = self.detail_slots.get(ix) else {
            return div().id(("pr-slot-missing", ix)).into_any_element();
        };
        let (Some(d), Some(cache)) = (self.model.detail.as_ref(), self.model.detail_cache.as_ref())
        else {
            return div().id(("pr-slot-empty", ix)).into_any_element();
        };
        let pid = self.model.target.as_ref();
        let pr = &d.pull_request;

        match slot {
            PrDetailSlot::DescriptionEditor => {
                let repo_slug = github_repo_slug_from_url(&pr.url);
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
                    .id(("pr-slot-desc-editor", number as usize))
                    .w_full()
                    .px_3()
                    .pb_3()
                    .child(
                        v_flex()
                            .w_full()
                            .gap_2()
                            .child(render_markdown_editor(
                                MarkdownEditorProps {
                                    id_prefix: "pr-body-edit-md",
                                    label: "Description",
                                    textarea: &self.edit_body_input,
                                    preview_active: self.edit_body_preview,
                                    disabled: self.model.submitting,
                                    md: md_ctx,
                                    on_toggle_preview: Arc::new(move |preview, _, cx| {
                                        entity_body_preview.update(cx, |this, cx| {
                                            this.edit_body_preview = preview;
                                            this.remeasure_slot(PrDetailSlot::DescriptionEditor);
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
                                        Button::new("pr-body-cancel")
                                            .ghost()
                                            .xsmall()
                                            .label("Cancel")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.model.editing_body = false;
                                                this.sync_detail_slots();
                                                cx.notify();
                                            })),
                                    )
                                    .child({
                                        let saving_body = self.model.pending_action
                                            == Some(PendingPrAction::SaveBody);
                                        Button::new("pr-body-save")
                                            .primary()
                                            .xsmall()
                                            .disabled(self.model.submitting)
                                            .material_loading(
                                                "pr-body-save-spinner",
                                                saving_body,
                                                None,
                                                if saving_body { "Saving…" } else { "Save" },
                                                Size::XSmall,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.save_body_edit(number, cx);
                                            }))
                                    }),
                            ),
                    )
                    .into_any_element()
            }

            PrDetailSlot::DescriptionEmpty => div()
                .id("pr-desc-empty")
                .test_support()
                .w_full()
                .px_3()
                .pb_2()
                .text_xs()
                .italic()
                .text_color(cx.theme().muted_foreground)
                .child("No description provided.")
                .into_any_element(),

            PrDetailSlot::DescriptionBlock(block_idx) => {
                let Some(block) = cache.description_blocks.get(block_idx) else {
                    return div().id(("pr-slot-desc-blk", block_idx)).into_any_element();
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
                let repo_slug = github_repo_slug_from_url(&pr.url);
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
                let block_id = SharedString::from(format!("pr-desc-md-{number}-{block_idx}"));
                let sel_id = SharedString::from(format!("pr-desc-sel-{number}-{block_idx}"));
                let body = div()
                    .w_full()
                    .px_3()
                    .pb(pb)
                    .child(render_markdown_block(block_id, block, &md_ctx, cx));
                if block_idx == 0 {
                    body.id("pr-desc-body")
                        .test_support()
                        .contain_text_selection(sel_id)
                        .into_any_element()
                } else {
                    body.contain_text_selection(sel_id).into_any_element()
                }
            }

            PrDetailSlot::DescriptionFooter => {
                let body = d.body.clone();
                h_flex()
                    .id("pr-desc-reactions")
                    .test_support()
                    .w_full()
                    .px_3()
                    .pb_3()
                    .gap_2()
                    .items_start()
                    .justify_between()
                    .child(div().flex_1().min_w_0().child(render_reaction_bar(
                        "pr-desc",
                        &d.node_id,
                        &d.reactions,
                        &callbacks.on_toggle_reaction,
                        cx,
                    )))
                    .child(
                        Button::new("pr-body-edit-btn")
                            .ghost()
                            .xsmall()
                            .icon(LucideIcon::Pencil)
                            .label("Edit description")
                            .disabled(self.model.submitting)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let body = body.clone();
                                this.edit_body_input
                                    .update(cx, |s, cx| s.set_value(body, window, cx));
                                this.model.editing_body = true;
                                this.edit_body_preview = false;
                                this.sync_detail_slots();
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }

            PrDetailSlot::MergeBox => match cache.merge_box.as_ref() {
                Some(mb) => self.render_merge_box_card(number, mb, cache, window, cx),
                None => div()
                    .id(("pr-slot-merge", number as usize))
                    .into_any_element(),
            },

            PrDetailSlot::People => {
                let live = matches!(d.phase, PullRequestPhase::Open | PullRequestPhase::Draft);
                let is_draft = d.phase == PullRequestPhase::Draft;
                let entity_rev = cx.entity();
                let entity_asg = cx.entity();
                let entity_lbl = cx.entity();
                let entity_draft = cx.entity();
                div()
                    .id("pr-overview-people")
                    .test_support()
                    .w_full()
                    .px_3()
                    .pb_3()
                    .child(render_people_card(
                        PeopleCardProps {
                            id_prefix: "pr-detail",
                            target: pid.cloned(),
                            editable: live,
                            busy: self.model.submitting,
                            converting_to_draft: self.model.pending_action
                                == Some(PendingPrAction::ConvertToDraft),
                            assigning_self: self.model.pending_action
                                == Some(PendingPrAction::AssignSelf),
                            viewer: &d.viewer,
                            author: &pr.author,
                            assignees: &d.assignees,
                            labels: &d.labels,
                            reviewers: Some(&d.reviewers),
                            show_convert_to_draft: live && !is_draft,
                            candidates: self.model.candidates.as_ref(),
                            reviewer_filter: Some(&self.reviewer_filter_input),
                            assignee_filter: &self.assignee_filter_input,
                            label_filter: &self.label_filter_input,
                            on_toggle_reviewer: Some(Rc::new(move |user, add, cx| {
                                entity_rev.update(cx, |this, cx| {
                                    let mut edit = PullRequestEdit::default();
                                    if add {
                                        edit.add_reviewers.push(user);
                                    } else {
                                        edit.remove_reviewers.push(user);
                                    }
                                    this.edit_pr(number, edit, cx);
                                });
                            })),
                            on_toggle_assignee: Rc::new(move |user, add, cx| {
                                entity_asg.update(cx, |this, cx| {
                                    let mut edit = PullRequestEdit::default();
                                    if add {
                                        edit.add_assignees.push(user);
                                    } else {
                                        edit.remove_assignees.push(user);
                                    }
                                    this.edit_pr(number, edit, cx);
                                });
                            }),
                            on_toggle_label: Rc::new(move |lbl, add, cx| {
                                entity_lbl.update(cx, |this, cx| {
                                    let mut edit = PullRequestEdit::default();
                                    if add {
                                        edit.add_labels.push(lbl);
                                    } else {
                                        edit.remove_labels.push(lbl);
                                    }
                                    this.edit_pr(number, edit, cx);
                                });
                            }),
                            on_convert_to_draft: Some(Rc::new(move |cx| {
                                entity_draft.update(cx, |this, cx| {
                                    this.set_draft_flag(number, true, cx);
                                });
                            })),
                        },
                        cx,
                    ))
                    .into_any_element()
            }

            PrDetailSlot::Timeline(tl_idx) => {
                let Some(item) = d.timeline.get(tl_idx) else {
                    return div().id(("pr-slot-tl", tl_idx)).into_any_element();
                };
                let has_truncated_row = d.timeline_truncated && !pr.url.is_empty();
                let timeline_rows = d.timeline.len() + usize::from(has_truncated_row);
                let editing_ref = self
                    .editing_comment
                    .as_ref()
                    .map(|(id, input)| (id.as_str(), input, self.edit_comment_preview));
                let repo_slug = github_repo_slug_from_url(&pr.url);
                let item_props = TimelineItemProps {
                    id_prefix: "pr-tl",
                    target: pid.cloned(),
                    repo_slug,
                    root_author: &pr.author,
                    viewer: &d.viewer,
                    signed_images: &d.signed_images,
                    text_views: Some(Rc::clone(&self.markdown_views)),
                    editing_comment: editing_ref,
                    collapsed_comments: &self.model.collapsed_comments,
                    submitting: self.model.submitting,
                    callbacks,
                };
                div()
                    .id(("pr-slot-tl", tl_idx))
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

            PrDetailSlot::TimelineTruncated => {
                let timeline_rows = d.timeline.len() + 1;
                div()
                    .id(("pr-slot-tl-trunc", number as usize))
                    .w_full()
                    .px_3()
                    .child(render_timeline_truncated_row(
                        "pr-tl",
                        d.timeline.len(),
                        timeline_rows,
                        &pr.url,
                        cx,
                    ))
                    .into_any_element()
            }

            PrDetailSlot::Composer => self.render_pr_detail_composer_slot(number, cx),
        }
    }

    pub(super) fn render_pr_detail_composer_slot(
        &mut self,
        number: u32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(d) = self.model.detail.as_ref() else {
            return div().into_any_element();
        };
        let pid = self.model.target.as_ref();
        let repo_slug = github_repo_slug_from_url(&d.pull_request.url);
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
            .id(("pr-slot-composer", number as usize))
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
                            id_prefix: "pr-comment-md",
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
                        Button::new("pr-comment-submit")
                            .outline()
                            .small()
                            .disabled(self.model.submitting || !has_comment_draft)
                            .label("Comment")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.submit_comment(number, window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}
