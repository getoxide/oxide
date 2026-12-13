//! PROTOTYPE: throwaway code, never merge to main.
//!
//! Question: how should the pull request detail panel read so the PR's state is obvious
//! at a glance, the header stops squeezing the title between buttons, branch names never
//! wrap, and the Description toggle stops looking like a stray card?
//!
//! Plan: three layouts next to the current one, on the real detail panel with real data.
//! The panel starts on 0 (Current). Switch them from the floating bar at the bottom of the panel (debug builds only;
//! click it once, then ← / → also cycle), or start on one with
//! `OXIDE_PR_VARIANT=0|A|B|C cargo run -p oxide-app`.
//!
//! - 0 Current: the panel as it is on main.
//! - A Status banner: colored full-width state strip, big title, one-line branches,
//!   quiet description disclosure with an excerpt.
//! - B Tabs: fixed header (state, title, branches) and Overview / Description /
//!   Conversation tabs.
//! - C Status card + inspector: title, key-value properties, the merge box promoted to a
//!   large status card, description excerpt with "Show full description".

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProtoVariant {
    Current,
    Banner,
    Tabs,
    Inspector,
}

impl ProtoVariant {
    const ALL: [Self; 4] = [Self::Current, Self::Banner, Self::Tabs, Self::Inspector];

    pub(super) fn from_env() -> Self {
        if !cfg!(debug_assertions) || cfg!(test) {
            return Self::Current;
        }
        match std::env::var("OXIDE_PR_VARIANT")
            .unwrap_or_default()
            .trim()
            .to_ascii_uppercase()
            .as_str()
        {
            "A" => Self::Banner,
            "B" => Self::Tabs,
            "C" => Self::Inspector,
            // Unset: the panel as on main, so integration tests (which build without
            // cfg(test)) keep exercising the current layout.
            _ => Self::Current,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Current => "0",
            Self::Banner => "A",
            Self::Tabs => "B",
            Self::Inspector => "C",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Current => "Current",
            Self::Banner => "Status banner",
            Self::Tabs => "Tabs",
            Self::Inspector => "Status card + inspector",
        }
    }

    fn step(self, delta: isize) -> Self {
        let n = Self::ALL.len() as isize;
        let i = Self::ALL.iter().position(|v| *v == self).unwrap_or(0) as isize;
        Self::ALL[(i + delta).rem_euclid(n) as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProtoTab {
    Overview,
    Description,
    Conversation,
}

/// The PR's state as one color, one icon, one phase word and one sentence.
struct ProtoStatus {
    color: Hsla,
    icon: LucideIcon,
    phase: &'static str,
    headline: String,
    summary: String,
}

fn proto_status(
    d: &PullRequestDetail,
    cache: &PrDetailCache,
    palette: &crate::theme::OxidePalette,
) -> ProtoStatus {
    match d.phase {
        PullRequestPhase::Merged => ProtoStatus {
            color: palette.hint,
            icon: LucideIcon::GitMerge,
            phase: "Merged",
            headline: format!("Merged into {}", d.pull_request.base),
            summary: String::new(),
        },
        PullRequestPhase::Closed => ProtoStatus {
            color: palette.error,
            icon: LucideIcon::GitPullRequestClosed,
            phase: "Closed",
            headline: "Closed without merging".to_string(),
            summary: String::new(),
        },
        PullRequestPhase::Open | PullRequestPhase::Draft => {
            let draft = d.phase == PullRequestPhase::Draft;
            let (headline, summary, tone) = cache
                .merge_box
                .as_ref()
                .map(|mb| (mb.headline.clone(), mb.summary.clone(), mb.verdict.tone()))
                .unwrap_or_else(|| ("Open".to_string(), String::new(), Tone::Neutral));
            ProtoStatus {
                color: if draft {
                    palette.text_muted
                } else {
                    tone_color(tone, palette)
                },
                icon: if draft {
                    LucideIcon::GitPullRequestDraft
                } else {
                    LucideIcon::GitPullRequest
                },
                phase: if draft { "Draft" } else { "Open" },
                headline,
                summary,
            }
        }
    }
}

/// First readable line of the description, stripped of the most common Markdown marks.
fn description_excerpt(body: &str) -> Option<String> {
    body.lines()
        .map(|l| {
            l.trim()
                .trim_start_matches(['#', '>', '-', '*', ' '])
                .trim()
        })
        .find(|l| !l.is_empty() && !l.starts_with("<!--"))
        .map(|l| l.replace("**", "").replace('`', ""))
}

impl PullRequestsSurface {
    pub(super) fn set_proto_variant(&mut self, variant: ProtoVariant, cx: &mut Context<Self>) {
        self.proto_variant = variant;
        self.sync_detail_slots();
        cx.notify();
    }

    fn set_proto_tab(&mut self, tab: ProtoTab, cx: &mut Context<Self>) {
        self.proto_tab = tab;
        self.sync_detail_slots();
        cx.notify();
    }

    /// Whether the merge box keeps its own verdict header in this variant.
    pub(super) fn proto_merge_header(&self, live: bool) -> bool {
        match self.proto_variant {
            ProtoVariant::Current | ProtoVariant::Tabs => live,
            ProtoVariant::Banner => false,
            ProtoVariant::Inspector => true,
        }
    }

    pub(super) fn build_proto_slots(
        &self,
        d: &PullRequestDetail,
        cache: &PrDetailCache,
    ) -> Vec<PrDetailSlot> {
        let mut s = Vec::new();
        let has_body = !d.body.trim().is_empty();
        let blocks = cache.description_blocks.len();
        let conversation = |s: &mut Vec<PrDetailSlot>, header: bool| {
            if header {
                s.push(PrDetailSlot::ConversationHeader);
            }
            s.extend((0..d.timeline.len()).map(PrDetailSlot::Timeline));
            if d.timeline_truncated && !d.pull_request.url.is_empty() {
                s.push(PrDetailSlot::TimelineTruncated);
            }
            s.push(PrDetailSlot::Composer);
        };
        match self.proto_variant {
            ProtoVariant::Current => {}
            ProtoVariant::Banner => {
                s.push(PrDetailSlot::ProtoHeader);
                if cache.merge_box.is_some() {
                    s.push(PrDetailSlot::MergeBox);
                }
                if has_body {
                    s.push(PrDetailSlot::ProtoDescToggle);
                    if self.description_open {
                        s.extend((0..blocks).map(PrDetailSlot::ProtoDescBlock));
                        s.push(PrDetailSlot::ProtoDescReactions);
                    }
                }
                s.push(PrDetailSlot::People);
                conversation(&mut s, true);
            }
            ProtoVariant::Tabs => match self.proto_tab {
                ProtoTab::Overview => {
                    s.push(PrDetailSlot::ProtoSpacer);
                    if cache.merge_box.is_some() {
                        s.push(PrDetailSlot::MergeBox);
                    }
                    s.push(PrDetailSlot::People);
                }
                ProtoTab::Description => {
                    if has_body && blocks > 0 {
                        s.extend((0..blocks).map(PrDetailSlot::ProtoDescBlock));
                    } else {
                        s.push(PrDetailSlot::ProtoDescEmpty);
                    }
                    s.push(PrDetailSlot::ProtoDescReactions);
                }
                ProtoTab::Conversation => {
                    s.push(PrDetailSlot::ProtoSpacer);
                    conversation(&mut s, false);
                }
            },
            ProtoVariant::Inspector => {
                s.push(PrDetailSlot::ProtoHeader);
                if cache.merge_box.is_some() {
                    s.push(PrDetailSlot::MergeBox);
                } else {
                    s.push(PrDetailSlot::ProtoStatusCard);
                }
                if has_body && blocks > 0 {
                    s.push(PrDetailSlot::ProtoSectionTitle);
                    if self.description_open {
                        s.extend((0..blocks).map(PrDetailSlot::ProtoDescBlock));
                    } else {
                        s.push(PrDetailSlot::ProtoDescBlock(0));
                    }
                    if blocks > 1 {
                        s.push(PrDetailSlot::ProtoDescToggle);
                    }
                    s.push(PrDetailSlot::ProtoDescReactions);
                }
                s.push(PrDetailSlot::People);
                conversation(&mut s, true);
            }
        }
        s
    }

    pub(super) fn render_proto_slot(
        &self,
        slot: PrDetailSlot,
        number: u32,
        callbacks: &TimelineCallbacks,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (Some(d), Some(cache)) = (self.detail.clone(), self.detail_cache.as_ref()) else {
            return div()
                .id(("pr-proto-empty", number as usize))
                .into_any_element();
        };
        let palette = OxideTheme::read(cx).palette;
        let pid = self.project_id;
        let variant = self.proto_variant;
        match slot {
            PrDetailSlot::ProtoHeader => match variant {
                ProtoVariant::Inspector => self.render_proto_inspector_header(&d, cx),
                _ => {
                    let st = proto_status(&d, cache, &palette);
                    v_flex()
                        .id(("pr-proto-header", number as usize))
                        .w_full()
                        .child(self.render_proto_banner(&st, cx))
                        .child(self.render_proto_title_block(&d, cx))
                        .into_any_element()
                }
            },
            PrDetailSlot::ProtoStatusCard => {
                let st = proto_status(&d, cache, &palette);
                div()
                    .id(("pr-proto-status-card", number as usize))
                    .w_full()
                    .px_3()
                    .pb_3()
                    .child(
                        div()
                            .w_full()
                            .rounded(cx.theme().radius_lg)
                            .border_1()
                            .border_color(palette.border)
                            .overflow_hidden()
                            .child(self.render_proto_status_block(&st, cx)),
                    )
                    .into_any_element()
            }
            PrDetailSlot::ProtoSpacer => div()
                .id(("pr-proto-spacer", number as usize))
                .h_3()
                .into_any_element(),
            PrDetailSlot::ProtoSectionTitle => div()
                .id(("pr-proto-section-desc", number as usize))
                .w_full()
                .px_3()
                .pt_1()
                .pb_2()
                .text_xs()
                .font_semibold()
                .text_color(palette.text_muted)
                .child("Description")
                .into_any_element(),
            PrDetailSlot::ProtoDescToggle => self.render_proto_desc_toggle(&d, number, cx),
            PrDetailSlot::ProtoDescBlock(ix) => {
                let Some(block) = cache.description_blocks.get(ix) else {
                    return div().id(("pr-proto-desc-blk", ix)).into_any_element();
                };
                let md_ctx = MarkdownContext {
                    project_id: pid,
                    signed_images: &d.signed_images,
                    workspace_model: self.workspace_model.clone(),
                    text_views: Some(Rc::clone(&self.markdown_views)),
                };
                let block_id = SharedString::from(format!("pr-proto-desc-md-{number}-{ix}"));
                let rule = variant == ProtoVariant::Banner;
                div()
                    .id(("pr-proto-desc-blk", ix))
                    .w_full()
                    .px_3()
                    .when(variant == ProtoVariant::Tabs && ix == 0, |el| el.pt_3())
                    .child(
                        div()
                            .w_full()
                            .pb_2()
                            .when(rule, |el| {
                                el.ml(px(7.0))
                                    .pl_3()
                                    .border_l_2()
                                    .border_color(palette.border)
                            })
                            .child(render_markdown_block(block_id, block, &md_ctx, cx)),
                    )
                    .into_any_element()
            }
            PrDetailSlot::ProtoDescEmpty => div()
                .id(("pr-proto-desc-empty", number as usize))
                .w_full()
                .px_3()
                .pt_3()
                .pb_2()
                .text_xs()
                .italic()
                .text_color(palette.text_muted)
                .child("No description provided.")
                .into_any_element(),
            PrDetailSlot::ProtoDescReactions => div()
                .id(("pr-proto-desc-react", number as usize))
                .w_full()
                .px_3()
                .pb_3()
                .when(variant == ProtoVariant::Banner, |el| el.pl(px(32.0)))
                .child(render_reaction_bar(
                    "pr-proto-desc",
                    &d.node_id,
                    &d.reactions,
                    &callbacks.on_toggle_reaction,
                    cx,
                ))
                .into_any_element(),
            _ => div()
                .id(("pr-proto-unknown", number as usize))
                .into_any_element(),
        }
    }

    /// A: full-width strip in the state's color.
    fn render_proto_banner(&self, st: &ProtoStatus, cx: &mut Context<Self>) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        h_flex()
            .w_full()
            .min_h(px(36.0))
            .px_3()
            .gap_2()
            .items_center()
            .bg(palette.tint(st.color, 0.16))
            .border_b_1()
            .border_color(palette.tint(st.color, 0.40))
            .child(Icon::new(st.icon).size(px(16.0)).text_color(st.color))
            .child(
                div()
                    .flex_shrink_0()
                    .text_sm()
                    .font_semibold()
                    .text_color(st.color)
                    .child(st.phase),
            )
            .child(
                div()
                    .w(px(1.0))
                    .h(px(14.0))
                    .bg(palette.tint(st.color, 0.45)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_sm()
                    .font_medium()
                    .text_color(palette.text_bright)
                    .child(st.headline.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(st.summary.clone()),
            )
            .into_any_element()
    }

    /// A: title, author line, branches.
    fn render_proto_title_block(
        &self,
        d: &PullRequestDetail,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let pr = &d.pull_request;
        v_flex()
            .w_full()
            .px_3()
            .pt_3()
            .pb_3()
            .gap_2()
            .child(
                div()
                    .text_lg()
                    .font_semibold()
                    .text_color(palette.text_bright)
                    .child(pr.title.clone()),
            )
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_1p5()
                    .items_center()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(render_avatar(&pr.author, 18.0, self.project_id, cx))
                    .child(
                        div()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child(pr.author.clone()),
                    )
                    .when(!pr.created_at.is_empty(), |r| {
                        r.child(format_opened_ago(&pr.created_at))
                    })
                    .child(div().text_color(palette.text_disabled).child("·"))
                    .child(self.render_proto_diff_stats(d, cx)),
            )
            .child(self.render_proto_branch_line("pr-proto", &pr.head, &pr.base, cx))
            .into_any_element()
    }

    /// C: title plus a key-value inspector.
    fn render_proto_inspector_header(
        &self,
        d: &PullRequestDetail,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let pr = &d.pull_request;
        let prop = |label: &'static str, value: AnyElement| {
            h_flex()
                .w_full()
                .min_w_0()
                .min_h(px(22.0))
                .gap_3()
                .items_center()
                .child(
                    div()
                        .w(px(60.0))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(palette.text_disabled)
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(value))
        };
        let author = h_flex()
            .gap_1p5()
            .items_center()
            .text_xs()
            .text_color(palette.text_muted)
            .child(render_avatar(&pr.author, 18.0, self.project_id, cx))
            .child(
                div()
                    .font_semibold()
                    .text_color(palette.text_bright)
                    .child(pr.author.clone()),
            )
            .when(!pr.created_at.is_empty(), |r| {
                r.child(format_opened_ago(&pr.created_at))
            })
            .into_any_element();
        let branches = self.render_proto_branch_line("pr-proto", &pr.head, &pr.base, cx);
        let stats = self.render_proto_diff_stats(d, cx);
        v_flex()
            .id(("pr-proto-header", pr.number as usize))
            .w_full()
            .px_3()
            .pt_3()
            .pb_3()
            .gap_3()
            .child(
                div()
                    .text_lg()
                    .font_semibold()
                    .text_color(palette.text_bright)
                    .child(pr.title.clone()),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(prop("Author", author))
                    .child(prop("Branch", branches))
                    .child(prop("Changes", stats)),
            )
            .into_any_element()
    }

    /// C: the merge box header, promoted to the panel's focal point.
    pub(super) fn render_proto_status_block_for_detail(
        &self,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (Some(d), Some(cache)) = (self.detail.clone(), self.detail_cache.as_ref()) else {
            return div().into_any_element();
        };
        let palette = OxideTheme::read(cx).palette;
        let st = proto_status(&d, cache, &palette);
        self.render_proto_status_block(&st, cx)
    }

    fn render_proto_status_block(&self, st: &ProtoStatus, cx: &mut Context<Self>) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        h_flex()
            .w_full()
            .px_3()
            .py_3()
            .gap_3()
            .items_center()
            .bg(palette.tint(st.color, 0.12))
            .border_l_4()
            .border_color(st.color)
            .child(
                div()
                    .size(px(36.0))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(palette.tint(st.color, 0.22))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(st.icon).size(px(18.0)).text_color(st.color)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(st.color)
                            .child(st.phase),
                    )
                    .child(
                        div()
                            .text_base()
                            .font_semibold()
                            .text_color(palette.text_bright)
                            .child(st.headline.clone()),
                    )
                    .when(!st.summary.is_empty(), |c| {
                        c.child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child(st.summary.clone()),
                        )
                    }),
            )
            .into_any_element()
    }

    /// B: fixed header above the tabs, outside the scrolling list.
    /// Row 1: state badge, author, age, and the diff on the trailing edge.
    /// No verdict text here: the merge box in Overview owns it.
    pub(super) fn render_proto_tabs_header(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.proto_variant != ProtoVariant::Tabs {
            return None;
        }
        let (Some(d), Some(cache)) = (self.detail.clone(), self.detail_cache.as_ref()) else {
            return None;
        };
        let palette = OxideTheme::read(cx).palette;
        let st = proto_status(&d, cache, &palette);
        let pr = &d.pull_request;
        let conv = cache.conversation_count;
        let selected = match self.proto_tab {
            ProtoTab::Overview => 0,
            ProtoTab::Description => 1,
            ProtoTab::Conversation => 2,
        };
        let count_badge = |n: usize| {
            div()
                .h(px(16.0))
                .px(px(5.0))
                .rounded_full()
                .bg(palette.element)
                .flex()
                .items_center()
                .text_size(px(10.5))
                .font_medium()
                .text_color(palette.text_muted)
                .child(n.to_string())
        };
        let accent = palette.text_accent;
        let tab = |id: &'static str,
                   icon: LucideIcon,
                   label: &'static str,
                   badge: Option<usize>,
                   t: ProtoTab,
                   cx: &mut Context<Self>| {
            let on = self.proto_tab == t;
            h_flex()
                .id(id)
                .h(px(34.0))
                .gap_1p5()
                .items_center()
                .border_b_2()
                .border_color(if on {
                    accent
                } else {
                    gpui_kit::transparent_black()
                })
                .text_sm()
                .font_medium()
                .text_color(if on {
                    palette.text_bright
                } else {
                    palette.text_muted
                })
                .hover(|s| s.text_color(palette.text_bright))
                .on_click(cx.listener(move |this, _, _, cx| this.set_proto_tab(t, cx)))
                .child(Icon::new(icon).size(px(14.0)))
                .child(label)
                .when_some(badge.filter(|n| *n > 0), |el, n| el.child(count_badge(n)))
        };
        let _ = selected;
        let tabs = h_flex()
            .w_full()
            .px_3()
            .gap_4()
            .items_end()
            .border_b_1()
            .border_color(palette.border)
            .child(tab(
                "pr-proto-tab-overview",
                LucideIcon::ListChecks,
                "Overview",
                None,
                ProtoTab::Overview,
                cx,
            ))
            .child(tab(
                "pr-proto-tab-description",
                LucideIcon::BookMarked,
                "Description",
                None,
                ProtoTab::Description,
                cx,
            ))
            .child(tab(
                "pr-proto-tab-conversation",
                LucideIcon::MessageSquare,
                "Conversation",
                Some(conv),
                ProtoTab::Conversation,
                cx,
            ));
        Some(
            v_flex()
                .w_full()
                .flex_shrink_0()
                .child(
                    v_flex()
                        .w_full()
                        .px_3()
                        .pt_3()
                        .pb_2()
                        .gap_2()
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .gap_2()
                                .items_center()
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .h(px(22.0))
                                        .px_2()
                                        .gap_1()
                                        .items_center()
                                        .rounded_full()
                                        .bg(st.color)
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(palette.background)
                                        .child(Icon::new(st.icon).size(px(13.0)))
                                        .child(st.phase),
                                )
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .gap_1p5()
                                        .items_center()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(render_avatar(&pr.author, 16.0, self.project_id, cx))
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .font_semibold()
                                                .text_color(palette.text_bright)
                                                .child(pr.author.clone()),
                                        )
                                        .when(!pr.created_at.is_empty(), |r| {
                                            r.child(
                                                div()
                                                    .flex_shrink_0()
                                                    .child(format_opened_ago(&pr.created_at)),
                                            )
                                        }),
                                )
                                .child(self.render_proto_diff_stats(&d, cx)),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_semibold()
                                .text_color(palette.text_bright)
                                .child(pr.title.clone()),
                        )
                        .child(
                            self.render_proto_branch_line_full("pr-proto", &pr.head, &pr.base, cx),
                        ),
                )
                .child(tabs)
                .into_any_element(),
        )
    }

    /// B: branches on one line, full names, never cut: the row scrolls sideways when it
    /// does not fit.
    fn render_proto_branch_line_full(
        &self,
        id_prefix: &str,
        head: &str,
        base: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        h_flex()
            .id(SharedString::from(format!("{id_prefix}-branch-row")))
            .w_full()
            .min_w_0()
            .gap_1()
            .items_center()
            .overflow_x_scroll()
            .child(self.render_proto_branch_pill(
                SharedString::from(format!("{id_prefix}-head")),
                head,
                false,
                cx,
            ))
            .child(
                Icon::new(LucideIcon::ArrowRight)
                    .size(px(12.0))
                    .flex_shrink_0()
                    .text_color(palette.text_disabled),
            )
            .child(self.render_proto_branch_pill(
                SharedString::from(format!("{id_prefix}-base")),
                base,
                false,
                cx,
            ))
            .into_any_element()
    }

    fn render_proto_desc_toggle(
        &self,
        d: &PullRequestDetail,
        number: u32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let open = self.description_open;
        let toggle = cx.listener(|this, _, _, cx| {
            this.description_open = !this.description_open;
            this.sync_detail_slots();
            cx.notify();
        });
        if self.proto_variant == ProtoVariant::Inspector {
            return div()
                .id(("pr-proto-desc-toggle", number as usize))
                .w_full()
                .px_3()
                .pb_1()
                .child(
                    Button::new("pr-proto-desc-more")
                        .ghost()
                        .xsmall()
                        .icon(if open {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .label(if open {
                            "Show less"
                        } else {
                            "Show full description"
                        })
                        .on_click(toggle),
                )
                .into_any_element();
        }
        let excerpt = (!open).then(|| description_excerpt(&d.body)).flatten();
        div()
            .id(("pr-proto-desc-toggle", number as usize))
            .w_full()
            .px_3()
            .pb_1()
            .child(
                h_flex()
                    .id("pr-proto-desc-row")
                    .group("pr-proto-desc-row")
                    .w_full()
                    .min_w_0()
                    .min_h(px(30.0))
                    .px_1()
                    .gap_1p5()
                    .items_center()
                    .rounded(cx.theme().radius)
                    .hover(|s| s.bg(palette.element))
                    .on_click(toggle)
                    .child(
                        Icon::new(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .xsmall()
                        .text_color(palette.text_muted),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text_muted)
                            .group_hover("pr-proto-desc-row", |s| s.text_color(palette.text_bright))
                            .child("Description"),
                    )
                    .when_some(excerpt, |row, text| {
                        row.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(palette.text_disabled)
                                .child(text),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_proto_diff_stats(&self, d: &PullRequestDetail, cx: &mut Context<Self>) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let mono = cx.theme().mono_font_family.clone();
        let files = d.changed_files;
        h_flex()
            .flex_shrink_0()
            .gap_1()
            .items_center()
            .text_xs()
            .child(
                div()
                    .font_family(mono.clone())
                    .text_color(palette.success)
                    .child(format!("+{}", d.additions)),
            )
            .child(
                div()
                    .font_family(mono)
                    .text_color(palette.error)
                    .child(format!("−{}", d.deletions)),
            )
            .child(div().text_color(palette.text_disabled).child(format!(
                "in {files} {}",
                if files == 1 { "file" } else { "files" }
            )))
            .into_any_element()
    }

    /// Branches on one line: each pill truncates instead of wrapping; the tooltip has the full name.
    fn render_proto_branch_line(
        &self,
        id_prefix: &str,
        head: &str,
        base: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        h_flex()
            .w_full()
            .min_w_0()
            .gap_1()
            .items_center()
            .overflow_hidden()
            .child(self.render_proto_branch_pill(
                SharedString::from(format!("{id_prefix}-head")),
                head,
                true,
                cx,
            ))
            .child(
                Icon::new(LucideIcon::ArrowRight)
                    .size(px(12.0))
                    .flex_shrink_0()
                    .text_color(palette.text_disabled),
            )
            .child(self.render_proto_branch_pill(
                SharedString::from(format!("{id_prefix}-base")),
                base,
                true,
                cx,
            ))
            .into_any_element()
    }

    fn render_proto_branch_pill(
        &self,
        pill_id: SharedString,
        branch: &str,
        truncate: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mono = cx.theme().mono_font_family.clone();
        let palette = OxideTheme::read(cx).palette;
        let is_copied = self.copied_branch.as_ref() == Some(&pill_id);
        let tip: SharedString = if is_copied {
            "Copied branch name".into()
        } else {
            format!("{branch} (click to copy)").into()
        };
        let branch_owned = branch.to_string();
        let id_for_click = pill_id.clone();
        div()
            .id(pill_id)
            .min_w_0()
            .px(px(5.0))
            .py(px(1.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(if is_copied {
                palette.success
            } else {
                palette.border
            })
            .bg(palette.elevated)
            .font_family(mono)
            .text_size(px(11.5))
            .text_color(if is_copied {
                palette.success
            } else {
                palette.text_muted
            })
            .when(truncate, |el| el.min_w_0().truncate())
            .when(!truncate, |el| el.flex_shrink_0().whitespace_nowrap())
            .hover(|el| {
                el.border_color(palette.element_border)
                    .text_color(palette.text_bright)
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.copy_branch(id_for_click.clone(), &branch_owned, cx);
            }))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(branch.to_string())
            .into_any_element()
    }

    /// Navigation bar without the title: back on the leading edge, number and links trailing.
    pub(super) fn render_proto_nav(
        &self,
        number: u32,
        url: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let mono = cx.theme().mono_font_family.clone();
        h_flex()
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
                    // The small ghost button pads 8px; pull it back so the arrow sits on the 12px spine.
                    .ml(px(-8.0))
                    .icon(IconName::ArrowLeft)
                    .label("Pull requests")
                    .on_click(cx.listener(|this, _, _, cx| this.reset_to_list(cx))),
            )
            .child(div().flex_1())
            .child(
                div()
                    .font_family(mono)
                    .text_xs()
                    .text_color(palette.text_disabled)
                    .child(format!("#{number}")),
            )
            .when_some(url, |row, url| {
                let url_copy = url.clone();
                let wm = self.workspace_model.clone();
                row.child(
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
                        .on_click(cx.listener(move |this, _, _, cx| this.copy_link(&url_copy, cx))),
                )
                .child(
                    Button::new("pr-open-github")
                        .ghost()
                        .xsmall()
                        // Same for the trailing edge: the xsmall button pads 4px.
                        .mr(px(-4.0))
                        .icon(LucideIcon::Github)
                        .tooltip("Open this pull request on GitHub")
                        .on_click(move |_, window, cx| {
                            wm.update(cx, |m, cx| m.open_external_link(&url, window, cx));
                        }),
                )
            })
            .into_any_element()
    }

    /// Floating, high-contrast variant switcher. Debug builds only.
    pub(super) fn render_proto_switcher(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !cfg!(debug_assertions) {
            return None;
        }
        let palette = OxideTheme::read(cx).palette;
        let v = self.proto_variant;
        let focus = self.proto_focus.clone();
        let arrow = |id: &'static str, icon: IconName, delta: isize, cx: &mut Context<Self>| {
            div()
                .id(id)
                .size(px(24.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(palette.tint(palette.background, 0.25)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.proto_focus.focus(window, cx);
                    this.set_proto_variant(this.proto_variant.step(delta), cx);
                }))
                .child(
                    Icon::new(icon)
                        .size(px(14.0))
                        .text_color(palette.background),
                )
        };
        Some(
            h_flex()
                .absolute()
                .bottom(px(84.0))
                .left_0()
                .right_0()
                .justify_center()
                .child(
                    h_flex()
                        .id("pr-proto-switcher")
                        .track_focus(&focus)
                        .p_1()
                        .gap_1()
                        .items_center()
                        .rounded_full()
                        .bg(palette.text_bright)
                        .shadow_lg()
                        .child(arrow("pr-proto-prev", IconName::ChevronLeft, -1, cx))
                        .child(
                            div()
                                .px_1()
                                .text_xs()
                                .font_semibold()
                                .text_color(palette.background)
                                .child(format!("{} · {}", v.key(), v.name())),
                        )
                        .child(arrow("pr-proto-next", IconName::ChevronRight, 1, cx))
                        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                            let delta = match ev.keystroke.key.as_str() {
                                "left" => -1,
                                "right" => 1,
                                _ => return,
                            };
                            cx.stop_propagation();
                            this.set_proto_variant(this.proto_variant.step(delta), cx);
                        })),
                )
                .into_any_element(),
        )
    }
}
