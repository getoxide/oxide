//! Drawing: the surface states, and the pieces the list and the detail share.

use super::*;

pub(super) const REFRESH_DIM_OPACITY: f32 = 0.62;

pub(super) const REFRESH_PULSE_MIN_OPACITY: f32 = 0.55;

pub(super) const REFRESH_PULSE_DURATION_MS: u64 = 420;

/// Dims a surface section while a refresh is in flight, or plays a brief opacity dip
/// when background polling delivers updated content.
pub(super) fn apply_refresh_opacity<E>(
    el: E,
    refreshing: bool,
    pulse_id: (&'static str, u64),
    pulse_gen: u64,
) -> AnyElement
where
    E: gpui_kit::Styled + gpui_kit::AnimationExt + IntoElement + 'static,
{
    if refreshing {
        el.opacity(REFRESH_DIM_OPACITY).into_any_element()
    } else if pulse_gen > 0 {
        el.with_animation(
            pulse_id,
            Animation::new(Duration::from_millis(REFRESH_PULSE_DURATION_MS))
                .with_easing(bounce(ease_in_out)),
            |el, delta| el.opacity(1.0 - (1.0 - REFRESH_PULSE_MIN_OPACITY) * delta),
        )
        .into_any_element()
    } else {
        el.into_any_element()
    }
}

pub(super) fn phase_label(phase: PullRequestPhase) -> &'static str {
    match phase {
        PullRequestPhase::Draft => "Draft",
        PullRequestPhase::Open => "Open",
        PullRequestPhase::Merged => "Merged",
        PullRequestPhase::Closed => "Closed",
    }
}

/// The state of a pull request, squared like the CI, conflicts and review glyphs of the list.
pub(super) fn render_state_badge(
    id: SharedString,
    phase: PullRequestPhase,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let (bg, fg, icon) = match phase {
        PullRequestPhase::Open => (
            palette.tint(palette.success, 0.14),
            palette.green_on_tint(),
            LucideIcon::GitPullRequest,
        ),
        PullRequestPhase::Draft => (
            palette.element,
            palette.text_muted,
            LucideIcon::GitPullRequestDraft,
        ),
        PullRequestPhase::Merged => (
            palette.tint(palette.hint, 0.14),
            palette.purple_on_tint(),
            LucideIcon::GitMerge,
        ),
        PullRequestPhase::Closed => (
            palette.tint(palette.error, 0.14),
            palette.red_on_tint(),
            LucideIcon::GitPullRequestClosed,
        ),
    };
    state_badge::render_state_badge(
        id,
        Icon::new(icon),
        phase_label(phase).into(),
        bg,
        fg,
        false,
    )
}

pub(in crate::pull_requests) fn tone_color(
    tone: Tone,
    palette: &oxide_ui::theme::OxidePalette,
) -> Hsla {
    match tone {
        Tone::Ok => palette.success,
        Tone::Warn => palette.warning,
        Tone::Bad => palette.error,
        Tone::Neutral => palette.text_disabled,
    }
}

impl Render for PullRequestsSurface {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_unsent_text(window, cx);
        if std::mem::take(&mut self.release_input_focus) {
            let typing = [
                self.comment_input.focus_handle(cx),
                self.edit_comment_input.focus_handle(cx),
            ]
            .iter()
            .any(|handle| handle.is_focused(window))
                || self.is_parked_text_focused(window, cx);
            if typing {
                self.focus_handle.focus(window, cx);
            }
        }
        if let Some(focus) = self.pending_surface_focus.take()
            && focus.applies(&self.focus_handle, window, cx)
        {
            self.focus_handle.focus(window, cx);
        }
        let theme_state = OxideTheme::read(cx);
        let palette = theme_state.palette;
        let surfaces_font: SharedString = theme_state
            .appearance
            .font_family(FontRole::Surfaces)
            .to_string()
            .into();
        if self.model.target.is_none() {
            let (title, message) = if self.model.remote_unlinked {
                (
                    "No GitHub repository linked",
                    "This remote folder is outside Git or has no GitHub remote.",
                )
            } else {
                (
                    "No Project selected",
                    "Select a Project terminal to view and manage pull requests.",
                )
            };
            return v_flex()
                .id("prs-surface")
                .test_support()
                .track_focus(&self.focus_handle)
                .size_full()
                .font_family(surfaces_font)
                .p_4()
                .gap_2()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(LucideIcon::GitPullRequest)
                        .size(px(28.0))
                        .text_color(palette.text_disabled),
                )
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(palette.text_bright)
                        .child(title),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(palette.text_muted)
                        .child(message),
                )
                .into_any_element();
        }

        if let Some(st) = &self.model.state
            && st.availability != GithubAvailability::Ready
        {
            let guidance = st.guidance.clone().unwrap_or_else(|| {
                "Sign in with `gh auth login` to use Pull Requests.".to_string()
            });
            return v_flex()
                .id("prs-surface")
                .test_support()
                .track_focus(&self.focus_handle)
                .size_full()
                .font_family(surfaces_font)
                .p_4()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(palette.text_bright)
                        .child("GitHub CLI required"),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(palette.text_muted)
                        .child(guidance),
                )
                .child(
                    Button::new("prs-retry-auth")
                        .outline()
                        .small()
                        .disabled(self.model.loading)
                        .material_loading(
                            "prs-retry-auth-spinner",
                            self.model.loading,
                            None,
                            "Refresh",
                            Size::Small,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
                .into_any_element();
        }

        let can_go_back = match self.model.mode {
            PrMode::List => false,
            PrMode::Create => !self.model.is_creating(),
            PrMode::Detail(_) => !self.model.submitting,
        };
        let entity = cx.entity();
        let content = match self.model.mode {
            PrMode::List => self.render_list(surfaces_font, window, cx),

            PrMode::Create => self.render_create(window, cx),

            PrMode::Detail(number) => self.render_detail(number, window, cx),
        };
        crate::widgets::back_swipe::wrap_with_back_swipe(
            can_go_back,
            &self.back_swipe,
            &palette,
            window,
            cx,
            move |window, cx| {
                entity.update(cx, |this, cx| {
                    this.navigate_back_from_gesture(window, cx);
                });
            },
            content,
        )
    }
}

impl PullRequestsSurface {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_branch_pair(
        &self,
        id_prefix: &str,
        head: &str,
        base: &str,
        copyable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        // Each pill keeps its full width; the caller scrolls the row sideways.
        let pill = |pill: AnyElement| div().flex_shrink_0().whitespace_nowrap().child(pill);
        h_flex()
            .flex_shrink_0()
            .gap_1()
            .items_center()
            .child(pill(self.render_branch_pill(
                SharedString::from(format!("{id_prefix}-head")),
                head,
                copyable,
                window,
                cx,
            )))
            .child(
                Icon::new(LucideIcon::ArrowRight)
                    .size(px(12.0))
                    .flex_shrink_0()
                    .text_color(palette.text_disabled),
            )
            .child(pill(self.render_branch_pill(
                SharedString::from(format!("{id_prefix}-base")),
                base,
                copyable,
                window,
                cx,
            )))
            .into_any_element()
    }

    pub(super) fn render_branch_pill(
        &self,
        pill_id: SharedString,
        branch: &str,
        copyable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mono_font = cx.theme().mono_font_family.clone();
        let palette = OxideTheme::read(cx).palette;
        let is_copied = copyable && self.copied_branch.as_ref() == Some(&pill_id);
        let branch_owned = branch.to_string();
        let tip = if is_copied {
            "Copied branch name"
        } else {
            "Copy branch name"
        };
        let id_for_click = pill_id.clone();
        let id_for_key = pill_id.clone();
        let branch_for_key = branch_owned.clone();
        let pill_focus = copyable.then(|| {
            window
                .use_keyed_state(
                    SharedString::from(format!("{pill_id}-focus")),
                    cx,
                    |_, cx| cx.focus_handle().tab_stop(true),
                )
                .read(cx)
                .clone()
        });
        let pill_focused = oxide_ui::widgets::is_keyboard_focus_visible(cx)
            && pill_focus.as_ref().is_some_and(|fh| fh.is_focused(window));

        h_flex()
            .id(pill_id)
            .test_support()
            .h(px(20.0))
            .px(px(5.0))
            .items_center()
            .rounded(px(4.0))
            .border_1()
            .border_color(if pill_focused {
                palette.focus_ring
            } else if is_copied {
                palette.success
            } else {
                palette.border
            })
            .bg(palette.elevated)
            .font_family(mono_font)
            .text_size(px(11.5))
            .line_height(px(14.0))
            .text_color(if is_copied {
                palette.success
            } else {
                palette.text_muted
            })
            .when_some(pill_focus, |el, fh| el.track_focus(&fh))
            .when(copyable, |el| {
                el.cursor_pointer()
                    .when(!is_copied, |el| {
                        el.hover(|el| {
                            el.border_color(palette.element_border)
                                .text_color(palette.text_bright)
                        })
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                        let m = &ev.keystroke.modifiers;
                        let plain = !m.control && !m.platform && !m.alt && !m.shift;
                        if plain && matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            this.copy_branch(id_for_key.clone(), &branch_for_key, cx);
                        }
                    }))
                    .on_click(
                        cx.listener(move |this, ev: &gpui_kit::ClickEvent, window, cx| {
                            if matches!(ev, gpui_kit::ClickEvent::Mouse(_)) {
                                cx.stop_propagation();
                                this.copy_branch(id_for_click.clone(), &branch_owned, cx);
                                this.focus_handle.focus(window, cx);
                            }
                        }),
                    )
                    .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
            })
            .child(branch.to_string())
            .into_any_element()
    }
}
